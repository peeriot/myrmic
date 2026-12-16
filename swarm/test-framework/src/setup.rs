//! Ready-made setups that many tests share, built from the framework's own pieces.

use cell_protocol::BlobHash;
use test_fixtures::register_fixture_class_with;

use crate::{
    in_process,
    overlay::MulticastGroup,
    swarm::{self, Swarm, rt::Stopped},
};

/// A cell fixture crate, and the name its class is registered under (as `"{name}.wasm"`).
pub struct Fixture {
    /// the crate's directory, relative to the test's crate
    pub dir: &'static str,
    pub name: &'static str,
}

/// A swarm of one in-process node that runs cells, with fixtures registered as classes (see
/// [`start_cell_node`]).
pub struct CellNode<const N: usize> {
    pub swarm: Swarm,
    /// the registered classes' ids, in the order of the fixtures
    pub classes: [BlobHash; N],
    /// the node's running handle; dropping it takes the node down
    pub node: swarm::Rt<in_process::RunningRt>,
}

/// Start a swarm of one in-process node that runs cells (orchestration, execution and the db), and
/// register the classes of `fixtures`.
pub async fn start_cell_node<const N: usize>(
    fixtures: [Fixture; N],
) -> anyhow::Result<CellNode<N>> {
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
    Ok(CellNode {
        swarm,
        classes,
        node,
    })
}

/// Start a swarm of one in-process node on a multicast group of its own, with the plugins
/// `plugins` gives the node, e.g. `|rt| rt.orchestration(Default::default()).db()`. Returns the
/// swarm and the node's running handle; dropping the handle takes the node down.
pub async fn start_in_process_node(
    plugins: impl FnOnce(in_process::StoppedRt) -> in_process::StoppedRt,
) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
    let group = MulticastGroup::new_local();
    let swarm = Swarm::new(&group).await;
    let node = swarm
        .add(plugins(in_process::StoppedRt::new(&group)))
        .start()
        .await?;
    Ok((swarm, node))
}
