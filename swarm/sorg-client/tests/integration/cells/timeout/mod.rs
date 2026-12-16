use std::time::Duration;

use cell_protocol::{BlobHash, Sri};
use claims::assert_err;
use sorg_client::{Client as SorgClient, Config};
use sorg_common::RequirementTags;
use test_framework::{setup::start_in_process_node, swarm::Swarm};

const CELL_SRI: &str = "slow-init-cell";
const CELL_CLASS: &str = "slow_init";

/// The slow-init cell waits 12s during init — longer than Zenoh's default
/// 10s query timeout, but shorter than the generous client timeout we
/// configure in the success test.
const SLOW_INIT_DURATION: Duration = Duration::from_secs(12);

fn sorg_client_with_timeout(session: &zenoh::Session, timeout: Duration) -> SorgClient {
    let mut config = Config::default();
    config.set_query_timeout(timeout);
    SorgClient::new_with_config(session.clone(), config)
}

/// An orchestration that waits for the slow-init cell's init, so that only the client's timeout
/// decides whether a deploy times out.
fn slow_init_orchestration() -> swarm::OrchestrationConfig {
    let mut config = swarm::OrchestrationConfig::default();
    config.set_init_timeout(Duration::from_secs(20));
    config
}

/// Register the prebuilt `slow-init-cell-logic` fixture as a wasm class, and return the class's id.
async fn register_slow_init_class(swarm: &Swarm) -> anyhow::Result<BlobHash> {
    let wasm = std::fs::read(test_fixtures::prebuilt_cell_wasm(
        "../../tests/fixtures/slow-init-cell-logic",
    ))?;
    Ok(swarm.get_sorg().add_class(CELL_CLASS, wasm, vec![]).await?)
}

#[test_framework::test(worker_threads = 1)]
async fn deploy_succeeds_with_sufficient_timeout() -> anyhow::Result<()> {
    let (swarm, _node) = start_in_process_node(|rt| {
        rt.orchestration(slow_init_orchestration())
            .execution(Default::default())
            .db()
    })
    .await?;
    let class = register_slow_init_class(&swarm).await?;
    let sorg = sorg_client_with_timeout(
        swarm.get_session(),
        SLOW_INIT_DURATION + Duration::from_secs(8),
    );
    let sri = Sri::from_target(CELL_SRI)?;

    // Act + Assert — deploy succeeds because the client timeout (20s) is
    // propagated to the Zenoh query, overriding the 10s default.
    sorg.deploy_wasm_cell(sri, class, RequirementTags::default())
        .await?;
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
async fn deploy_timeout_reports_clear_error() -> anyhow::Result<()> {
    let (swarm, _node) = start_in_process_node(|rt| {
        rt.orchestration(slow_init_orchestration())
            .execution(Default::default())
            .db()
    })
    .await?;
    let class = register_slow_init_class(&swarm).await?;
    let sorg = sorg_client_with_timeout(swarm.get_session(), Duration::from_secs(5));
    let sri = Sri::from_target(CELL_SRI)?;

    // Act — deploy with a timeout shorter than the cell's init
    let result = sorg
        .deploy_wasm_cell(sri, class, RequirementTags::default())
        .await;

    // Assert - the orchestrator ends the deploy before the client times out and
    // reports a Timeout failure for the cell
    let err = assert_err!(result, "deploy should fail when timeout is too short");
    let sorg_common::DeploymentError::DeploymentFailed(failures) = &err else {
        panic!("expected DeploymentFailed, got: {err}");
    };
    assert!(
        failures
            .iter()
            .any(|f| f.kind == sorg_common::CellFailureKind::Timeout),
        "expected a Timeout failure for the cell, got: {err}"
    );
    Ok(())
}
