use std::collections::BTreeMap;

use cell_protocol::{ArtifactPlatform, BlobHash, ClassInfo};
use claims::{assert_err, assert_none, assert_some};
use test_framework::setup::start_in_process_node;

use super::{AOT_BINARY, CLASS_NAME, DUMMY_BINARY, OTHER_BINARY, OTHER_NAME};

const PLATFORM: ArtifactPlatform = ArtifactPlatform::Riscv32imac;

#[test_framework::test(worker_threads = 1)]
async fn wasm_class_is_identified_by_its_content() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Act
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Assert — the id is the wasm's hash, the name points to it
    assert_eq!(id, BlobHash::of(DUMMY_BINARY));
    assert_eq!(sorg.resolve_class_name(CLASS_NAME).await?, Some(id));
    assert_eq!(
        sorg.get_class_info(id).await?,
        Some(ClassInfo::Wasm {
            aot: BTreeMap::new(),
            spawns: vec![],
        })
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn adding_the_same_wasm_again_is_idempotent() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let first = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    let second = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Assert — one class
    assert_eq!(first, second);
    assert_eq!(1, sorg.list_classes().await?.len());
    Ok(())
}

/// The same crate deployed under two names: both names label the one class, and
/// neither deploy takes it away from the other.
#[test_framework::test(worker_threads = 1)]
async fn several_names_point_to_one_class() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    sorg.add_class(OTHER_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Assert
    for name in [CLASS_NAME, OTHER_NAME] {
        assert_eq!(
            sorg.resolve_class_name(name).await?,
            Some(id),
            "'{name}' should point to the shared class"
        );
    }
    assert_some!(sorg.get_class_info(id).await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn binding_a_name_to_another_class_moves_only_the_name() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let old = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    let new = sorg
        .add_class(CLASS_NAME, OTHER_BINARY.to_vec(), vec![])
        .await?;

    // Assert — the name moved, the old class is still there
    assert_eq!(sorg.resolve_class_name(CLASS_NAME).await?, Some(new));
    assert_some!(sorg.get_class_info(old).await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn aot_is_added_to_the_wasm_class_the_name_points_to() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let wasm = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    let aot = sorg
        .add_class_aot(CLASS_NAME, PLATFORM, AOT_BINARY.to_vec())
        .await?;

    // Assert — an AOT entry of its own, pointed to by the wasm class
    assert_eq!(aot, BlobHash::of(AOT_BINARY));
    assert_eq!(
        sorg.get_class_info(aot).await?,
        Some(ClassInfo::Aot {
            platform: PLATFORM,
            crc: wasm_storage::metadata::CRC.checksum(AOT_BINARY),
        })
    );
    assert_eq!(
        sorg.get_class_info(wasm).await?,
        Some(ClassInfo::Wasm {
            aot: BTreeMap::from([(PLATFORM, aot)]),
            spawns: vec![],
        })
    );
    assert_eq!(
        sorg.resolve_class_name(CLASS_NAME).await?,
        Some(wasm),
        "the name should still point to the wasm class"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn aot_without_a_wasm_class_is_a_class_of_its_own() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Act
    let aot = sorg
        .add_class_aot(CLASS_NAME, PLATFORM, AOT_BINARY.to_vec())
        .await?;

    // Assert
    assert_eq!(sorg.resolve_class_name(CLASS_NAME).await?, Some(aot));
    assert_eq!(
        sorg.get_class_info(aot).await?,
        Some(ClassInfo::Aot {
            platform: PLATFORM,
            crc: wasm_storage::metadata::CRC.checksum(AOT_BINARY),
        })
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn wasm_classes_share_an_identical_aot() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Act — two wasm classes compiled to the same AOT binary
    let first = sorg
        .add_class(
            CLASS_NAME,
            DUMMY_BINARY.to_vec(),
            vec![(PLATFORM, AOT_BINARY.to_vec())],
        )
        .await?;
    let second = sorg
        .add_class(
            OTHER_NAME,
            OTHER_BINARY.to_vec(),
            vec![(PLATFORM, AOT_BINARY.to_vec())],
        )
        .await?;

    // Assert — both point to the one AOT entry
    let aot = BlobHash::of(AOT_BINARY);
    for class in [first, second] {
        let Some(ClassInfo::Wasm { aot: compiled, .. }) = sorg.get_class_info(class).await? else {
            panic!("class {} should be a wasm class", class.to_hex());
        };
        assert_eq!(compiled, BTreeMap::from([(PLATFORM, aot)]));
    }
    assert_eq!(3, sorg.list_classes().await?.len());
    Ok(())
}

/// One binary is one id, so it can't be an AOT binary and a wasm class at once.
#[test_framework::test(worker_threads = 1)]
async fn wasm_already_registered_as_aot_is_rejected() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    sorg.add_class_aot(CLASS_NAME, PLATFORM, AOT_BINARY.to_vec())
        .await?;

    // Act
    let added = sorg
        .add_class(OTHER_NAME, AOT_BINARY.to_vec(), vec![])
        .await;

    // Assert — rejected as a whole: the name isn't bound either
    assert_err!(added);
    assert_none!(sorg.resolve_class_name(OTHER_NAME).await?);
    Ok(())
}

/// The other direction: the bytes of a wasm class can't be added as an AOT binary.
#[test_framework::test(worker_threads = 1)]
async fn aot_already_registered_as_wasm_is_rejected() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    sorg.add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    let added = sorg
        .add_class_aot(OTHER_NAME, PLATFORM, DUMMY_BINARY.to_vec())
        .await;

    // Assert — rejected as a whole: the name isn't bound either
    assert_err!(added);
    assert_none!(sorg.resolve_class_name(OTHER_NAME).await?);
    Ok(())
}
