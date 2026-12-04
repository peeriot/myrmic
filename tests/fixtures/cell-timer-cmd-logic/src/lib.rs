//! Example cell that creates and cancels timers via commands.
//! Used by the timer integration tests.

#![no_std]

use core::time::Duration;

use myrmic_sdk::db::tree::Kv;
use myrmic_sdk::{
    Callback, EventPublishRequest, JsonValue, Metadata, Result, TimerHandle, publish, publish_event,
};

// Persist the active handle so `cancel_timer` can reload it in a later command
// invocation — a dropped `TimerHandle` keeps ticking on the host.
const TIMERS: Kv<TimerHandle> = Kv::new("timers");
const HANDLE_KEY: &str = "active";

// `cancel_timer` reports its outcome on this event: `b"ok"` on a successful cancel, `b"err"` when
// there is no active handle or the host rejects the cancel (e.g. an already-expired one-shot).
// Commands are fire-and-forget, so this event is the only way the host observes the result.
const CANCEL_RESULT_EVENT: &str = "timer_cancel_result";

// `start_periodic` and `start_invalid` report whether the host created their timer on this
// event, with the same payloads: `b"ok"`, or `b"err"` when the host refused (e.g. the cell's
// timer limit is reached, or the target export doesn't exist). They publish the refusal and
// return `Ok`: returning the error would roll the handler back, the event with it.
const START_RESULT_EVENT: &str = "timer_start_result";

#[myrmic_sdk::init]
fn init(_md: Metadata) -> Result<()> {
    Ok(())
}

/// Creates a periodic timer (period: 200ms, immediate start, infinite), reporting the outcome on
/// [`START_RESULT_EVENT`].
#[myrmic_sdk::cmd]
fn start_periodic(_md: Metadata) -> Result<()> {
    let built = myrmic_sdk::interval(Callback::of::<tick>(), Duration::from_millis(200)).build();
    if let Ok(handle) = &built {
        TIMERS.put(HANDLE_KEY, handle)?;
    }
    publish_outcome(START_RESULT_EVENT, built.is_ok())
}

/// Creates a delayed one-shot (delay: 500ms).
#[myrmic_sdk::cmd]
fn start_delayed(_md: Metadata) -> Result<()> {
    let handle = myrmic_sdk::delay(Callback::of::<tick>(), Duration::from_millis(500)).build()?;
    TIMERS.put(HANDLE_KEY, &handle)?;
    Ok(())
}

/// Creates a periodic timer with count=3 (period: 200ms).
#[myrmic_sdk::cmd]
fn start_counted(_md: Metadata) -> Result<()> {
    let handle = myrmic_sdk::interval(Callback::of::<tick>(), Duration::from_millis(200))
        .count(3)
        .build()?;
    TIMERS.put(HANDLE_KEY, &handle)?;
    Ok(())
}

/// Cancels the currently active timer, publishing the outcome on the
/// [`CANCEL_RESULT_EVENT`] event so the host can observe success vs. failure.
#[myrmic_sdk::cmd]
fn cancel_timer(_md: Metadata) -> Result<()> {
    let cancelled = match TIMERS.get(HANDLE_KEY)? {
        Some(handle) => {
            TIMERS.delete(HANDLE_KEY)?;
            handle.cancel().is_ok()
        }
        None => false,
    };

    publish_outcome(CANCEL_RESULT_EVENT, cancelled)
}

/// Creates a periodic timer with an initial delay (delay: 300ms, period: 200ms).
#[myrmic_sdk::cmd]
fn start_delayed_periodic(_md: Metadata) -> Result<()> {
    let handle = myrmic_sdk::interval_at(
        Callback::of::<tick>(),
        Duration::from_millis(300),
        Duration::from_millis(200),
    )
    .build()?;
    TIMERS.put(HANDLE_KEY, &handle)?;
    Ok(())
}

/// Tries to create a timer with a non-existent export name, reporting the outcome on
/// [`START_RESULT_EVENT`].
#[myrmic_sdk::cmd]
fn start_invalid(_md: Metadata) -> Result<()> {
    let built = myrmic_sdk::interval(
        Callback::to("nonexistent_export")?,
        Duration::from_millis(200),
    )
    .build();
    publish_outcome(START_RESULT_EVENT, built.is_ok())
}

/// Publish on `event` whether an operation succeeded: `b"ok"` or `b"err"`.
fn publish_outcome(event: &str, succeeded: bool) -> Result<()> {
    let outcome: &[u8] = if succeeded { b"ok" } else { b"err" };
    publish_event(&EventPublishRequest {
        event: event.try_into()?,
        payload: Some(outcome.to_vec()),
    })?;
    Ok(())
}

/// The timer target invoked by every timer above. Timers invoke a `#[cmd]`
/// handler via `Callback`, so this is a command, not a bare export. Publishes a
/// `timer_tick` event carrying the cell's `uptime()` in milliseconds.
#[myrmic_sdk::cmd]
fn tick(_md: Metadata) -> Result<()> {
    let uptime = myrmic_sdk::uptime().map_err(|_| "uptime failed")?;
    let stamp_ms = u64::try_from(uptime.as_millis()).map_err(|_| "uptime overflow")?;
    publish("timer_tick", &JsonValue::from(stamp_ms))?;
    Ok(())
}
