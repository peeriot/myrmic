//! Shared Signal Layer types - serialized across the host/WASM boundary.
//!
//! All types implement [`serde::Serialize`] / [`serde::Deserialize`] via
//! postcard so they can be written into tap slots on the embedded host and
//! decoded by WASM cells without any allocation.

#![no_std]

mod wire_type;

pub use wire_type::{WireType, fnv1a_32};

use serde::{Deserialize, Serialize};

/// Command payload for a digital on/off outlet (e.g. a relay or a GPIO driven
/// high/low). Written by a cell (or an in-layer step) into an outlet slot and
/// consumed by the backing driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigitalState {
    /// Desired energised state: `true` = on/asserted, `false` = off/deasserted.
    pub on: bool,
}

/// Command payload for a PWM outlet: a power gate plus a duty-cycle fraction
/// in `0.0..=1.0`.
///
/// `power` and `duty` travel in one write so they cannot disagree: a driver
/// clamps a requested duty to its configured range (a protective floor), so
/// `duty: 0.0` alone cannot express "off" on a device with a minimum duty —
/// the gate can, bypassing the floor.
///
/// The value carried here is only the *declared type* half of validation:
/// the backing PWM driver still has to clamp it to its allowed range and
/// honour its own protective limits before applying it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PwmDuty {
    /// Whether the channel is energized at all. `false` de-energizes the
    /// output regardless of `duty`, bypassing the driver's duty floor.
    pub power: bool,
    /// Duty cycle as a fraction of full scale, nominally `0.0..=1.0`, clamped
    /// to the driver's configured range when powered.
    pub duty: f32,
}

/// Fault reported by an output device on its error Event tap. Published only on
/// a real failure - a successful command write never emits a fault, and never
/// populates the status tap (status comes only from a real read-back).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutletFault {
    /// Applying a command to the device failed.
    WriteFailed,
    /// Reading the device's status back failed.
    ReadFailed,
}

/// What an output driver did with a command, returned from its `apply`.
///
/// Not a wire type: it never leaves the firmware. It lives here because this
/// is the one crate every output driver already depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The device is in the commanded state, including when it already was.
    Applied,
    /// A protective limit held the command back and the device did not move.
    /// The applying loop offers the same command again on the next tick.
    Held,
}

/// Arming state of an outlet, published on its reserved `<outlet>.arming`
/// Retained tap (opt-in per pipeline, like `<outlet>.error`).
///
/// Level, not edge: the consumer of a withdrawal is typically a replacement or
/// restarted cell that was not running when it happened, so the fact has to be
/// readable after the fact. Carries the device-declared inactivity period too,
/// because a cell is compiled with no knowledge of any pipeline — without it a
/// writer cannot deliberately choose a refresh rate that holds its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutletArming {
    /// `true` once a command reached the device; `false` before the first one
    /// did, and again once the retained command was withdrawn because no
    /// writer refreshed it within the inactivity period.
    pub armed: bool,
    /// The inactivity period (ms) the backing device declares: a writer that
    /// refreshes faster than this holds its position.
    pub inactivity_ms: u32,
}

/// Fired by a threshold step when the monitored value crosses its configured limit.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThresholdAlarm {
    /// The sample value that triggered the alarm.
    pub value: f32,
    /// The threshold that was crossed.
    pub threshold: f32,
}

/// Longest source id, in bytes, that a [`HealthEvent`] can carry. Pipeline
/// codegen refuses a pipeline whose source ids are longer.
pub const MAX_SOURCE_ID_LEN: usize = 32;

/// The `id` of a pipeline source, as written in the pipeline file.
pub type SourceId = heapless::String<MAX_SOURCE_ID_LEN>;

/// Name prefix of the retained health tap each source gets: the tap of source
/// `bme280` is `_signal_layer_health.bme280`.
pub const HEALTH_TAP_PREFIX: &str = "_signal_layer_health.";

/// Operational state reported by a driver source task.
///
/// A source starts [`Unknown`](DriverHealth::Unknown) and reports
/// [`Up`](DriverHealth::Up) only after a sample succeeded. None of the states
/// is terminal: a source task that drops to
/// [`Degraded`](DriverHealth::Degraded) or [`Down`](DriverHealth::Down) keeps
/// running and periodically re-runs the driver's `init()` to bring the sensor
/// back up, transitioning to [`Up`](DriverHealth::Up) once a sample succeeds again.
///
/// The current state of a source is retained on its own tap, named
/// [`HEALTH_TAP_PREFIX`] followed by the source id, with the time of the last
/// change as the tap timestamp. Every change is also emitted as a
/// [`HealthEvent`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DriverHealth {
    /// The driver is initialised and its last sample succeeded.
    Up,
    /// A sample returned an error. The source task re-runs `init()` to recover;
    /// while degraded the source's retained taps are cleared, so reads return
    /// no value rather than a stale one. A later successful sample transitions
    /// back to [`Up`](DriverHealth::Up).
    Degraded,
    /// Bring-up (`init()`) has not yet succeeded - at boot or after a failure.
    /// **Not terminal:** the source task keeps retrying `init()` and transitions
    /// to [`Up`](DriverHealth::Up) once the sensor responds and a sample succeeds.
    Down,
    /// The source has not been sampled yet, so nothing is known about it.
    Unknown,
}

/// Health transition event emitted on the `_signal_layer_health` tap.
///
/// Emitted on every state change of a source, including its first one out of
/// [`DriverHealth::Unknown`]. Events are queued, not retained: a reader that
/// starts later reads the current state from the source's retained health tap
/// instead (see [`DriverHealth`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthEvent {
    /// The `id` of the source that changed state, as written in the pipeline file.
    pub source: SourceId,
    /// The new health state of the source.
    pub state: DriverHealth,
}

impl HealthEvent {
    /// Longest postcard encoding of an event, in bytes: the length prefix and
    /// bytes of the longest source id, plus the state.
    pub const MAX_ENCODED_LEN: usize = 1 + MAX_SOURCE_ID_LEN + 1;

    /// The event for `source` entering `state`, or `None` if the id is longer
    /// than [`MAX_SOURCE_ID_LEN`].
    #[must_use]
    pub fn new(source: &str, state: DriverHealth) -> Option<Self> {
        Some(Self {
            source: SourceId::try_from(source).ok()?,
            state,
        })
    }
}

#[cfg(all(test, feature = "postcard"))]
mod tests {
    use super::*;

    #[test]
    fn a_health_event_carries_the_source_id() {
        let event = HealthEvent::new("bme280", DriverHealth::Down).unwrap();
        let mut buf = [0u8; HealthEvent::MAX_ENCODED_LEN];
        let bytes = postcard::to_slice(&event, &mut buf).unwrap();
        let decoded: HealthEvent = postcard::from_bytes(bytes).unwrap();
        assert_eq!(decoded.source.as_str(), "bme280");
        assert_eq!(decoded.state, DriverHealth::Down);
    }

    #[test]
    fn the_longest_source_id_encodes_within_the_stated_bound() {
        let id = "s".repeat(MAX_SOURCE_ID_LEN);
        let event = HealthEvent::new(&id, DriverHealth::Unknown).unwrap();
        let mut buf = [0u8; HealthEvent::MAX_ENCODED_LEN];
        let bytes = postcard::to_slice(&event, &mut buf).unwrap();
        assert_eq!(bytes.len(), HealthEvent::MAX_ENCODED_LEN);
    }

    #[test]
    fn a_source_id_over_the_limit_makes_no_event() {
        let id = "s".repeat(MAX_SOURCE_ID_LEN + 1);
        assert_eq!(HealthEvent::new(&id, DriverHealth::Up), None);
    }

    #[test]
    fn existing_states_keep_their_wire_index() {
        let mut buf = [0u8; 1];
        for (state, index) in [
            (DriverHealth::Up, 0u8),
            (DriverHealth::Degraded, 1),
            (DriverHealth::Down, 2),
            (DriverHealth::Unknown, 3),
        ] {
            assert_eq!(postcard::to_slice(&state, &mut buf).unwrap(), &[index]);
        }
    }
}
