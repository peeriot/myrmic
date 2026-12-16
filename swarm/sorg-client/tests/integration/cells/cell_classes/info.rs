use cell_protocol::BlobHash;
use claims::assert_none;
use test_framework::setup::start_in_process_node;

use super::{CLASS_NAME, DUMMY_BINARY};

#[test_framework::test(worker_threads = 1)]
async fn unknown_id_has_no_info() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    assert_none!(sorg.get_class_info(BlobHash::of(DUMMY_BINARY)).await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn unknown_name_resolves_to_nothing() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    assert_none!(sorg.resolve_class_name(CLASS_NAME).await?);
    Ok(())
}
