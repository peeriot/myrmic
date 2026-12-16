use cell_protocol::Sri;
use sorg_common::{FenceOutcome, RequirementTags};
use test_framework::setup::start_cell_node;

use super::{CELL_SRI, wait_for_output_marker};
use crate::integration::cells::DUMMY_CELL;

#[test_framework::test(worker_threads = 1)]
async fn deploy_then_undeploy() -> anyhow::Result<()> {
    let t = start_cell_node([DUMMY_CELL]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target(CELL_SRI)?;

    // Arrange — deploy (this also registers the instance)
    sorg.deploy_wasm_cell(sri, t.classes[0], RequirementTags::default())
        .await?;

    // Sanity check — cell is running: a fire-and-forget `output` command lands
    sorg.command_send(sri, "output", None, None).await?;
    wait_for_output_marker(&t.swarm, &sri).await?;

    // Act — undeploy
    sorg.undeploy_cell(sri).await?;

    // Assert — cell no longer has a placement
    assert!(
        !sorg.placement_exists(&sri).await?,
        "cell should no longer have a placement"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn undeploy_erases_instance_row() -> anyhow::Result<()> {
    let t = start_cell_node([DUMMY_CELL]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target(CELL_SRI)?;

    // Arrange — deploy (registers the instance), then undeploy
    sorg.deploy_wasm_cell(sri, t.classes[0], RequirementTags::default())
        .await?;
    let instance = sorg.inspect_instance(&sri).await?;
    sorg.undeploy_cell(sri).await?;

    // Act — the follow-up sweep teardown does: finds nothing, tolerates it
    let outcome = sorg.remove_instance(&sri, instance.gen_id).await?;

    // Assert — undeploy itself removed the row, and none remain
    assert_eq!(
        outcome,
        FenceOutcome::Absent,
        "undeploy should have already removed the instance row"
    );
    let instances = sorg.list_instances().await?;
    assert!(
        instances.is_empty(),
        "instance list should be empty after undeploy"
    );
    Ok(())
}
