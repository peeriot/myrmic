use cell_protocol::{BlobHash, Sri};
use claims::assert_err;
use sorg_common::RequirementTags;
use test_framework::setup::start_cell_node;

use super::{CELL_SRI, wait_for_output_marker};
use crate::integration::cells::DUMMY_CELL;

#[test_framework::test(worker_threads = 1)]
async fn happy_path() -> anyhow::Result<()> {
    let t = start_cell_node([DUMMY_CELL]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target(CELL_SRI)?;

    // Act — deploy by SRI + class; the deploy registers the instance, so there is no
    // separate create_instance step.
    sorg.deploy_wasm_cell(sri, t.classes[0], RequirementTags::default())
        .await?;

    // Assert — placed, and actually running: a fire-and-forget `output` command
    // reaches the cell and its DB write becomes observable.
    assert!(
        sorg.placement_exists(&sri).await?,
        "cell should have a placement"
    );
    sorg.command_send(sri, "output", None, None).await?;
    wait_for_output_marker(&t.swarm, &sri).await?;
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn unregistered_class_is_rejected() -> anyhow::Result<()> {
    let t = start_cell_node([]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target("test-unregistered-class")?;

    // Act — deploy a class that was never registered
    let result = sorg
        .deploy_wasm_cell(
            sri,
            BlobHash::of(b"nonexistent"),
            RequirementTags::default(),
        )
        .await;

    // Assert
    assert_err!(result, "deploying an unregistered class should fail");
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn duplicate_deploy_is_rejected() -> anyhow::Result<()> {
    let t = start_cell_node([DUMMY_CELL]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target(CELL_SRI)?;

    // Arrange — deploy once (this also registers the instance)
    sorg.deploy_wasm_cell(sri, t.classes[0], RequirementTags::default())
        .await?;

    // Act — deploy the same SRI again
    let result = sorg
        .deploy_wasm_cell(sri, t.classes[0], RequirementTags::default())
        .await;

    // Assert
    assert_err!(result, "deploying an already-deployed cell should fail");
    Ok(())
}
