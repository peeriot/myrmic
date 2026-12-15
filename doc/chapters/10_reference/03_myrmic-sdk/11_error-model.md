---
covers:
  - sdk/myrmic-sdk/src/error.rs                               # ApiError, Result
  - sdk/myrmic-sdk/src/host_functions/errors.rs               # error string stored for the runtime
  - swarm/sorg-execution/src/wasm/cell/cell_task/mod.rs       # rollback, crash ends the incarnation
  - swarm/sorg-execution/src/wasm/cell/cell_task/commands.rs  # command redelivered
  - swarm/sorg-execution/src/wasm/cell/cell_task/events.rs    # event not redelivered
  - swarm/sorg-execution/src/wasm/cell/cell_task/timers.rs    # scheduled invocation lost
  - swarm/sorg-common/src/records/app_deployment/restart.rs   # restart policies
  - sdk/myrmic-common/src/types/error.rs                      # host error codes
---

# Errors

A handler fails when its code returns an error, either by propagating the error from a call that engages the runtime or by returning an error explicitly. A handler that traps or panics does not fail: it crashes the cell. See [Trap or panic](#trap-or-panic).

A failed call to the runtime returns `ApiError`, an enum, so the code can match a case and decide what to do.

A handler returns `myrmic_sdk::Result`, whose error is a `&'static str`. Across the WebAssembly boundary a handler can only return a number, so the SDK stores the string separately.

The runtime logs a handler's failure at error level with the returned string as the message.


## Example

```rust
use myrmic_sdk::{ApiError, Metadata, String};

#[myrmic_sdk::cmd]
fn stamp(_md: Metadata, label: String) -> myrmic_sdk::Result {
    if label.is_empty() {
        // Returned on the cell's own logic.
        return Err("a label is required");
    }

    // `ApiError` converts into the handler's error type, so `?` propagates it.
    let taken_at = myrmic_sdk::now()?;

    // The error type is `&'static str`, so it takes a literal and nothing else.
    let uptime = myrmic_sdk::uptime().map_err(|_| "the node's uptime is unavailable")?;

    myrmic_sdk::info!("{label} at {taken_at:?}, node up for {uptime:?}")?;

    Ok(())
}

fn describe(error: ApiError) -> &'static str {
    match error {
        // Worth retrying: the runtime cannot serve the call yet.
        ApiError::NotReady => "not ready",

        // The rest will fail again.
        ApiError::Usage => "incorrect use",
        ApiError::Serde(context) => context,
        ApiError::TimedOut => "timed out",
        ApiError::BufferTooSmall => "buffer too small",
        ApiError::SemQuery => "invalid query",

        // Every code the SDK does not name arrives here.
        ApiError::UnknownErrorCode(code) => {
            let _ = code;
            "unknown"
        }
    }
}
```

## Behavior

### Normal

The failure is logged at error level, with the returned string as the message.

The runtime rolls back part of what the handler did.

Rolled back:

- everything written to storage
- every command and event the handler sent
- the message the handler was given

Left in place:

- every cell the handler spawned, and every cell it terminated
- every timer it armed or cancelled
- everything it logged
- everything it wrote to an outlet, a pin, or a Bluetooth peripheral

For a command, a monitor notification or an event on an OS Node, a failure of the handler's transaction that a retry can fix is not a handler error: a conflict with a concurrent transaction when the changes are committed, or data that cannot be reached right now. The same holds when a read fails that way and the handler passes the error on, or returns an error of its own, and when a send to another cell cannot look up that cell's placement and the handler then fails. The runtime then runs the invocation again after a pause, which starts at 100 ms and doubles up to 5 s, up to `max_temporary_attempts` in all (default `100`, `0` means unlimited), and it does not count against `max_delivery_attempts`. The cell's other messages wait meanwhile. At the bound the invocation is moved to the dead letters with a reason like `temporary failure 100/100: Conflict: ...`. A write that the db refuses as invalid is a handler error, not a temporary one. A board counts every failure against the fixed `3`. A scheduled invocation is lost whatever the reason, and a failed initialization fails the deployment.

Afterwards, what happens to the invocation depends on what it was:

- **a command** - delivered again, up to `max_delivery_attempts` in all (see [Runtime configuration](../01_configuration/01_runtime-configuration.md#execution)), then moved to the cell's [dead letters](../02_myrmic-cli/06_cells/04_dead-letters.md); a command handler has to be idempotent
- **an event** - delivered again while the cell keeps running, up to `max_delivery_attempts` in all, then moved to the dead letters. If its commit failed after the db had applied it, because the reply was lost, the event runs a second time: make event handlers idempotent too
- **a scheduled invocation** - lost, and the schedule keeps running
- **a monitor notification** - delivered again, like a command
- **initialization** - the deployment fails with that error message, and the cell does not start

### Trap or panic

A trap or a panic in a command, event, scheduled or monitor handler is a crash, not a handler error. A panic ends in a trap, so the two behave the same. Running out of fuel is a trap too.

The runtime rolls back what the handler did, as for a returned error, logs the crash at error level, and ends the cell's incarnation. The instance is discarded, because its memory may be corrupt, and its timers and event subscriptions end with it.

What happens to the cell depends on how it was deployed:

- **a root** - its [restart policy](../01_configuration/02_cell-and-application-configuration.md#restart) decides. Under `on-error` or `always` it is restarted, and its initialization handler runs again.
- **a spawned cell** - it is not restarted. Its parent's [monitor handler](04_cell-lifecycle/03_cell-monitoring.md) is told that it crashed.

What happens to the invocation depends on what it was:

- **a command** - it stays in the mailbox and is delivered to the next incarnation at the same identity: the restarted root, a redeployed cell, or a child spawned again under the same name. A root with `never` and a spawned cell are not restarted, so the command waits for whatever is deployed there next. Each crash counts as a failed delivery attempt: after `max_delivery_attempts` (see [Runtime configuration](../01_configuration/01_runtime-configuration.md#execution)) the command is moved to the cell's [dead letters](../02_myrmic-cli/06_cells/04_dead-letters.md) instead of being delivered again.
- **an event** - not delivered again: on an OS Node it is moved to the cell's dead letters. A restarted cell reads only events published after it started, so events published while it was down are lost too.
- **a scheduled invocation** - lost. Timers do not survive the crash; arm them again in the initialization handler.
- **a monitor notification** - delivered again and dead-lettered after its attempts, like a command. A trap in the monitor handler crashes the parent as well.
- **initialization** - the deployment fails, as for a returned error, and the cell does not start.

## API documentation

For every error variant, see [`ApiError`](https://docs.myrmic.dev/myrmic_sdk/git/myrmic_sdk/enum.ApiError.html). For the handler's result type, see [`Result`](https://docs.myrmic.dev/myrmic_sdk/git/myrmic_sdk/type.Result.html).
