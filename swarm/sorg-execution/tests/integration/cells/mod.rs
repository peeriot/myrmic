mod events;
mod handler_crash;
mod init;
mod limits;
mod macros;
mod oob_host_call;
mod periodic;
mod runtime;
mod sorg_client;
mod spawning;
mod telemetry;
mod timers;

use std::time::Duration;

use ::sorg_client::EventQueue;
use anyhow::Context as _;

use test_framework::setup::Fixture;

/// the room cell: keeps a temperature, publishes it on the `temperature` event
const ROOM: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-room-logic",
    name: "room",
};

/// Receives `periods + 1` ticks whose payload is the cell's `uptime()` in
/// milliseconds and returns the mean gap between them. The stamps are taken in
/// the cell, so event-delivery jitter between cell and test does not reach the
/// result, and averaging divides the dispatch jitter of the end ticks.
///
/// The per-receive timeout of 10s is above the 5s event poll backstop of the client.
///
/// # Errors
///
/// Fails when `periods` is zero, a tick does not arrive in time, or a payload is not an uptime
/// stamp.
async fn mean_tick_gap_ms(queue: &mut EventQueue, periods: u64) -> anyhow::Result<u64> {
    anyhow::ensure!(periods > 0, "the mean gap needs at least one period");

    let mut min = u64::MAX;
    let mut max = u64::MIN;
    for i in 0..=periods {
        let payload = tokio::time::timeout(Duration::from_secs(10), queue.receive())
            .await
            .with_context(|| format!("timed out waiting for tick {i}"))?
            .with_context(|| format!("error receiving tick {i}"))?;
        let stamp: u64 = serde_json::from_slice(&payload)
            .with_context(|| format!("tick {i} payload is not an uptime stamp in ms"))?;
        min = min.min(stamp);
        max = max.max(stamp);
    }

    Ok((max - min) / periods)
}
