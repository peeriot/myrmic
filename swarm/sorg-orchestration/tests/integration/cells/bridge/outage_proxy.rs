//! A TCP relay in front of an MQTT broker, for a bridge that has to live through a broker outage.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use tokio::{
    net::{TcpListener, TcpStream},
    task::AbortHandle,
};

const BROKER_HOST: &str = "localhost";
const PROXY_HOST: &str = "127.0.0.1";

/// A TCP relay in front of the test broker whose link can be cut and restored: what
/// one client sees of a broker restart or a network outage.
pub struct MqttOutageProxy {
    port: u16,
    up: Arc<AtomicBool>,
    relays: Arc<Mutex<Vec<AbortHandle>>>,
    listener: tokio::task::JoinHandle<()>,
}

impl MqttOutageProxy {
    /// Binds a free local port and relays every connection on it to the broker on `broker_port`.
    pub async fn start(broker_port: u16) -> Self {
        let listener = TcpListener::bind((PROXY_HOST, 0))
            .await
            .expect("failed to bind the mqtt outage proxy");
        let port = listener
            .local_addr()
            .expect("the mqtt outage proxy has no local address")
            .port();
        let up = Arc::new(AtomicBool::new(true));
        let relays: Arc<Mutex<Vec<AbortHandle>>> = Arc::default();

        let listener = tokio::spawn({
            let up = Arc::clone(&up);
            let relays = Arc::clone(&relays);
            async move {
                loop {
                    let Ok((mut client, _)) = listener.accept().await else {
                        continue;
                    };
                    // While cut, hang up on every connection attempt.
                    if !up.load(Ordering::SeqCst) {
                        drop(client);
                        continue;
                    }
                    let Ok(mut broker) = TcpStream::connect((BROKER_HOST, broker_port)).await
                    else {
                        continue;
                    };
                    let relay = tokio::spawn(async move {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut broker).await;
                    });
                    // `cut` flips `up` before draining the list under this lock, so a
                    // relay that landed in between is caught here instead of surviving.
                    let mut relays = relays.lock().unwrap_or_else(PoisonError::into_inner);
                    if up.load(Ordering::SeqCst) {
                        relays.push(relay.abort_handle());
                    } else {
                        relay.abort();
                    }
                }
            }
        });

        Self {
            port,
            up,
            relays,
            listener,
        }
    }

    /// The broker URL a bridge is deployed with to reach the broker through this proxy.
    pub fn broker_url(&self) -> String {
        format!("mqtt://{PROXY_HOST}:{}", self.port)
    }

    /// Drops every live connection and hangs up on new ones until [`Self::restore`].
    pub fn cut(&self) {
        self.up.store(false, Ordering::SeqCst);
        for relay in self
            .relays
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .drain(..)
        {
            relay.abort();
        }
    }

    /// Lets connections through to the broker again.
    pub fn restore(&self) {
        self.up.store(true, Ordering::SeqCst);
    }
}

impl Drop for MqttOutageProxy {
    fn drop(&mut self) {
        self.cut();
        self.listener.abort();
    }
}
