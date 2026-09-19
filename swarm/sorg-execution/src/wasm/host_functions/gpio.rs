//! GPIO host functions
//!
//! Backed by `gpio-cdev` against a single default chip (`/dev/gpiochip0`); the
//! SDK's `0..31` pin index maps directly to a line number on that chip.
//! [`GpioTable`] fails closed if the chip cannot be opened (permissions, not
//! present) - the same "must not take down the whole cell host" as signal layer.
//! A host without GPIO access just reports every pin unsupported rather than failing at startup.
//!
//! `gpio-cdev` only drives a line for as long as the request handle that
//! claimed it stays open - dropping it releases the line back to the kernel
//! and it stops being driven. So unlike `Read`/`Watch` (transient, released
//! right after), `Set`/`Toggle` keep their output handle alive in
//! [`GpioTable::outputs`] across calls, the same way embedded keeps a `Flex`
//! checked out with its output enabled.
//!
//! `Watch` is one-shot and asynchronous: it reserves the pin and returns
//! immediately, then a spawned task waits for the trigger and delivers the
//! result to the cell's own `command_<name>` handler via [`GpioCallbackSink`]
//! - the same `CommandOrigin::Local` delivery path BLE uses.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use futures::stream::StreamExt;
use gpio_cdev::{
    AsyncLineEventHandle, Chip, EventRequestFlags, EventType, Line, LineHandle, LineRequestFlags,
};
use myrmic_common::types::error::{EINVAL, GENERIC_ERROR, SUCCESS};
use myrmic_sdk::gpio::Trigger;
use wasmtime::{Caller, Linker};

use crate::Result;
use crate::wasm::cell::state::CellState;

use super::tap::read_guest_str;

/// Default GPIO chip device
const DEFAULT_CHIP: &str = "/dev/gpiochip0";

/// Label attached to every line this runtime requests, visible to `gpioinfo`.
const CONSUMER: &str = "myrmic-cell";

/// Runtime-wide GPIO state: the opened chip (`None` if unavailable - fail
/// closed), any pins currently held as outputs, and the set of pin indices
/// currently reserved by an in-flight [`Trigger`] watch, so a concurrent
/// `Set`/`Read`/`Toggle`/second `Watch` on the same pin fails cleanly instead
/// of racing the kernel line ownership.
pub(crate) struct GpioTable {
    chip: Mutex<Option<Chip>>,
    num_lines: u32,
    /// Pins `Set`/`Toggle` currently hold claimed as output, keyed by pin.
    /// Kept open across calls so the driven level persists on the wire until
    /// changed again or the claim is released (by `Read`/`Watch` taking the
    /// pin back for input).
    outputs: Mutex<HashMap<u32, LineHandle>>,
    watched: Mutex<HashSet<u32>>,
}

impl GpioTable {
    /// Opens [`DEFAULT_CHIP`]. Never fails outright: an unavailable chip
    /// yields a table that reports every pin unsupported, matching the
    /// tap-client fail-closed pattern in `WasmEnvironment::new`.
    pub(crate) fn open() -> Self {
        let (chip, num_lines) = match Chip::new(DEFAULT_CHIP) {
            Ok(chip) => {
                let num_lines = chip.num_lines();
                (Some(chip), num_lines)
            }
            Err(err) => {
                tracing::warn!(
                    "GPIO chip {DEFAULT_CHIP} unavailable ({err}); GPIO host functions \
                     will report every pin unsupported"
                );
                (None, 0)
            }
        };

        Self {
            chip: Mutex::new(chip),
            num_lines,
            outputs: Mutex::new(HashMap::new()),
            watched: Mutex::new(HashSet::new()),
        }
    }

    fn is_pin_supported(&self, pin: u32) -> bool {
        pin < self.num_lines
    }

    /// Reserves `pin` for a watch. `false` if it's already watched, out of
    /// range, or the chip is unavailable.
    fn reserve(&self, pin: u32) -> bool {
        if !self.is_pin_supported(pin) {
            return false;
        }
        self.watched
            .lock()
            .expect("gpio watch set poisoned")
            .insert(pin)
    }

    fn release(&self, pin: u32) {
        self.watched
            .lock()
            .expect("gpio watch set poisoned")
            .remove(&pin);
    }

    fn is_watched(&self, pin: u32) -> bool {
        self.watched
            .lock()
            .expect("gpio watch set poisoned")
            .contains(&pin)
    }

    /// Drops any output claim this table holds on `pin`, releasing the line
    /// back to the kernel so a following `Read`/`Watch` senses the real
    /// external state instead of our own last-driven level.
    fn release_output(&self, pin: u32) {
        self.outputs
            .lock()
            .expect("gpio outputs poisoned")
            .remove(&pin);
    }

    /// Gets a fresh, unrequested [`Line`] for `pin`, or `None` if it's out of
    /// range or the chip is unavailable.
    fn get_line(&self, pin: u32) -> Option<Line> {
        self.chip
            .lock()
            .expect("gpio chip poisoned")
            .as_mut()?
            .get_line(pin)
            .ok()
    }

    /// Drives `pin` to `value`, claiming it as output if it isn't already.
    fn set(&self, pin: u32, value: u8) -> bool {
        if !self.is_pin_supported(pin) || self.is_watched(pin) {
            return false;
        }
        let mut outputs = self.outputs.lock().expect("gpio outputs poisoned");
        if let Some(handle) = outputs.get(&pin) {
            return handle.set_value(value).is_ok();
        }
        let Some(line) = self.get_line(pin) else {
            return false;
        };
        match line.request(LineRequestFlags::OUTPUT, value, CONSUMER) {
            Ok(handle) => {
                outputs.insert(pin, handle);
                true
            }
            Err(_) => false,
        }
    }

    /// Flips `pin`'s driven level and returns the resulting value, claiming
    /// it as output if it isn't already (sensing the pin's current external
    /// state first, so a never-touched pin toggles away from wherever it
    /// happened to be rather than an arbitrary default).
    fn toggle(&self, pin: u32) -> Option<u8> {
        if !self.is_pin_supported(pin) || self.is_watched(pin) {
            return None;
        }
        let mut outputs = self.outputs.lock().expect("gpio outputs poisoned");
        if let Some(handle) = outputs.get(&pin) {
            let current = handle.get_value().ok()?;
            let next = u8::from(current == 0);
            handle.set_value(next).ok()?;
            return Some(next);
        }

        let sense_line = self.get_line(pin)?;
        let current = sense_line
            .request(LineRequestFlags::INPUT, 0, CONSUMER)
            .and_then(|handle| handle.get_value())
            .ok()?;
        let next = u8::from(current == 0);

        let out_line = self.get_line(pin)?;
        let handle = out_line
            .request(LineRequestFlags::OUTPUT, next, CONSUMER)
            .ok()?;
        outputs.insert(pin, handle);
        Some(next)
    }

    /// Reads `pin`'s current level. Releases any output claim this table
    /// holds on it first, so this senses the real external signal instead of
    /// our own last-driven level (mirrors embedded's `Read`, which disables
    /// the output driver before reading).
    fn read(&self, pin: u32) -> Option<bool> {
        if !self.is_pin_supported(pin) || self.is_watched(pin) {
            return None;
        }
        self.release_output(pin);
        let line = self.get_line(pin)?;
        let value = line
            .request(LineRequestFlags::INPUT, 0, CONSUMER)
            .and_then(|handle| handle.get_value())
            .ok()?;
        Some(value != 0)
    }

    /// Reserves `pin` for a watch and hands back a fresh [`Line`] to arm it
    /// on, releasing any output claim first for the same reason as `read`.
    fn reserve_for_watch(&self, pin: u32) -> Option<Line> {
        if !self.reserve(pin) {
            return None;
        }
        self.release_output(pin);
        let line = self.get_line(pin);
        if line.is_none() {
            self.release(pin);
        }
        line
    }
}

/// Registers the five GPIO host functions on `linker`, backed by `table`.
#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
pub(crate) fn link_gpio_functions(
    linker: &mut Linker<CellState>,
    table: Arc<GpioTable>,
) -> Result<()> {
    {
        let table = Arc::clone(&table);
        linker.func_wrap("gpio", "gpio_is_pin_supported", move |pin: i32| {
            i32::from(pin >= 0 && table.is_pin_supported(pin as u32))
        })?;
    }
    {
        let table = Arc::clone(&table);
        linker.func_wrap("gpio", "gpio_set", move |pin: i32, level: i32| {
            gpio_set(&table, pin, level)
        })?;
    }
    {
        let table = Arc::clone(&table);
        linker.func_wrap("gpio", "gpio_read", move |pin: i32| gpio_read(&table, pin))?;
    }
    {
        let table = Arc::clone(&table);
        linker.func_wrap("gpio", "gpio_toggle", move |pin: i32| {
            gpio_toggle(&table, pin)
        })?;
    }
    linker.func_wrap(
        "gpio",
        "gpio_watch",
        move |caller: Caller<'_, CellState>,
              pin: i32,
              trigger: i32,
              callback_ptr: i32,
              callback_len: i32| {
            gpio_watch(&table, caller, pin, trigger, callback_ptr, callback_len)
        },
    )?;

    Ok(())
}

#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
fn gpio_set(table: &GpioTable, pin: i32, level: i32) -> i32 {
    if pin < 0 {
        return EINVAL;
    }
    let value = match level {
        0 => 0,
        1 => 1,
        _ => return EINVAL,
    };

    if table.set(pin as u32, value) {
        SUCCESS
    } else {
        GENERIC_ERROR
    }
}

#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
fn gpio_read(table: &GpioTable, pin: i32) -> i32 {
    if pin < 0 {
        return EINVAL;
    }
    match table.read(pin as u32) {
        Some(value) => i32::from(value),
        None => GENERIC_ERROR,
    }
}

#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
fn gpio_toggle(table: &GpioTable, pin: i32) -> i32 {
    if pin < 0 {
        return EINVAL;
    }
    match table.toggle(pin as u32) {
        Some(value) => i32::from(value != 0),
        None => GENERIC_ERROR,
    }
}

#[allow(clippy::needless_pass_by_value)] // Caller is consumed to move its per-cell sink out
#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
fn gpio_watch(
    table: &Arc<GpioTable>,
    mut caller: Caller<'_, CellState>,
    pin: i32,
    trigger: i32,
    callback_ptr: i32,
    callback_len: i32,
) -> i32 {
    if pin < 0 || callback_len < 0 {
        return EINVAL;
    }
    let Some(trigger) = decode_trigger(trigger) else {
        return EINVAL;
    };
    let Some(callback) = read_guest_str(&mut caller, callback_ptr as usize, callback_len as usize)
    else {
        return EINVAL;
    };

    let pin = pin as u32;
    let Some(line) = table.reserve_for_watch(pin) else {
        return GENERIC_ERROR;
    };

    let sink = caller.data().gpio_sink();
    // Releases the pin's reservation when the task ends by any path (trigger
    // fired, arm failed, or aborted on cell teardown).
    let guard = WatchGuard {
        table: Arc::clone(table),
        pin,
    };
    let handle = tokio::spawn(async move {
        let _guard = guard;
        let is_high = wait_for_trigger(&line, trigger).await;

        match is_high {
            Some(is_high) => {
                let payload: &[u8] = if is_high { b"true" } else { b"false" };
                sink.deliver(callback, payload.to_vec()).await;
            }
            None => tracing::warn!("GPIO watch on pin {pin} failed to arm; callback dropped"),
        }
    });

    // Track the task so cell teardown aborts it, which drops its future and
    // fires the `WatchGuard` above.
    caller
        .data_mut()
        .register_gpio_watch(pin, handle.abort_handle());

    SUCCESS
}

/// Releases a watched pin's reservation when its watch task ends, whether the
/// task completes normally or is aborted on cell teardown. The kernel line
/// handle the task holds is released separately by the task future's own drop.
struct WatchGuard {
    table: Arc<GpioTable>,
    pin: u32,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.table.release(self.pin);
    }
}

/// Waits for `trigger` on `line`, returning the resulting level. `None` if the
/// line could not be armed.
async fn wait_for_trigger(line: &Line, trigger: Trigger) -> Option<bool> {
    let event_flags = match trigger {
        Trigger::Rising | Trigger::High => EventRequestFlags::RISING_EDGE,
        Trigger::Falling | Trigger::Low => EventRequestFlags::FALLING_EDGE,
        Trigger::Any => EventRequestFlags::BOTH_EDGES,
    };
    let handle = line
        .events(LineRequestFlags::INPUT, event_flags, CONSUMER)
        .ok()?;

    // A level trigger that's already satisfied fires immediately, the same
    // contract as embedded's `Event::LowLevel`/`HighLevel` wake - gpio-cdev
    // has no native level-triggered event, so this is built from an edge
    // subscription plus an upfront level check.
    if let (Trigger::Low, Ok(0)) | (Trigger::High, Ok(1)) = (trigger, handle.get_value()) {
        return Some(matches!(trigger, Trigger::High));
    }

    let mut events = AsyncLineEventHandle::new(handle).ok()?;
    let event = events.next().await?.ok()?;

    Some(event.event_type() == EventType::RisingEdge)
}

fn decode_trigger(value: i32) -> Option<Trigger> {
    match value {
        v if v == Trigger::Rising as i32 => Some(Trigger::Rising),
        v if v == Trigger::Falling as i32 => Some(Trigger::Falling),
        v if v == Trigger::Any as i32 => Some(Trigger::Any),
        v if v == Trigger::Low as i32 => Some(Trigger::Low),
        v if v == Trigger::High as i32 => Some(Trigger::High),
        _ => None,
    }
}
