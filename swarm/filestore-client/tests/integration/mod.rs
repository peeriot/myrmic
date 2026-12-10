use std::path::Path;

use filestore_client::Client;
use test_framework::{in_process, setup::start_in_process_node, swarm};

mod basic;

/// a node on a multicast group of its own, and a client on the test's session in that group
struct IsolatedSwarm {
    node: swarm::Rt<in_process::RunningRt>,
    client: Client,
}

async fn set_up_client() -> Client {
    let mut zenoh_config = zenoh::Config::default();
    zenoh_config
        .insert_json5("mode", r#""peer""#)
        .expect("zenoh mode");
    zenoh_config
        .insert_json5("scouting/multicast/enabled", "false")
        .expect("zenoh multicast");
    zenoh_config
        .insert_json5("scouting/gossip/enabled", "false")
        .expect("zenoh gossip");
    let session = zenoh::open(zenoh_config)
        .await
        .expect("failed to open zenoh session");

    Client::new(&session)
}

async fn set_up_file_store() -> IsolatedSwarm {
    set_up_swarm(true).await
}

async fn set_up_swarm_without_file_store() -> IsolatedSwarm {
    set_up_swarm(false).await
}

async fn set_up_swarm(with_file_store: bool) -> IsolatedSwarm {
    let (swarm, node) = start_in_process_node(|rt| if with_file_store { rt.db() } else { rt })
        .await
        .expect("Unable to spawn swarm");
    let client = Client::new(swarm.get_session());
    IsolatedSwarm { node, client }
}

/// Store the file `file_name` from `tests/data` in `node`'s file store, at `/{file_name}`.
async fn load_into_db(file_name: &str, node: &swarm::Rt<in_process::RunningRt>) {
    let file_path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data")).join(file_name);
    let bytes = std::fs::read(&file_path).expect("failed to read file");
    Client::new(node.get_session())
        .store_file(&format!("/{file_name}"), bytes)
        .await
        .expect("failed to store file in db");
}
