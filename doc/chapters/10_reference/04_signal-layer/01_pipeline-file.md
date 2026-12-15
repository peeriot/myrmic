---
covers:
  - sdk/signal-layer/pipeline-codegen/src/pipeline.rs          # keys, required fields, list defaults
  - sdk/signal-layer/pipeline-codegen/src/validate.rs          # references, limits, one outlet per device
  - sdk/signal-layer/pipeline-codegen/src/emit/helpers.rs      # payload type names
  - sdk/signal-layer/pipeline-codegen/src/emit/taps.rs         # injected health taps
  - sdk/signal-layer/pipeline-codegen/src/emit/source_task.rs  # sample_interval_ms, batch taps refused
  - sdk/signal-layer/pipeline-codegen/src/emit/sink_task.rs    # write_interval_ms default and minimum
  - sdk/signal-layer/signal-layer-types/src/lib.rs             # source id length
  - sdk/signal-layer/signal-layer-core/src/lib.rs              # events held per event tap
  - sdk/myrmic-sdk/src/host_functions/tap.rs                   # cell-side type check, strict decode
---

# Pipeline file

The pipeline file says what a node does with its hardware: which devices produce readings, what
happens to those readings, and what a cell can see and change. It names devices, not pins, so the
same pipeline runs against any board whose devices match. In a project scaffolded by `myrmic signal-layer new` it is named `pipeline.yml`.

```yaml
pipeline:
  id: basic-sensors

sources: []
steps: []
taps: []
outlets: []
```

Only `pipeline.id` is required. The four lists all default to empty.

## `sources`

Binds a device from the board file and runs it.

| Key | Required | Meaning |
|---|---|---|
| `id` | yes | Name used to refer to this source's readings and its health, at most 32 bytes |
| `device` | yes | A device `id` from the board file |
| `config` | no | Settings the driver declared as `scope: application` |

`sample_interval_ms` is accepted in `config` on every sensor source. It is not part of the
driver's own configuration: the pipeline uses it to set the loop rate. When it is omitted, the
driver's descriptor default applies, which differs per device.

## `steps`

Transforms a value on its way through.

| Key | Required | Meaning |
|---|---|---|
| `id` | yes | Name used to refer to this step's output |
| `op` | yes | Which step module, from the [steps reference](./04_steps.md) |
| `input` | yes | What feeds it |
| `config` | no | Settings the step declared |

A step has exactly one input. Several steps may share one input, so a value can fan out.

## `taps`

Publishes a value under a name a cell can resolve.

| Key | Required | Meaning |
|---|---|---|
| `name` | yes | The name a cell resolves |
| `kind` | yes | `retained` or `event` |
| `type` | yes | The declared payload type |
| `source` | yes | What produces the value |

`retained` holds the latest value with a timestamp and reading does not consume it. `event` is a
queue the reader drains, and carries no timestamp.

A third kind, `batch`, is reserved for planned work. Declaring one fails generation with
`batch taps not yet supported by codegen`.

## `outlets`

Exposes a value a cell, or a step, can write.

| Key | Required | Meaning |
|---|---|---|
| `name` | yes | The name a cell resolves |
| `type` | yes | The value type the driver accepts |
| `device` | yes | A device `id` from the board file |
| `input` | no | A step whose output drives this outlet with no cell involved |
| `config` | no | Settings for the outlet |

`write_interval_ms` in `config` sets how often the device's task applies the latest value.
It defaults to **100 ms** and must be at least 1.

A device may be driven by exactly one outlet.

## What can be referenced

Wherever a `source:` or an `input:` is expected, one of these forms is accepted:

| Form | Refers to |
|---|---|
| `<source id>.<output name>` | one of a driver's published outputs |
| `<step id>` | the output of a step |
| `<outlet name>.<status field>` | a read-back from a device that reports its state |
| `<outlet name>.error` | faults from that outlet, as `OutletFault` |

## Payload types

These are the type names accepted in a tap's or outlet's `type` field.

| Type | Used for |
|---|---|
| `f32`, `f64` | measurements |
| `u8`, `u16`, `u32`, `u64`, `usize` | counts and raw values |
| `i32`, `i64` | signed values |
| `bool` | on/off state, such as a contact read-back |
| `DigitalState` | value for an on/off output |
| `PwmDuty` | value for a duty-cycle output |
| `ThresholdAlarm` | event from a threshold step |
| `OutletFault` | event from an outlet's `.error` |
| `HealthEvent` | a change of source health, on `_signal_layer_health` |
| `DriverHealth` | current health of a source, on `_signal_layer_health.<source id>` |

A tap's declared type is checked twice: against what produces it during generation, and against
what a cell asks for at runtime. The typed SDK calls compare their type with the declared one
before decoding and fail with a type-mismatch error; payloads are decoded strictly, refusing
trailing bytes. Only the raw byte reads and writes bypass the cell-side check.

## Limits

| Limit | Value |
|---|---|
| Taps per pipeline | 32. A pipeline with sources uses 1 of them for `_signal_layer_health` and 1 per source for its health |
| Length of a source `id` | 32 bytes |
| Outlets per pipeline | 8 |
| Events held per event tap | 8, oldest dropped when full |

## Reserved names

Names beginning with `_` are reserved for taps the generator injects. Today those are the health
taps, added automatically to any pipeline with at least one source: the event tap
`_signal_layer_health`, and one retained tap `_signal_layer_health.<source id>` per source.
