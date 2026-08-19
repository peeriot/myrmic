//! GPIO async request

use core::cell::RefCell;

use embassy_executor::Spawner;
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use esp_hal::gpio::{Event, Flex, Level};
use myrmic_sdk::gpio::Trigger;
use portable_atomic::{AtomicUsize, Ordering};
use wasm_runtime_macros::requests;

use crate::Pins;
use crate::async_request::cell_host::enqueue_gpio_callback;
use crate::async_request::{Context, Error, Request, Response, ResponseResult};

/// Upper bound on concurrently-armed watches, matching [`gpio_watch_task`]'s task pool size.
const MAX_GPIO_WATCHES: usize = 8;

/// Number of watches currently spawned. Gates spawning so a full task pool never causes a
/// [`gpio_watch_task`] argument (in particular, the checked-out `Flex`) to be silently dropped.
static ACTIVE_WATCHES: AtomicUsize = AtomicUsize::new(0);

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

                    true
                } else {
                    false
                }
            });

            GpioResponse::Set(if set { Ok(()) } else { Err(Error::Generic) })
        }
        GpioRequest::Read { pin } => {
            let level = ctx.gpio.pins.lock(|cell| match cell.borrow().get(pin) {
                Some(Some(pin)) => Some(pin.is_high()),
                _ => None,
            });

            GpioResponse::Read(level.map(Level::from).ok_or(Error::Generic))
        }
        GpioRequest::Watch {
            pin,
            trigger,
            callback,
        } => GpioResponse::Watch(start_watch(ctx, pin, trigger, callback)),
    }
}

/// Checks the pin out of the shared table and spawns [`gpio_watch_task`] to wait on it.
///
/// The check against [`ACTIVE_WATCHES`] happens before the pin is taken, so on rejection (task
/// pool full or pin unavailable) the pin is left untouched.
fn start_watch(
    ctx: &mut Context,
    pin: usize,
    trigger: Trigger,
    callback: heapless::String<64>,
) -> ResponseResult {
    if ACTIVE_WATCHES
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_GPIO_WATCHES).then_some(n + 1)
        })
        .is_err()
    {
        return Err(Error::Generic);
    }

    let flex = ctx
        .gpio
        .pins
        .lock(|cell| cell.borrow_mut().get_mut(pin).and_then(Option::take));

    let Some(flex) = flex else {
        ACTIVE_WATCHES.fetch_sub(1, Ordering::AcqRel);
        return Err(Error::Generic);
    };

    match gpio_watch_task(pin, trigger, callback, flex, ctx.gpio.pins) {
        Ok(token) => {
            ctx.gpio.spawner.spawn(token);

            Ok(())
        }
        Err(_) => {
            // Unreachable in practice: ACTIVE_WATCHES already bounds concurrent spawns to
            // MAX_GPIO_WATCHES, matching the task pool size below. The pin's Flex was already
            // consumed by the failed spawn attempt and can't be recovered.
            ACTIVE_WATCHES.fetch_sub(1, Ordering::AcqRel);
            log::error!("[gpio] watch task spawn failed despite capacity check");

            Err(Error::Generic)
        }
    }
}

/// Waits for `trigger` on `pin`, then reports the resulting level to `callback` and returns the
/// pin to `pins`. Spawned by [`start_watch`]; runs concurrently with the shared request pipeline
/// so an armed watch never blocks other requests.
#[embassy_executor::task(pool_size = MAX_GPIO_WATCHES)]
async fn gpio_watch_task(
    pin: usize,
    trigger: Trigger,
    callback: heapless::String<64>,
    mut flex: Flex<'static>,
    pins: &'static Mutex<CriticalSectionRawMutex, RefCell<Pins>>,
) {
    match trigger {
        Trigger::Rising => flex.wait_for(Event::RisingEdge).await,
        Trigger::Falling => flex.wait_for(Event::FallingEdge).await,
        Trigger::Any => flex.wait_for(Event::AnyEdge).await,
        Trigger::Low => flex.wait_for(Event::LowLevel).await,
        Trigger::High => flex.wait_for(Event::HighLevel).await,
    }

    let is_high = flex.is_high();

    pins.lock(|cell| {
        if let Some(slot) = cell.borrow_mut().get_mut(pin) {
            *slot = Some(flex);
        }
    });
    ACTIVE_WATCHES.fetch_sub(1, Ordering::AcqRel);

    match postcard::to_allocvec(&is_high) {
        Ok(payload) => {
            if !enqueue_gpio_callback(callback.as_str().into(), payload) {
                log::debug!("[gpio] watch callback dropped - cell message channel full");
            }
        }
        Err(_) => log::error!("[gpio] failed to serialize watch outcome"),
    }
}
