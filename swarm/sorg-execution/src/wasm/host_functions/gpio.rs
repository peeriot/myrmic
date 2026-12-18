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
//! Each output claim belongs to the cell that made it: another cell can't
//! drive, read or watch that pin while the claim is held, and the cell's
//! [`OutputsGuard`] releases all its claims when the cell is torn down
//! (deleted, moved or crashed), returning a line that was an input before the
//! claim to input. A line that was already an output before the claim is only
//! released: the kernel's line info has no value, so its earlier level is not
//! known, and on drivers that don't reset a line on release it keeps the level
//! the cell last drove. A newer incarnation of the same cell may take a claim over,
//! so a redeploy is not refused while the older incarnation is still running.
//! If that redeploy then fails, the older incarnation keeps running, so the
//! claim is handed back to it instead of released; the line keeps the level
//! the failed incarnation last drove until the older one drives it again.
//!
//! `Watch` is one-shot and asynchronous: it reserves the pin and returns
//! immediately, then a spawned task waits for the trigger and delivers the
//! result to the cell's own `command_<name>` handler via [`GpioCallbackSink`]
//! - the same `CommandOrigin::Local` delivery path BLE uses.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use cell_protocol::{Gen, Sri};
use futures::stream::StreamExt;
use gpio_cdev::{
    AsyncLineEventHandle, Chip, EventRequestFlags, EventType, Line, LineDirection, LineHandle,
    LineRequestFlags,
};
use myrmic_common::types::error::{EINVAL, GENERIC_ERROR, SUCCESS};
use myrmic_sdk::gpio::Trigger;
use wasmtime::{Caller, Linker};

use crate::Result;
use crate::wasm::cell::state::CellState;

use super::tap::read_guest_str;

/// Runtime-wide GPIO state: the opened chip (`None` if unavailable - fail
/// closed), any pins currently held as outputs, and the set of pin indices
/// currently reserved by an in-flight [`Trigger`] watch, so a concurrent
/// `Set`/`Read`/`Toggle`/second `Watch` on the same pin fails cleanly instead
/// of racing the kernel line ownership.
///
/// Lock order: `outputs`, then `watched` or `chip`. A pin is checked for a
/// watch and claimed (or reserved) while `outputs` is held, so a watch and an
/// output claim never hold the same pin.
pub(crate) struct GpioTable {
    chip: Mutex<Option<Chip>>,
    num_lines: u32,
    /// Pins `Set`/`Toggle` currently hold claimed as output, keyed by pin.
    /// Kept open across calls so the driven level persists on the wire until
    /// changed again or the claim is released (by the owning cell's
    /// `Read`/`Watch` taking the pin back for input, or by its teardown).
    outputs: Mutex<HashMap<u32, OutputClaim>>,
    watched: Mutex<HashSet<u32>>,
}

/// Releases every output claim of one cell when dropped. Each cell that
/// claims a pin as output holds one, so its claims end with the cell.
pub(crate) struct OutputsGuard {
    table: Arc<GpioTable>,
    owner: Owner,
}

/// The cell an output claim belongs to: its `Sri` and incarnation.
type Owner = (Sri, Gen);

/// An output line held open for the cell that drove it, through `handle`.
struct OutputClaim<H = LineHandle> {
    owner: Owner,
    /// The incarnation `owner` took the claim over from, while it is still
    /// running: the claim goes back to it if `owner` is torn down first (a
    /// redeploy that failed). One level is enough, since only the latest
    /// incarnation before `owner` can still be hosted next to it.
    previous: Option<Owner>,
    handle: H,
    /// Whether the line was an input before the claim, so releasing it on
    /// teardown returns it to input instead of leaving it driven. A line that
    /// was an output is just released, at the level the cell last drove.
    was_input: bool,
}

impl OutputsGuard {
    pub(crate) fn new(table: Arc<GpioTable>, sri: Sri, gen_id: Gen) -> Self {
        Self {
            table,
            owner: (sri, gen_id),
        }
    }
}

impl Drop for OutputsGuard {
    fn drop(&mut self) {
        self.table.release_outputs(self.owner);
    }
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

    /// Drops the output claim on `pin` if `owner` may take it over, releasing
    /// the line back to the kernel so a following `Read` senses the real
    /// external state instead of our own last-driven level. `false`, keeping
    /// the claim, if the pin is watched or `owner` may not take it over.
    fn release_output(&self, pin: u32, owner: Owner) -> bool {
        // Checked under the `outputs` lock, which a watch holds to reserve the pin.
        let mut outputs = self.outputs.lock().expect("gpio outputs poisoned");
        if self.is_watched(pin)
            || outputs
                .get(&pin)
                .is_some_and(|claim| !may_take_over(claim.owner, owner))
        {
            return false;
        }
        outputs.remove(&pin);

        true
    }

    /// Drops every output claim `owner` holds, returning each line that was an
    /// input before its claim to input. A claim `owner` took over from a
    /// still running incarnation is handed back to it instead, and `owner`
    /// stops being the incarnation any newer one hands a claim back to.
    ///
    /// Runs from [`OutputsGuard`]'s `Drop`, possibly while unwinding, so it
    /// tolerates a poisoned lock rather than panicking and aborting the process.
    fn release_outputs(&self, owner: Owner) {
        let mut outputs = self
            .outputs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (pin, claim) in take_released(&mut outputs, owner) {
            let OutputClaim {
                handle, was_input, ..
            } = claim;
            // The line has to be released before it can be requested again.
            drop(handle);
            if was_input
                && let Some(line) = self.get_line(pin)
                && let Err(err) = line.request(LineRequestFlags::INPUT, 0, CONSUMER)
            {
                tracing::warn!("GPIO pin {pin} released but not returned to input: {err}");
            }
        }
    }

    /// Gets a fresh, unrequested [`Line`] for `pin`, or `None` if it's out of
    /// range or the chip is unavailable. Tolerates a poisoned lock, since
    /// `release_outputs` calls it on teardown.
    fn get_line(&self, pin: u32) -> Option<Line> {
        self.chip
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_mut()?
            .get_line(pin)
            .ok()
    }

    /// Drives `pin` to `value` for `owner`, claiming it as output if it isn't
    /// already. `false` if `owner` may not take over the pin's claim.
    fn set(&self, pin: u32, value: u8, owner: Owner) -> bool {
        if !self.is_pin_supported(pin) {
            return false;
        }
        // Checked under the `outputs` lock, which a watch holds to reserve the
        // pin, so a watch can't take the pin between the check and the claim.
        let mut outputs = self.outputs.lock().expect("gpio outputs poisoned");
        if self.is_watched(pin) {
            return false;
        }
        if let Some(claim) = outputs.get_mut(&pin) {
            if !may_take_over(claim.owner, owner) {
                return false;
            }
            if claim.handle.set_value(value).is_err() {
                return false;
            }
            // Only a successful call registers the caller's guard, so the
            // claim moves to the caller only then.
            take_over(claim, owner);

            return true;
        }
        let Some(line) = self.get_line(pin) else {
            return false;
        };
        let was_input = is_input(&line);
        match line.request(LineRequestFlags::OUTPUT, value, CONSUMER) {
            Ok(handle) => {
                outputs.insert(
                    pin,
                    OutputClaim {
                        owner,
                        previous: None,
                        handle,
                        was_input,
                    },
                );

                true
            }
            Err(_) => false,
        }
    }

    /// Flips `pin`'s driven level for `owner` and returns the resulting value,
    /// claiming it as output if it isn't already (sensing the pin's current
    /// external state first, so a never-touched pin toggles away from wherever
    /// it happened to be rather than an arbitrary default). `None` if `owner`
    /// may not take over the pin's claim.
    fn toggle(&self, pin: u32, owner: Owner) -> Option<u8> {
        if !self.is_pin_supported(pin) {
            return None;
        }
        // Checked under the `outputs` lock, as in `set`.
        let mut outputs = self.outputs.lock().expect("gpio outputs poisoned");
        if self.is_watched(pin) {
            return None;
        }
        if let Some(claim) = outputs.get_mut(&pin) {
            if !may_take_over(claim.owner, owner) {
                return None;
            }
            let current = claim.handle.get_value().ok()?;
            let next = u8::from(current == 0);
            claim.handle.set_value(next).ok()?;
            // Moved only on success, as in `set`.
            take_over(claim, owner);

            return Some(next);
        }

        let sense_line = self.get_line(pin)?;
        let was_input = is_input(&sense_line);
        let current = sense_line
            .request(LineRequestFlags::INPUT, 0, CONSUMER)
            .and_then(|handle| handle.get_value())
            .ok()?;
        let next = u8::from(current == 0);

        let out_line = self.get_line(pin)?;
        let handle = out_line
            .request(LineRequestFlags::OUTPUT, next, CONSUMER)
            .ok()?;
        outputs.insert(
            pin,
            OutputClaim {
                owner,
                previous: None,
                handle,
                was_input,
            },
        );

        Some(next)
    }

    /// Reads `pin`'s current level for `owner`. Releases any output claim
    /// `owner` may take over on it first, so this senses the real external
    /// signal instead of our own last-driven level (mirrors embedded's `Read`,
    /// which disables the output driver before reading). `None` if `owner` may
    /// not take over the pin's claim.
    fn read(&self, pin: u32, owner: Owner) -> Option<bool> {
        if !self.is_pin_supported(pin) || !self.release_output(pin, owner) {
            return None;
        }
        let line = self.get_line(pin)?;
        let value = line
            .request(LineRequestFlags::INPUT, 0, CONSUMER)
            .and_then(|handle| handle.get_value())
            .ok()?;

        Some(value != 0)
    }

    /// Reserves `pin` for a watch by `owner` and hands back a fresh [`Line`]
    /// to arm it on, releasing any output claim `owner` may take over first,
    /// for the same reason as `read`. `None` if `owner` may not take over the
    /// pin's claim.
    fn reserve_for_watch(&self, pin: u32, owner: Owner) -> Option<Line> {
        {
            // The claim is checked and the pin reserved under one lock, so a
            // pin another cell holds is refused without ever being reserved
            // (which would fail that cell's `Set`/`Toggle` in the meantime),
            // and `Set`/`Toggle`/`Read`, which check for a watch under the same
            // lock, can't claim the pin between the check and the reservation.
            let mut outputs = self.outputs.lock().expect("gpio outputs poisoned");
            if outputs
                .get(&pin)
                .is_some_and(|claim| !may_take_over(claim.owner, owner))
                || !self.reserve(pin)
            {
                return None;
            }
            outputs.remove(&pin);
        }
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
        linker.func_wrap(
            "gpio",
            "gpio_set",
            move |mut caller: Caller<'_, CellState>, pin: i32, level: i32| {
                gpio_set(&table, &mut caller, pin, level)
            },
        )?;
    }
    {
        let table = Arc::clone(&table);
        linker.func_wrap(
            "gpio",
            "gpio_read",
            move |caller: Caller<'_, CellState>, pin: i32| gpio_read(&table, &caller, pin),
        )?;
    }
    {
        let table = Arc::clone(&table);
        linker.func_wrap(
            "gpio",
            "gpio_toggle",
            move |mut caller: Caller<'_, CellState>, pin: i32| {
                gpio_toggle(&table, &mut caller, pin)
            },
        )?;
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
fn gpio_set(
    table: &Arc<GpioTable>,
    caller: &mut Caller<'_, CellState>,
    pin: i32,
    level: i32,
) -> i32 {
    if pin < 0 {
        return EINVAL;
    }
    let value = match level {
        0 => 0,
        1 => 1,
        _ => return EINVAL,
    };

    let state = caller.data_mut();
    if table.set(pin as u32, value, (*state.sri(), state.gen_id())) {
        state.track_gpio_outputs(table);

        SUCCESS
    } else {
        GENERIC_ERROR
    }
}

#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
fn gpio_read(table: &GpioTable, caller: &Caller<'_, CellState>, pin: i32) -> i32 {
    if pin < 0 {
        return EINVAL;
    }
    let state = caller.data();

    match table.read(pin as u32, (*state.sri(), state.gen_id())) {
        Some(value) => i32::from(value),
        None => GENERIC_ERROR,
    }
}

#[allow(clippy::cast_sign_loss)] // WASM i32 params reinterpreted as pointer/size
fn gpio_toggle(table: &Arc<GpioTable>, caller: &mut Caller<'_, CellState>, pin: i32) -> i32 {
    if pin < 0 {
        return EINVAL;
    }
    let state = caller.data_mut();

    match table.toggle(pin as u32, (*state.sri(), state.gen_id())) {
        Some(value) => {
            state.track_gpio_outputs(table);

            i32::from(value != 0)
        }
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
    let Ok(callback) = read_guest_str(&mut caller, callback_ptr as usize, callback_len as usize)
    else {
        return EINVAL;
    };

    let pin = pin as u32;
    let state = caller.data();
    let Some(line) = table.reserve_for_watch(pin, (*state.sri(), state.gen_id())) else {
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

/// Whether `caller` may use a pin whose output claim `holder` holds: only the
/// same cell, or a newer incarnation of it (a redeploy that starts before the
/// older incarnation is torn down).
fn may_take_over(holder: Owner, caller: Owner) -> bool {
    holder.0 == caller.0 && caller.1 >= holder.1
}

/// Moves `claim` to `owner`, remembering the incarnation it took the claim
/// over from so a failed `owner` can hand it back.
fn take_over<H>(claim: &mut OutputClaim<H>, owner: Owner) {
    if claim.owner != owner {
        claim.previous = Some(claim.owner);
        claim.owner = owner;
    }
}

/// Takes every claim `owner` holds out of `outputs`, to be released. A claim
/// `owner` took over from a still running incarnation is handed back to it
/// instead, and `owner` stops being the incarnation any newer one hands a
/// claim back to.
fn take_released<H>(
    outputs: &mut HashMap<u32, OutputClaim<H>>,
    owner: Owner,
) -> impl Iterator<Item = (u32, OutputClaim<H>)> {
    for claim in outputs.values_mut() {
        if claim.previous == Some(owner) {
            claim.previous = None;
        } else if claim.owner == owner
            && let Some(previous) = claim.previous.take()
        {
            claim.owner = previous;
        }
    }

    outputs.extract_if(move |_, claim| claim.owner == owner)
}

/// Whether `line` is currently an input. A line whose state can't be read
/// counts as not an input, so releasing its claim leaves it as it is.
fn is_input(line: &Line) -> bool {
    line.info()
        .is_ok_and(|info| matches!(info.direction(), LineDirection::In))
}

/// Default GPIO chip device
const DEFAULT_CHIP: &str = "/dev/gpiochip0";

/// Label attached to every line this runtime requests, visible to `gpioinfo`.
const CONSUMER: &str = "myrmic-cell";

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(sri_byte: u8, gen_time: u64) -> Owner {
        let mut bytes = [0u8; 16];
        bytes[0] = sri_byte;

        (
            Sri::from_uuid(uuid::Uuid::from_bytes(bytes)),
            Gen::from_parts(gen_time, 1),
        )
    }

    fn claim(owner: Owner, was_input: bool) -> OutputClaim<()> {
        OutputClaim {
            owner,
            previous: None,
            handle: (),
            was_input,
        }
    }

    #[test]
    fn owner_keeps_its_claim() {
        assert!(may_take_over(owner(1, 10), owner(1, 10)));
    }

    #[test]
    fn newer_incarnation_takes_claim_over() {
        assert!(may_take_over(owner(1, 10), owner(1, 11)));
    }

    #[test]
    fn older_incarnation_is_refused() {
        assert!(!may_take_over(owner(1, 11), owner(1, 10)));
    }

    #[test]
    fn other_cell_is_refused() {
        assert!(!may_take_over(owner(1, 10), owner(2, 99)));
    }

    #[test]
    fn take_over_by_newer_incarnation_remembers_previous() {
        for was_input in [true, false] {
            let mut claim = claim(owner(1, 10), was_input);
            take_over(&mut claim, owner(1, 11));

            assert_eq!(claim.owner, owner(1, 11));
            assert_eq!(claim.previous, Some(owner(1, 10)));
            assert_eq!(claim.was_input, was_input);
        }
    }

    #[test]
    fn take_over_by_owner_keeps_previous() {
        let mut claim = claim(owner(1, 10), true);
        take_over(&mut claim, owner(1, 11));
        take_over(&mut claim, owner(1, 11));

        assert_eq!(claim.owner, owner(1, 11));
        assert_eq!(claim.previous, Some(owner(1, 10)));
    }

    #[test]
    fn teardown_of_sole_owner_releases_its_claims() {
        let mut outputs = HashMap::from([
            (3, claim(owner(1, 10), true)),
            (4, claim(owner(1, 10), false)),
            (5, claim(owner(2, 10), true)),
        ]);
        let mut released: Vec<_> = take_released(&mut outputs, owner(1, 10))
            .map(|(pin, claim)| (pin, claim.was_input))
            .collect();
        released.sort_unstable();

        assert_eq!(released, [(3, true), (4, false)]);
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[&5].owner, owner(2, 10));
    }

    #[test]
    fn teardown_of_previous_owner_keeps_taken_over_claim() {
        let mut outputs = HashMap::from([(3, claim(owner(1, 10), true))]);
        take_over(outputs.get_mut(&3).unwrap(), owner(1, 11));

        assert_eq!(take_released(&mut outputs, owner(1, 10)).count(), 0);
        assert_eq!(outputs[&3].owner, owner(1, 11));
        assert_eq!(outputs[&3].previous, None);
        // With no previous owner left, the successor's teardown releases it.
        assert_eq!(take_released(&mut outputs, owner(1, 11)).count(), 1);
        assert!(outputs.is_empty());
    }

    #[test]
    fn teardown_of_failed_successor_hands_claim_back() {
        let mut outputs = HashMap::from([(3, claim(owner(1, 10), true))]);
        take_over(outputs.get_mut(&3).unwrap(), owner(1, 11));

        assert_eq!(take_released(&mut outputs, owner(1, 11)).count(), 0);
        assert_eq!(outputs[&3].owner, owner(1, 10));
        assert_eq!(outputs[&3].previous, None);
        assert!(outputs[&3].was_input);
        // The original owner's own teardown then releases it.
        let released: Vec<_> = take_released(&mut outputs, owner(1, 10)).collect();

        assert_eq!(released.len(), 1);
        assert!(released[0].1.was_input);
        assert!(outputs.is_empty());
    }
}
