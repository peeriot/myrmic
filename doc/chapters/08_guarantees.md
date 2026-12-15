---
sidebar_label: Guarantees
covers: []
---

# What Myrmic Guarantees Today

If Cell, Node, or Mailbox is new to you, start with [Core Concepts](./06_concepts.md).

Failures in distributed systems are easy to describe imprecisely.

This page states what the developer preview promises, so you can build on it. It also states what the preview does **not** promise, so you do not rely on behaviour that is not there.

> **Reproduce anything here that matters to you.** This page should be versioned with every release.

Because the project is still in preview, ambiguous or release-sensitive behaviour is described conservatively.

| Topic | What Myrmic guarantees today | Coming |
| --- | --- | --- |
| **Tracked delivery** | A tracked Message is pursued until it reaches the Mailbox on the Node where the destination Cell is currently running. Delivery is local to that Node and can be revoked: if the Cell is recreated elsewhere, the Message becomes undelivered again and is pursued anew. There is one copy of the Mailbox by default. Losing its Node also loses the Messages it holds. In 0.5.0, commands sent during a 45-second partition were delivered exactly once after it healed, including across a non-clique topology. | **Durability:** the Mailbox is held by a quorum and survives the loss of one Node. |
| **Best-effort delivery** | Tried once. It may never arrive, and the sender is not notified. Addressing a Cell that does not exist produces an immediate error. | - |
| **Duplicates** | Myrmic does not intentionally create another copy after a Message reaches the current Mailbox. A Handler can still see the same logical work twice if a caller sends again, a redeployment overlaps, or a commit does not complete cleanly. A Command whose Handler returns an error is retried. A trap or panic in a Handler is a crash, not a Handler error: the Cell's incarnation ends, its restart policy decides what follows, and the Command it was handling is delivered again to the next incarnation. Both count as a failed attempt, and the attempts are bounded by the Node setting `max_delivery_attempts` (default `3`, `0` means unlimited, see [Runtime configuration](10_reference/01_configuration/01_runtime-configuration.md#execution)). A Command that keeps failing or keeps crashing the Cell, and a Command the Cell has no Handler for, ends in the Cell's [dead letters](10_reference/02_myrmic-cli/06_cells/04_dead-letters.md) instead of being retried again. On an OS Node, a commit that fails for a reason a retry can fix, a conflict with a concurrent transaction or an unreachable db, is not a failed attempt: the Command is run again after a pause (100 ms, doubling up to 5 s, give or take 20%) before the Commands behind it, up to the Node setting `max_temporary_attempts` (default `100`, `0` means unlimited), and then ends in the dead letters with the error as the reason. A send to another Cell whose placement cannot be looked up counts as temporary too, when the Handler then fails. The Cell's other Messages wait meanwhile, so a Cell whose data stays unreachable is held up for minutes. An Event is retried in place with the same pause. A board counts every failure against the fixed `3`. If the reply to a commit is lost although the db applied it, a Command is read again from its mailbox before it is retried, which makes a second run unlikely but not impossible, since a lagging copy of the mailbox can still show it; an Event runs again, because its read position is kept in memory only. A failing Event is retried the same way, one mailbox poll interval apart on an OS Node (give or take 20%) and a fixed 5 s apart on a board, but only within one run of the Cell. An Event whose Handler traps on an OS Node goes to the dead letters at once, as the crash ends that run. An Event in flight when the Node crashes is lost, and so is an Event whose dead letter cannot be written (logged). With `0` an Event that always fails holds back the Cell's other Messages. A Command whose move to the dead letters fails stays queued; once its attempts are used up it gets a letter with the crash reason (a Command without Handler is just delivered again). The same holds at the temporary bound: a Command whose letter cannot be written is run again. The count lives in memory, so a Node restart resets it. Make every Handler safe to run twice. | **Durability:** request identity and deduplication for supported client Commands. |
| **What commits together** | While a Command Handler runs, one transaction on the Node covers Mailbox consumption, Cell State, and outbound Messages. If the destination Cell's Mailbox lives on another Node, it is outside that local unit. In the current preview, do not assume that every failed Handler has rolled back every part of its work. Write defensively until the release contract confirms the hardened behaviour. | **Durability:** atomic delivery across Nodes. The committed batch for a Consistent Cell is then held by a quorum. |
| **External effects** | HTTP calls, MQTT publishes, and actuator writes happen outside the Cell transaction. If surrounding work fails, the effect may already have happened. Make effects idempotent or accept at-least-once behaviour. | **Durability:** effectively-once behaviour only for sinks that support deduplication or fencing. |
| **Ordering** | Inside one Cell, there is one ordered stream and one Handler runs at a time. Across Cells, there is no global order at any stage. | - |
| **State durability** | Cell State is durable across a process restart. By default, the State is held as one copy, so it is not durable if the Node holding it is lost. Platform metadata is available on every Node, and Cell binaries are available on Linux Nodes. A Swarm Admin can configure replication for a scope, but that is not the default guarantee. In 0.5.0, this durability was verified against `kill -9`, power loss, and a full disk: acknowledged writes survived and the database recovered on the next start. | **Durability:** acknowledged writes to a Consistent Cell are held by a quorum. |
| **When a Node is lost** | Affected deployments are removed and reported. A Cell deployed with a restart policy of `always` or `on-error` is then started on another qualifying Node, about 70 seconds after the loss. It is a restart, not a resumption: the new instance begins from whatever State it can reach, and any State that lived only on the lost Node is gone unless it was replicated. A Cell without a restart policy is not restarted. | **Partition Tolerance:** a surviving majority elects a new leader and serving role. **Durability:** the Consistent Cell resumes elsewhere from replicated State. |
| **One running copy** | Redeploying a class that has active instances is refused: delete the instance first. Undeploy returns when Myrmic has forgotten the Cell, not when the halt has been acknowledged. | **Partition Tolerance:** fencing enforces one active serving copy. Deploy and stop operations are acknowledged. |
| **Waiting and retrying** | Cells do not block on other Cells. They dispatch a Command and receive a later callback. External clients may wait, but a timeout means the outcome is unknown. There is no request identity, so sending again creates a new Command. Timers and Event positions do not survive a Cell restart. | **Durability:** request identity, deduplication, and durable timers. |
| **Isolation between Cells** | A Cell cannot read or overwrite another Cell's private data. Its scope is derived from its own identity. Messages between Nodes currently carry no cryptographic proof of the sender, so the preview assumes a trusted network. | **Partition Tolerance or Secure Swarm:** authenticated principals and an authenticated fabric. |
| **Execution isolation** | Each Cell runs in a WebAssembly sandbox with its own linear memory and no WASI, so it has no direct access to files, sockets, processes or the host clock. Every Cell on a Node reaches the same set of host functions; capability tags only steer placement and do not restrict them. On Linux the set is the `cell`, `db`, `gateway`, `time`, `runtime`, `logging`, `error`, `arguments`, `tap` and `outlet` modules, plus `ble` in builds with BLE support. On MCUs it is the `arguments`, `cell`, `db`, `error`, `gpio`, `logging`, `outlet`, `runtime`, `tap` and `time` modules, plus `ble` on boards built with BLE support. On Linux, each Cell's memory is limited by `execution.cell_memory` (16 MiB by default): a Cell whose module declares more initial memory is not deployed, and growing past the limit fails. Fuel metering is on, and the budget per handler run is `execution.runner_fuel` (1000000000 by default); a handler that runs out of fuel traps, which crashes the Cell. Both settings are in the [runtime configuration](./10_reference/01_configuration/01_runtime-configuration.md#execution) and are one value for the whole runtime. On MCUs there is no compute budget: a Node hosts one Cell, and if that Cell never yields it stops handling messages and nothing interrupts it, not even an undeploy, because the hardware watchdog guards the system tasks, not Cell execution. Time and throughput isolation are not hard guarantees in the preview. | Planned, not yet assigned to a stage: a Cell reaches only the host functions its declared capabilities grant, a compute time limit per handler run, and compute and memory limits chosen per Cell. |
| **Deployment** | Application deployment is all-or-nothing and rolls back on failure. Unsupported combinations are refused. Tearing down a Cell removes its instance record, so a later deployment creates a new Cell rather than resuming the old one. | **Partition Tolerance:** deploy and undeploy become idempotent and acknowledged. |

## Four rules for writing a Cell

1. **Make every Handler safe to run twice.** Idempotency is part of the interface.
2. **The absence of a callback does not mean the Command failed.** Never compensate on that assumption.
3. **Assume one copy of your State** unless your deployment explicitly configures otherwise.
4. **Order what you need yourself.** There is order inside a Cell and none between Cells.

## Read future claims by stage

- **Partition Tolerance** changes the guarantees for authority and for which Cell instance may serve. It does not replicate Cell data.
- **Durability** changes the durability of Cell State and Mailboxes.
- **Secure Swarm** covers trust, reconfiguration, controlled self-healing, upgrades, and declared merge rules.

## Verification

Myrmic's public guarantees are intended to be checked rather than believed.

### Deterministic protocol core

The roadmap architecture uses a deterministic, sans-IO protocol core:

```text
step(input, context) → effects
```

Time and randomness are injected. The same input and seed can reproduce the same protocol decisions.

This supports replayable authority and failure scenarios, but it does not prove faults the harness does not inject.

### Match evidence to the claim

Different properties need different evidence:

- runnable tests for message, handler, transaction, and deployment behaviour,
- seeded scenarios for leadership, fencing, and serving behaviour,
- deliberate loss of the Node that holds the only data copy,
- staged demonstrations for Partition Tolerance and Durability,
- published load tests only when topology, configuration, raw results, and reproduction commands are available.

### Publish mechanisms before numbers

The developer preview does not publish unverified throughput, latency, or recovery figures as facts.

When measurements are published, they should include:

- the exact release,
- hardware and Node topology,
- workload and state size,
- failure injection method,
- configuration and replication settings,
- raw results and reproduction steps,
- known limits.

### A green suite is not the whole contract

Tests can verify only the behaviour they exercise. The versioned guarantee page remains the public contract, and each release should connect every row to an observable check.

### Visual honesty

Architecture diagrams use:

- solid elements for the developer preview,
- amber dashed elements labelled with **Partition Tolerance** or **Durability** for future capability.

A diagram must not make a roadmap element look like current behaviour.

> **Do not just read the claims. Reproduce them.**

## See also

- [Failure Behaviour](./07_architecture/04_failure-behaviour.md) - what happens when a Node is lost
- [Roadmap](./09_roadmap.md) - what future stages are intended to add
