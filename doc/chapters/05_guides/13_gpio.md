# Work with GPIO pins

In some use cases, a cell needs to read a digital signal from a sensor or switch, or drive an actuator directly - an LED, a relay, a button. The Myrmic SDK gives the cell model the tools to do this through the `gpio` module (`myrmic_sdk::gpio`).

It provides:

- **Numbered pins** - a `GpioN` struct per pin, claimed by number.
- **Digital I/O** - reading a pin's level and driving it high or low, through the standard `embedded-hal` traits.
- **Toggling** - flipping a pin's driven level in one call.
- **Watching** - a one-shot, callback-delivered trigger on a rising edge, a falling edge, either edge, or a level.

This guide covers each of these in practice and shows how to use them in a cell, with code snippets throughout.

> **Note:** A `GpioN` pin is a plain digital line, sampled or driven as a single high/low value. It is not a fit for a protocol-driven peripheral that needs precise signal timing, such as an addressable RGB LED (WS2812/NeoPixel) - those need a dedicated peripheral (RMT on ESP32) and are outside the scope of this module.

## Placement requirement

GPIO pins are wired to one specific device - a pin index on one node has no relation to the same pin index on another, and a cell reading or driving a pin must run on the device the pin is actually connected to.

This requirement is expressed with capability tags:

- **Runtime** - each runtime advertises the capabilities of the device it runs on - for example `gpio` or `ble`. The `gpio` tag is advertised automatically: every embedded runtime advertises it, and a Linux runtime advertises it whenever `myrmic-cli` was built with GPIO support (see [Building with GPIO support](#building-with-gpio-support) below). Just start the runtime:

  ```bash
  myrmic runtimes start
  ```

- **Cell** - a cell declares what it needs to fulfil its function through tags at deploy time. The distributed swarm ensures the cell lands on a device that has the required capabilities to run it, and therefore the right hardware. Pass the tag directly to the deploy command:

  ```bash
  myrmic deploy my-cell --tag gpio
  ```

Tagging with `gpio` only ensures the cell lands on *a* device that can drive GPIO pins - it says nothing about which physical device or which pin numbering that device uses. Different boards wire the same pin index differently, and not every index is available on every board. A cell that must work across several board types can read the [runtime environment](../10_reference/03_myrmic-sdk/04_cell-lifecycle/04_runtime-environment.md) at startup and pick the pin per board.

For more details, explanations, and examples see:

- [Cell execution and placement](./01_cells.md#cell-execution-and-placement) - how placement tags work in practice
- [Cell and application configuration](../10_reference/01_configuration/02_cell-and-application-configuration.md) - the full `app_specs.yml` schema
- [`myrmic runtimes start`](../10_reference/02_myrmic-cli/04_runtimes/01_start.md) - starting a runtime with capability tags
- [`myrmic deploy`](../10_reference/02_myrmic-cli/05_deploy.md) - deploying cells and applications with placement tags

## Building with GPIO support

GPIO has two sides, and they are linked:

- **Build-time feature** - decides *whether* GPIO support is present in the runtime binary at all.
- **Placement capability tag (`gpio`)** - decides *where* the cell runs. A cell requests it at deploy time, and the swarm schedules the cell onto a runtime that advertises it.

A runtime advertises the `gpio` tag only when it is built with the feature. Build the runtime with GPIO support and the tag follows automatically, so the scheduler places a GPIO cell only on a runtime that can actually serve it.

### Embedded (ESP32)

GPIO support is built in by default - no feature flag needed. Every embedded firmware advertises the `gpio` tag and serves GPIO cells out of the box:

```bash
myrmic new --firmware esp32c6 my-firmware
cd my-firmware
myrmic build
```

### OS (Linux)

GPIO on Linux is opt-in, off by default. It talks to the kernel's GPIO character-device interface (`/dev/gpiochip0`) directly - no system library to install, unlike BLE - but the user running the runtime needs read/write access to that device node (root, or membership in the `gpio` group on distributions that ship one).

Install the `myrmic-cli` with its `gpio` feature, which builds the runtime with GPIO support:

```bash
cargo install --locked --path swarm/myrmic-cli --features gpio
```

Without the feature, GPIO support is compiled out of the runtime and the runtime does not advertise the `gpio` tag, so GPIO cells are not placed on it. If the feature is enabled but `/dev/gpiochip0` cannot be opened at startup (permissions, or the device is genuinely absent), the runtime does not fail to start - it just reports every pin unsupported, the same as if the feature were off.

## Claim a pin

A pin is claimed by number through its `GpioN` struct - `Gpio0` through `Gpio31`. `try_get` returns `None` when the node does not offer that pin, whether because the chip does not have it, the board does not break it out, or it is reserved for something else (a bus, a strapping pin, USB):

```rust
use myrmic_sdk::gpio::Gpio4;

let Some(pin) = Gpio4::try_get() else {
    return Err("GPIO 4 is unavailable on this node");
};
```

Claiming a pin does not reserve it - nothing stops another part of the cell claiming the same `GpioN` again. It is a handle to talk to the host about that pin, not an exclusive lock.

> **Note:** On Linux, a pin is not shared between cells: once a cell drives a pin, any other cell's read, write, toggle, or watch on it fails until the driving cell is removed. Removing the cell (deleting it, or moving it to another node) releases the pins it drove.

## Read and drive a pin

`GpioN` implements the standard `embedded-hal` digital I/O traits, so a pin is read and driven the same way as with any other `embedded-hal`-based crate.

```rust
// The cell's crate needs `embedded-hal` as a dependency for the trait methods.
use embedded_hal::digital::{InputPin, OutputPin};
use myrmic_sdk::gpio::{Gpio4, Gpio5};
use myrmic_sdk::{Metadata, Result};

#[myrmic_sdk::cmd]
fn mirror_button(_md: Metadata) -> Result<()> {
    let Some(mut button) = Gpio4::try_get() else {
        return Err("GPIO 4 is unavailable");
    };
    let Some(mut led) = Gpio5::try_get() else {
        return Err("GPIO 5 is unavailable");
    };

    if button.is_high().map_err(|_| "cannot read GPIO 4")? {
        led.set_high().map_err(|_| "cannot drive GPIO 5")?;
    } else {
        led.set_low().map_err(|_| "cannot drive GPIO 5")?;
    }

    Ok(())
}
```

A read reports the pin's level at that moment. A write returns once the host has driven the pin, and the driven level holds until the next write - there is nothing else to do to keep it there.

## Toggle a pin

`toggle` flips a pin's driven level in one call and reports the level it ended up at - `true` for high, `false` for low, done atomically by the host:

```rust
use myrmic_sdk::gpio::Gpio5;
use myrmic_sdk::{Metadata, Result};

#[myrmic_sdk::cmd]
fn blink(_md: Metadata) -> Result<()> {
    let Some(led) = Gpio5::try_get() else {
        return Err("GPIO 5 is unavailable");
    };

    led.toggle().map_err(|_| "cannot toggle GPIO 5")?;

    Ok(())
}
```

> **Note:** What "flip" means for a pin that has not been driven yet differs by platform. On Linux the host reads the pin's current level and writes the opposite. On embedded the host inverts the pin's latched output level, so the first toggle on a freshly claimed pin flips its default output level rather than a sensed input level. Once a pin has been driven at least once, both platforms behave the same: each toggle inverts the last driven level.

Pair it with a timer to blink a pin on an interval - see [How to schedule handlers](./05_scheduling-handlers.md).

## Watch for a trigger

Waiting for a pin to change level would block the cell's single handler thread until it happens - meanwhile the cell could not process any other command, event, or scheduled handler. For this reason, watching a pin is non-blocking: the cell arms a watch, registers a callback, and returns immediately. The host invokes that callback once the trigger fires.

```rust
use myrmic_sdk::gpio::{Gpio4, Trigger};
use myrmic_sdk::{Callback, Metadata, Result};

#[myrmic_sdk::cmd]
fn arm(_md: Metadata) -> Result<()> {
    let Some(button) = Gpio4::try_get() else {
        return Err("GPIO 4 is unavailable");
    };

    button
        .watch(Trigger::Falling, Callback::of::<on_press>())
        .map_err(|_| "cannot watch GPIO 4")?;

    Ok(())
}

#[myrmic_sdk::cmd]
fn on_press(_md: Metadata, level: bool) -> Result<()> {
    // level is the pin's state when the trigger fired
    Ok(())
}
```

`Trigger` covers both edges and both levels:

- `Trigger::Rising` - low-to-high transition
- `Trigger::Falling` - high-to-low transition
- `Trigger::Any` - either edge
- `Trigger::Low` - the pin is, or becomes, low
- `Trigger::High` - the pin is, or becomes, high

A level trigger fires immediately if the pin is already at that level when armed; an edge trigger always waits for the transition, even if the pin is already at the level the edge would produce.

> **Note:** A watch is one-shot - it fires once, then is done. To keep observing a pin, arm a new watch from inside the callback that just fired:
>
> ```rust
> #[myrmic_sdk::cmd]
> fn on_press(_md: Metadata, _level: bool) -> Result<()> {
>     let Some(button) = Gpio4::try_get() else {
>         return Ok(());
>     };
>     button.watch(Trigger::Falling, Callback::of::<on_press>())
>         .map_err(|_| "cannot re-arm GPIO 4")?;
>     Ok(())
> }
> ```

Only one watch can be armed on a given pin at a time - arming a second one before the first fires returns an error. `is_high`/`is_low`/`set_high`/`set_low`/`toggle` also fail while a watch is pending on that pin, since it is claimed by the host until the watch resolves.

## See also

- [How to work with commands](./02_commands.md) - the `Callback` mechanism used by `watch`
- [How to schedule handlers](./05_scheduling-handlers.md) - combine with a timer to poll or blink on an interval
- [How to work with state and storage](./06_state-and-storage.md) - persisting anything a callback needs across invocations

## Related SDK reference

- [GPIO](../10_reference/03_myrmic-sdk/09_gpio.md)
