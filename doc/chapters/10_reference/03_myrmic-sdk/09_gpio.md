# GPIO

> **Availability:** Linux and embedded runtimes
> **Build-time requirement:** GPIO support must be compiled into the runtime binary - the `gpio` feature when installing the OS `myrmic-cli`. Always present on embedded, no extra feature needed. The `gpio` capability tag only affects placement, not whether GPIO support is present in the binary. See [Building with GPIO support](../../05_guides/13_gpio.md#building-with-gpio-support).

GPIO gives a cell direct access to numbered digital pins. A pin can be read, driven high or low, toggled, or armed with a one-shot trigger that calls back into the cell.

## Operations

- Ask for a numbered pin.
- Read whether a pin is high or low.
- Drive a pin high or low.
- Toggle a pin's driven level.
- Arm a one-shot trigger on an edge or a level, delivered to a callback.

## Example

The cell's crate needs `embedded-hal` as a dependency, for the read and write traits.

```rust
use embedded_hal::digital::{InputPin, OutputPin};
use myrmic_sdk::gpio::{Gpio4, Gpio5, Trigger};
use myrmic_sdk::{Callback, Metadata, Result};

#[myrmic_sdk::cmd]
fn mirror_button(_md: Metadata) -> Result<()> {
    // None for a pin this node does not offer.
    let Some(mut button) = Gpio4::try_get() else {
        return Err("GPIO 4 is unavailable");
    };
    let Some(mut led) = Gpio5::try_get() else {
        return Err("GPIO 5 is unavailable");
    };

    // Read the button and drive the indicator to the level just read.
    if button.is_high().map_err(|_| "cannot read GPIO 4")? {
        led.set_high().map_err(|_| "cannot drive GPIO 5")?;
    } else {
        led.set_low().map_err(|_| "cannot drive GPIO 5")?;
    }

    // Fires `on_button_change` once, the next time the button's level changes.
    button
        .watch(Trigger::Any, Callback::of::<on_button_change>())
        .map_err(|_| "cannot watch GPIO 4")?;

    Ok(())
}

#[myrmic_sdk::cmd]
fn on_button_change(_md: Metadata, level: bool) -> Result<()> {
    // level is the pin's state when the trigger fired
    Ok(())
}
```

## Behavior

### Normal

Asking for a pin only checks that the node offers it. The pin is never reserved, so it can be used from anywhere in the cell.

A read reports the level at that moment. A write returns once the node has written the pin, and the driven level holds until the next write or toggle. A toggle flips the driven level and reports the level it ended up at.

On Linux, a write or toggle claims the pin as an output for the cell that made it, and the claim lasts until the cell reads or watches the pin itself or the cell is removed (deleted, moved to another node, or crashed). When the cell is removed, the pin is released: a pin that was an input before the cell drove it goes back to being an input, and a pin that was already an output is left at the level the cell last drove. A newer deployment of the same cell takes the claim over; if that deployment fails, the claim goes back to the deployment still running.

A watch is one-shot and non-blocking: `watch` registers a callback and returns at once, without waiting for the trigger. The host invokes the named callback exactly once, with the pin's level at the moment the trigger fired. A level trigger (`Trigger::Low`/`Trigger::High`) fires immediately if the pin is already at that level; an edge trigger (`Trigger::Rising`/`Trigger::Falling`/`Trigger::Any`) always waits for the transition, even if the pin is already at the level the edge would produce. To keep observing a pin, arm a new watch from inside the callback that just fired.

### Errors

A read, a write, a toggle, or arming a watch fails when the node does not offer the pin. Only one watch can be armed on a given pin at a time - arming a second one before the first fires fails, as does any read, write, or toggle on a pin with a watch pending, since the host holds it until the watch resolves.

On Linux, a pin that one cell drives is not available to any other cell: another cell's read, write, toggle, or watch on it fails until the driving cell is removed.

### Limits

A node offers only the pins its chip has, that its board breaks out, and that nothing else already uses (a bus, a strapping pin, USB).

Pin numbering is per-device - the same pin index means something different, or nothing at all, on a different board. A cell that must work across several board types picks the pin per board using the [runtime environment](./04_cell-lifecycle/04_runtime-environment.md).

Electrical limits, pull resistors, drive strength, and safe pin use depend on the board and lie outside this API. `GpioN` is a plain digital line - it is not a fit for a protocol-driven peripheral that needs precise signal timing, such as an addressable RGB LED.

## Pins available per chip

The set of pins a node offers is decided by the runtime, per chip. The table below lists the GPIO indices the **default ESP32 firmware** exposes to cells - what you get from `myrmic new --firmware <chip>` followed by `myrmic build`. `try_get` returns `None` for any index not offered.

| Chip | GPIO indices offered by default | Count |
|------|---------------------------------|-------|
| ESP32-C5  | 0, 1, 6, 8, 9, 10, 23, 24 | 8 |
| ESP32-C6  | 0, 1, 2, 3, 8, 10, 11, 14, 18, 19, 20, 21, 22, 23, 27 | 15 |
| ESP32-C61 | 0, 1, 2, 22, 23, 24, 25, 26, 27, 28, 29 | 11 |

Caveats for the ESP32-C6:

- **Package variants** - GPIO 10, 11, and 27 exist only on the QFN40 package, and GPIO 14 only on QFN32. A pin the firmware offers is still `None` on a package that physically lacks it.
- **USB serial** - GPIO 12 and 13 are deliberately withheld so they stay available for serial-over-USB, even though the chip has them.

Every other index in a chip's range is withheld by the firmware because it is not a free general-purpose pin on that chip (flash, strapping, and similar), so it is never handed to a cell.

This is the default set, and it can shrink further:

- **Signal-layer (pipeline) firmware** hands GPIO to the signal layer and offers a cell only the pins the board manifest does not claim.
- **A custom board** can reserve any pin in firmware, removing it from what a cell sees.

A **Linux** runtime has no fixed table: it offers every line of the GPIO character device it opens (`/dev/gpiochip0`) - the full `0..N` range for that chip's line count, with nothing withheld.

## API documentation

See the API documentation for [`myrmic_sdk::gpio`](https://docs.myrmic.dev/myrmic_sdk/git/myrmic_sdk/gpio/index.html), which covers the pin types, `Trigger`, and the `watch`/`toggle` methods.
