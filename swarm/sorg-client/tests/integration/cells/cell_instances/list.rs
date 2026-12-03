use cell_protocol::Sri;
use sorg_common::FenceOutcome;
use test_framework::setup::start_in_process_node;

use super::{INSTANCE_SRI, SEEDED_GEN, seed_instance, seeded_class};

const INSTANCE_SRI_B: &str = "test-instance-b";

#[test_framework::test(worker_threads = 1)]
async fn empty() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Act
    let instances = sorg.list_instances().await?;

    // Assert
    assert!(
        instances.is_empty(),
        "list should be empty when no instances exist"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn returns_created_instances() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri_a = Sri::from_target(INSTANCE_SRI)?;
    let sri_b = Sri::from_target(INSTANCE_SRI_B)?;

    // Arrange — seed two instances
    seed_instance(swarm.get_session(), &sri_a).await?;
    seed_instance(swarm.get_session(), &sri_b).await?;

    // Act
    let instances = sorg.list_instances().await?;

    // Assert — both instances present with correct fields
    assert_eq!(2, instances.len(), "both instances should be listed");
    assert!(
        instances
            .iter()
            .any(|i| i.sri == sri_a && i.class == seeded_class()),
        "first instance should appear with correct sri and class name"
    );
    assert!(
        instances
            .iter()
            .any(|i| i.sri == sri_b && i.class == seeded_class()),
        "second instance should appear with correct sri and class name"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn reflects_removal() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri_a = Sri::from_target(INSTANCE_SRI)?;
    let sri_b = Sri::from_target(INSTANCE_SRI_B)?;

    // Arrange — seed two instances, remove one
    seed_instance(swarm.get_session(), &sri_a).await?;
    seed_instance(swarm.get_session(), &sri_b).await?;
    assert_eq!(
        sorg.remove_instance(&sri_a, SEEDED_GEN).await?,
        FenceOutcome::Applied
    );

    // Act
    let instances = sorg.list_instances().await?;

    // Assert — only the remaining instance is listed
    assert_eq!(
        1,
        instances.len(),
        "only one instance should remain after removal"
    );
    assert_eq!(
        sri_b, instances[0].sri,
        "remaining instance should be the one that was not removed"
    );
    Ok(())
}
