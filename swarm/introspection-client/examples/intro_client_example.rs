//! Example demonstrating the interaction with the introspection client via the introspection-client:
//! it prints the status of every node of the swarm it finds.
//! Start runtimes first, e.g. with `myrmic runtimes start`, then run the example with
//! `cargo run --package introspection-client --example intro_client_example`.

use introspection_client::v1::Client;
use zenoh::{Config, config::WhatAmI};

#[tokio::main]
async fn main() {
    // to create the client, you need to set up a zenoh session which can connect to the sorg-orch runtimes you want to interact with
    // (alternatively, you can attach the client to an existing zenoh session)
    let mut z_config = Config::default();
    z_config
        .set_mode(Some(WhatAmI::Client))
        .expect("failed to set role");
    let session = zenoh::open(z_config)
        .await
        .expect("failed to open zenoh session");

    let client = Client::new(session).await;

    let nodes_status = client
        .swarm_status()
        .await
        .expect("failed to get swarm status");

    for node_status in nodes_status {
        println!("Zenoh ID of node: {id}", id = node_status.id);
        println!("Peers connected to the node:");
        for peer_id in node_status.peers {
            println!("{peer_id}");
        }
        for router_id in node_status.routers {
            println!("{router_id}");
        }
        println!("Plugins hosted on the node:");
        for plugin in node_status.plugins {
            println!(
                "Name: {name}; Config: {config}",
                name = plugin.name,
                config = plugin.config
            );
        }
        println!();
    }
}
