mod cells;
mod membership;
mod requirements;

use cell_protocol::BlobHash;
use test_fixtures::register_fixture_class_with;
use test_framework::{
    in_process,
    setup::start_in_process_node,
    swarm::{self, Swarm},
};

/// A cell fixture crate, and the name its class is registered under (as `"{name}.wasm"`).
pub struct Fixture {
    /// the crate's directory, relative to this crate's
    pub dir: &'static str,
    pub name: &'static str,
}

/// A swarm of one in-process node that runs cells, with `N` fixtures registered as classes (see
/// [`start_with_classes`]).
pub struct SwarmWithClasses<const N: usize> {
    pub swarm: Swarm,
    /// the swarm's sorg client
    pub sorg: sorg_client::Client,
    /// the registered classes' ids, in the order of the fixtures
    pub classes: [BlobHash; N],
    /// keeps the node running
    _node: swarm::Rt<in_process::RunningRt>,
}

/// Start a swarm of one in-process node that runs cells (orchestration, execution and the db), and
/// register the classes of `fixtures`.
pub async fn start_with_classes<const N: usize>(
    fixtures: [Fixture; N],
) -> anyhow::Result<SwarmWithClasses<N>> {
    let (swarm, node) = start_in_process_node(|rt| {
        rt.orchestration(Default::default())
            .execution(Default::default())
            .db()
    })
    .await?;
    let mut classes = vec![];
    for fixture in fixtures {
        classes.push(
            register_fixture_class_with(fixture.dir, fixture.name, swarm.get_session()).await,
        );
    }
    let classes = <[BlobHash; N]>::try_from(classes).expect("one class per fixture");
    let sorg = swarm.get_sorg().clone();
    Ok(SwarmWithClasses {
        swarm,
        sorg,
        classes,
        _node: node,
    })
}
