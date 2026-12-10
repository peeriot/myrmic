use std::time::Duration;

use cell_protocol::{BlobHash, Sri};
use myrmic_common::cells::{ClassRef, SpawnRequest};
use sorg_client::Client;
use test_framework::{
    setup::{CellNode, Fixture, start_cell_node},
    swarm::SorgExt,
    wait::wait_for,
};

const SPAWN_CHILD: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-spawn-child",
    name: "spawn_child",
};
const SPAWNER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-spawner",
    name: "spawner",
};

const SPAWNER_SRN: &str = "spawner_cell";
const CHILD_LOCAL: &str = "spawned_child";
/// Event the child publishes its stored value on. Commands are fire-and-forget,
/// so the value can no longer be returned from a `get_value` reply.
const CHILD_VALUE_EVENT: &str = "child_value";
/// The spawner reports each spawn's outcome on it: `b"ok"`, or the error's text.
const SPAWN_RESULT_EVENT: &str = "spawn_result";
/// The spawner reports each terminate's outcome on it: `b"ok"`, or the error's text.
const TERMINATE_RESULT_EVENT: &str = "terminate_result";

/// The spawner is deployed under its deterministic SRI (derived from its SRN),
/// so its identity — and therefore the SRIs of the children it spawns — are
/// predictable from the derivation alone.
fn spawner_sri() -> anyhow::Result<Sri> {
    Ok(Sri::of_path(SPAWNER_SRN)?)
}

/// The SRI the host assigns to the child the spawner spawns under `CHILD_LOCAL`
/// (`child_sri(spawner_identity, CHILD_LOCAL)`).
fn expected_child_sri() -> anyhow::Result<Sri> {
    Ok(spawner_sri()?.child(CHILD_LOCAL)?)
}

/// Registers both cell classes and deploys the spawner.
async fn setup() -> anyhow::Result<CellNode<2>> {
    let t = start_cell_node([SPAWN_CHILD, SPAWNER]).await?;
    let sorg = t.swarm.get_sorg();
    sorg.deploy_by_name("spawner.wasm", SPAWNER_SRN).await?;
    Ok(t)
}

/// A spawn request for a supervised child named `CHILD_LOCAL` of `class`.
fn spawn_request(class: ClassRef) -> anyhow::Result<Vec<u8>> {
    Ok(postcard::to_allocvec(&SpawnRequest {
        class,
        local_name: Some(CHILD_LOCAL.into()),
        tags: None,
        arguments: None,
        detached: false,
        grace_ms: None,
        deadline_ms: None,
    })?)
}

/// Waits until the cell's placement presence matches `present`. Spawn and
/// terminate are fire-and-forget, so the placement updates asynchronously.
pub(super) async fn wait_for_presence(
    client: &Client,
    sri: &Sri,
    present: bool,
) -> anyhow::Result<()> {
    wait_for(
        Duration::from_secs(5),
        &format!("cell {sri} to reach present={present}"),
        || async {
            client
                .placement_exists(sri)
                .await
                .map(|exists| (exists == present).then_some(()))
        },
    )
    .await??;
    Ok(())
}

/// Spawn a child cell using `#[init]` (no explicit state), then verify it is
/// present in the registry, records its parent, and publishes its seeded value.
#[test_framework::test(worker_threads = 1)]
pub async fn spawn_with_init() -> anyhow::Result<()> {
    // Arrange
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    let [BlobHash::Sha2(child_hash), _spawner] = t.classes;
    // Subscribe before triggering so the child's published value isn't missed.
    let mut value_events = sorg.subscribe(CHILD_VALUE_EVENT).await?;

    // Act — command the spawner to spawn a child (no explicit state)
    let payload = spawn_request(ClassRef::Hash(child_hash))?;
    sorg.send(SPAWNER_SRN, "spawn", Some(&payload)).await?;

    // Assert — child lands in the registry
    wait_for_presence(sorg, &expected_child_sri()?, true).await?;

    // The child publishes its value on demand; observe it via the event.
    sorg.send(&expected_child_sri()?.to_string(), "get_value", None)
        .await?;
    let received = value_events.receive().await?;
    let value: i32 = postcard::from_bytes(&received)?;
    assert_eq!(
        value, 0,
        "child initialized via #[init] should have default value"
    );

    // The child records the cell that spawned it.
    let child_info = sorg.inspect_instance(&expected_child_sri()?).await?;
    assert_eq!(
        child_info.lineage.parent,
        Some(spawner_sri()?),
        "spawned child should record its parent's SRI"
    );
    Ok(())
}

/// Spawn a child cell by class name (instead of hash), then verify it is
/// present and publishes its seeded value.
#[test_framework::test(worker_threads = 1)]
pub async fn spawn_by_class_name() -> anyhow::Result<()> {
    // Arrange
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    // Subscribe before triggering so the child's published value isn't missed.
    let mut value_events = sorg.subscribe(CHILD_VALUE_EVENT).await?;

    // Act — spawn by class name
    let payload = spawn_request(ClassRef::Name("spawn_child.wasm".into()))?;
    sorg.send(SPAWNER_SRN, "spawn", Some(&payload)).await?;

    // Assert — child lands in the registry
    wait_for_presence(sorg, &expected_child_sri()?, true).await?;

    // The child publishes its value on demand; observe it via the event.
    sorg.send(&expected_child_sri()?.to_string(), "get_value", None)
        .await?;
    let received = value_events.receive().await?;
    let value: i32 = postcard::from_bytes(&received)?;
    assert_eq!(
        value, 0,
        "child initialized via #[init] should have default value"
    );
    Ok(())
}

/// Spawn a child, then terminate it. Verify the child is no longer registered.
#[test_framework::test(worker_threads = 1)]
pub async fn terminate_deployed_cell() -> anyhow::Result<()> {
    // Arrange — spawn a child first
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    let [BlobHash::Sha2(child_hash), _spawner] = t.classes;

    let spawn_payload = spawn_request(ClassRef::Hash(child_hash))?;
    sorg.send(SPAWNER_SRN, "spawn", Some(&spawn_payload))
        .await?;
    wait_for_presence(sorg, &expected_child_sri()?, true).await?;

    // Act — terminate the child (SRI string as a postcard-encoded payload)
    let terminate_payload = postcard::to_allocvec(&expected_child_sri()?.to_string())?;
    sorg.send(SPAWNER_SRN, "terminate", Some(&terminate_payload))
        .await?;

    // Assert — the child's placement disappears. Commands are fire-and-forget,
    // so the old `CellNotPresent` command-reply no longer applies; the terminate
    // is observed via the placement instead.
    wait_for_presence(sorg, &expected_child_sri()?, false).await?;
    assert!(
        !sorg.placement_exists(&expected_child_sri()?).await?,
        "terminated child should have no placement"
    );
    Ok(())
}

/// Spawning a cell with an SRI that is already in use should fail.
#[test_framework::test(worker_threads = 1)]
pub async fn spawn_duplicate_sri_fails() -> anyhow::Result<()> {
    // Arrange — spawn a child first
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    let mut spawn_results = sorg.subscribe(SPAWN_RESULT_EVENT).await?;
    let [BlobHash::Sha2(child_hash), _spawner] = t.classes;

    let payload = spawn_request(ClassRef::Hash(child_hash))?;
    sorg.send(SPAWNER_SRN, "spawn", Some(&payload)).await?;
    assert_eq!(
        spawn_results.receive().await?,
        b"ok",
        "first spawn should succeed"
    );

    // Act — spawn again with the same SRI
    sorg.send(SPAWNER_SRN, "spawn", Some(&payload)).await?;

    // Assert — the spawn is refused as a duplicate
    assert_eq!(
        spawn_results.receive().await?,
        b"already exists",
        "spawning with a duplicate SRI should fail with 'already exists'"
    );
    Ok(())
}

/// Spawning with a class hash that doesn't match any registered class should fail.
#[test_framework::test(worker_threads = 1)]
pub async fn spawn_unknown_hash_fails() -> anyhow::Result<()> {
    // Arrange
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    let mut spawn_results = sorg.subscribe(SPAWN_RESULT_EVENT).await?;

    // Act — spawn with a bogus hash
    let payload = spawn_request(ClassRef::Hash([0xFFu8; 32]))?;
    sorg.send(SPAWNER_SRN, "spawn", Some(&payload)).await?;

    // Assert — the spawn is refused: class not found
    assert_eq!(
        spawn_results.receive().await?,
        b"class not found",
        "spawning with an unknown class hash should fail with 'class not found'"
    );
    Ok(())
}

/// Spawning with a class name that doesn't match any registered class should fail.
#[test_framework::test(worker_threads = 1)]
pub async fn spawn_unknown_name_fails() -> anyhow::Result<()> {
    // Arrange
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    let mut spawn_results = sorg.subscribe(SPAWN_RESULT_EVENT).await?;

    // Act — spawn with a nonexistent class name
    let payload = spawn_request(ClassRef::Name("nonexistent_class.wasm".into()))?;
    sorg.send(SPAWNER_SRN, "spawn", Some(&payload)).await?;

    // Assert — the spawn is refused: class not found
    assert_eq!(
        spawn_results.receive().await?,
        b"class not found",
        "spawning with an unknown class name should fail with 'class not found'"
    );
    Ok(())
}

/// Terminating a cell that doesn't exist should fail.
#[test_framework::test(worker_threads = 1)]
pub async fn terminate_nonexistent_fails() -> anyhow::Result<()> {
    // Arrange
    let t = setup().await?;
    let sorg = t.swarm.get_sorg();
    let mut terminate_results = sorg.subscribe(TERMINATE_RESULT_EVENT).await?;

    // Act — terminate a cell that was never spawned
    let payload = postcard::to_allocvec("nonexistent_cell")?;
    sorg.send(SPAWNER_SRN, "terminate", Some(&payload)).await?;

    // Assert — the terminate is refused: not found
    assert_eq!(
        terminate_results.receive().await?,
        b"not found",
        "terminating a nonexistent cell should fail with 'not found'"
    );
    Ok(())
}
