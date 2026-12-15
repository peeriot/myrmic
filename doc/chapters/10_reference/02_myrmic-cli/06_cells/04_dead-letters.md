---
covers:
  - swarm/myrmic-cli/src/cmd/cells/dead_letters.rs          # args, list and inspect output
  - swarm/cell-protocol/src/dead_letter.rs                  # kinds, reasons, version marker
  - swarm/sorg-execution/src/wasm/cell/state/commands.rs    # when a Command is dead-lettered
  - swarm/sorg-execution/src/wasm/cell/cell_task/events.rs  # when an Event is dead-lettered
  - swarm/sorg-common/src/configs/exec.rs                   # max_delivery_attempts default
---

# myrmic cells dead-letters

## Name
`myrmic cells dead-letters` - List or inspect the messages a cell could not process

## Synopsis
```
myrmic cells dead-letters list <SRI/SRN>
myrmic cells dead-letters inspect <SRI/SRN> <ID>
```

## Description
A cell's dead letters hold the messages it could not process, so that they are kept for inspection instead of being retried forever. A message ends up there when:

- a Command fails `max_delivery_attempts` times (default `3`), whether its Handler traps, returns an error, or the attempt ends without a result because the Cell crashed;
- on an OS Node, a Command or an Event keeps failing for a reason that a retry can fix, such as a conflict with a concurrent transaction or an unreachable db, `max_temporary_attempts` times (default `100`; a board counts every failure against the fixed `3`);
- a Command has no Handler in the cell;
- an Event Handler fails `max_delivery_attempts` times within one run of the cell;
- an Event Handler traps on an OS Node, which ends that run of the cell;
- a stored message cannot be decoded.

See [`max_delivery_attempts` and `max_temporary_attempts`](../../01_configuration/01_runtime-configuration.md#execution) for the settings and [Guarantees](../../../08_guarantees.md) for what a retry means. Rows written by an older version have no version marker and are shown as `unreadable`.

## Subcommands
`list`

Prints one line per dead letter: its id, the time (when the Command was queued, or when the Event was dead-lettered), the kind, the name and the reason. The kind is `command`, `event`, `payload` (bytes that were no message at all) or `unreadable`. The name is the Command or Event name, or `-`. A failed Handler gives a reason like `attempt 3/3 failed: <error>`; a message that kept failing for a temporary reason gives `temporary failure 100/100: Conflict: <error>` or `Unavailable: <error>`; a Command without a Handler gives `NoHandler`.

`inspect`

Prints the line `list` shows for the dead letter with the given id, followed by the sender (`external` if the message came from outside a cell) and the payload as base64. Fails if the cell has no dead letter with that id.

## Options
`-v` / `--verbose`

Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

`-h`, `--help`

Prints help information.

## Examples

1. List the dead letters of a cell:

```bash
myrmic cells dead-letters list my-cell
```

2. Show one of them with its payload:

```bash
myrmic cells dead-letters inspect my-cell 0195a1c2-7e4b-7a10-9c3d-2f5e8b6a1d40
```
