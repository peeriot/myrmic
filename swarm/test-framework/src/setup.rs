//! Ready-made setups that many tests share, built from the framework's own pieces.

use crate::{
    World, in_process,
    overlay::Overlay,
    swarm::{self, Swarm, rt::Stopped},
};

/// Start a swarm of one in-process node on a multicast group of its own, with the plugins
/// `plugins` gives the node, e.g. `|rt| rt.orchestration(Default::default()).db()`. Returns the
/// swarm and the node's running handle; dropping the handle takes the node down.
pub async fn start_in_process_node(
    plugins: impl FnOnce(in_process::StoppedRt) -> in_process::StoppedRt,
) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let swarm = Swarm::new(&group).await;
    let node = swarm
        .add(plugins(in_process::StoppedRt::new(&group)))
        .start()
        .await?;
    Ok((swarm, node))
}
