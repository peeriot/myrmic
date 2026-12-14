use std::{
    net::{IpAddr, Ipv4Addr},
    sync::atomic::{AtomicU8, Ordering},
};

use bollard::models::{Ipam, IpamConfig, NetworkCreateRequest};
use rand::seq::SliceRandom;

use super::{ConnectedContainer, Daemon};
use crate::run_cleanup;

/// A docker network that this crate created. It is removed when dropped.
///
/// The [`ManagedContainer`](super::ManagedContainer)s attached to it keep it alive, so it outlives
/// them.
pub struct ManagedNetwork {
    docker: Daemon,
    name: String,
    /// a running container that this crate didn't create (e.g. the one the test runs in). It is
    /// attached when the network is created and detached before the network is removed, because
    /// docker refuses to remove a network that has a container attached.
    outsider: Option<String>,
    /// the last octet [`Self::take_moved_host_octet`] hands out next
    next_moved_host: AtomicU8,
}

/// The last octet of the first address [`ManagedNetwork::take_moved_host_octet`] hands out. It is
/// far above the addresses docker hands out in order, so no container docker addressed has it.
const FIRST_MOVED_HOST: u8 = 200;

impl ManagedNetwork {
    /// create a bridge network named `name` on a free subnet of the [`TEST_RANGE`], with the
    /// running container `outsider` attached
    pub(crate) async fn create(docker: Daemon, name: &str, outsider: Option<&str>) -> Self {
        create_on_free_subnet(&docker, name).await;
        // owned from here on, so a failure below still removes the network
        let mut network = Self {
            docker,
            name: name.to_owned(),
            outsider: None,
            next_moved_host: AtomicU8::new(FIRST_MOVED_HOST),
        };
        if let Some(outsider) = outsider {
            ConnectedContainer::attach(network.docker.clone(), outsider)
                .connect_network(name)
                .await;
            network.outsider = Some(outsider.to_owned());
        }
        network
    }

    /// the network's name
    pub fn get_name(&self) -> &str {
        &self.name
    }

    /// The last octet of an address on this network for a host that moves, one that neither docker
    /// nor an earlier call handed out.
    pub(crate) fn take_moved_host_octet(&self) -> u8 {
        let octet = self.next_moved_host.fetch_add(1, Ordering::Relaxed);
        assert!(
            octet < u8::MAX,
            "network `{}` has no address left for a moved host",
            self.name
        );
        octet
    }

    /// The `IPv4` address on this network of the machine that created it: the outsider's address if
    /// one is attached (see [`Self::create`]), otherwise the address of the docker host, which is
    /// the network's gateway.
    pub(crate) async fn get_creator_address(&self) -> IpAddr {
        let address = match &self.outsider {
            Some(outsider) => self
                .docker
                .inspect_container(outsider, None)
                .await
                .unwrap_or_else(|err| {
                    panic!("failed to inspect docker container `{outsider}`: {err}")
                })
                .network_settings
                .and_then(|settings| settings.networks)
                .and_then(|mut networks| networks.remove(&self.name))
                .and_then(|endpoint| endpoint.ip_address)
                .unwrap_or_else(|| {
                    panic!(
                        "docker gave `{outsider}` no address on network `{}`",
                        self.name
                    )
                }),
            None => self
                .docker
                .inspect_network(&self.name, None)
                .await
                .unwrap_or_else(|err| {
                    panic!("failed to inspect docker network `{}`: {err}", self.name)
                })
                .ipam
                .and_then(|ipam| ipam.config)
                .into_iter()
                .flatten()
                .find_map(|config| config.gateway.filter(|gateway| gateway.contains('.')))
                .unwrap_or_else(|| panic!("docker network `{}` has no IPv4 gateway", self.name)),
        };
        address.parse().unwrap_or_else(|err| {
            panic!("docker gave the address `{address}`, which is none: {err}")
        })
    }

    /// the prefix length of the network's `IPv4` subnet, e.g. 16 for `172.19.0.0/16`
    pub async fn get_ipv4_prefix_len(&self) -> u8 {
        let inspect = self
            .docker
            .inspect_network(&self.name, None)
            .await
            .unwrap_or_else(|err| {
                panic!("failed to inspect docker network `{}`: {err}", self.name)
            });
        let subnet = inspect
            .ipam
            .and_then(|ipam| ipam.config)
            .into_iter()
            .flatten()
            .find_map(|config| config.subnet.filter(|subnet| subnet.contains('.')))
            .unwrap_or_else(|| panic!("docker network `{}` has no IPv4 subnet", self.name));
        let (_, len) = subnet
            .split_once('/')
            .unwrap_or_else(|| panic!("docker gave the subnet `{subnet}` without a prefix length"));
        len.parse().unwrap_or_else(|err| {
            panic!("docker gave the subnet `{subnet}` a bad prefix length: {err}")
        })
    }
}

/// The range the test networks' subnets are cut from, one /24 each ([`NETWORK_PREFIX_LEN`]).
///
/// Without an explicit subnet, docker gives every network a whole subnet from its default address
/// pools, which hold only about 30, too few for the tests that run in parallel on one daemon. The
/// range is reserved for benchmarking network devices (RFC 2544), so no real network a host or
/// container must reach can be in it: docker refuses a subnet that overlaps one of its own
/// networks, but not one that overlaps a network the host reaches.
const TEST_RANGE: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 0);
/// the prefix length of [`TEST_RANGE`]
const TEST_RANGE_PREFIX_LEN: u32 = 15;
/// The prefix length of each test network's subnet. A /24 leaves room for the addresses docker
/// hands out and for the moved hosts' ones, from [`FIRST_MOVED_HOST`] up.
const NETWORK_PREFIX_LEN: u32 = 24;

/// The daemon's error message when a requested subnet overlaps one of its networks.
const SUBNET_TAKEN: &str = "Pool overlaps with other one on this address space";

/// Create the bridge network `name` on a free subnet of the [`TEST_RANGE`]. The subnets are
/// tried in random order, so concurrent test processes rarely ask for the same one; the daemon
/// refuses one that another network holds already.
async fn create_on_free_subnet(docker: &Daemon, name: &str) {
    let count = 1u32 << (NETWORK_PREFIX_LEN - TEST_RANGE_PREFIX_LEN);
    let mut indices: Vec<u32> = (0..count).collect();
    indices.shuffle(&mut rand::rng());
    for index in indices {
        let base = u32::from(TEST_RANGE) + (index << (32 - NETWORK_PREFIX_LEN));
        let subnet = format!("{}/{NETWORK_PREFIX_LEN}", Ipv4Addr::from(base));
        let request = NetworkCreateRequest {
            name: name.to_owned(),
            ipam: Some(Ipam {
                config: Some(vec![IpamConfig {
                    subnet: Some(subnet.clone()),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            ..Default::default()
        };
        match docker.create_network(request).await {
            Ok(_) => return,
            // another network holds the subnet: try the next one
            Err(bollard::errors::Error::DockerResponseServerError { message, .. })
                if message.contains(SUBNET_TAKEN) => {}
            Err(err) => panic!("failed to create docker network `{name}` on {subnet}: {err}"),
        }
    }
    panic!(
        "failed to create docker network `{name}`: other networks hold all {count} subnets of \
         {TEST_RANGE}/{TEST_RANGE_PREFIX_LEN}"
    );
}

impl Drop for ManagedNetwork {
    fn drop(&mut self) {
        if let Some(outsider) = &self.outsider {
            let mut disconnect = self.docker.cli();
            disconnect.args(["network", "disconnect", &self.name, outsider]);
            run_cleanup("ManagedNetwork", disconnect);
        }
        let mut rm = self.docker.cli();
        rm.args(["network", "rm", &self.name]);
        run_cleanup("ManagedNetwork", rm);
    }
}
