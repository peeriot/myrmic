//! GPIO async request

use core::cell::RefCell;

use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use esp_hal::gpio::{Event, Flex, Level};
use myrmic_sdk::gpio::Trigger;
use portable_atomic::{AtomicBool, Ordering};
use wasm_runtime_macros::requests;

use crate::Pins;
use crate::async_request::cell_host::enqueue_gpio_callback;
use crate::async_request::{Context, Error, Request, Response, ResponseResult};

/// Upper bound on concurrently-armed watches, matching [`gpio_watch_task`]'s task pool size.
const MAX_GPIO_WATCHES: usize = 8;

/// Occupancy of each [`gpio_watch_task`] pool slot. Claiming a slot gates spawning (so a full
/// pool never silently drops a [`gpio_watch_task`] argument, in particular the checked-out
/// `Flex`) and indexes the matching [`WATCH_CANCEL`] entry.
static WATCH_SLOTS: [AtomicBool; MAX_GPIO_WATCHES] =
    [const { AtomicBool::new(false) }; MAX_GPIO_WATCHES];

/// Per-slot cancellation flag. [`cancel_all_watches`] sets every entry on cell teardown so a
/// watch armed by the outgoing cell returns its pin and never delivers into the cell that loads
/// next.
static WATCH_CANCEL: [Signal<CriticalSectionRawMutex, ()>; MAX_GPIO_WATCHES] =
    [const { Signal::new() }; MAX_GPIO_WATCHES];

/// Context of the GPIO subsystem: pin ownership and the spawner used to arm watches
pub(crate) struct GpioContext {
    /// Shared pin table. Locked briefly for `Set`/`Read`/`IsPinSupported`, and to check a pin
    /// in/out of a [`gpio_watch_task`].
    pub pins: &'static Mutex<CriticalSectionRawMutex, RefCell<Pins>>,
    /// Used to spawn a [`gpio_watch_task`] per armed watch
    pub spawner: Spawner,
}

impl core::fmt::Debug for GpioContext {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GpioContext").finish_non_exhaustive()
    }
}

requests! {
    wrap(GpioRequest => Request::Gpio),
    unwrap(Response::Gpio => GpioResponse);

    IsPinSupported { pin: usize } => bool,
    Set { pin: usize, level: Level }            => ResponseResult,
    Read { pin: usize }                         => Result<Level, Error>,
    Toggle { pin: usize }                       => Result<Level, Error>,
    Watch { pin: usize, trigger: Trigger, callback: heapless::String<64> } => ResponseResult,
}

/// Executes the cell host async request
pub(crate) fn execute_request(ctx: &mut Context, req: GpioRequest) -> GpioResponse {
    log::trace!("[async req][Gpio] Received Request {req:?}");

    match req {
        GpioRequest::IsPinSupported { pin } => GpioResponse::IsPinSupported(
            ctx.gpio
                .pins
                .lock(|cell| matches!(cell.borrow().get(pin), Some(Some(_)))),
        ),
        GpioRequest::Set { pin, level } => {
            let set = ctx.gpio.pins.lock(|cell| {
                if let Some(Some(pin)) = cell.borrow_mut().get_mut(pin) {
                    match level {
                        Level::Low => pin.set_low(),
                        Level::High => pin.set_high(),
                    }
                    // `Flex` starts disabled (`Flex::new` -> `init_gpio`), so activate the output
                    // in case this is the first time the pin is being set.
                    pin.set_output_enable(true);

                    true
                } else {
                    false
                }
            });

            GpioResponse::Set(if set { Ok(()) } else { Err(Error::Generic) })
        }
        GpioRequest::Read { pin } => {
            let level = ctx.gpio.pins.lock(|cell| {
                if let Some(Some(pin)) = cell.borrow_mut().get_mut(pin) {
                    // A prior `Set`/`Toggle` on this pin may have left the output driver
                    // enabled, in which case the input buffer would just read back our own
                    // driven level instead of an external signal.
                    pin.set_output_enable(false);
                    // `Flex::new` -> `init_gpio` clears the input enable and `is_high` doesn't
                    // set it, so without this the read sees a disabled input buffer (always low).
                    pin.set_input_enable(true);

                    Some(pin.is_high())
                } else {
                    None
                }
            });

            GpioResponse::Read(level.map(Level::from).ok_or(Error::Generic))
        }
        GpioRequest::Toggle { pin } => {
            let level = ctx.gpio.pins.lock(|cell| {
                if let Some(Some(pin)) = cell.borrow_mut().get_mut(pin) {
                    pin.toggle();
                    // See the comment in the `Set` arm above: toggling the latched output
                    // level has no electrical effect until the output driver is enabled.
                    pin.set_output_enable(true);

                    // The latched output level, not the pad: the input buffer may be disabled,
                    // and the toggle reports what this pin now drives.
                    Some(pin.is_set_high())
                } else {
                    None
                }
            });

            GpioResponse::Toggle(level.map(Level::from).ok_or(Error::Generic))
        }
        GpioRequest::Watch {
            pin,
            trigger,
            callback,
        } => GpioResponse::Watch(start_watch(ctx, pin, trigger, callback)),
    }
}

/// Cancels every armed watch. Called on cell teardown: the embedded runtime runs one cell at a
/// time, so every live watch belongs to the cell that is going away. Each affected
/// [`gpio_watch_task`] then returns its pin to the shared table and skips callback delivery,
/// rather than leaking the pin or delivering into the cell that loads next.
pub(crate) fn cancel_all_watches() {
    for signal in &WATCH_CANCEL {
        signal.signal(());
    }
}

/// Claims a free [`gpio_watch_task`] pool slot, returning its index, or `None` if all slots are
/// in use.
fn claim_watch_slot() -> Option<usize> {
    WATCH_SLOTS.iter().position(|slot| {
        slot.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    })
}

/// Checks the pin out of the shared table and spawns [`gpio_watch_task`] to wait on it.
///
/// A pool slot is claimed before the pin is taken, so on rejection (task pool full or pin
/// unavailable) the pin is left untouched.
fn start_watch(
    ctx: &mut Context,
    pin: usize,
    trigger: Trigger,
    callback: heapless::String<64>,
) -> ResponseResult {
    let Some(slot) = claim_watch_slot() else {
        return Err(Error::Generic);
    };
    // A previous occupant of this slot may have left its cancellation latched; clear it so this
    // watch starts fresh.
    WATCH_CANCEL[slot].reset();

    let flex = ctx
        .gpio
        .pins
        .lock(|cell| cell.borrow_mut().get_mut(pin).and_then(Option::take));

    let Some(mut flex) = flex else {
        WATCH_SLOTS[slot].store(false, Ordering::Release);
        return Err(Error::Generic);
    };
    // Same reasoning as `Read`: a prior `Set`/`Toggle` may have left the output driver
    // enabled, which would mask the external signal this watch waits for.
    flex.set_output_enable(false);
    // And as in `Read`, `wait_for` doesn't enable the input buffer itself, so without this the
    // edge/level detector never sees the pad.
    flex.set_input_enable(true);

    match gpio_watch_task(slot, pin, trigger, callback, flex, ctx.gpio.pins) {
        Ok(token) => {
            ctx.gpio.spawner.spawn(token);

            Ok(())
        }
        Err(_) => {
            // Unreachable in practice: the slot claim above bounds concurrent spawns to
            // MAX_GPIO_WATCHES, matching the task pool size below. The pin's Flex was already
            // consumed by the failed spawn attempt and can't be recovered.
            WATCH_SLOTS[slot].store(false, Ordering::Release);
            log::error!("[gpio] watch task spawn failed despite slot reservation");

            Err(Error::Generic)
        }
    }
}

/// Waits for `trigger` on `pin` (or for cancellation via [`WATCH_CANCEL`]), then returns the pin
/// to `pins`, frees its pool slot, and - unless cancelled - reports the resulting level to
/// `callback`. Spawned by [`start_watch`]; runs concurrently with the shared request pipeline so
/// an armed watch never blocks other requests.
#[embassy_executor::task(pool_size = MAX_GPIO_WATCHES)]
async fn gpio_watch_task(
    slot: usize,
    pin: usize,
    trigger: Trigger,
    callback: heapless::String<64>,
    mut flex: Flex<'static>,
    pins: &'static Mutex<CriticalSectionRawMutex, RefCell<Pins>>,
) {
    let event = match trigger {
        Trigger::Rising => Event::RisingEdge,
        Trigger::Falling => Event::FallingEdge,
        Trigger::Any => Event::AnyEdge,
        Trigger::Low => Event::LowLevel,
        Trigger::High => Event::HighLevel,
    };

    // Cancellation is polled first, so a watch armed by a cell that is being torn down gives its
    // pin back and stays silent even if its trigger fires at the same moment.
    let cancelled = matches!(
        select(WATCH_CANCEL[slot].wait(), flex.wait_for(event)).await,
        Either::First(())
    );

    let is_high = flex.is_high();

    pins.lock(|cell| {
        if let Some(entry) = cell.borrow_mut().get_mut(pin) {
            *entry = Some(flex);
        }
    });

    if !cancelled {
        let payload: &[u8] = if is_high { b"true" } else { b"false" };
        if !enqueue_gpio_callback(callback.as_str().into(), payload.to_vec()) {
            log::debug!("[gpio] watch callback dropped - cell message channel full");
        }
    }

    WATCH_SLOTS[slot].store(false, Ordering::Release);
}
