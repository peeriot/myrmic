use claims::assert_err;

use cell_protocol::{Gen, Sri};
use sorg_common::{FenceOutcome, RequirementTags};
use test_framework::setup::{start_cell_node, start_in_process_node};

use super::{INSTANCE_SRI, SEEDED_GEN, seed_instance};
use crate::integration::cells::DUMMY_CELL;

#[test_framework::test(worker_threads = 1)]
async fn happy_path() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri = Sri::from_target(INSTANCE_SRI)?;

    // Arrange — seed an instance
    seed_instance(swarm.get_session(), &sri).await?;

    // Act
    assert_eq!(
        sorg.remove_instance(&sri, SEEDED_GEN).await?,
        FenceOutcome::Applied
    );

    // Assert — instance no longer appears in list
    let instances = sorg.list_instances().await?;
    assert!(
        instances.is_empty(),
        "instance list should be empty after removal"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn deployed_is_rejected() -> anyhow::Result<()> {
    let t = start_cell_node([DUMMY_CELL]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target("test-deployed-remove")?;

    // Arrange — deploy the cell (this registers the instance)
    sorg.deploy_wasm_cell(sri, t.classes[0], RequirementTags::default())
        .await?;
    let instance = sorg.inspect_instance(&sri).await?;

    // Act — try to remove the deployed instance under its own generation
    assert_err!(
        sorg.remove_instance(&sri, instance.gen_id).await,
        "remove_instance for deployed instance should fail"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn absent_is_reported() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri = Sri::from_target(INSTANCE_SRI)?;

    // Act — remove an SRI that was never created: an outcome, not an error
    assert_eq!(
        sorg.remove_instance(&sri, SEEDED_GEN).await?,
        FenceOutcome::Absent
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn other_generation_is_refused() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri = Sri::from_target(INSTANCE_SRI)?;
    seed_instance(swarm.get_session(), &sri).await?;

    // Act — a removal issued for another incarnation of the same SRI
    let outcome = sorg.remove_instance(&sri, Gen::from_parts(2, 1)).await?;

    // Assert — refused, and the row is untouched
    assert_eq!(
        outcome,
        FenceOutcome::Superseded {
            current: SEEDED_GEN
        }
    );
    let instances = sorg.list_instances().await?;
    assert_eq!(instances.len(), 1, "the row should still be there");
    Ok(())
}
