use std::time::Duration;

use anyhow::Context as _;
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::SorgExt,
};

use super::mean_tick_gap_ms;

const PERIODIC_MACRO: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-periodic-macro-logic",
    name: "periodic_macro",
};
const PERIODIC_SRI: &str = "periodic_macro_cell";
const PERIODIC_CLASS: &str = "periodic_macro.wasm";
const TICK_EVENT: &str = "timer_tick";

const PERIODIC_FIXED_DELAY: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-periodic-fixed-delay-logic",
    name: "periodic_fixed_delay",
};
const FIXED_DELAY_SRI: &str = "periodic_fixed_delay_cell";
const FIXED_DELAY_CLASS: &str = "periodic_fixed_delay.wasm";
const FIXED_DELAY_EVENT: &str = "fixed_delay_tick";
/// Period of the fixture's fixed-delay `interval`.
const PERIOD_MS: u64 = 200;

/// Smoke test: cell defines a periodic method with `#[periodic(every = "200ms")]`,
/// timer auto-starts in init, test receives at least one event.
#[test_framework::test(worker_threads = 1)]
async fn periodic_macro_emits_events() -> anyhow::Result<()> {
    let t = start_cell_node([PERIODIC_MACRO]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name(PERIODIC_CLASS, PERIODIC_SRI).await?;

    let received = tokio::time::timeout(Duration::from_secs(2), event_queue.receive())
        .await
        .context("timed out waiting for tick event — tick export may not be registered")??;
    assert!(!received.is_empty(), "tick event should have a payload");
    Ok(())
}

/// The mean gap between consecutive ticks, stamped in the cell, respects the configured period.
#[test_framework::test(worker_threads = 1)]
async fn periodic_macro_respects_period() -> anyhow::Result<()> {
    let t = start_cell_node([PERIODIC_MACRO]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name(PERIODIC_CLASS, PERIODIC_SRI).await?;

    // Drain all events during the setup
    tokio::time::timeout(Duration::from_secs(2), event_queue.drain())
        .await
        .context("timed out waiting for first tick event — tick export may not be registered")??;

    // Mean gap over 5 periods, from the stamps the cell put into the ticks
    let gap_ms = mean_tick_gap_ms(&mut event_queue, 5).await?;
    assert!(
        (100..=400).contains(&gap_ms),
        "expected mean gap ~200ms, got {gap_ms}ms"
    );

    Ok(())
}

/// With `.fixed_delay()` the next tick must not start until the previous handler returned.
///
/// The cell's timer has a 200ms period and a handler that waits 300ms; every tick publishes
/// `[entry_us, prev_exit_us]`, its own entry stamp and the previous handler's exit stamp,
/// taken as the handler's last statement. Under fixed-delay the period only starts counting
/// once the handler returned, so each tick enters at least `PERIOD_MS` after the previous
/// one exited. Under fixed-rate the ticks pile up in the inbox and the next one enters right
/// after the previous exit, a gap below `PERIOD_MS`. Slowness can only widen the gap; a stalled
/// timer trips the 10s receive timeout.
#[test_framework::test(worker_threads = 1)]
async fn fixed_delay_defers_next_tick_until_handler_returns() -> anyhow::Result<()> {
    test_framework::enable_test_logging("info");
    let t = start_cell_node([PERIODIC_FIXED_DELAY]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe(FIXED_DELAY_EVENT).await?;

    sorg.deploy_by_name(FIXED_DELAY_CLASS, FIXED_DELAY_SRI)
        .await?;

    for i in 0..4 {
        let payload = tokio::time::timeout(Duration::from_secs(10), event_queue.receive())
            .await
            .with_context(|| format!("timed out waiting for fixed-delay tick {i}"))?
            .with_context(|| format!("error receiving fixed-delay tick {i}"))?;
        let [entry_us, prev_exit_us]: [u64; 2] =
            serde_json::from_slice(&payload).context("tick payload is [entry_us, prev_exit_us]")?;

        // The first tick has no previous exit; the fixture reports 0 for it.
        if prev_exit_us == 0 {
            assert_eq!(i, 0, "tick {i}: previous exit stamp is missing");
            continue;
        }
        let gap_us = entry_us
            .checked_sub(prev_exit_us)
            .expect("a tick must not enter before the previous one exited");
        assert!(
            gap_us >= PERIOD_MS * 1000,
            "tick {i}: entered {gap_us}us after the previous tick exited, expected at \
             least {PERIOD_MS}ms - ticks appear to be piling up (fixed-rate behaviour)"
        );
    }
    Ok(())
}

/// Fixed-delay and fixed-rate cells running concurrently do not interfere.
///
/// Deploys a standard periodic cell (200ms fixed-rate) alongside the fixed-delay cell
/// (200ms period, 300ms handler) and asserts both continue to emit events.
#[test_framework::test(worker_threads = 1)]
async fn fixed_delay_does_not_starve_other_timers() -> anyhow::Result<()> {
    test_framework::enable_test_logging("info");
    let t = start_cell_node([PERIODIC_FIXED_DELAY, PERIODIC_MACRO]).await?;
    let sorg = t.swarm.get_sorg();
    let mut fixed_delay_events = sorg.subscribe(FIXED_DELAY_EVENT).await?;
    let mut fixed_rate_events = sorg.subscribe(TICK_EVENT).await?;

    sorg.deploy_by_name(FIXED_DELAY_CLASS, FIXED_DELAY_SRI)
        .await?;
    sorg.deploy_by_name(PERIODIC_CLASS, PERIODIC_SRI).await?;

    // Both cells must emit at least two events each within a generous window.
    for _ in 0..2 {
        tokio::time::timeout(Duration::from_secs(10), fixed_delay_events.receive())
            .await
            .context(
                "timed out waiting for fixed-delay event — fixed-rate cell may be starving it",
            )?
            .context("error receiving fixed-delay event")?;
        tokio::time::timeout(Duration::from_secs(10), fixed_rate_events.receive())
            .await
            .context(
                "timed out waiting for fixed-rate event — fixed-delay cell may be starving it",
            )?
            .context("error receiving fixed-rate event")?;
    }
    Ok(())
}
