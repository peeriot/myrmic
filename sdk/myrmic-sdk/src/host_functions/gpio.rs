//! GPIO Host functions
//!
//! Provides `GpioX` structs that implement the
//! [`InputPin`](embedded_hal::digital::InputPin) and
//! [`OutputPin`](embedded_hal::digital::OutputPin) traits, plus a callback-oriented
//! [`watch`](Gpio4::watch) method: instead of blocking, it registers a [`Callback`] naming one of
//! the cell's own `#[cmd]` handlers; the host invokes that command once, when the armed
//! [`Trigger`] fires, passing the resulting pin level.

use crate::error::ErrorCode;
use crate::{ApiResult, Callback, Command, String};

/// Macro for implementing GPIOs and their [`InputPin`](embedded_hal::digital::InputPin) and
/// [`OutputPin`](embedded_hal::digital::OutputPin) traits, plus a callback-oriented `watch`
/// method, using WASM host functions.
///
/// This implements both the `GpioX` structs and their behaviour as "Input/Output pins". This can be
/// used to easily implement the necessary functions and types for a range of pins.
///
/// # Usage
///
/// Calling the macro in a way like
///
/// ```ignore
/// impl_pin! {
///     4, 6, 7
/// }
/// ```
///
/// would expand and generate structs with names `Gpio4`, `Gpio6` and `Gpio7`. Those structs can
/// then be operated as if they were hardware pins via the embedded-hal(-async) traits.
///
/// ```
/// # fn demo() -> Result<(), embedded_hal::digital::ErrorKind> {
/// use embedded_hal::digital::{InputPin, OutputPin};
/// use myrmic_sdk::gpio::Gpio4;
///
/// let Some(mut gpio_4) = Gpio4::try_get() else {
///     panic!("GPIO 4 is not available on the host hardware");
/// };
///
/// if gpio_4.is_low()? {
///     // react to the low pin
/// }
/// if gpio_4.is_high()? {
///     // react to the high pin
/// }
///
/// gpio_4.set_low()?;
/// gpio_4.set_high()?;
/// # Ok(())
/// # }
/// ```
///
/// Each struct also exposes [`watch`](Gpio4::watch) to arm a one-shot, callback-delivered trigger
/// instead of blocking.
///
/// ```no_run
/// use myrmic_sdk::gpio::{Gpio4, Trigger};
/// use myrmic_sdk::{ApiResult, Callback, Metadata, Result};
///
/// fn arm() -> ApiResult<()> {
///     let Some(gpio_4) = Gpio4::try_get() else {
///         panic!("GPIO 4 is not available on the host hardware");
///     };
///
///     gpio_4.watch(Trigger::Any, Callback::of::<on_pin_changed>())
/// }
///
/// // The `#[cmd]` handler the host calls back once, when the trigger fires; its
/// // `bool` payload is the pin level at that moment.
/// #[myrmic_sdk::cmd]
/// fn on_pin_changed(_md: Metadata, _level: bool) -> Result<()> {
///     Ok(())
/// }
/// # fn main() {}
/// ```
macro_rules! impl_pin {
    ($($pin:expr),+ $(,)?) => {
        $(
            paste::paste!{
                #[doc = concat!("GPIO pin ", stringify!($pin), ", driven through the host's GPIO imports.")]
                #[derive(Default)]
                pub struct [<Gpio $pin>];

                impl [<Gpio $pin>] {
                    const PIN_ID: i32 = $pin;

                    /// Claims the pin if the host hardware exposes it, `None` otherwise.
                    pub fn try_get() -> Option<Self> {
                        // SAFETY: calling the imported function without handling memory
                        if unsafe { gpio_is_pin_supported(Self::PIN_ID) == 1 } {
                            Some(Self)
                        } else {
                            None
                        }
                    }
                }

                impl $crate::__reexports::embedded_hal::digital::ErrorType for [<Gpio $pin>] {
                    type Error = $crate::__reexports::embedded_hal::digital::ErrorKind;
                }

                impl $crate::__reexports::embedded_hal::digital::InputPin for [<Gpio $pin>] {
                    fn is_high(&mut self) -> Result<bool, Self::Error> {
                        // SAFETY: calling the imported function without handling memory
                        unsafe {
                            match gpio_read(Self::PIN_ID) {
                                0 => Ok(false),
                                1 => Ok(true),
                                _ => Err($crate::__reexports::embedded_hal::digital::ErrorKind::Other),
                            }
                        }
                    }

                    fn is_low(&mut self) -> Result<bool, Self::Error> {
                        // SAFETY: calling the imported function without handling memory
                        unsafe {
                            match gpio_read(Self::PIN_ID) {
                                0 => Ok(true),
                                1 => Ok(false),
                                _ => Err($crate::__reexports::embedded_hal::digital::ErrorKind::Other),
                            }
                        }
                    }
                }

                impl [<Gpio $pin>] {
                    /// Arms a one-shot watch for `trigger` on this pin.
                    ///
                    /// Returns as soon as the watch is queued; the host invokes `callback` once
                    /// with the resulting pin level when `trigger` occurs. Register another watch
                    /// from within the callback to keep observing the pin.
                    pub fn watch(
                        &self,
                        trigger: $crate::host_functions::gpio::Trigger,
                        callback: $crate::Callback<bool>,
                    ) -> $crate::ApiResult<()> {
                        $crate::host_functions::gpio::watch_pin(Self::PIN_ID, trigger, callback)
                    }

                    /// Toggles the pin's output level (low becomes high, high becomes low) and
                    /// returns the resulting level (`true` = high).
                    pub fn toggle(&self) -> $crate::ApiResult<bool> {
                        $crate::host_functions::gpio::toggle_pin(Self::PIN_ID)
                    }
                }

                impl $crate::__reexports::embedded_hal::digital::OutputPin for [<Gpio $pin>] {
                    fn set_low(&mut self) -> Result<(), Self::Error> {
                        // SAFETY: calling the imported function without handling memory
                        unsafe {
                            if gpio_set(Self::PIN_ID,0) == 0 {
                                Ok(())
                            } else {
                                Err($crate::__reexports::embedded_hal::digital::ErrorKind::Other)
                            }
                        }
                    }


                    fn set_high(&mut self) -> Result<(), Self::Error> {
                        // SAFETY: calling the imported function without handling memory
                        unsafe {
                            if gpio_set(Self::PIN_ID,1) == 0 {
                                Ok(())
                            } else {
                                Err($crate::__reexports::embedded_hal::digital::ErrorKind::Other)
                            }
                        }
                    }
                }
        })+
    };
}

// Implement all pins, then let the host function return an error whether the pin can't be used or
// whether input/output operations are available
impl_pin! {
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
}

/// A pin state of change, or level, that a pin's `watch` method can be armed on.
#[derive(Debug, Clone, Copy)]
#[repr(i32)]
pub enum Trigger {
    /// Low-to-high transition
    Rising,
    /// High-to-low transition
    Falling,
    /// Either a rising or a falling edge
    Any,
    /// The pin is (or becomes) low
    Low,
    /// The pin is (or becomes) high
    High,
}

/// Arms a one-shot watch for `trigger` on `pin`. `callback` is invoked once, with the resulting
/// pin level, when `trigger` occurs.
fn watch_pin(pin: i32, trigger: Trigger, callback: Callback<bool>) -> ApiResult<()> {
    let name = command_name(callback);
    let bytes = name.as_bytes();

    // SAFETY: the host reads `bytes.len()` bytes from the provided pointer.
    unsafe { gpio_watch(pin, trigger as _, bytes.as_ptr(), bytes.len() as i32) }.to_result()
}

/// Toggles the pin's output level and returns the resulting level (`true` = high).
fn toggle_pin(pin: i32) -> ApiResult<bool> {
    // SAFETY: no linear-memory access; scalar argument only.
    match unsafe { gpio_toggle(pin) } {
        0 => Ok(false),
        1 => Ok(true),
        err => Err(err.into()),
    }
}

/// Extracts the wire command name a callback targets.
fn command_name<T>(callback: Callback<T>) -> String {
    let command: Command = callback.into();

    command.as_ref().into()
}

#[link(wasm_import_module = "gpio")]
unsafe extern "C" {
    /// Returns whether the pin is supported and available for use on the host hardware
    ///
    /// # Arguments
    /// - pin: GPIO pin number
    ///
    /// # Returns
    /// - 0 if unavailable
    /// - 1 if available
    /// - [`crate::EINVAL`] if the passed pin is negative
    fn gpio_is_pin_supported(pin: i32) -> i32;
    /// Requests the host to set the selected GPIO pin to the selected level
    ///
    /// # Arguments
    /// - pin: GPIO pin number
    /// - level:
    ///  * `0` - Low
    ///  * `1` - High
    ///
    /// # Returns
    /// - [`crate::SUCCESS`] on success
    /// - [`crate::EINVAL`] if an invalid argument is passed
    /// - [`crate::GENERIC_ERROR`] on error
    fn gpio_set(pin: i32, level: i32) -> i32;
    /// Requests the host to read the state of a GPIO pin
    ///
    /// # Arguments
    /// - pin: GPIO pin number
    ///
    /// # Returns
    /// - 0: Low
    /// - 1: High
    /// - [`crate::EINVAL`] if a negative pin number is passed
    /// - [`crate::GENERIC_ERROR`] on error
    fn gpio_read(pin: i32) -> i32;
    /// Toggles a GPIO pin's output level (low becomes high, high becomes low)
    ///
    /// # Arguments
    /// - pin: GPIO pin number
    ///
    /// # Returns
    /// - 0: Low (the resulting level)
    /// - 1: High (the resulting level)
    /// - [`crate::EINVAL`] if a negative pin number is passed
    /// - [`crate::GENERIC_ERROR`] on error
    fn gpio_toggle(pin: i32) -> i32;
    /// Arms a one-shot watch on a GPIO pin, delivered to a named command via callback.
    ///
    /// # Arguments
    /// - pin: GPIO pin number
    /// - trigger:
    ///  * `0` - Rising edge
    ///  * `1` - Falling edge
    ///  * `2` - Any edge
    ///  * `3` - Low level
    ///  * `4` - High level
    /// - callback / `callback_len`: UTF-8 name of the command to invoke once the watch fires
    ///
    /// # Returns
    /// - [`crate::SUCCESS`] once the watch is queued
    /// - [`crate::EINVAL`] if an invalid argument is passed
    /// - [`crate::GENERIC_ERROR`] on error
    fn gpio_watch(pin: i32, trigger: i32, callback: *const u8, callback_len: i32) -> i32;
}
