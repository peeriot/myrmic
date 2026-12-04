mod cell_classes;
mod cell_deployments;
mod cell_instances;
mod timeout;

use cell_protocol::BlobHash;
use test_framework::{
    in_process,
    setup::start_in_process_node,
    swarm::{self, Swarm},
};

/// the class name the `dummy_cell` fixture is registered under
const CELL_CLASS: &str = "dummy";

/// A swarm of one node that runs cells, with the `dummy_cell` fixture registered as a class.
struct DummyClassSwarm {
    swarm: Swarm,
    /// the swarm's sorg client
    sorg: sorg_client::Client,
    class: BlobHash,
    /// keeps the node running
    _node: swarm::Rt<in_process::RunningRt>,
}

/// Start a [`DummyClassSwarm`].
async fn start_with_dummy_class() -> anyhow::Result<DummyClassSwarm> {
    let (swarm, node) = start_in_process_node(|rt| {
        rt.orchestration(Default::default())
            .execution(Default::default())
            .db()
    })
    .await?;
    let sorg = swarm.get_sorg().clone();
    let wasm = std::fs::read(test_fixtures::prebuilt_cell_wasm(
        "../../tests/fixtures/dummy_cell",
    ))?;
    let class = sorg.add_class(CELL_CLASS, wasm, vec![]).await?;
    Ok(DummyClassSwarm {
        swarm,
        sorg,
        class,
        _node: node,
    })
}
