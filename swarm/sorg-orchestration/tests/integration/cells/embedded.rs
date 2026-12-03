//! Integration tests for deploying cells to an *embedded* execution runtime.
//!
//! These exercise the orchestrator's handoff to an embedded runtime over the
//! DB-mailbox protocol, driven by [`MockEmbeddedExec`] in place of real
//! hardware. The orchestrator places an `embedded`-tagged cell on the embedded
//! runtime, writes a `DeploymentCommand` that points at the cell's artifact
//! root for the runtime's target, awaits the `DeploymentConfirmation`, and
//! registers the cell on success.
//!
//! Assertions are on orchestrator-observable behavior only: the placements,
//! the `DeploymentError` variant, and the command the mock consumed. The mock
//! never reads the artifact blobs, and whether the orchestrator made them
//! reachable is its own concern — not asserted here.

use std::{str::FromStr, time::Duration};

use anyhow::Context as _;
use cell_protocol::{ArtifactPlatform, BlobHash, DeploymentCommand};
use claims::{assert_err, assert_matches, assert_none};
use myrmic_tags::Platform;
use sorg_common::{
    CellConfig, CellDeployment, CellFailureKind, DeployRequest, DeploymentError, RejectionReason,
    RequirementTags,
};
use test_fixtures::register_fixture_class_with;
use test_framework::{
    World, in_process,
    overlay::{MulticastGroup, Overlay},
    swarm::{self, Swarm, rt::Stopped},
    wait::wait_for,
};
use zenoh::config::ZenohId;

use crate::integration::to_sri;
use mock::{DeployResponseMode, MockEmbeddedExec};

mod mock;

const FAILING_CLASS: &str = "failing_cell";

const APP_NAME: &str = "embedded_app";
const CELL_SRI: &str = "embedded-cell";
const CELL_CLASS: &str = "embedded_cell";

/// The artifact platform of the embedded runtime under test. The mock registers
/// with [`Platform::Esp32c6`]'s tags; the orchestrator reads the matching
/// [`ArtifactPlatform`] back from those tags when routing the deploy dispatch.
const TARGET: ArtifactPlatform = ArtifactPlatform::Riscv32imac;

fn wasm_cell(sri: &str, class: BlobHash) -> CellDeployment {
    CellDeployment::new(to_sri(sri), CellConfig::Wasm { class })
}

fn embedded_cell(sri: &str, class: BlobHash) -> CellDeployment {
    wasm_cell(sri, class).with_tags(RequirementTags::new(vec![TARGET.as_str()]))
}

fn deploy_request(cells: Vec<CellDeployment>) -> DeployRequest {
    DeployRequest::new(
        cells
            .into_iter()
            .map(|cell| cell.with_app(Some(APP_NAME.to_owned())))
            .collect(),
    )
}

/// A swarm of one in-process node that runs orchestration and the db, with one embedded mock
/// (see [`start_with_mock`]).
struct MockSwarm {
    /// the group the swarm is on, for further runtimes and mocks
    group: MulticastGroup,
    swarm: Swarm,
    mock: MockEmbeddedExec,
    /// keeps the orchestrator running
    _orch: swarm::Rt<in_process::RunningRt>,
}

/// Start a swarm on `group` with one in-process node that runs orchestration (with
/// `orchestration`) and the db. Execution runtimes are added per test: the embedded mock, or a
/// linux exec.
async fn start_orchestrator(
    group: &MulticastGroup,
    orchestration: ::swarm::OrchestrationConfig,
) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
    let swarm = Swarm::new(group).await;
    let orch = swarm
        .add(
            in_process::StoppedRt::new(group)
                .orchestration(orchestration)
                .db(),
        )
        .start()
        .await?;
    Ok((swarm, orch))
}

/// Start an orchestrator (see [`start_orchestrator`]) and one embedded mock that responds to
/// deployment commands per `mode`.
async fn start_with_mock(
    orchestration: ::swarm::OrchestrationConfig,
    mode: DeployResponseMode,
) -> anyhow::Result<MockSwarm> {
    let group = Overlay::new(&World::local()).new_multicast_group();
    let (swarm, orch) = start_orchestrator(&group, orchestration).await?;
    let mock = MockEmbeddedExec::spawn(Platform::Esp32c6, mode, group.get_zenoh_config()).await;
    Ok(MockSwarm {
        group,
        swarm,
        mock,
        _orch: orch,
    })
}

/// An orchestration that waits only 2 s for a runtime to confirm a cell, for the tests whose
/// runtime never answers: they would otherwise wait out the 15 s default.
fn short_init_orchestration() -> ::swarm::OrchestrationConfig {
    let mut orchestration = ::swarm::OrchestrationConfig::default();
    orchestration.set_init_timeout(Duration::from_secs(2));
    orchestration
}

/// Start a plain linux execution runtime in `t`'s swarm. It registers with the `linux` capability
/// tag (added automatically by the execution runtime), so an `embedded`-tagged cell is never
/// placed there: it serves as a distractor in routing tests.
async fn start_linux_exec(t: &MockSwarm) -> anyhow::Result<swarm::Rt<in_process::RunningRt>> {
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_name("RT_LINUX".to_owned());
    t.swarm
        .add(in_process::StoppedRt::new(&t.group).execution(execution))
        .start()
        .await
}

// Embedded mock present, esp32c6 AOT staged; deploy an embedded-tagged
// cell → placed on the mock, a DeploymentCommand carrying the class, the AOT
// binary's id and CRC is delivered, success is confirmed, and the cell is registered on the
// mock.
#[test_framework::test(worker_threads = 1)]
async fn deploy_success() -> anyhow::Result<()> {
    // Arrange — orch+db and a mock embedded runtime that confirms deployments
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act — deploy an embedded-tagged cell
    sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
        .await?;

    // Assert — registered as a Wasm cell on the mock runtime
    let entry = sorg
        .get_placement(&to_sri(CELL_SRI))
        .await?
        .context("cell should be registered after deploy")?;
    assert_eq!(
        super::assert_wasm_runtime_id(&entry),
        t.mock.id(),
        "embedded cell should be registered on the mock embedded runtime"
    );

    // Assert — the orchestrator handed the mock exactly the command it needs:
    // the cell's SRI, and the AOT binary to fetch with the CRC to check it by.
    let received = t.mock.received_commands();
    assert_eq!(
        received.len(),
        1,
        "mock should have consumed exactly one deployment command, got {received:?}"
    );
    let DeploymentCommand::Deploy {
        sri: cmd_sri,
        class: cmd_class,
        aot: cmd_aot,
        crc: cmd_crc,
        ..
    } = &received[0]
    else {
        panic!("expected a Deploy command, got {:?}", received[0]);
    };
    assert_eq!(
        *cmd_sri,
        to_sri(CELL_SRI),
        "deployment command should name the deployed cell"
    );
    assert_eq!(
        *cmd_class, class,
        "deployment command should name the cell's class"
    );
    assert_eq!(
        *cmd_aot, class,
        "deployment command should carry the AOT-only class's own binary"
    );
    assert_eq!(
        *cmd_crc,
        wasm_storage::metadata::CRC.checksum(&[0xA0]),
        "deployment command should carry the AOT binary's CRC"
    );
    Ok(())
}

// A wasm class with an AOT for the target: the command names the wasm class,
// which the board records in the instance row, and the AOT it runs, which the
// board fetches.
#[test_framework::test(worker_threads = 1)]
async fn deploy_of_a_wasm_class_names_the_class_and_its_aot() -> anyhow::Result<()> {
    // Arrange — a wasm class with an AOT, and a mock embedded runtime
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg
        .add_class(CELL_CLASS, vec![0x00, 0x61, 0x73, 0x6D], vec![])
        .await?;
    let aot = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act
    sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
        .await?;

    // Assert
    let received = t.mock.received_commands();
    let DeploymentCommand::Deploy {
        class: cmd_class,
        aot: cmd_aot,
        ..
    } = &received[0]
    else {
        panic!("expected a Deploy command, got {:?}", received[0]);
    };
    assert_eq!(
        *cmd_class, class,
        "deployment command should name the wasm class"
    );
    assert_eq!(*cmd_aot, aot, "deployment command should carry its AOT");
    Ok(())
}

// The runtime reports a failure (mock ConfirmFailure) → deploy fails
// with the message surfaced, the cell is not registered.
#[test_framework::test(worker_threads = 1)]
async fn deploy_runtime_reports_failure() -> anyhow::Result<()> {
    // Arrange — a mock embedded runtime that rejects the deployment
    let failure_msg = "embedded deploy rejected: out of flash";
    let t = start_with_mock(
        Default::default(),
        DeployResponseMode::ConfirmFailure(failure_msg.to_owned()),
    )
    .await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act — deploy an embedded-tagged cell the runtime will reject
    let err = assert_err!(
        sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
            .await,
        "deploy should fail when the runtime reports a failure"
    );

    // Assert — DeploymentFailed naming the cell, the runtime, and the message
    let DeploymentError::DeploymentFailed(failures) = &err else {
        panic!("expected DeploymentFailed, got: {err:?}");
    };
    let failure = failures
        .iter()
        .find(|f| f.cell == to_sri(CELL_SRI))
        .unwrap_or_else(|| panic!("failure should name cell '{CELL_SRI}', got: {failures:?}"));
    assert_eq!(
        failure.runtime,
        t.mock.id(),
        "failure should name the embedded runtime the cell was placed on"
    );
    let CellFailureKind::RuntimeReported(msg) = &failure.kind else {
        panic!(
            "expected a RuntimeReported failure, got: {:?}",
            failure.kind
        );
    };
    assert!(
        msg.contains(failure_msg),
        "runtime-reported failure should carry the runtime's message, got: {msg}"
    );

    // Assert — the command was delivered to the mailbox, but the cell is not registered
    assert!(
        t.mock.received_commands().iter().any(
            |c| matches!(c, DeploymentCommand::Deploy { sri, .. } if *sri == to_sri(CELL_SRI))
        ),
        "mock should have received the deployment command before reporting failure"
    );
    assert!(
        sorg.get_placement(&to_sri(CELL_SRI)).await?.is_none(),
        "cell should not be registered after a failed deploy"
    );
    Ok(())
}

// The runtime stays silent (mock Silent) → deploy fails with a timeout,
// the cell is not registered. The orchestrator bounds the confirmation-wait on
// the DB mailbox with a deadline.
#[test_framework::test(worker_threads = 1)]
async fn deploy_runtime_silent_times_out() -> anyhow::Result<()> {
    // Arrange — a mock embedded runtime that consumes commands but never confirms
    let t = start_with_mock(short_init_orchestration(), DeployResponseMode::Silent).await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act — deploy an embedded-tagged cell the runtime will never confirm
    let err = assert_err!(
        sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
            .await,
        "deploy should fail when the runtime never confirms"
    );

    // Assert — DeploymentFailed with a Timeout for the cell, on the mock runtime
    let DeploymentError::DeploymentFailed(failures) = &err else {
        panic!("expected DeploymentFailed, got: {err:?}");
    };
    let failure = failures
        .iter()
        .find(|f| f.cell == to_sri(CELL_SRI))
        .unwrap_or_else(|| panic!("failure should name cell '{CELL_SRI}', got: {failures:?}"));
    assert_eq!(
        failure.runtime,
        t.mock.id(),
        "timeout failure should name the embedded runtime the cell was placed on"
    );
    assert!(
        matches!(failure.kind, CellFailureKind::Timeout),
        "expected a Timeout failure, got: {:?}",
        failure.kind
    );

    // Assert — the command was delivered (the runtime chose silence, the deploy
    // did not merely fail to reach it), but the cell is not registered
    assert!(
        t.mock.received_commands().iter().any(
            |c| matches!(c, DeploymentCommand::Deploy { sri, .. } if *sri == to_sri(CELL_SRI))
        ),
        "mock should have consumed the command before staying silent"
    );
    assert!(
        sorg.get_placement(&to_sri(CELL_SRI)).await?.is_none(),
        "cell should not be registered after a timed-out deploy"
    );
    Ok(())
}

// A linux exec and an embedded mock are both present and the class has
// both artifacts staged; an embedded-tagged cell lands on the mock, never the
// linux exec — routing is decided by the tag, not artifact availability.
#[test_framework::test(worker_threads = 1)]
async fn embedded_tag_routes_to_mock_not_linux() -> anyhow::Result<()> {
    // Arrange — orch+db, a linux exec distractor, and the embedded mock
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let _exec_linux = start_linux_exec(&t).await?;

    // Both artifacts available, so only the `embedded` tag can decide placement.
    let class = sorg
        .add_class(CELL_CLASS, vec![0x00, 0x61, 0x73, 0x6D], vec![])
        .await?;
    sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act — deploy an embedded-tagged cell
    sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
        .await?;

    // Assert — landed on the embedded mock, not the linux exec
    let entry = sorg
        .get_placement(&to_sri(CELL_SRI))
        .await?
        .context("cell should be registered after deploy")?;
    assert_eq!(
        super::assert_wasm_runtime_id(&entry),
        t.mock.id(),
        "embedded-tagged cell should land on the embedded mock, not the linux exec"
    );
    Ok(())
}

// An untagged cell whose class has a wasm binary but no AOT, with both a
// linux exec and an embedded mock present, lands on the linux exec — the
// embedded runtime is ruled out by the missing AOT, narrowing placement to the
// only runtime that can load the available artifact.
#[test_framework::test(worker_threads = 1)]
async fn artifact_narrows_untagged_cell_to_linux() -> anyhow::Result<()> {
    // Arrange — orch+db, a linux exec and an embedded mock; only the wasm staged.
    // A real wasm is built because the cell actually loads on the linux exec.
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let _exec_linux = start_linux_exec(&t).await?;
    let class = register_fixture_class_with(
        "../../tests/fixtures/dummy_cell",
        "embedded_routing",
        t.swarm.get_session(),
    )
    .await;

    // Act — deploy an untagged cell whose class only has a wasm artifact
    sorg.deploy_cells(deploy_request(vec![wasm_cell(CELL_SRI, class)]))
        .await?;

    // Assert — landed on the linux exec, not the embedded mock
    let entry = sorg
        .get_placement(&to_sri(CELL_SRI))
        .await?
        .context("cell should be registered after deploy")?;
    assert_ne!(
        super::assert_wasm_runtime_id(&entry),
        t.mock.id(),
        "untagged cell with only a wasm artifact should land on the linux exec, not the mock"
    );
    Ok(())
}

// An embedded runtime hosts a single cell. With one mock present, a
// first embedded cell deploys successfully; a second embedded cell is then
// infeasible — the only embedded runtime is at capacity — leaving the first cell
// untouched and the second unregistered.
#[test_framework::test(worker_threads = 1)]
async fn embedded_at_capacity_is_infeasible() -> anyhow::Result<()> {
    // Arrange — orch+db and a single embedded mock
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act 1 — a first embedded cell occupies the mock
    sorg.deploy_cells(DeployRequest::new(vec![
        embedded_cell("embedded-cell-first", class).with_app(Some("embedded_app_first".to_owned())),
    ]))
    .await?;

    // Act 2 — a second embedded cell has no free embedded runtime
    let err = assert_err!(
        sorg.deploy_cells(DeployRequest::new(vec![
            embedded_cell("embedded-cell-second", class)
                .with_app(Some("embedded_app_second".to_owned())),
        ]))
        .await,
        "second embedded cell should fail when the only embedded runtime is occupied"
    );

    // Assert — infeasible because the mock is at capacity
    let DeploymentError::Infeasible(cells) = &err else {
        panic!("expected Infeasible, got: {err:?}");
    };
    let cell = cells
        .iter()
        .find(|c| c.cell == to_sri("embedded-cell-second"))
        .unwrap_or_else(|| panic!("infeasibility should name the second cell, got: {cells:?}"));
    assert!(
        cell.rejections
            .iter()
            .any(|r| r.runtime == t.mock.id() && matches!(r.reason, RejectionReason::AtCapacity)),
        "expected the mock rejected as AtCapacity, got: {:?}",
        cell.rejections
    );

    // Assert — the first cell is untouched, the second is not registered
    let first = sorg
        .get_placement(&to_sri("embedded-cell-first"))
        .await?
        .context("first cell should remain registered")?;
    assert_eq!(
        super::assert_wasm_runtime_id(&first),
        t.mock.id(),
        "first cell should still be on the mock after the second deploy fails"
    );
    assert!(
        sorg.get_placement(&to_sri("embedded-cell-second"))
            .await?
            .is_none(),
        "second cell should not be registered after an infeasible deploy"
    );
    Ok(())
}

// Two embedded mocks are present; an app with two embedded cells places
// one cell on each — embedded cells do not consolidate onto a single runtime
// (each embedded runtime hosts a single cell), unlike untagged cells.
#[test_framework::test(worker_threads = 1)]
async fn embedded_cells_do_not_consolidate() -> anyhow::Result<()> {
    // Arrange — orch+db and two embedded mocks
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let mock_b = MockEmbeddedExec::spawn(
        Platform::Esp32c6,
        DeployResponseMode::ConfirmSuccess,
        t.group.get_zenoh_config(),
    )
    .await;
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act — deploy an app with two embedded cells
    sorg.deploy_cells(deploy_request(vec![
        embedded_cell("embedded-cell-a", class),
        embedded_cell("embedded-cell-b", class),
    ]))
    .await?;

    // Assert — the two cells landed on distinct runtimes, one per mock
    let node_a = super::assert_wasm_runtime_id(
        &sorg
            .get_placement(&to_sri("embedded-cell-a"))
            .await?
            .context("cell a should be registered")?,
    );
    let node_b = super::assert_wasm_runtime_id(
        &sorg
            .get_placement(&to_sri("embedded-cell-b"))
            .await?
            .context("cell b should be registered")?,
    );

    assert_ne!(
        node_a, node_b,
        "embedded cells should not consolidate onto a single runtime"
    );
    let mocks = [t.mock.id(), mock_b.id()];
    assert!(
        mocks.contains(&node_a) && mocks.contains(&node_b),
        "both cells should land on the embedded mocks, got {node_a} and {node_b}"
    );
    Ok(())
}

// Delete an app whose cell lives on an embedded runtime. The
// orchestrator should send a DeploymentCommand::Delete to the mock's mailbox
// (not a zenoh query), and the cell should be deregistered afterward.
#[test_framework::test(worker_threads = 1)]
async fn delete_embedded_cell() -> anyhow::Result<()> {
    // Arrange — deploy an embedded cell successfully
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;
    sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
        .await?;

    // Act — delete the application
    sorg.delete_application(APP_NAME).await?;

    // Assert — cell is deregistered and the mock received a Delete command
    assert!(
        sorg.get_placement(&to_sri(CELL_SRI)).await?.is_none(),
        "cell should be deregistered after deleting the application"
    );
    let expected_sri = to_sri(CELL_SRI);
    assert!(
        t.mock
            .received_commands()
            .iter()
            .any(|c| matches!(c, DeploymentCommand::Delete { sri } if *sri == expected_sri)),
        "mock should have received a Delete command for '{CELL_SRI}' during application deletion"
    );
    Ok(())
}

// The runtime goes offline after a successful deploy and never confirms the
// Delete command. Releasing the registry rows is the authoritative delete —
// the exec teardown is only the fast-path kill — so the delete still
// succeeds and the cell is deregistered; a silent runtime must not leave a
// corpse that blocks the SRI from redeployment.
#[test_framework::test(worker_threads = 1)]
async fn delete_runtime_silent_releases_rows() -> anyhow::Result<()> {
    // Arrange — deploy an embedded cell successfully
    let t = start_with_mock(
        short_init_orchestration(),
        DeployResponseMode::ConfirmSuccess,
    )
    .await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;
    sorg.deploy_cells(deploy_request(vec![embedded_cell(CELL_SRI, class)]))
        .await?;

    // Stop the mock — its poll task aborts, so the Delete command will be
    // written to the mailbox but never consumed or confirmed.
    t.mock.kill();

    // Act — delete the application; the runtime will never confirm deletion
    sorg.delete_application(APP_NAME).await?;

    // Assert — the cell is deregistered despite the silent runtime
    assert_none!(
        sorg.get_placement(&to_sri(CELL_SRI)).await?,
        "cell should be deregistered after deleting the application"
    );
    Ok(())
}

// When a multi-cell app deploy fails (one cell's runtime reports a
// failure), the orchestrator rolls back the successfully-deployed cells. For an
// embedded cell that was deployed successfully, the rollback should send a
// DeploymentCommand::Delete to its runtime's mailbox.
//
// Setup: an embedded mock (ConfirmSuccess) + a linux exec. The embedded cell
// (class with AOT) goes to the mock and succeeds; a linux cell (class with
// garbage wasm, no AOT) goes to the linux exec and fails at load time. The
// rollback should tear down the embedded cell via the mailbox.
#[test_framework::test(worker_threads = 1)]
async fn rollback_tears_down_embedded_cell() -> anyhow::Result<()> {
    // Arrange — an embedded mock and a linux exec; two different classes
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let _exec_linux = start_linux_exec(&t).await?;
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;
    let failing = sorg
        .add_class(FAILING_CLASS, vec![0xFF, 0xFF], vec![])
        .await?;

    // Act — deploy a two-cell app: one embedded (succeeds) + one linux (fails)
    let err = assert_err!(
        sorg.deploy_cells(deploy_request(vec![
            embedded_cell("cell-ok", class),
            wasm_cell("cell-fail", failing),
        ]))
        .await,
        "deploy should fail when the linux cell fails to load"
    );

    // Assert — DeploymentFailed
    assert!(
        matches!(&err, DeploymentError::DeploymentFailed(_)),
        "expected DeploymentFailed, got: {err:?}"
    );

    // Assert — neither cell is registered (rollback cleaned up the successful one)
    assert!(
        sorg.get_placement(&to_sri("cell-ok")).await?.is_none(),
        "successfully-deployed embedded cell should be deregistered after rollback"
    );
    assert!(
        sorg.get_placement(&to_sri("cell-fail")).await?.is_none(),
        "failed cell should not be registered"
    );

    // Assert — the mock received a Delete command (the rollback teardown)
    let expected_sri = to_sri("cell-ok");
    assert!(
        t.mock
            .received_commands()
            .iter()
            .any(|c| matches!(c, DeploymentCommand::Delete { sri } if *sri == expected_sri)),
        "mock should have received a Delete command for 'cell-ok' during rollback of the embedded cell"
    );
    Ok(())
}

// An embedded mock joins, registers in the exec registry, and then crashes
// (kill). The orchestrator's introspection plugin should detect the liveliness
// Delete and deregister the mock from the exec registry.
#[test_framework::test(worker_threads = 1)]
async fn embedded_leave_deregisters_exec() -> anyhow::Result<()> {
    // Arrange — orch+db and a mock embedded runtime with a short lease so
    // liveliness expiry is detected quickly after kill.
    let group = Overlay::new(&World::local()).new_multicast_group();
    let (swarm, _orch) = start_orchestrator(&group, Default::default()).await?;

    let mock_zid = ZenohId::from_str("aabbccdd00112233aabbccdd00112233")
        .map_err(|err| anyhow::anyhow!(err))?;
    let mut config = group.get_zenoh_config();
    config
        .set_id(Some(mock_zid))
        .map_err(|err| anyhow::anyhow!("failed to set the mock's zid: {err:?}"))?;
    config
        .insert_json5("transport/link/tx/lease", "1000")
        .map_err(|err| anyhow::anyhow!("failed to set the mock's lease: {err}"))?;
    config
        .insert_json5("transport/link/tx/keep_alive", "4")
        .map_err(|err| anyhow::anyhow!("failed to set the mock's keep-alive: {err}"))?;

    let mock = MockEmbeddedExec::spawn(
        Platform::Esp32c6,
        DeployResponseMode::ConfirmSuccess,
        config,
    )
    .await;

    // Assert — mock appears in the exec registry
    swarm
        .wait_for_runtime(&Platform::Esp32c6.get_tags(), Duration::from_secs(3))
        .await?;

    // Act — kill the mock (drops the zenoh session → liveliness Delete)
    let mock_id = mock.id();
    mock.kill();

    // Assert — mock is removed from the exec registry
    wait_for(
        Duration::from_secs(3),
        "the killed mock to leave the exec registry",
        || async {
            swarm
                .get_sorg()
                .list_registered_execs()
                .await
                .map(|execs| (!execs.iter().any(|exec| exec.id() == mock_id)).then_some(()))
        },
    )
    .await??;
    Ok(())
}

// Two embedded cells in one app request, but only one embedded runtime present.
// Both cells are trivially placed on the sole runtime (capacity = 1), which is
// a conflict the placement must detect and surface as PlacementConflicts rather
// than over-assigning the runtime.
#[test_framework::test(worker_threads = 1)]
async fn embedded_trivial_conflict_is_infeasible() -> anyhow::Result<()> {
    // Arrange — orch+db and a single embedded mock (empty)
    let t = start_with_mock(Default::default(), DeployResponseMode::ConfirmSuccess).await?;
    let sorg = t.swarm.get_sorg();
    let class = sorg.add_class_aot(CELL_CLASS, TARGET, vec![0xA0]).await?;

    // Act — deploy an app with two embedded cells competing for the single runtime
    let err = assert_err!(
        sorg.deploy_cells(deploy_request(vec![
            embedded_cell("embedded-cell-a", class),
            embedded_cell("embedded-cell-b", class),
        ]))
        .await,
        "deploying two embedded cells onto one runtime should fail"
    );

    // Assert — PlacementConflicts: the cells conflict over the single capacity-1 runtime
    assert_matches!(
        err,
        DeploymentError::PlacementConflicts,
        "expected PlacementConflicts"
    );

    // Assert — neither cell was registered
    assert_none!(
        sorg.get_placement(&to_sri("embedded-cell-a")).await?,
        "cell-a should not be registered after a placement conflict"
    );
    assert_none!(
        sorg.get_placement(&to_sri("embedded-cell-b")).await?,
        "cell-b should not be registered after a placement conflict"
    );
    Ok(())
}
