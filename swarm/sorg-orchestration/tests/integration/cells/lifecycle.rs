use std::time::Duration;

use cell_protocol::{BlobHash, Sri, scope_of_cell};
use claims::{assert_err, assert_matches};
use sorg_common::{DeploymentError, RequirementTags, SorgPayload, TOPIC_ORCH_CELL_DEPLOY};
use test_fixtures::register_fixture_class_with;
use test_framework::{
    overlay::MulticastGroup,
    setup::{Fixture, start_cell_node, start_in_process_node},
    swarm::{SorgExt, Swarm},
    wait::wait_for,
};

use crate::integration::to_sri;

const DUMMY_CELL_SRI: &str = "dummy_cell";

// Liveness cell: `cell-counter-logic` (already on the new SDK). Its fire-and-forget
// `increment` command bumps an `i32` stored at `counter/count` in the cell's own KV space —
// the observable effect we assert on now that commands don't return a value.
pub(super) const COUNTER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-counter-logic",
    name: "counter",
};
pub(super) const COUNTER_SRI: &str = "counter_cell";
// The cell's `Kv::new("counter/")` prefix already ends in `/`, and `Kv::full_key` inserts
// another separator — so the actual stored key is `counter//count` (double slash). We read
// the exact key the guest writes.
pub(super) const COUNT_KEY: &str = "counter//count";

/// Encodes an `increment` payload. The handler takes a bare `i32`, which the SDK
/// carries on the wire as a JSON number.
pub(super) fn incr_payload(by: i32) -> Vec<u8> {
    serde_json::to_vec(&by).expect("encode increment payload")
}

/// Waits until the counter cell's stored count equals `want`. `increment` is fire-and-forget, so
/// the DB write lands asynchronously: we poll rather than read once.
async fn wait_for_count(swarm: &Swarm, want: i32) -> anyhow::Result<()> {
    let scope = scope_of_cell(to_sri(COUNTER_SRI));
    wait_for(
        Duration::from_millis(2500),
        &format!("the counter cell's count to reach {want}"),
        || async {
            let raw = swarm.get_db().get(scope.clone(), COUNT_KEY).await?;
            let count = raw
                .map(|raw| postcard::from_bytes::<i32>(&raw))
                .transpose()?;
            Ok::<_, anyhow::Error>((count == Some(want)).then_some(()))
        },
    )
    .await??;
    Ok(())
}

/// A swarm with no runtime: nothing answers its sorg client.
async fn start_empty_swarm() -> Swarm {
    Swarm::new(&MulticastGroup::new_local()).await
}

// A freshly deployed wasm cell is not merely registered but actually loaded and executing
// on an exec runtime: a fire-and-forget `increment` reaches the cell and its DB effect
// becomes observable.
#[test_framework::test(worker_threads = 1)]
pub async fn deploy_cell() -> anyhow::Result<()> {
    // Arrange - register the counter cell
    let t = start_cell_node([COUNTER]).await?;
    let sorg = t.swarm.get_sorg();

    // Act - deploy the counter cell
    sorg.deploy_by_name("counter.wasm", COUNTER_SRI).await?;

    // Assert - registered, and actually running: increment it and observe the DB effect
    assert!(sorg.placement_exists(&to_sri(COUNTER_SRI)).await?);
    sorg.send(COUNTER_SRI, "increment", Some(&incr_payload(1)))
        .await?;
    wait_for_count(&t.swarm, 1)
        .await
        .map_err(|err| err.context("deployed counter cell should process the increment"))?;
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn load_error_no_exec() -> anyhow::Result<()> {
    // Arrange - orch only, no exec runtime
    let (swarm, _node) =
        start_in_process_node(|rt| rt.orchestration(Default::default()).db()).await?;
    register_fixture_class_with(
        "../../tests/fixtures/dummy_cell",
        "dummy",
        swarm.get_session(),
    )
    .await;

    // Act - try to load the dummy cell;
    let result = swarm
        .get_sorg()
        .deploy_by_name("dummy.wasm", DUMMY_CELL_SRI)
        .await;

    // Assert - no exec runtime is registered at all
    assert_matches!(
        assert_err!(result),
        DeploymentError::NoRuntimesAvailable,
        "expected NoRuntimesAvailable when no exec runtime is registered"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn load_error_no_orch() -> anyhow::Result<()> {
    // Arrange - no runtime, so no orch or exec
    let swarm = start_empty_swarm().await;

    // Act - try to load a cell when no orch is available (no db either, so the
    // class goes by id rather than by a name to resolve)
    let result = swarm
        .get_sorg()
        .deploy_wasm_cell(
            Sri::from_target(DUMMY_CELL_SRI)?,
            BlobHash::of(b"dummy"),
            RequirementTags::default(),
        )
        .await;

    // Assert - no orchestrator responded
    assert_matches!(
        assert_err!(result),
        DeploymentError::OrchestratorUnreachable,
        "expected OrchestratorUnreachable when no orchestrator is present"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn load_error_unregistered_class() -> anyhow::Result<()> {
    // Arrange - orch + exec, but no class registered
    let t = start_cell_node([]).await?;
    let sorg = t.swarm.get_sorg();

    // Act - try to load a cell whose class was never registered
    let missing = BlobHash::of(b"nonexistent");
    let result = sorg
        .deploy_wasm_cell(
            Sri::from_target(DUMMY_CELL_SRI)?,
            missing,
            RequirementTags::default(),
        )
        .await;

    // Assert - the class is named, not reported as every runtime lacking an artifact
    assert_matches!(
        assert_err!(result),
        DeploymentError::UnknownClass { class } if class == missing,
        "expected UnknownClass naming the class that is not registered"
    );
    Ok(())
}

// A deploy request that doesn't decode is the querier's error: the orchestrator refuses it and
// keeps serving. It used to end the orchestration loop, and with it the runtime.
#[test_framework::test(worker_threads = 1)]
pub async fn an_undecodable_deploy_request_leaves_the_orchestrator_serving() -> anyhow::Result<()> {
    // Arrange - orch + exec
    let t = start_cell_node([]).await?;

    // Act - send a deploy query whose payload is no deploy request
    let replies = t
        .swarm
        .get_session()
        .get(TOPIC_ORCH_CELL_DEPLOY)
        .payload(vec![0xff, 0xff, 0xff])
        .timeout(Duration::from_secs(10))
        .await
        .map_err(|err| anyhow::anyhow!(err))?;
    let reply = replies
        .recv_async()
        .await
        .map_err(|err| anyhow::anyhow!("the orchestrator didn't reply: {err}"))?;

    // Assert - it is refused as invalid, and the next deploy is still answered
    let Err(refusal) = reply.result() else {
        anyhow::bail!("the orchestrator accepted an undecodable deploy request");
    };
    assert_matches!(
        DeploymentError::from_payload(refusal.payload(), "deser the deploy refusal")?,
        DeploymentError::InvalidRequest(_)
    );
    let missing = BlobHash::of(b"nonexistent");
    let result = t
        .swarm
        .get_sorg()
        .deploy_wasm_cell(
            Sri::from_target(DUMMY_CELL_SRI)?,
            missing,
            RequirementTags::default(),
        )
        .await;
    assert_matches!(
        assert_err!(result),
        DeploymentError::UnknownClass { .. },
        "the orchestrator stopped serving after the undecodable request"
    );
    Ok(())
}

const MISSING_CELL_SRI: &str = "a1b2c3d4-5e6f-7g8h-9i0j-k1l2m3n4o5p6";

// A *failed* deploy of one cell must not disturb an already-running cell: the incumbent
// stays registered AND keeps executing (proven by a post-failure increment landing).
#[test_framework::test(worker_threads = 1)]
pub async fn load_error_unregistered_class_does_not_affect_existing_cell() -> anyhow::Result<()> {
    // Arrange - deploy the counter cell successfully
    let t = start_cell_node([COUNTER]).await?;
    let sorg = t.swarm.get_sorg();
    sorg.deploy_by_name("counter.wasm", COUNTER_SRI).await?;

    // Act - try to load a cell whose class was never registered
    let result = sorg
        .deploy_wasm_cell(
            Sri::from_target(MISSING_CELL_SRI)?,
            BlobHash::of(b"nonexistent"),
            RequirementTags::default(),
        )
        .await;

    // Assert I - the load should fail
    assert_err!(result);

    // Assert II - the counter cell is untouched and still executing
    assert!(sorg.placement_exists(&to_sri(COUNTER_SRI)).await?);
    sorg.send(COUNTER_SRI, "increment", Some(&incr_payload(1)))
        .await?;
    wait_for_count(&t.swarm, 1).await.map_err(|err| {
        err.context("existing counter cell should still process commands after the failed deploy")
    })?;

    // Assert III - the missing cell should not be in the registry
    assert!(!sorg.placement_exists(&to_sri(MISSING_CELL_SRI)).await?);
    Ok(())
}

// Undeploy both deregisters the cell AND tears down the running instance: after undeploy a
// further `increment` is not processed, so the count never advances past its pre-undeploy
// value.
#[test_framework::test(worker_threads = 1)]
pub async fn undeploy_cell() -> anyhow::Result<()> {
    // Arrange - deploy the counter cell
    let t = start_cell_node([COUNTER]).await?;
    let sorg = t.swarm.get_sorg();
    sorg.deploy_by_name("counter.wasm", COUNTER_SRI).await?;

    // Assert I - registered and executing (count -> 1)
    assert!(sorg.placement_exists(&to_sri(COUNTER_SRI)).await?);
    sorg.send(COUNTER_SRI, "increment", Some(&incr_payload(1)))
        .await?;
    wait_for_count(&t.swarm, 1)
        .await
        .map_err(|err| err.context("counter cell should process the increment before undeploy"))?;

    // Act - delete the cell
    sorg.undeploy_cell(to_sri(COUNTER_SRI)).await?;

    // Assert II - cell is no longer in the registry
    assert!(!sorg.placement_exists(&to_sri(COUNTER_SRI)).await?);

    // Assert III - the instance was torn down: a further increment is not processed, so the
    // count does not advance to 2.
    let err = assert_err!(
        sorg.send(COUNTER_SRI, "increment", Some(&incr_payload(1)))
            .await,
        "commanding an undeployed bridge should be rejected"
    )
    .to_string();
    assert!(
        err.contains("has no placement"),
        "expected a 'has no placement' error, got: {err}"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn delete_error_no_orch() -> anyhow::Result<()> {
    // Arrange - no runtime, so no orch or exec
    let swarm = start_empty_swarm().await;

    // Act - try to delete a cell when no orch is available
    let result = swarm.get_sorg().undeploy_cell(to_sri(DUMMY_CELL_SRI)).await;

    // Assert - should get an error mentioning the missing orch
    let err_msg = assert_err!(result).to_string();
    assert!(
        err_msg.contains("no response from an orchestration runtime"),
        "expected 'no response from an orchestration runtime' error, got: {err_msg}"
    );
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn delete_error_cell_not_deployed() -> anyhow::Result<()> {
    // Arrange - orch + exec, but no cell deployed
    let t = start_cell_node([]).await?;
    let sorg = t.swarm.get_sorg();

    // Act - try to delete a cell that was never deployed
    let result = sorg.undeploy_cell(to_sri(DUMMY_CELL_SRI)).await;

    // Assert - should get an error about the cell not being deployed
    let err_msg = assert_err!(result).to_string();
    assert!(
        err_msg.contains("not deployed"),
        "expected 'not deployed' error, got: {err_msg}"
    );
    Ok(())
}
