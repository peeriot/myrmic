use std::{net::TcpListener as StdTcpListener, thread, time::Duration};

use config::{File, FileFormat};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rumqttd::{Broker, Config};
use rustls::{RootCertStore, crypto::ring::default_provider, pki_types::CertificateDer};
use tempfile::{TempDir, tempdir};
use test_framework::{wait::Timeout, wait_for_value};
use tokio::{fs, net::TcpStream};

const BROKER_HOST: &str = "localhost";

/// How long the broker gets to accept its first connection.
const BROKER_START_TIMEOUT: Duration = Duration::from_secs(10);

/// How long to wait between probes of the broker's port.
const PROBE_INTERVAL: Duration = Duration::from_millis(10);

/// A broker with one plaintext and one TLS (test CA, cert for `localhost` only)
/// v4 listener on free ports, for testing the bridge's `mqtts://` transport. The broker
/// thread lives until the process ends, there is no shutdown on drop.
pub struct TlsTestBroker {
    pub plain_port: u16,
    pub tls_port: u16,
    /// Port of the TLS listener on `[::1]`, `None` when the host has no `IPv6` loopback.
    pub tls_v6_port: Option<u16>,
    ca_der: CertificateDer<'static>,
    // keeps the generated PEM files alive for as long as the broker is
    _dir: TempDir,
}

impl TlsTestBroker {
    pub async fn start() -> Self {
        // rumqttd needs a process default provider and the workspace enables ring and
        // aws-lc-rs, so pick ring. Err means another test already installed one.
        default_provider().install_default().unwrap_or_default();

        let [plain_port, tls_port] = free_ports();
        let tls_v6_port = StdTcpListener::bind("[::1]:0")
            .ok()
            .and_then(|listener| listener.local_addr().ok())
            .map(|addr| addr.port());
        let (ca_der, cert_pem, key_pem) = generate_test_pki();
        let tmp = tempdir().expect("failed to create the tls tempdir");
        let dir = tmp.path().display();
        fs::write(tmp.path().join("server.cert.pem"), cert_pem)
            .await
            .expect("failed to write the server cert");
        fs::write(tmp.path().join("server.key.pem"), key_pem)
            .await
            .expect("failed to write the server key");
        let v6_listener = tls_v6_port
            .map(|port| {
                format!(
                    r#"
[v4.3]
name = "tls6"
listen = "[::1]:{port}"
next_connection_delay_ms = 1
[v4.3.tls]
certpath = "{dir}/server.cert.pem"
keypath = "{dir}/server.key.pem"
[v4.3.connections]
connection_timeout_ms = 5000
max_payload_size = 20480
max_inflight_count = 100
dynamic_filters = true
"#
                )
            })
            .unwrap_or_default();
        let config_str = format!(
            r#"
id = 0
[router]
id = 0
max_connections = 100
max_outgoing_packet_count = 200
max_segment_size = 104857600
max_segment_count = 10

[v4.1]
name = "plain"
listen = "127.0.0.1:{plain_port}"
next_connection_delay_ms = 1
[v4.1.connections]
connection_timeout_ms = 5000
max_payload_size = 20480
max_inflight_count = 100
dynamic_filters = true

[v4.2]
name = "tls"
listen = "127.0.0.1:{tls_port}"
next_connection_delay_ms = 1
[v4.2.tls]
certpath = "{dir}/server.cert.pem"
keypath = "{dir}/server.key.pem"
[v4.2.connections]
connection_timeout_ms = 5000
max_payload_size = 20480
max_inflight_count = 100
dynamic_filters = true
{v6_listener}"#
        );
        let config: Config = config::Config::builder()
            .add_source(File::from_str(&config_str, FileFormat::Toml))
            .build()
            .expect("failed to build mqtt tls config")
            .try_deserialize()
            .expect("failed to deserialize mqtt tls config");

        thread::spawn(move || {
            Broker::new(config)
                .start()
                .expect("failed to start tls broker");
        });
        wait_for_broker(BROKER_HOST, plain_port)
            .await
            .expect("the test broker did not start");
        wait_for_broker(BROKER_HOST, tls_port)
            .await
            .expect("the test broker did not start");
        if let Some(port) = tls_v6_port {
            wait_for_broker("::1", port)
                .await
                .expect("the test broker did not start");
        }

        Self {
            plain_port,
            tls_port,
            tls_v6_port,
            ca_der,
            _dir: tmp,
        }
    }

    /// A root store trusting only this broker's generated test CA.
    pub fn root_store(&self) -> RootCertStore {
        let mut roots = RootCertStore::empty();
        roots
            .add(self.ca_der.clone())
            .expect("failed to add the test CA");
        roots
    }
}

/// A fresh CA plus a server cert for `localhost` and `::1` (not `127.0.0.1`, so that
/// fails host name verification). Returns the CA cert (DER), the server cert and key (PEM).
fn generate_test_pki() -> (CertificateDer<'static>, String, String) {
    let ca_key = KeyPair::generate().expect("failed to generate the CA key");
    let mut ca_params = CertificateParams::new(Vec::new()).expect("invalid CA params");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca = ca_params
        .self_signed(&ca_key)
        .expect("failed to self-sign the CA");

    let server_key = KeyPair::generate().expect("failed to generate the server key");
    let server = CertificateParams::new(vec!["localhost".to_string(), "::1".to_string()])
        .expect("invalid server params")
        .signed_by(&server_key, &Issuer::new(ca_params, ca_key))
        .expect("failed to sign the server cert");

    (ca.der().clone(), server.pem(), server_key.serialize_pem())
}

/// Both ports are bound at the same time, so they cannot collide.
fn free_ports() -> [u16; 2] {
    let listeners =
        [(); 2].map(|()| StdTcpListener::bind("127.0.0.1:0").expect("failed to bind a free port"));

    listeners.map(|listener| {
        listener
            .local_addr()
            .expect("failed to read the free port")
            .port()
    })
}

/// The broker binds on a thread of its own, so there is no handle to await and
/// no readiness signal to subscribe to. Probing the port is the signal: until it
/// accepts, a client's first poll fails outright with `ConnectionRefused`, and
/// the subscribe that follows fails with it.
async fn wait_for_broker(host: &str, port: u16) -> Result<(), Timeout> {
    wait_for_value! {
        what: format!("the test broker to accept a connection on {host}:{port}"),
        poll: PROBE_INTERVAL,
        timeout: BROKER_START_TIMEOUT;
        TcpStream::connect((host, port)).await.ok().map(drop)
    }
}
