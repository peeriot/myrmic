use std::collections::HashSet;

use cell_protocol::BlobHash;
use test_framework::setup::start_in_process_node;

use super::{CLASS_NAME, DUMMY_BINARY, OTHER_BINARY, OTHER_NAME};

#[test_framework::test(worker_threads = 1)]
async fn empty_registry() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    assert!(sorg.list_classes().await?.is_empty());
    assert!(sorg.list_class_names().await?.is_empty());
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn lists_classes_and_their_names() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let first = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;
    let second = sorg
        .add_class(OTHER_NAME, OTHER_BINARY.to_vec(), vec![])
        .await?;

    // Act
    let classes = sorg.list_classes().await?;
    let names = sorg.list_class_names().await?;

    // Assert
    let ids: HashSet<BlobHash> = classes.into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, HashSet::from([first, second]));
    let names: HashSet<(String, BlobHash)> = names.into_iter().collect();
    assert_eq!(
        names,
        HashSet::from([
            (CLASS_NAME.to_owned(), first),
            (OTHER_NAME.to_owned(), second),
        ])
    );
    Ok(())
}
