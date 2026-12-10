use cell_protocol::ArtifactPlatform;
use db_client::v1::Client as DbClient;
use test_framework::setup::start_in_process_node;

use super::{AOT_BINARY, CLASS_NAME, DUMMY_BINARY, class_blob};

/// Runtimes load a class's artifacts by its id: the linux exec the wasm, a
/// board the AOT binary.
#[test_framework::test(worker_threads = 1)]
async fn class_blobs_are_readable_by_id() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();
    let db = DbClient::new(swarm.get_session());

    // Arrange
    let wasm = sorg
        .add_class(
            CLASS_NAME,
            DUMMY_BINARY.to_vec(),
            vec![(ArtifactPlatform::Riscv32imac, AOT_BINARY.to_vec())],
        )
        .await?;
    let aot = cell_protocol::BlobHash::of(AOT_BINARY);

    // Act & Assert
    assert_eq!(class_blob(&db, wasm).await?.as_deref(), Some(DUMMY_BINARY));
    assert_eq!(class_blob(&db, aot).await?.as_deref(), Some(AOT_BINARY));
    Ok(())
}
