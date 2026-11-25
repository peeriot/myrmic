//! Blinks GPIO1 on a timer, once started with `enable`.
//!
//! GPIO1 is a pin that ESP32-C5-DevKitC-1, ESP32-C6-DevKitC-1 and ESP32-C61-DevKitC-1 board
//! manifests list as general-purpose. The same cell runs unmodified on any of the three.
#![no_std]

use core::time::Duration;

use myrmic_sdk::gpio::Gpio1;
use myrmic_sdk::{info, interval, Callback, InMemory, Metadata, Result, TimerHandle};

struct BlinkyState {
    pin: Gpio1,
    toggler: Option<TimerHandle>,
}

static CTX: InMemory<Option<BlinkyState>> = InMemory::empty();

#[myrmic_sdk::init]
fn init(_md: Metadata) -> Result<()> {
    info!("Blinky Cell loaded; send `enable` to start blinking")?;

    let pin = Gpio1::try_get().ok_or("GPIO1 is not available on this hardware")?;

    CTX.with(|state| {
        *state = Some(BlinkyState { pin, toggler: None });
    })?;

    Ok(())
}

#[myrmic_sdk::cmd]
fn enable(_md: Metadata) -> Result<()> {
    CTX.with(|state| {
        let state = state.as_mut().ok_or("init should've set the state")?;

        if state.toggler.is_none() {
            state.toggler =
                Some(interval(Callback::of::<toggler>(), Duration::from_millis(500)).build()?);
            info!("Blinky Cell enabled")?;
        }

        Ok(())
    })?
}

#[myrmic_sdk::cmd]
fn disable(_md: Metadata) -> Result<()> {
    CTX.with(|state| {
        let state = state.as_mut().ok_or("init should've set the state")?;

        if let Some(toggler) = state.toggler.take() {
            toggler.cancel()?;
            info!("Blinky Cell disabled")?;
        }

        Ok(())
    })?
}

#[myrmic_sdk::cmd]
fn toggler(_md: Metadata) -> Result<()> {
    CTX.with(|state| {
        let state = state.as_ref().ok_or("init should've set the state")?;

        state.pin.toggle()?;

        Ok(())
    })?
}
