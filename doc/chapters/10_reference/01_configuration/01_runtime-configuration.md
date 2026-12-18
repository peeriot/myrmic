---
covers:
  - swarm/swarm/src/config.rs                        # top-level sections, unknown keys, zenoh router defaults
  - swarm/sorg-common/src/configs/exec.rs            # execution keys, defaults, fuel and memory checks
  - swarm/swarm/src/plugins/db/config.rs             # db keys and defaults
  - swarm/swarm/src/plugins/db/load_from.rs          # load_from scope and prefix defaults
  - swarm/myrmic-cli/src/cmd/runtimes.rs             # default db directory under the data folder
  - swarm/swarm-gateway/src/lib.rs                   # gateway port, anonymous
  - swarm/swarm/src/plugins/onboarding.rs            # onboarding timeout default
  - swarm/swarm/src/plugins/onboarding/run.rs        # 8 waiting requests, oldest dropped
  - swarm/swarm/src/plugins/orchestration/config.rs  # orchestration init_timeout_secs
  - swarm/swarm-telemetry/src/config/mod.rs          # db_retention
  - swarm/swarm-telemetry/src/config/logs.rs         # logs format, env_filter, otel_endpoint
  - swarm/swarm-telemetry/src/config/metrics.rs      # metrics otel_endpoint
  - swarm/swarm-telemetry/src/config/traces.rs       # traces otel_endpoint
status: partial  # gateway, db, telemetry keys and the mqtt, introspection, embedded_log sections are missing
---

# Runtime Configuration

A Myrmic runtime can be configured in two ways:
- By passing a YAML file at startup.
- Through CLI flags when running the start command. This covers a reduced set of options compared to the YAML file.

Both options are applied at startup with `myrmic runtimes start`. See [myrmic runtimes start](../02_myrmic-cli/04_runtimes/01_start.md) for details and examples.

When starting a runtime without a config file or CLI flags, it starts with built-in defaults. A restart is required to apply a configuration change, except for `telemetry.db_retention` and `telemetry.logs.env_filter`, which can be changed on a running runtime.

This page covers configuration through the YAML file. It is structured as top-level sections, each controlling a specific aspect of the runtime.

## `zenoh` *(advanced)*

Since Myrmic uses Zenoh as its transport layer. Configure it directly under the `zenoh` key - mode, peer discovery, transport, and connectivity. For the fields Zenoh itself documents, see the [Zenoh default config reference](https://github.com/eclipse-zenoh/zenoh/blob/main/DEFAULT_CONFIG.json5). Myrmic runs a fork of Zenoh, so that document does not list every key a runtime accepts. The fork-only keys are documented here:

The `--connect` and `--listen` flags of [`myrmic runtimes start`](../02_myrmic-cli/04_runtimes/01_start.md) merge into `zenoh.connect.endpoints` and `zenoh.listen.endpoints` (`--listen` replaces the default listen endpoint), and `--multicast-group` overrides `zenoh.scouting.multicast.address`.

A runtime defaults to Zenoh `mode: router`, so data reaches runtimes that are not directly connected, for example two runtimes that each only connect to a third one. Only values still at the Zenoh default are filled in: `zenoh.listen.endpoints` for routers becomes `["tcp/[::]:7447"]` and `zenoh.scouting.multicast.autoconnect` for routers becomes `["router", "peer", "client"]`. A plain (not per-mode) list applies as written, so use `listen.endpoints: ["tcp/[::]:7448"]` (or `z.listen.port(7448)` in jsonnet) to pin a port; it applies in every mode, `peer` included. A per-mode router value that equals Zenoh's own default cannot be told apart from an unset one and is replaced too; every other explicit per-mode value is kept. If port 7447 is in use, `myrmic runtimes start` falls back to a random port and warns, unless the port is pinned with a plain list. Setting `mode: peer` or `mode: client` opts out of these defaults, but a peer does not relay traffic, so multi-hop routing across a topology that is not fully connected no longer works.

Applications and tools (the CLI, the gateway, your own programs) attach to a swarm as Zenoh clients, not as peers: a peer that connects to several runtimes gets each request delivered once per runtime, so a request such as a deploy can reach its target twice. A client holds one session to one runtime and fails over to another. Switch all runtimes of a swarm to router mode together.

- `scouting/interface_poll_interval` *(optional)* - How often the runtime re-reads the host's network interfaces, in milliseconds. This is what lets a runtime notice that its own IP address changed and re-announce itself without a restart - see [Operating a swarm](../../05_guides/09_operating-a-swarm.md#discovery-identity-and-placement) for what it does and which nodes it does not help. Defaults to `10000`. `0` turns the poll off for the life of the process, and a later change to a running runtime cannot turn it back on. The value must be a non-negative whole number: a float or a negative number is rejected at parse time, so a runtime started with one does not come up, and a write of one to a running runtime is refused.

## `execution`

Configures the execution behavior.

- `mailbox_poll_interval_ms` *(optional)* - How often the runtime checks for new inbound messages, in milliseconds. On OS Nodes it also spaces the retries of a failing Event (give or take 20%). Defaults to `5000`.
- `mailbox_batch_size` *(optional)* - Number of event rows fetched per mailbox poll interval. Defaults to `64`.
- `tags` *(optional)* - Capability tags this runtime advertises. Controls which Cells are placed on this runtime. Tags set here are combined with any additional tags passed via the CLI at startup. Defaults to none.
- `runner_fuel` *(optional)* - Compute budget of one handler invocation, counted in wasmtime fuel (roughly one unit per executed wasm instruction). Every invocation gets a fresh budget, independent of the Cell and of previous invocations; time the Cell spends waiting in runtime operations does not use fuel. Defaults to `1000000000`, which takes about 2 seconds to burn on a current desktop CPU; slower CPUs need proportionally longer. A handler that exceeds the budget runs out of fuel, which is a trap and so a crash of the Cell, not a handler error: see [Trap or panic](../03_myrmic-sdk/11_error-model.md#trap-or-panic) for what happens to the Cell and to the invocation. The old name `max_fuel_per_handler` is still accepted. See [External Links](#external-links) for the underlying wasmtime fuel mechanism.
- `runner_fuel_max` *(optional)* - The largest fuel budget this runtime allows. Reserved for per-Cell budgets, which do not exist yet: every Cell currently runs with `runner_fuel`. Defaults to `runner_fuel`. A `runner_fuel` above `runner_fuel_max` is a configuration error and the runtime does not start.
- `cell_memory` *(optional)* - Memory limit of one Cell, in bytes. A Cell whose module declares more initial memory is not deployed, and the error names this limit. Growing memory past the limit fails (`memory.grow` returns `-1`) instead of ending the Cell. Defaults to `16777216` (16 MiB).
- `cell_memory_max` *(optional)* - The largest memory limit this runtime allows. Reserved for per-Cell limits, which do not exist yet: every Cell currently runs with `cell_memory`. Defaults to `cell_memory`. A `cell_memory` above `cell_memory_max` is a configuration error and the runtime does not start.
- `fuel_yield_interval` *(optional)* - Number of fuel units a Cell consumes before yielding to the async scheduler, letting other tasks run. See [External Links](#external-links) for the underlying wasmtime fuel mechanism. Defaults to `1000`.
- `init_timeout_secs` *(optional)* - How long to wait for a Cell to initialize, in seconds. If exceeded, initialization fails and the entire deployment is rolled back. Defaults to `10.0`.
- `max_delivery_attempts` *(optional)* - How often a failing message is handed to its Handler before it is moved to the Cell's [dead letters](../02_myrmic-cli/06_cells/04_dead-letters.md). A Handler error and a trap both count as a failed attempt; a trap also ends the Cell's incarnation, so on an OS Node an Event whose Handler traps goes to the dead letters at once. The count is kept in memory per message and starts again after a Node restart. `0` means unlimited: a failing message is retried until it succeeds, but a Command without a Handler is still dead-lettered. An Event that always fails then holds back the other Messages of its Cell. Defaults to `3`. Boards use the fixed default and have no setting. A failure that a retry can fix does not count here, see `max_temporary_attempts`.
- `max_temporary_attempts` *(optional)* - How many runs in all a message gets when its Handler's transaction keeps failing for a reason that a retry can fix, before it is moved to the Cell's [dead letters](../02_myrmic-cli/06_cells/04_dead-letters.md). That is a conflict with a concurrent transaction, or data that cannot be reached right now, whether the db refuses the commit, a read of the Handler fails and the Handler passes the error on, or a send to another Cell cannot look up that Cell's placement and the Handler then fails. These failures do not count against `max_delivery_attempts`. The Cell waits between the runs, 100 ms at first, doubling up to 5 s, give or take 20%, and its other Messages wait meanwhile; a Command keeps its place in the queue. The reason of the dead letter then starts with `temporary failure 100/100:` and names the error, like `Conflict: ...` or `Unavailable: ...`. `0` means unlimited. If it is not set, it is `100`, or unlimited when `max_delivery_attempts` is `0`. The count is kept in memory per message and starts again after a Node restart. OS Nodes only: Boards have no setting.

## `db`

Configures storage behavior.

- `directory` *(optional)* - Path to the directory where data is stored on disk. If omitted, the runtime uses a persistent database under its data folder (`~/.local/share/myrmic/<id>/db` on Linux). Start the runtime with [`runtimes start --tmp`](../02_myrmic-cli/04_runtimes/01_start.md) for an in-memory database that is lost on restart.
- `gc_interval` *(optional)* - Garbage collection scan interval. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings (e.g. `"100ms"`, `"30s"`, `"1min"`). Defaults to `"60s"`.
- `tx_idle_timeout` *(optional)* - How long an RPC transaction may sit unused before the store rolls it back. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings. Defaults to `"5min"`.
- `load_from` *(optional)* - Loads files from disk into the database as blobs at startup. Each entry accepts:
  - `path` - **Required.** File or directory to read. If a directory, all files inside are loaded.
  - `scope` *(optional)* - The scope the files are stored under, in `namespace/database/schema` format. Defaults to `p/p/d`.
  - `prefix` *(optional)* - Prepended to each filename to form the database key. Must start and end with `/`. Defaults to `/`. e.g. a file named `token` with `prefix: "/secrets/"` is stored at key `/secrets/token`.
  - `max_depth` *(optional)* - When `path` is a directory, controls how deep to recurse. By default all files at any depth are loaded.

## `gateway`

When this section is present, the runtime also runs an embedded gateway - it starts and stops together with the runtime - providing an entry point for external clients to the swarm, to send commands and publish events over HTTP and WebSocket, and serving static web assets. Like the standalone gateway, it fails closed - see [`myrmic gateway`](../02_myrmic-cli/10_gateway.md).

- `port` *(optional)* - TCP port the embedded gateway listens on. Defaults to `8080`.
- `anonymous` *(optional)* - Serve mounts without a login, as `myrmic gateway --anonymous` does. Defaults to `false`: without it, every mount answers `403 Forbidden`.

To run the gateway as its own process independently of a runtime, use [`myrmic gateway`](../02_myrmic-cli/10_gateway.md) instead.

## `onboarding`

When this section is present, the runtime also runs the onboarding installer, which onboards new devices from onboarding requests, one request at a time. Up to 8 requests wait while one is running; when more arrive, the oldest waiting request is dropped. An empty section (`onboarding: {}`) enables it with the defaults.

- `timeout` *(optional)* - How long a single onboarding may take before the installer abandons it and serves the next request. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings (e.g. `"30s"`, `"5min"`). Defaults to `"5min"`.

## `orchestration`

Configures the self-organization behavior.

- `init_timeout_secs` *(optional)* - How long the Self Organization Layer waits for each confirmation step of a deployment, in seconds: a Linux runtime's answer, or, on an embedded board, the start of the module download and then the end of `#[init]`. An embedded board's module download itself is bounded by its node lease instead, so a board whose lease lapses fails the deployment. A deployment also ends at the requester's timeout. If a limit is exceeded, the entire deployment is rolled back and reported as `Timeout`; a timed-out embedded deployment is also cancelled on the board. Defaults to `15.0`.

## `telemetry`

Configures where logs go, how they are formatted, and whether telemetry is exported to an OpenTelemetry collector.

- `db_retention` *(optional)* - How long telemetry data is retained in the database. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings (e.g. `"1h"`, `"7d"`). Setting it also turns DB storage on: if omitted, no telemetry is written to the database and the `myrmic telemetry` query commands return nothing. Can be changed at runtime with [myrmic telemetry set-db-retention](../02_myrmic-cli/12_telemetry/05_set-db-retention.md).
- `logs` *(optional)*
  - `format` *(optional)* - Log line format printed to stdout. Accepts `FULL`, `COMPACT`, `PRETTY`, or `JSON`. Defaults to `FULL`. See the [tracing-subscriber format reference](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/fmt/format/index.html).
  - `env_filter` *(optional)* - Controls which logs are printed. Can be changed at runtime without a restart - see [myrmic telemetry set-filter](../02_myrmic-cli/12_telemetry/04_set-filter.md). Uses [EnvFilter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) syntax: `target=level` or just `level` (e.g. `"info"`, `"swarm=debug,warn"`). If not set, the `RUST_LOG` environment variable is used instead.
  - `otel_endpoint` *(optional)* - OpenTelemetry endpoint for log export. If omitted, logs are not exported.
- `metrics` *(optional)*
  - `otel_endpoint` *(optional)* - OpenTelemetry endpoint for metrics export. If omitted, metrics are not exported.
- `traces` *(optional)*
  - `otel_endpoint` *(optional)* - OpenTelemetry endpoint for trace export. If omitted, traces are not exported.


> If a high level section is omitted, its default configuration is used.

## Example

```yaml
execution:
  mailbox_poll_interval_ms: 200
  mailbox_batch_size: 16
  tags: [my-flag-1, my-flag-2, my-flag-3]

db:
  directory: ./my-db-data
  load_from:
    - path: ./secrets
      scope: "p/secrets/tokens"
      prefix: "/secrets/"

gateway:
  port: 8080

telemetry:
  logs:
    format: JSON
    env_filter: "info,swarm=debug"
    otel_endpoint: "http://localhost:4317"
  metrics:
    otel_endpoint: "http://localhost:4317"
  traces:
    otel_endpoint: "http://localhost:4317"
```

## See Also

- [Myrmic CLI Reference](../02_myrmic-cli.md) - full reference for all CLI commands
- [Cell and Application Configuration](./02_cell-and-application-configuration.md) - Cells and Applications Configuration

## External Links

- [wasmtime `Store::set_fuel`](https://docs.rs/wasmtime/49.0.6/wasmtime/struct.Store.html#method.set_fuel) - how a fuel budget is set on a wasm store
- [wasmtime `Store::fuel_async_yield_interval`](https://docs.rs/wasmtime/49.0.6/wasmtime/struct.Store.html#method.fuel_async_yield_interval) - yielding to the async scheduler at a fuel interval
- [wasmtime deterministic fuel](https://docs.wasmtime.dev/examples-interrupting-wasm.html#deterministic-fuel) - background on interrupting wasm execution with fuel
