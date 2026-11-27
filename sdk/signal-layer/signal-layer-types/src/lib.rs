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

/// Operational state reported by a driver source task.
///
/// None of these states is terminal: a source task that drops to
/// [`Degraded`](DriverHealth::Degraded) or [`Down`](DriverHealth::Down) keeps
/// running and periodically re-runs the driver's `init()` to bring the sensor
/// back up, transitioning to [`Up`](DriverHealth::Up) once a sample succeeds again.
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
}

/// Health transition event emitted on the `_signal_layer_health` tap.
///
/// Emitted only on state changes - a driver that stays [`DriverHealth::Up`] produces
/// no events. Consumers can reconstruct the current health of each source by
/// tracking the most recent event per [`source`](HealthEvent::source) index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthEvent {
    /// Zero-based index of the source task that changed state, matching the
    /// order in which sources are listed in the pipeline YAML.
    pub source: u8,
    /// The new health state of the source.
    pub state: DriverHealth,
}
