mod bridge;
mod embedded;
mod gateway;
mod handler_crash;
mod lifecycle;
mod placement_routing;
mod restart;
mod tagged_placement;

use cell_protocol::{BlobHash, PlacementEntry, PlacementKind, RuntimeId};
use test_fixtures::register_fixture_class_with;
use test_framework::{
    in_process,
    setup::start_in_process_node,
    swarm::{self, Swarm},
};

fn assert_wasm_runtime_id(entry: &PlacementEntry) -> RuntimeId {
    let PlacementKind::Wasm { ref runtime } = entry.kind else {
        panic!("expected Wasm placement, got {:?}", entry.kind);
    };
    runtime.id()
}

/// Start a swarm of one in-process node that runs cells: orchestration, execution and the db.
async fn start_full_node() -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
    start_in_process_node(|rt| {
        rt.orchestration(Default::default())
            .execution(Default::default())
            .db()
    })
    .await
}

/// A swarm of one in-process node that runs cells, with a fixture registered as a class (see
/// [`start_with_class`]).
struct ClassSwarm {
    swarm: Swarm,
    /// the registered class's id
    class: BlobHash,
    /// keeps the node running
    node: swarm::Rt<in_process::RunningRt>,
}

/// Start a swarm of one in-process node that runs cells (see [`start_full_node`]), and register the
/// cell fixture crate in `dir` as the class `"{name}.wasm"`.
async fn start_with_class(dir: &str, name: &str) -> anyhow::Result<ClassSwarm> {
    let (swarm, node) = start_full_node().await?;
    let class = register_fixture_class_with(dir, name, swarm.get_session()).await;
    Ok(ClassSwarm { swarm, class, node })
}
