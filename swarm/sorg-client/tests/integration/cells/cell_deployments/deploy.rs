use cell_protocol::{BlobHash, Sri};
use claims::assert_err;
use sorg_common::RequirementTags;
use test_framework::setup::start_in_process_node;

use super::{CELL_SRI, wait_for_output_marker};

use crate::integration::cells::start_with_dummy_class;

#[test_framework::test(worker_threads = 1)]
async fn happy_path() -> anyhow::Result<()> {
    let t = start_with_dummy_class().await?;
    let sri = Sri::from_target(CELL_SRI)?;

    // Act — deploy by SRI + class; the deploy registers the instance, so there is no
    // separate create_instance step.
    t.sorg
        .deploy_wasm_cell(sri, t.class, RequirementTags::default())
        .await?;

    // Assert — placed, and actually running: a fire-and-forget `output` command
    // reaches the cell and its DB write becomes observable.
    assert!(
        t.sorg.placement_exists(&sri).await?,
        "cell should have a placement"
    );
    t.sorg.command_send(sri, "output", None, None).await?;
    wait_for_output_marker(&t.swarm, &sri).await?;
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn unregistered_class_is_rejected() -> anyhow::Result<()> {
    let (swarm, _node) = start_in_process_node(|rt| {
        rt.orchestration(Default::default())
            .execution(Default::default())
            .db()
    })
    .await?;
    let sri = Sri::from_target("test-unregistered-class")?;

    // Act — deploy a class that was never registered
    let result = swarm
        .get_sorg()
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
    let t = start_with_dummy_class().await?;
    let sri = Sri::from_target(CELL_SRI)?;

    // Arrange — deploy once (this also registers the instance)
    t.sorg
        .deploy_wasm_cell(sri, t.class, RequirementTags::default())
        .await?;

    // Act — deploy the same SRI again
    let result = t
        .sorg
        .deploy_wasm_cell(sri, t.class, RequirementTags::default())
        .await;

    // Assert
    assert_err!(result, "deploying an already-deployed cell should fail");
    Ok(())
}
