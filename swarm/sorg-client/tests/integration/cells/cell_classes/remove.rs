use cell_protocol::{ArtifactPlatform, BlobHash, Sri};
use claims::{assert_none, assert_some};
use myrmic_common::cells::spawn_ref::SPAWN_REF_MAGIC;
use sorg_common::class_registry::{ClassReference, Removal};
use sorg_common::{CellConfig, CellDeployment, root_restart};
use test_framework::setup::start_in_process_node;

use super::{
    AOT_BINARY, CLASS_NAME, DUMMY_BINARY, INSTANCE_SRI, OTHER_BINARY, OTHER_NAME, seed_instance,
};

const PLATFORM: ArtifactPlatform = ArtifactPlatform::Riscv32imac;

#[test_framework::test(worker_threads = 1)]
async fn unreferenced_class_is_removed() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    assert!(sorg.unbind_class_name(CLASS_NAME, id).await?);
    let removal = sorg.remove_class_if_unreferenced(id).await?;

    // Assert
    assert_eq!(removal, Removal::Removed);
    assert_none!(sorg.get_class_info(id).await?);
    assert!(sorg.list_classes().await?.is_empty());
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn unbinding_leaves_a_name_pointing_elsewhere_alone() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    let unbound = sorg
        .unbind_class_name(CLASS_NAME, BlobHash::of(OTHER_BINARY))
        .await?;

    // Assert
    assert!(!unbound);
    assert_eq!(sorg.resolve_class_name(CLASS_NAME).await?, Some(id));
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn class_with_another_name_is_kept() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange — the same wasm under two names
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;
    sorg.add_class(OTHER_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;

    // Act
    assert!(sorg.unbind_class_name(CLASS_NAME, id).await?);
    let removal = sorg.remove_class_if_unreferenced(id).await?;

    // Assert
    assert_eq!(
        removal,
        Removal::Kept(vec![ClassReference::Name(OTHER_NAME.to_owned())])
    );
    assert_some!(sorg.get_class_info(id).await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn class_with_an_instance_is_kept() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;
    let sri = Sri::of_path(INSTANCE_SRI)?;
    seed_instance(swarm.get_session(), &sri, id).await?;

    // Act
    assert!(sorg.unbind_class_name(CLASS_NAME, id).await?);
    let removal = sorg.remove_class_if_unreferenced(id).await?;

    // Assert
    assert_eq!(removal, Removal::Kept(vec![ClassReference::Instance(sri)]));
    assert_some!(sorg.get_class_info(id).await?);
    Ok(())
}

/// A root that will be restarted needs its class even while no instance of it
/// exists.
#[test_framework::test(worker_threads = 1)]
async fn class_with_a_restart_spec_is_kept() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(CLASS_NAME, DUMMY_BINARY.to_vec(), vec![])
        .await?;
    let sri = Sri::of_path(INSTANCE_SRI)?;
    root_restart::write_spec(
        swarm.get_session(),
        &CellDeployment::new(sri, CellConfig::Wasm { class: id }),
    )
    .await?;

    // Act
    assert!(sorg.unbind_class_name(CLASS_NAME, id).await?);
    let removal = sorg.remove_class_if_unreferenced(id).await?;

    // Assert
    assert_eq!(
        removal,
        Removal::Kept(vec![ClassReference::RestartSpec(sri)])
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn aot_goes_with_its_wasm_class() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(
            CLASS_NAME,
            DUMMY_BINARY.to_vec(),
            vec![(PLATFORM, AOT_BINARY.to_vec())],
        )
        .await?;

    // Act
    assert!(sorg.unbind_class_name(CLASS_NAME, id).await?);
    let removal = sorg.remove_class_if_unreferenced(id).await?;

    // Assert
    assert_eq!(removal, Removal::Removed);
    assert_none!(sorg.get_class_info(BlobHash::of(AOT_BINARY)).await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn aot_shared_with_another_wasm_class_stays() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange — two wasm classes compiled to the same AOT binary
    let id = sorg
        .add_class(
            CLASS_NAME,
            DUMMY_BINARY.to_vec(),
            vec![(PLATFORM, AOT_BINARY.to_vec())],
        )
        .await?;
    sorg.add_class(
        OTHER_NAME,
        OTHER_BINARY.to_vec(),
        vec![(PLATFORM, AOT_BINARY.to_vec())],
    )
    .await?;

    // Act
    assert!(sorg.unbind_class_name(CLASS_NAME, id).await?);
    let removal = sorg.remove_class_if_unreferenced(id).await?;

    // Assert — the class is gone, the AOT the other class needs is not
    assert_eq!(removal, Removal::Removed);
    assert_some!(sorg.get_class_info(BlobHash::of(AOT_BINARY)).await?);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn aot_of_a_wasm_class_is_kept() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange
    let id = sorg
        .add_class(
            CLASS_NAME,
            DUMMY_BINARY.to_vec(),
            vec![(PLATFORM, AOT_BINARY.to_vec())],
        )
        .await?;

    // Act
    let removal = sorg
        .remove_class_if_unreferenced(BlobHash::of(AOT_BINARY))
        .await?;

    // Assert
    assert_eq!(removal, Removal::Kept(vec![ClassReference::Class(id)]));
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn class_spawned_by_another_class_is_kept() -> anyhow::Result<()> {
    let (swarm, _db) = start_in_process_node(|rt| rt.db()).await?;
    let sorg = swarm.get_sorg();

    // Arrange — a child class without a name, and a parent whose wasm spawns it
    let child = sorg
        .add_class(OTHER_NAME, OTHER_BINARY.to_vec(), vec![])
        .await?;
    assert!(sorg.unbind_class_name(OTHER_NAME, child).await?);
    let parent = sorg.add_class(CLASS_NAME, spawning(child), vec![]).await?;

    // Act
    let removal = sorg.remove_class_if_unreferenced(child).await?;

    // Assert
    assert_eq!(removal, Removal::Kept(vec![ClassReference::Class(parent)]));
    Ok(())
}

/// A wasm stand-in with one spawn reference, patched to `child` as a deploy patches it.
fn spawning(child: BlobHash) -> Vec<u8> {
    let BlobHash::Sha2(hash) = child;
    let name = "child";
    let mut wasm = SPAWN_REF_MAGIC.to_vec();
    wasm.extend_from_slice(&hash);
    wasm.extend_from_slice(
        &u32::try_from(name.len())
            .expect("a short name")
            .to_le_bytes(),
    );
    wasm.extend_from_slice(name.as_bytes());
    wasm
}
