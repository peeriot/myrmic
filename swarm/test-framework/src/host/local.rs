use std::{
    net::{IpAddr, Ipv4Addr, TcpListener},
    num::NonZeroU16,
    sync::{Arc, LazyLock},
};

use netlink_packet_core::{NLM_F_REQUEST, NetlinkHeader, NetlinkMessage, NetlinkPayload};
use netlink_packet_route::{
    AddressFamily, RouteNetlinkMessage,
    route::{RouteAddress, RouteAttribute, RouteMessage},
};
use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_ROUTE};

use super::{Id, Shared};
use crate::{
    World,
    myrmic::{self, Myrmic},
    overlay,
};

/// what others know of the test's own machine, which lives as long as the process
static LOCAL_SHARED: LazyLock<Arc<Shared>> = LazyLock::new(Arc::default);

/// the identity of the test's own machine ([`Local`])
pub(crate) fn get_local_id() -> Id {
    Id {
        shared: Arc::downgrade(&LOCAL_SHARED),
        label: Arc::from("the test's machine"),
    }
}

/// record the address the test's own machine has on the network named `network`, which it just
/// joined
pub(crate) fn set_local_address(network: &str, address: IpAddr) {
    LOCAL_SHARED
        .lock_addresses()
        .insert(network.to_owned(), address);
}

/// forget the address the test's own machine had on the network named `network`, which is gone
pub(crate) fn remove_local_address(network: &str) {
    let removed = LOCAL_SHARED.lock_addresses().remove(network);
    assert!(
        removed.is_some(),
        "the test's machine has no address on network `{network}`"
    );
}

/// The test's own machine.
pub struct Local;

impl Local {
    /// A TCP port that is free on this machine right now, e.g. for a service a test runs next to
    /// its runtimes. Another process may take it before the service binds it.
    pub fn get_free_port(&self) -> NonZeroU16 {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .expect("failed to find a free port")
            .port();
        NonZeroU16::new(port).expect("the system picks no port 0")
    }

    /// The CLI on this machine, attached by `attachment`, running the locally built `myrmic` binary
    /// (see [`crate::resolve_binary!`]). The CLI keeps its state in directories of its own (runtime
    /// identities, databases, pid files), which are removed with the last clone of the shim.
    /// A runtime's identity is its name within those directories. So tests that give their runtimes
    /// the same names can run in parallel, and nothing piles up in the machine's own directories.
    pub fn myrmic_isolated(
        &self,
        attachment: impl Into<overlay::Attachment>,
    ) -> Myrmic<myrmic::Local> {
        Myrmic::new(myrmic::Local::isolated(), local_binary(), attachment.into())
    }

    /// Like [`Self::myrmic_isolated`], but on a group of its own, in an overlay of its own on
    /// [`World::local`]. For a test whose runtimes all run on this machine and that never needs the
    /// group itself.
    pub fn myrmic_isolated_alone(&self) -> Myrmic<myrmic::Local> {
        let group = overlay::Overlay::new(&World::local()).new_multicast_group();
        self.myrmic_isolated(&group)
    }
}

/// the locally built myrmic binary (see [`crate::resolve_binary!`])
fn local_binary() -> String {
    let binary = crate::resolve_binary!("myrmic");
    binary
        .to_str()
        .unwrap_or_else(|| panic!("myrmic binary path {} is not UTF-8", binary.display()))
        .to_owned()
}

/// The address this machine sends from to `destination`: the kernel's routing table answers it,
/// as `ip route get` asks it.
pub(crate) fn get_source_address(destination: Ipv4Addr) -> Ipv4Addr {
    let mut socket = Socket::new(NETLINK_ROUTE).expect("failed to open a netlink socket");
    socket.bind_auto().expect("failed to bind a netlink socket");
    socket
        .connect(&SocketAddr::new(0, 0))
        .expect("failed to connect a netlink socket to the kernel");

    // a destination and no dump flag: the route to that one address
    let mut query = RouteMessage::default();
    query.header.address_family = AddressFamily::Inet;
    query.header.destination_prefix_length = 32;
    query
        .attributes
        .push(RouteAttribute::Destination(RouteAddress::Inet(destination)));
    let mut header = NetlinkHeader::default();
    header.flags = NLM_F_REQUEST;
    let mut request = NetlinkMessage::new(
        header,
        NetlinkPayload::from(RouteNetlinkMessage::GetRoute(query)),
    );
    request.finalize();
    let mut buffer = vec![0; request.buffer_len()];
    request.serialize(&mut buffer);
    socket
        .send(&buffer, 0)
        .expect("failed to send a route query to the kernel");

    let mut reply = vec![0; 8192];
    let size = socket
        .recv(&mut &mut reply[..], 0)
        .expect("failed to receive the kernel's route");
    let reply = NetlinkMessage::<RouteNetlinkMessage>::deserialize(&reply[..size])
        .expect("the kernel answers with a netlink message");
    match reply.payload {
        NetlinkPayload::InnerMessage(RouteNetlinkMessage::NewRoute(route)) => route
            .attributes
            .iter()
            .find_map(|attribute| match attribute {
                RouteAttribute::PrefSource(RouteAddress::Inet(source)) => Some(*source),
                _ => None,
            })
            .unwrap_or_else(|| panic!("the kernel's route to {destination} has no source address")),
        NetlinkPayload::Error(err) => panic!("the kernel has no route to {destination}: {err:?}"),
        other => panic!("the kernel answered a route query with {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    /// The kernel's route to the loopback leaves from the loopback, as `ip route get 127.0.0.1`
    /// shows: the query and its answer get through the netlink encoding.
    #[test]
    fn the_route_to_the_loopback_leaves_from_it() {
        assert_eq!(
            super::get_source_address(Ipv4Addr::LOCALHOST),
            Ipv4Addr::LOCALHOST
        );
    }
}
