use claims::assert_err;

use cell_protocol::Sri;
use test_framework::setup::start_in_process_node;

use super::{INSTANCE_SRI, seed_instance, seeded_class};

#[test_framework::test(worker_threads = 1)]
async fn happy_path() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri = Sri::from_target(INSTANCE_SRI)?;

    // Arrange — seed an instance in the registry
    seed_instance(swarm.get_session(), &sri).await?;

    // Act
    let inspected = sorg.inspect_instance(&sri).await?;

    // Assert — returned info matches what was stored
    assert_eq!(sri, inspected.sri, "sri should match");
    assert_eq!(seeded_class(), inspected.class, "class should match");
    assert!(
        inspected.lineage.parent.is_none(),
        "a directly-registered instance has no parent"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn not_found() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let sri = Sri::from_target(INSTANCE_SRI)?;

    // Act — inspect an SRI that was never created
    assert_err!(
        sorg.inspect_instance(&sri).await,
        "inspect_instance for missing instance should fail"
    );
    Ok(())
}
