//! A trap or panic in a handler is a crash: the incarnation ends, a root's
//! restart policy decides, and the command it was handling stays in the
//! mailbox for the next incarnation. A handler that returns an error is not
//! one: the cell keeps running in the same incarnation.

use std::time::Duration;

use anyhow::Context as _;
use cell_protocol::{BlobHash, scope_of_cell};
use sorg_common::{
    CellConfig, CellDeployment, DeployRequest, LostReason, RestartPolicy, RestartType, root_death,
    root_restart,
};
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::{SorgExt, Swarm},
    wait::{DEFAULT_POLL_INTERVAL, wait_for, wait_until},
};

use super::restart::{RESTART_WAIT, placement_gen};
use crate::integration::to_sri;

const CRASH: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-crash-logic",
    name: "crash",
};
const CRASH_SRI: &str = "crash_cell";
// `Kv::new("crash")` stores `"crash/<key>"`.
const INCARNATION_KEY: &str = "crash/incarnation";
const HANDLED_KEY: &str = "crash/handled";
const PANIC_ONCE_KEY: &str = "crash/panic_once";
const CRASHED_WRITE_KEY: &str = "crash/crashed_write";

/// How long a handled command takes to show in the db.
const HANDLE_WAIT: Duration = Duration::from_secs(10);

/// How long the markers take behind a failing event: the event is tried three times, one mailbox
/// poll interval (5 s, give or take 20%) apart, before the next message runs.
const RETRIED_WAIT: Duration = Duration::from_secs(25);

/// Deploys the crash cell as a root under `restart_type`, 200 ms between
/// restarts.
async fn deploy_root(
    swarm: &Swarm,
    class: BlobHash,
    restart_type: RestartType,
) -> anyhow::Result<()> {
    let sorg = swarm.get_sorg();
    let restart = RestartPolicy {
        restart_type,
        delay_ms: 200,
        ..RestartPolicy::default()
    };
    let deployment =
        CellDeployment::new(to_sri(CRASH_SRI), CellConfig::Wasm { class }).with_restart(restart);
    sorg.deploy_cells(DeployRequest::new(vec![deployment]))
        .await?;
    Ok(())
}

/// An `i32` the crash cell stored under `key`, or `None` while it hasn't.
async fn get_stored(swarm: &Swarm, key: &str) -> anyhow::Result<Option<i32>> {
    let raw = swarm
        .get_db()
        .get(scope_of_cell(to_sri(CRASH_SRI)), key)
        .await?;
    Ok(raw.map(|raw| postcard::from_bytes(&raw)).transpose()?)
}

/// Waits up to `timeout` until the crash cell stored `want` under `key`.
async fn wait_for_stored(
    swarm: &Swarm,
    key: &str,
    want: i32,
    timeout: Duration,
) -> anyhow::Result<()> {
    wait_for(
        timeout,
        &format!("the crash cell to store {want} under {key}"),
        || async {
            get_stored(swarm, key)
                .await
                .map(|stored| (stored == Some(want)).then_some(()))
        },
    )
    .await??;
    Ok(())
}

// A command, event and timer handler that return an error leave the cell
// running: a later command is handled by the same incarnation and the root is
// not restarted, although its policy would restart it after a crash.
#[test_framework::test(worker_threads = 1)]
async fn handler_crash_returned_errors_keep_the_cell_running() -> anyhow::Result<()> {
    // Arrange - the crash cell as a root that a crash would restart
    let t = start_cell_node([CRASH]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = to_sri(CRASH_SRI);
    deploy_root(&t.swarm, t.classes[0], RestartType::OnError).await?;
    wait_for_stored(&t.swarm, INCARNATION_KEY, 1, HANDLE_WAIT)
        .await
        .context("crash cell did not initialise")?;
    let first_gen = placement_gen(t.swarm.get_session(), sri)
        .await
        .context("crash root is placed")?;

    // Act - a failing command, event and timer tick, each followed by a
    // succeeding marker that counts; one handler runs at a time.
    sorg.send(CRASH_SRI, "fail", None).await?;
    sorg.send(CRASH_SRI, "bump", None).await?;
    sorg.publish_cell_event("fail_evt", Some(vec![])).await?;
    sorg.publish_cell_event("mark_evt", Some(vec![])).await?;
    sorg.send(CRASH_SRI, "arm_fail_timer", None).await?;

    // Assert - the three markers ran in the first incarnation, which kept running
    wait_for_stored(&t.swarm, HANDLED_KEY, 3, RETRIED_WAIT)
        .await
        .context("the cell stopped handling messages after a returned error")?;
    assert_eq!(
        get_stored(&t.swarm, INCARNATION_KEY).await?,
        Some(1),
        "a returned error must not end the incarnation"
    );
    assert_eq!(
        placement_gen(t.swarm.get_session(), sri).await,
        Some(first_gen),
        "a returned error must not replace the instance"
    );
    Ok(())
}

// A panic in a command handler of an `on-error` root is a crash: a `Crashed`
// root death is recorded, the root comes back as a new instance (init runs
// again), and the command that crashed it is delivered to that instance. The
// crashed attempt's write is rolled back.
#[test_framework::test(worker_threads = 1)]
async fn handler_crash_on_error_root_restarts_and_gets_the_command_again() -> anyhow::Result<()> {
    // Arrange
    let t = start_cell_node([CRASH]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = to_sri(CRASH_SRI);
    deploy_root(&t.swarm, t.classes[0], RestartType::OnError).await?;
    wait_for_stored(&t.swarm, INCARNATION_KEY, 1, HANDLE_WAIT)
        .await
        .context("crash cell did not initialise")?;
    let session = t.swarm.get_session();
    let first_gen = placement_gen(session, sri)
        .await
        .context("crash root is placed")?;

    // Act - a command that panics while the incarnation counter is 1
    sorg.send(CRASH_SRI, "panic_once", None).await?;

    // Assert I - the root died as a crash. The record lingers until the exec
    // released the placement and the leader acted on it, so polling sees it.
    assert!(
        wait_until(RESTART_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            root_death::list(session).await.is_ok_and(|deaths| {
                deaths
                    .iter()
                    .any(|death| death.sri == sri && death.reason == LostReason::Crashed)
            })
        })
        .await,
        "no Crashed root death was recorded for the panicking root"
    );

    // Assert II - restarted as a new instance whose init ran again
    assert!(
        wait_until(RESTART_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            placement_gen(session, sri)
                .await
                .is_some_and(|gen_id| gen_id > first_gen)
        })
        .await,
        "the crashed root was not re-placed at a newer generation"
    );
    wait_for_stored(&t.swarm, INCARNATION_KEY, 2, RESTART_WAIT)
        .await
        .context("the restarted root did not run init again")?;

    // Assert III - the crashing command reached the new incarnation, and the
    // crashed attempt left nothing behind
    wait_for_stored(&t.swarm, PANIC_ONCE_KEY, 2, HANDLE_WAIT)
        .await
        .context("the command that crashed the root was not delivered to the new incarnation")?;
    assert_eq!(
        get_stored(&t.swarm, CRASHED_WRITE_KEY).await?,
        None,
        "a write from the crashed attempt is visible"
    );
    Ok(())
}

// A `never` root that panics in a command handler stays down; deployed again
// under the same name, the new incarnation receives the command that crashed
// the first one.
#[test_framework::test(worker_threads = 1)]
async fn handler_crash_never_root_stays_down_and_a_redeploy_gets_the_command() -> anyhow::Result<()>
{
    // Arrange
    let t = start_cell_node([CRASH]).await?;
    let sorg = t.swarm.get_sorg();
    deploy_root(&t.swarm, t.classes[0], RestartType::Never).await?;
    wait_for_stored(&t.swarm, INCARNATION_KEY, 1, HANDLE_WAIT)
        .await
        .context("crash cell did not initialise")?;

    // Act I - a command that panics while the incarnation counter is 1
    sorg.send(CRASH_SRI, "panic_once", None).await?;

    // Assert I - the root ended: the exec released its placement, there is no
    // spec to restart it from, and no second init ran
    let sri = to_sri(CRASH_SRI);
    assert!(
        wait_until(RESTART_WAIT, DEFAULT_POLL_INTERVAL, || async move {
            sorg.placement_exists(&sri)
                .await
                .is_ok_and(|exists| !exists)
        })
        .await,
        "the root kept running after a handler panic"
    );
    assert!(
        root_restart::list_specs(t.swarm.get_session())
            .await?
            .is_empty(),
        "a never root has no restart spec"
    );
    assert_eq!(
        get_stored(&t.swarm, INCARNATION_KEY).await?,
        Some(1),
        "a never root must not be restarted"
    );

    // Act II - deploy it again under the same name
    sorg.deploy_by_name("crash.wasm", CRASH_SRI).await?;

    // Assert II - the new incarnation gets the command that crashed the first
    wait_for_stored(&t.swarm, INCARNATION_KEY, 2, HANDLE_WAIT)
        .await
        .context("the redeployed root did not initialise")?;
    wait_for_stored(&t.swarm, PANIC_ONCE_KEY, 2, HANDLE_WAIT)
        .await
        .context(
            "the command that crashed the root was not delivered to the redeployed incarnation",
        )?;
    assert_eq!(
        get_stored(&t.swarm, CRASHED_WRITE_KEY).await?,
        None,
        "a write from the crashed attempt is visible"
    );
    Ok(())
}

// A panic in an event handler is a crash. Under `on-error` only an abnormal
// death restarts a root, and on a live node with no spawn or stop that is
// `Crashed`, so a second init proves the reason. The event is not delivered
// again, so the restarted root stays up.
#[test_framework::test(worker_threads = 1)]
async fn handler_crash_event_handler_panic_crashes_the_root() -> anyhow::Result<()> {
    // Arrange
    let t = start_cell_node([CRASH]).await?;
    let sorg = t.swarm.get_sorg();
    deploy_root(&t.swarm, t.classes[0], RestartType::OnError).await?;
    wait_for_stored(&t.swarm, INCARNATION_KEY, 1, HANDLE_WAIT)
        .await
        .context("crash cell did not initialise")?;

    // Act - an event whose handler panics
    sorg.publish_cell_event("crash_evt", Some(vec![])).await?;

    // Assert - the root crashed and was restarted
    wait_for_stored(&t.swarm, INCARNATION_KEY, 2, RESTART_WAIT)
        .await
        .context("an event-handler panic did not crash and restart the root")?;
    Ok(())
}

// A panic in a timer tick is a crash, observed the same way. Timers die with
// the incarnation, so the restarted root does not tick again.
#[test_framework::test(worker_threads = 1)]
async fn handler_crash_timer_handler_panic_crashes_the_root() -> anyhow::Result<()> {
    // Arrange
    let t = start_cell_node([CRASH]).await?;
    let sorg = t.swarm.get_sorg();
    deploy_root(&t.swarm, t.classes[0], RestartType::OnError).await?;
    wait_for_stored(&t.swarm, INCARNATION_KEY, 1, HANDLE_WAIT)
        .await
        .context("crash cell did not initialise")?;

    // Act - arm a timer whose tick panics 100 ms later
    sorg.send(CRASH_SRI, "arm_panic_timer", None).await?;

    // Assert - the root crashed and was restarted
    wait_for_stored(&t.swarm, INCARNATION_KEY, 2, RESTART_WAIT)
        .await
        .context("a timer-handler panic did not crash and restart the root")?;
    Ok(())
}
