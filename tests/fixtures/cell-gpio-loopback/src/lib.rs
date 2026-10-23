//! GPIO client for the GPIO hardware-in-the-loop tests.
//!
//! The HIL rig bridges GPIO0 and GPIO1 with a jumper wire, so whatever one pin drives the other
//! reads. Both pins are general-purpose on the C5, C6 and C61 HIL board manifests, so the same
//! cell runs on all three. This cell drives the `myrmic_sdk::gpio` API across that loopback, one
//! operation per command, and reports every outcome as a `Report` on the `REPORT_EVENT`
//! event. The test harness sends the commands and asserts on the reports, so the cell itself
//! checks nothing.
//!
//! `Report`, `Pin`, `Edge`, `Drive` and `Watch` must match the copies in the harness:
//! postcard encodes an enum variant by its index, so variants are only ever appended.
//!
//! Commands:
//! - `probe`: which pins the host hands out (`Report::Availability`).
//! - `drive` (`Drive`): sets a pin's level (`Report::Driven`).
//! - `read` (`Pin`): reads a pin's level (`Report::Level`).
//! - `toggle` (`Pin`): toggles a pin's output (`Report::Toggled`).
//! - `watch` (`Watch`): arms a watch (`Report::Armed`); when it fires the host calls back
//!   `on_gpio0` / `on_gpio1`, which report `Report::Fired`.

#![no_std]

extern crate alloc;

use alloc::format;
use alloc::string::String;

use embedded_hal::digital::{InputPin, OutputPin};
use myrmic_sdk::gpio::{Gpio0, Gpio1, Gpio4, Gpio31, Trigger};
use myrmic_sdk::{ApiResult, Callback, Metadata, Result, publish};
use serde::{Deserialize, Serialize};

/// Event every outcome is published on.
const REPORT_EVENT: &str = "gpio_report";

/// One of the two bridged pins.
#[derive(Clone, Copy, Serialize, Deserialize, myrmic_sdk::Message)]
#[codec(myrmic_sdk::Postcard)]
enum Pin {
    Gpio0,
    Gpio1,
}

impl Pin {
    /// The other end of the jumper.
    fn other(self) -> Self {
        match self {
            Self::Gpio0 => Self::Gpio1,
            Self::Gpio1 => Self::Gpio0,
        }
    }
}

/// Mirrors [`Trigger`], which has no serde impls.
#[derive(Clone, Copy, Serialize, Deserialize)]
enum Edge {
    Rising,
    Falling,
    Any,
    Low,
    High,
}

impl From<Edge> for Trigger {
    fn from(edge: Edge) -> Self {
        match edge {
            Edge::Rising => Self::Rising,
            Edge::Falling => Self::Falling,
            Edge::Any => Self::Any,
            Edge::Low => Self::Low,
            Edge::High => Self::High,
        }
    }
}

/// Payload of `drive`.
#[derive(Serialize, Deserialize, myrmic_sdk::Message)]
#[codec(myrmic_sdk::Postcard)]
struct Drive {
    pin: Pin,
    high: bool,
}

/// Payload of `watch`.
#[derive(Serialize, Deserialize, myrmic_sdk::Message)]
#[codec(myrmic_sdk::Postcard)]
struct Watch {
    pin: Pin,
    edge: Edge,
}

/// One outcome, as the harness sees it. Errors are carried as their display strings.
#[derive(Serialize, Deserialize, myrmic_sdk::Message)]
#[codec(myrmic_sdk::Postcard)]
enum Report {
    /// Whether `try_get` hands out each pin. GPIO4 is a chip pin no HIL manifest exports, GPIO31
    /// is past the end of every supported chip's pin table.
    Availability {
        gpio0: bool,
        gpio1: bool,
        gpio4: bool,
        gpio31: bool,
    },
    /// The outcome of `drive`.
    Driven {
        result: core::result::Result<(), String>,
    },
    /// The outcome of `read`.
    Level {
        pin: Pin,
        high: core::result::Result<bool, String>,
    },
    /// The outcome of `toggle`: the level the SDK says the pin now drives.
    Toggled {
        high: core::result::Result<bool, String>,
    },
    /// The outcome of `watch`.
    Armed {
        result: core::result::Result<(), String>,
    },
    /// A watch fired, with the level the host passed to the callback.
    Fired { pin: Pin, high: bool },
}

#[myrmic_sdk::cmd]
fn probe(_md: Metadata) -> Result<()> {
    report(&Report::Availability {
        gpio0: Gpio0::try_get().is_some(),
        gpio1: Gpio1::try_get().is_some(),
        gpio4: Gpio4::try_get().is_some(),
        gpio31: Gpio31::try_get().is_some(),
    })
}

#[myrmic_sdk::cmd]
fn drive(_md: Metadata, drive: Drive) -> Result<()> {
    // Release the other end first. A read turns its output driver off, so the two pins never
    // drive the jumper against each other when the harness swaps direction. While the other end
    // is watched the host holds it as an input and the read fails, which is just as good.
    let _ = read_level(drive.pin.other());

    let result = match drive.pin {
        Pin::Gpio0 => set_level(Gpio0::try_get(), drive.high),
        Pin::Gpio1 => set_level(Gpio1::try_get(), drive.high),
    };
    report(&Report::Driven { result })
}

#[myrmic_sdk::cmd]
fn read(_md: Metadata, pin: Pin) -> Result<()> {
    report(&Report::Level {
        pin,
        high: read_level(pin),
    })
}

#[myrmic_sdk::cmd]
fn toggle(_md: Metadata, pin: Pin) -> Result<()> {
    // Same release as in `drive`.
    let _ = read_level(pin.other());

    let high = match pin {
        Pin::Gpio0 => Gpio0::try_get().map(|pin| pin.toggle()),
        Pin::Gpio1 => Gpio1::try_get().map(|pin| pin.toggle()),
    };
    report(&Report::Toggled {
        high: flatten(high),
    })
}

#[myrmic_sdk::cmd]
fn watch(_md: Metadata, watch: Watch) -> Result<()> {
    let trigger = Trigger::from(watch.edge);
    let result = match watch.pin {
        Pin::Gpio0 => Gpio0::try_get().map(|pin| pin.watch(trigger, Callback::of::<on_gpio0>())),
        Pin::Gpio1 => Gpio1::try_get().map(|pin| pin.watch(trigger, Callback::of::<on_gpio1>())),
    };
    report(&Report::Armed {
        result: flatten(result),
    })
}

#[myrmic_sdk::cmd]
fn on_gpio0(_md: Metadata, high: bool) -> Result<()> {
    report(&Report::Fired {
        pin: Pin::Gpio0,
        high,
    })
}

#[myrmic_sdk::cmd]
fn on_gpio1(_md: Metadata, high: bool) -> Result<()> {
    report(&Report::Fired {
        pin: Pin::Gpio1,
        high,
    })
}

fn set_level(pin: Option<impl OutputPin>, high: bool) -> core::result::Result<(), String> {
    let mut pin = pin.ok_or_else(unavailable)?;
    let result = if high { pin.set_high() } else { pin.set_low() };
    result.map_err(|e| format!("{e:?}"))
}

fn read_level(pin: Pin) -> core::result::Result<bool, String> {
    fn level(pin: Option<impl InputPin>) -> core::result::Result<bool, String> {
        pin.ok_or_else(unavailable)?
            .is_high()
            .map_err(|e| format!("{e:?}"))
    }

    match pin {
        Pin::Gpio0 => level(Gpio0::try_get()),
        Pin::Gpio1 => level(Gpio1::try_get()),
    }
}

/// Folds a pin that wasn't handed out and an SDK call that failed into one error string.
fn flatten<T>(outcome: Option<ApiResult<T>>) -> core::result::Result<T, String> {
    outcome.ok_or_else(unavailable)?.map_err(|e| format!("{e}"))
}

fn unavailable() -> String {
    String::from("pin not available on this host")
}

fn report(report: &Report) -> Result<()> {
    publish(REPORT_EVENT, report)
}
