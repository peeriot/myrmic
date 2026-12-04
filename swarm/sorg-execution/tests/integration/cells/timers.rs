use std::time::Duration;

use claims::assert_none;
use sorg_execution::MAX_TIMERS;
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::SorgExt,
};

use super::mean_tick_gap_ms;

const TIMER_INIT: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-timer-init-logic",
    name: "timer_init",
};
const TIMER_CMD: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-timer-cmd-logic",
    name: "timer_cmd",
};
const TIMER_INIT_SRI: &str = "timer_init_cell";
const TIMER_CMD_SRI: &str = "timer_cmd_cell";
const TICK_EVENT: &str = "timer_tick";
/// the timer cell reports on it whether the host created a timer: `b"ok"` or `b"err"`
const START_RESULT_EVENT: &str = "timer_start_result";
/// the timer cell reports on it whether a cancel succeeded: `b"ok"` or `b"err"`
const CANCEL_RESULT_EVENT: &str = "timer_cancel_result";

/// Smoke test: cell sets up a periodic timer in init, test receives at least one event.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_init_smoke() -> anyhow::Result<()> {
    // Arrange - build the init-based timer cell and deploy it
    let t = start_cell_node([TIMER_INIT]).await?;
    let sorg = t.swarm.get_sorg();

    // Subscribe before loading the cell
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_init.wasm", TIMER_INIT_SRI)
        .await?;

    // Assert - we should receive at least one tick event
    let received = event_queue.receive().await?;
    assert!(!received.is_empty(), "tick event should have a payload");
    Ok(())
}

/// Cell creates a periodic timer in response to a command. Test receives multiple events.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_periodic_via_command() -> anyhow::Result<()> {
    // Arrange - build and deploy the command-driven timer cell
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act - command the cell to start a periodic timer
    sorg.send(TIMER_CMD_SRI, "start_periodic", None).await?;

    // Assert - receive at least two events to confirm periodicity
    let first = event_queue.receive().await?;
    assert!(!first.is_empty());
    let second = event_queue.receive().await?;
    assert!(!second.is_empty());
    Ok(())
}

/// Cell creates a periodic timer. The mean gap between ticks, stamped in the cell, respects the configured period.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_respects_period() -> anyhow::Result<()> {
    // Arrange - build and deploy the command-driven timer cell
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act - start a periodic timer (period: 200ms) and measure gaps
    sorg.send(TIMER_CMD_SRI, "start_periodic", None).await?;

    // Discard the first event (timing of first tick may include setup overhead)
    event_queue.receive().await?;

    // Assert - mean gap over 5 periods, stamped in the cell, is close to 200ms
    let gap_ms = mean_tick_gap_ms(&mut event_queue, 5).await?;
    assert!(
        (100..=400).contains(&gap_ms),
        "expected mean gap ~200ms, got {gap_ms}ms"
    );

    Ok(())
}

/// Cell creates a delayed one-shot. Event is not emitted immediately, arrives after delay.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_delayed_one_shot() -> anyhow::Result<()> {
    // Arrange - build and deploy the command-driven timer cell
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act - command the cell to start a delayed one-shot (delay: 500ms)
    sorg.send(TIMER_CMD_SRI, "start_delayed", None).await?;

    // Assert I - no event should be available shortly after triggering (delay is 500ms)
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_none!(event_queue.try_receive().await?);

    // Assert II - event should arrive after the delay
    let received = event_queue.receive().await?;
    assert!(!received.is_empty(), "delayed event should have a payload");
    Ok(())
}

/// Cell creates a periodic timer with count=3. Exactly 3 events are received.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_finite_count() -> anyhow::Result<()> {
    // Arrange - build and deploy the command-driven timer cell
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act - command the cell to start a timer with count=3, period=200ms
    sorg.send(TIMER_CMD_SRI, "start_counted", None).await?;

    // Assert I - receive exactly 3 events
    for i in 0..3 {
        let received = event_queue.receive().await?;
        assert!(!received.is_empty(), "tick {i} should have a payload");
    }

    // Assert II - no more events after that
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_none!(event_queue.try_receive().await?);
    Ok(())
}

/// Cell creates a periodic timer, then cancels it via a second command. Events stop.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_cancellation() -> anyhow::Result<()> {
    // Arrange - build and deploy the command-driven timer cell
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act I - start a periodic timer and confirm it's ticking
    sorg.send(TIMER_CMD_SRI, "start_periodic", None).await?;

    // Act II - cancel the timer
    sorg.send(TIMER_CMD_SRI, "cancel_timer", None).await?;

    // The test is set to start a 200ms periodic timer.
    // So, 16 events is 200ms * 32 = 6_400ms, so as long as this test doesn't run for longer than that, we're fine,
    // and we just drained the event queue.
    let received = event_queue.receive_batch(32).await?;
    assert!(!received.is_empty());

    // Assert - no more events after cancellation
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_none!(event_queue.try_receive().await?);
    Ok(())
}

/// Cell creates a periodic timer with an initial delay via `interval_at`.
/// No event during the delay, then periodic events after.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_delayed_periodic() -> anyhow::Result<()> {
    // Arrange
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act - start a delayed periodic timer (delay: 300ms, period: 200ms)
    sorg.send(TIMER_CMD_SRI, "start_delayed_periodic", None)
        .await?;

    // Assert I - Wait until the first event
    // drain it as well.
    let events = event_queue.receive_batch(16).await?;
    assert!(!events.is_empty());

    // Assert II - a second event arrives (proving it's periodic, not one-shot)
    let events = event_queue.receive_batch(16).await?;
    assert!(!events.is_empty());
    Ok(())
}

/// Cell hits the per-cell timer limit: the creation past it is refused. After cancelling one,
/// creation succeeds again.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_limit_exceeded() -> anyhow::Result<()> {
    // Arrange
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut start_results = sorg.subscribe(START_RESULT_EVENT).await?;
    let mut cancel_results = sorg.subscribe(CANCEL_RESULT_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act I - create timers up to the limit, all should succeed
    for i in 0..MAX_TIMERS {
        sorg.send(TIMER_CMD_SRI, "start_periodic", None).await?;
        assert_eq!(start_results.receive().await?, b"ok", "timer {i}");
    }

    // Assert I - the one past the limit is refused
    sorg.send(TIMER_CMD_SRI, "start_periodic", None).await?;
    assert_eq!(start_results.receive().await?, b"err");

    // Act II - cancel one timer to free a slot
    sorg.send(TIMER_CMD_SRI, "cancel_timer", None).await?;
    assert_eq!(cancel_results.receive().await?, b"ok");

    // Assert II - creating a new timer should succeed again
    sorg.send(TIMER_CMD_SRI, "start_periodic", None).await?;
    assert_eq!(start_results.receive().await?, b"ok");
    Ok(())
}

/// Cell tries to create a timer with a non-existent export name. The host refuses it.
#[test_framework::test(worker_threads = 1)]
pub async fn timer_invalid_export_errors() -> anyhow::Result<()> {
    // Arrange - build and deploy the command-driven timer cell
    let t = start_cell_node([TIMER_CMD]).await?;
    let sorg = t.swarm.get_sorg();
    let mut start_results = sorg.subscribe(START_RESULT_EVENT).await?;

    sorg.deploy_by_name("timer_cmd.wasm", TIMER_CMD_SRI).await?;

    // Act - command the cell to create a timer with an invalid export name
    sorg.send(TIMER_CMD_SRI, "start_invalid", None).await?;

    // Assert - the host refused the timer
    assert_eq!(start_results.receive().await?, b"err");
    Ok(())
}
