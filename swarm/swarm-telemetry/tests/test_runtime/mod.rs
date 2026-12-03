use std::time::Duration;

use swarm::spawn::Spawned;
use test_framework::{World, overlay::Overlay};

pub struct TestRuntime {
    pub spawned: Spawned,
}

impl TestRuntime {
    pub async fn spawn(config: swarm::SwarmConfig) -> Self {
        let spawned = swarm::Swarm::new(config)
            .wait_in_place()
            .await
            .expect("unable to spawn swarm");

        Self { spawned }
    }
}

/// The config every test's node starts from: alone on a multicast group of its own, with a db and
/// the embedded log plugin, logging at `info`.
pub fn node_config() -> swarm::SwarmConfig {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let mut config = swarm::SwarmConfig {
        zenoh: group.get_zenoh_config(),
        ..Default::default()
    };

    let mut db = swarm::DbConfig::default();
    db.store.offload_escalation_timeout = Some(Duration::from_millis(100));
    config.plugins.db = Some(db);
    config.plugins.embedded_log = Some(Default::default());
    config.telemetry.logs.env_filter = Some("info".to_owned());
    config
}
