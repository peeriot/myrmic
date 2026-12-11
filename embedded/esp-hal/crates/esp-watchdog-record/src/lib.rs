//! The hardware-watchdog hang record: what a node retains across a reset, and
//! how that state moves at boot, in the stage-0 interrupt and on delivery.
//!
//! Split out of `esp-watchdog`, which pulls in `esp-hal` and only builds for
//! the target, so the record logic and both storage encodings are tested on
//! the host. This crate has no dependencies and touches no hardware.
#![no_std]

pub mod aon;
mod record;
pub mod rtc;

pub use record::{BootReport, Evidence, HangRecord, ResetLayer};
