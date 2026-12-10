# Know when hardware fails

Sensors come loose. A bus goes quiet. A device that answered a moment ago stops answering. The
Signal Layer notices, and it tells you in three ways: the reading disappears, an event says what
changed, and the source's current state stays readable for as long as it holds.

This page is about the last two. It follows on from reading values, because the question it
answers is the one an empty reading leaves open: is there no value yet, or has something broken?

The SDK provides the tools needed to hear about this: health arrives on ordinary taps, so a cell
reads it with the same functions it uses for any other value.

## Four states

Every source in a pipeline is in one of four states.

**Unknown.** The source has not been sampled yet. This is the state every source starts in, and
it lasts until the first sample succeeds or fails. With a long sample interval that can be a
while.

**Up.** The driver initialised and its last sample succeeded.

**Degraded.** A sample failed on a source that had been working, or the very first sample
failed. The pipeline clears that source's retained taps, so reads return no value rather than a
stale one, and it re-runs the driver's bring-up on the next tick to try to recover.

**Down.** Bring-up itself has not succeeded, either at boot or after a failure knocked the source
back into bring-up. Nothing has been published, so there is nothing to clear.

The two failure states differ in what they tell you. `Degraded` means a sample failed. `Down`
means the device does not even come up. A sensor you forgot to wire reports `Down` forever; a
sensor whose jumper falls out reports `Degraded` and then keeps trying.

Recovery is automatic in both cases. The source re-runs bring-up every tick, and the first
successful sample puts it to `Up`. A source is never reported `Up` before a sample succeeded.

![Up moves to Degraded when a sample fails, clearing the retained taps; Degraded moves to Down when bring-up fails on the retry; both recover to Up](../../../images/signal-layer-health.svg)

## Where the state is published

Any pipeline with at least one source publishes health in two places. You declare neither;
codegen adds them. A pipeline with no sources has no health taps, because there is nothing to
report on.

### The current state, per source

Each source has a retained tap named `_signal_layer_health.` followed by the source's `id` from
the pipeline file. It holds the source's current state, and its timestamp is the moment the
source entered that state:

```rust
use myrmic_sdk::signal_layer::DriverHealth;
use myrmic_sdk::tap::Tap;

let Some(health) = Tap::resolve("_signal_layer_health.room_environment")? else {
    return Ok(());  // the pipeline has no source of that name
};

if let Some((since, state)) = health.read_typed::<DriverHealth>()? {
    match state {
        DriverHealth::Up => {}
        DriverHealth::Unknown => myrmic_sdk::info!("room_environment has not sampled yet")?,
        DriverHealth::Degraded | DriverHealth::Down => {
            myrmic_sdk::warn!("room_environment is {state:?} since {since} ms")?;
        }
    }
}
```

This is the tap to read when a cell starts. It answers "how is this sensor right now" no matter
when the cell was deployed: a sensor that failed an hour before your cell was loaded still reads
`Down`. Reading it takes nothing away, so any number of cells can read it.

A cell that does not know the source names can find these taps by listing the node's taps and
picking the names with the `_signal_layer_health.` prefix.

### The changes, as events

The event tap `_signal_layer_health` carries every change of every source. Each event names the
source by its `id` and says what it changed to:

```rust
use myrmic_sdk::signal_layer::{DriverHealth, HealthEvent};
use myrmic_sdk::tap::Tap;

let Some(health) = Tap::resolve("_signal_layer_health")? else {
    return Ok(());  // a pipeline with no sources
};

while let Some(event) = health.take_event_typed::<HealthEvent>()? {
    let source = event.source.as_str();
    match event.state {
        DriverHealth::Up => myrmic_sdk::info!("source {source} is up")?,
        DriverHealth::Degraded => myrmic_sdk::warn!("source {source} degraded")?,
        DriverHealth::Down => myrmic_sdk::warn!("source {source} is down")?,
        DriverHealth::Unknown => {}
    }
}
```

Drain it in a loop, the same as any event tap. Events accumulate between your polls.

There is no event for the initial `Unknown`: a source that starts and has not sampled yet has not
changed. Its first event is the first sample's outcome, `Up` when it worked.

## The source is its name

`event.source` is the source's `id` as written in the pipeline file, and the retained tap carries
the same `id` in its name. Moving a source up or down in the file changes nothing a cell sees.
Renaming a source does: treat the source ids as part of the pipeline's interface, the same as
its tap names.

A source id can be at most 32 bytes long. Generation refuses a longer one.

## What silence means

An empty event queue means nothing changed since you last drained it. It does not mean every
source is healthy: the change may have happened before your cell existed, or another reader may
have taken the event.

So do not derive the current state from the events. Read it from the source's retained health
tap, and use the events to react to changes while your cell runs. A tap you expect a value from
that returns nothing is one more sign that its source is not healthy.

## Events are taken, not observed

An event tap is a queue with a single consumer. Taking an event removes it for everyone.

That matters here more than for other taps, because health is the sort of thing several cells
might want. If two cells both drain `_signal_layer_health`, each sees roughly half the events and
neither sees the full picture, with no error to indicate anything is wrong.

If more than one cell needs to know about hardware failures, have each read the retained health
tap of the sources it cares about, or have one cell drain the event tap and republish what it
learns.

The queue also has a bound. When it is full the oldest event is dropped to make room, so a cell
that polls slowly during a burst of failures loses the beginning of the story rather than the
end. That is the right way round, but it does mean the first thing that went wrong is the first
thing you lose.

## What this does not cover

Driver health is about the hardware a pipeline talks to. It says nothing about whether the node
is reachable, whether cells are running, or whether the device is keeping up. Those are separate
questions with their own answers: the runtime's own liveness supervision, and the observability
tooling that reports on nodes, cells and logs.

A source reporting `Up` means its last sample succeeded. It does not mean the value is correct,
only that the device answered.

## See also

- [Read values](./03_read-values.md) - reading values from a cell
- [Observability](../10_observability.md) - node, cell and log health

## Related SDK reference

- [Signal taps](../../10_reference/03_myrmic-sdk/07_signal-io/01_signal-taps.md)
