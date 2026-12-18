# Runtime Configuration

A runtime reads its configuration from a YAML file, given when it starts:

```bash
myrmic runtimes start runtime.yaml
```

A small file looks like this:

```yaml
# runtime.yaml
zenoh:
  listen:
    endpoints: ["tcp/[::]:7447"]   # pinned: no fallback to a random port
execution:
  tags: [greenhouse]               # cells that require this tag can run here
telemetry:
  db_retention: "1h"               # keep logs for `myrmic telemetry logs`
```

The file is optional, and so is every key in it: whatever you leave out keeps its default, and a runtime started without a file runs on the defaults alone.

A few settings are also flags of [`myrmic runtimes start`](../02_myrmic-cli/04_runtimes/01_start.md): `--listen`, `--connect`, `--multicast-group`, `--tag` and `--tmp`. A flag is combined with the file as that reference describes.

A change to the file takes effect when the runtime restarts. `telemetry.db_retention` and `telemetry.logs.env_filter` can also be changed on a running runtime, with [`myrmic telemetry set-db-retention`](../02_myrmic-cli/12_telemetry/05_set-db-retention.md) and [`myrmic telemetry set-filter`](../02_myrmic-cli/12_telemetry/04_set-filter.md).

The sections below follow the file's top-level keys: `gateway`, `telemetry`, `zenoh`, `execution`, `db`, `onboarding` and `orchestration`. A key path such as `zenoh.listen.endpoints` means `endpoints` under `listen` under `zenoh`.

## `gateway`

When this section is present, the runtime also runs an embedded gateway - it starts and stops together with the runtime - providing an entry point for external clients to the swarm, to send commands and publish events over HTTP and WebSocket, and serving static web assets. Like the standalone gateway, it fails closed - see [`myrmic gateway`](../02_myrmic-cli/10_gateway.md).

```yaml
gateway:
  port: 8080          # the default
  anonymous: false    # the default; true serves every mount without a login
```

| Key | Default | Meaning |
|---|---|---|
| `gateway.port` | `8080` | TCP port the embedded gateway listens on. |
| `gateway.anonymous` | `false` | Serve mounts without a login, as `myrmic gateway --anonymous` does. Without it, every mount answers `403 Forbidden`. |

To run the gateway as its own process independently of a runtime, use [`myrmic gateway`](../02_myrmic-cli/10_gateway.md) instead.

## `telemetry`

Configures where logs go, how they are formatted, and whether telemetry is exported to an OpenTelemetry collector.

```yaml
telemetry:
  db_retention: "1h"        # default: unset, nothing is stored
  logs:
    format: FULL            # the default
    env_filter: "info"      # default: unset, RUST_LOG is used
    otel_endpoint: "http://localhost:4317"   # default: unset, no export
  metrics:
    otel_endpoint: "http://localhost:4317"
  traces:
    otel_endpoint: "http://localhost:4317"
```

| Key | Default | Meaning |
|---|---|---|
| `telemetry.db_retention` | unset | How long telemetry data is retained in the database. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings (e.g. `"1h"`, `"7d"`). Setting it also turns DB storage on: if omitted, no telemetry is written to the database and the `myrmic telemetry` query commands return nothing. Can be changed at runtime with [myrmic telemetry set-db-retention](../02_myrmic-cli/12_telemetry/05_set-db-retention.md). |
| `telemetry.logs.format` | `FULL` | Log line format printed to stdout. Accepts `FULL`, `COMPACT`, `PRETTY`, or `JSON`. See the [tracing-subscriber format reference](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/fmt/format/index.html). |
| `telemetry.logs.env_filter` | unset | Controls which logs are printed. Can be changed at runtime without a restart - see [myrmic telemetry set-filter](../02_myrmic-cli/12_telemetry/04_set-filter.md). Uses [EnvFilter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html) syntax: `target=level` or just `level` (e.g. `"info"`, `"swarm=debug,warn"`). If not set, the `RUST_LOG` environment variable is used instead. |
| `telemetry.logs.otel_endpoint` | unset | OpenTelemetry endpoint for log export. If omitted, logs are not exported. |
| `telemetry.metrics.otel_endpoint` | unset | OpenTelemetry endpoint for metrics export. If omitted, metrics are not exported. |
| `telemetry.traces.otel_endpoint` | unset | OpenTelemetry endpoint for trace export. If omitted, traces are not exported. |

The three `otel_endpoint` keys work only in a CLI built with the `open-telemetry` feature. Without it they are accepted and ignored, and nothing says so.

## `zenoh` *(advanced)*

Myrmic uses Zenoh as its transport layer, and hands this section to it: how a runtime finds other runtimes, where it listens and what it connects to. The keys most often set, with a runtime's defaults:

```yaml
zenoh:
  mode: router                     # see "Router mode" below before changing it
  listen:
    endpoints: ["tcp/[::]:7447"]   # all interfaces, port 7447
  connect:
    endpoints: []                  # runtimes to connect to directly
  scouting:
    multicast:
      enabled: true
      address: "224.0.0.224:7446"  # the UDP group runtimes find each other on
    interface_poll_interval: 10000 # milliseconds; Myrmic only
```

| Key | Default | Meaning |
|---|---|---|
| `zenoh.mode` | `router` | The Zenoh mode. See below. |
| `zenoh.listen.endpoints` | `["tcp/[::]:7447"]` | Where the runtime accepts connections. If port 7447 is in use, `myrmic runtimes start` warns and falls back to a random port. A port set here or with `--listen` has no such fallback. `--listen` adds to this list and replaces the default. |
| `zenoh.connect.endpoints` | `[]` | Runtimes to connect to directly, such as `"tcp/192.0.2.10:7447"`, in addition to those found by multicast. `--connect` adds to this list. |
| `zenoh.scouting.multicast.enabled` | `true` | Whether the runtime finds others by multicast. |
| `zenoh.scouting.multicast.address` | `"224.0.0.224:7446"` | The multicast group. Runtimes on different groups do not find each other. `--multicast-group` replaces it. |
| `zenoh.scouting.multicast.autoconnect` | router: `["router", "peer", "client"]` | Which kinds of node the runtime connects to when it finds them. |
| `zenoh.scouting.interface_poll_interval` | `10000` | How often, in milliseconds, the runtime re-reads the host's network interfaces, so that it notices a change of its own IP address and re-announces itself without a restart - see [Operating a swarm](../../05_guides/09_operating-a-swarm.md#discovery-identity-and-placement) for which nodes this does not help. `0` turns the poll off for the life of the process, and a later change to a running runtime cannot turn it back on. Only a non-negative whole number is accepted: with a float or a negative number the runtime does not start, and a write of one to a running runtime is refused. Myrmic only. |

For every other key, see Zenoh's [default configuration](https://github.com/eclipse-zenoh/zenoh/blob/main/DEFAULT_CONFIG.json5). Myrmic runs a fork of Zenoh, so that file does not list the Myrmic-only keys; they are in the table above.

A runtime defaults to Zenoh `mode: router`, so data reaches runtimes that are not directly connected, for example two runtimes that each only connect to a third one. Only values still at the Zenoh default are filled in: `zenoh.listen.endpoints` for routers becomes `["tcp/[::]:7447"]` and `zenoh.scouting.multicast.autoconnect` for routers becomes `["router", "peer", "client"]`. A plain (not per-mode) list applies as written, so use `listen.endpoints: ["tcp/[::]:7448"]` (or `z.listen.port(7448)` in jsonnet) to pin a port; it applies in every mode, `peer` included. A per-mode router value that equals Zenoh's own default cannot be told apart from an unset one and is replaced too; every other explicit per-mode value is kept. If port 7447 is in use, `myrmic runtimes start` falls back to a random port and warns, unless the port is pinned with a plain list. Setting `mode: peer` or `mode: client` opts out of these defaults, but a peer does not relay traffic, so multi-hop routing across a topology that is not fully connected no longer works.

`zenoh.listen.endpoints` can be a plain list, used whatever the mode, or one list per mode, of which only the entry for the runtime's own mode is used:

```yaml
# a plain list: used in every mode
zenoh:
  listen:
    endpoints: ["tcp/[::]:7447"]
```

```yaml
# one list per mode: only the entry for the runtime's mode is used
zenoh:
  mode: router                    # the default, so "router" is used
  listen:
    endpoints:
      router: ["tcp/[::]:7448"]   # kept
      peer: ["tcp/[::]:7449"]     # used only with mode: peer
```

With `router: ["tcp/[::]:7447"]` instead, the value is Zenoh's own default for a router and is treated as unset, as described above: the runtime still listens on 7447, but falls back to a random port when 7447 is in use. A plain list is the simpler choice in any mode.

Applications and tools (the CLI, the gateway, your own programs) attach to a swarm as Zenoh clients, not as peers: a peer that connects to several runtimes gets each request delivered once per runtime, so a request such as a deploy can reach its target twice. A client holds one session to one runtime and fails over to another. Switch all runtimes of a swarm to router mode together.

## `execution`

How the runtime runs Cells: how often it fetches their messages, the compute and memory limits of one Cell, and the tags that decide which Cells it hosts. With the defaults:

```yaml
execution:
  mailbox_poll_interval_ms: 5000
  mailbox_batch_size: 64
  tags: []                      # e.g. [greenhouse, gpio]
  runner_fuel: 1000000000       # about 2 s of compute per handler call
  cell_memory: 16777216         # 16 MiB
  fuel_yield_interval: 1000
  init_timeout_secs: 10.0
  max_delivery_attempts: 3
  max_temporary_attempts: 100   # unlimited when max_delivery_attempts is 0
  # runner_fuel_max and cell_memory_max default to runner_fuel and cell_memory
```

| Key | Default | Meaning |
|---|---|---|
| `execution.mailbox_poll_interval_ms` | `5000` | How often the runtime checks for new inbound messages, in milliseconds. On OS Nodes it also spaces the retries of a failing Event (give or take 20%). |
| `execution.mailbox_batch_size` | `64` | Number of event rows fetched per mailbox poll interval. |
| `execution.tags` | none | Capability tags this runtime advertises. Controls which Cells are placed on this runtime. Tags set here are combined with any additional tags passed via the CLI at startup. |
| `execution.runner_fuel` | `1000000000` | Compute budget of one handler invocation, counted in wasmtime fuel (roughly one unit per executed wasm instruction). Every invocation gets a fresh budget, independent of the Cell and of previous invocations; time the Cell spends waiting in runtime operations does not use fuel. The default takes about 2 seconds to burn on a current desktop CPU; slower CPUs need proportionally longer. A handler that exceeds the budget runs out of fuel, which is a trap and so a crash of the Cell, not a handler error: see [Trap or panic](../03_myrmic-sdk/11_error-model.md#trap-or-panic) for what happens to the Cell and to the invocation. The old name `max_fuel_per_handler` is still accepted. See [External Links](#external-links) for the underlying wasmtime fuel mechanism. |
| `execution.runner_fuel_max` | `runner_fuel` | The largest fuel budget this runtime allows. Reserved for per-Cell budgets, which do not exist yet: every Cell currently runs with `runner_fuel`. A `runner_fuel` above `runner_fuel_max` is a configuration error and the runtime does not start. |
| `execution.cell_memory` | `16777216` (16 MiB) | Memory limit of one Cell, in bytes. A Cell whose module declares more initial memory is not deployed, and the error names this limit. Growing memory past the limit fails (`memory.grow` returns `-1`) instead of ending the Cell. |
| `execution.cell_memory_max` | `cell_memory` | The largest memory limit this runtime allows. Reserved for per-Cell limits, which do not exist yet: every Cell currently runs with `cell_memory`. A `cell_memory` above `cell_memory_max` is a configuration error and the runtime does not start. |
| `execution.fuel_yield_interval` | `1000` | Number of fuel units a Cell consumes before yielding to the async scheduler, letting other tasks run. See [External Links](#external-links) for the underlying wasmtime fuel mechanism. |
| `execution.init_timeout_secs` | `10.0` | How long to wait for a Cell to initialize, in seconds. If exceeded, initialization fails and the entire deployment is rolled back. |
| `execution.max_delivery_attempts` | `3` | How often a failing message is handed to its Handler before it is moved to the Cell's [dead letters](../02_myrmic-cli/06_cells/04_dead-letters.md). A Handler error and a trap both count as a failed attempt; a trap also ends the Cell's incarnation, so on an OS Node an Event whose Handler traps goes to the dead letters at once. The count is kept in memory per message and starts again after a Node restart. `0` means unlimited: a failing message is retried until it succeeds, but a Command without a Handler is still dead-lettered. An Event that always fails then holds back the other Messages of its Cell. Boards use the fixed default and have no setting. A failure that a retry can fix does not count here, see `max_temporary_attempts`. |
| `execution.max_temporary_attempts` | `100` | How many runs in all a message gets when its Handler's transaction keeps failing for a reason that a retry can fix, before it is moved to the Cell's [dead letters](../02_myrmic-cli/06_cells/04_dead-letters.md). That is a conflict with a concurrent transaction, or data that cannot be reached right now, whether the db refuses the commit, a read of the Handler fails and the Handler passes the error on, or a send to another Cell cannot look up that Cell's placement and the Handler then fails. These failures do not count against `max_delivery_attempts`. The Cell waits between the runs, 100 ms at first, doubling up to 5 s, give or take 20%, and its other Messages wait meanwhile; a Command keeps its place in the queue. The reason of the dead letter then starts with `temporary failure 100/100:` and names the error, like `Conflict: ...` or `Unavailable: ...`. `0` means unlimited, and so does leaving it unset when `max_delivery_attempts` is `0`. The count is kept in memory per message and starts again after a Node restart. OS Nodes only: Boards have no setting. |

## `db`

Where the runtime keeps its database, and files to load into it at startup. An example:

```yaml
db:
  directory: /srv/myrmic/db       # default: ~/.local/share/myrmic/<id>/db
  gc_interval: "60s"
  tx_idle_timeout: "5min"
  load_from:                      # default: nothing is loaded
    - path: /srv/myrmic/secrets   # a file, or a directory of files
      scope: "p/secrets/tokens"
      prefix: "/secrets/"         # the file token is stored at /secrets/token
```

| Key | Default | Meaning |
|---|---|---|
| `db.directory` | `~/.local/share/myrmic/<id>/db` on Linux | Path to the directory where data is stored on disk. Start the runtime with [`runtimes start --tmp`](../02_myrmic-cli/04_runtimes/01_start.md) for a temporary database in `$TMPDIR`, deleted when the runtime stops. |
| `db.gc_interval` | `"60s"` | Garbage collection scan interval. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings (e.g. `"100ms"`, `"30s"`, `"1min"`). |
| `db.tx_idle_timeout` | `"5min"` | How long an RPC transaction may sit unused before the store rolls it back. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings. |
| `db.load_from` | none | Loads files from disk into the database as blobs at startup. A list; each entry takes the keys below. |

Each `load_from` entry:

| Key | Default | Meaning |
|---|---|---|
| `path` | **required** | File or directory to read. If a directory, all files inside are loaded. |
| `scope` | `p/p/d` | The scope the files are stored under, in `namespace/database/schema` format. |
| `prefix` | `/` | Prepended to each filename to form the database key. Must start and end with `/`. e.g. a file named `token` with `prefix: "/secrets/"` is stored at key `/secrets/token`. |
| `max_depth` | no limit | When `path` is a directory, controls how deep to recurse. By default all files at any depth are loaded. |

Use absolute paths. A relative path is read from the directory the runtime runs in, and a runtime started with `--detached` runs in `/`: with `path: ./secrets` it does not start, and logs `unable to read: ./secrets: No such file or directory`.

## `onboarding` and `orchestration`

`onboarding`: When this section is present, the runtime also runs the onboarding installer, which onboards new devices from onboarding requests, one request at a time. Up to 8 requests wait while one is running; when more arrive, the oldest waiting request is dropped. An empty section (`onboarding: {}`) enables it with the defaults.

`orchestration`: how the Self Organization Layer deploys Cells.

```yaml
onboarding:
  timeout: "5min"           # the default
orchestration:
  init_timeout_secs: 15.0   # the default
```

| Key | Default | Meaning |
|---|---|---|
| `onboarding.timeout` | `"5min"` | How long a single onboarding may take before the installer abandons it and serves the next request. Accepts [humantime](https://docs.rs/humantime/latest/humantime/) duration strings (e.g. `"30s"`, `"5min"`). |
| `orchestration.init_timeout_secs` | `15.0` | How long the Self Organization Layer waits for each confirmation step of a deployment, in seconds: a Linux runtime's answer, or, on an embedded board, the start of the module download and then the end of `#[init]`. An embedded board's module download itself is bounded by its node lease instead, so a board whose lease lapses fails the deployment. A deployment also ends at the requester's timeout. If a limit is exceeded, the entire deployment is rolled back and reported as `Timeout`; a timed-out embedded deployment is also cancelled on the board. |

## Example

A runtime on a greenhouse node, started with `myrmic runtimes start -d /srv/myrmic/runtime.yaml`:

```yaml
# /srv/myrmic/runtime.yaml
gateway:
  port: 8080                      # embedded gateway; mounts need a login

telemetry:
  db_retention: "24h"             # keep a day of logs for `myrmic telemetry`
  logs:
    format: JSON
    env_filter: "info,swarm=debug"

zenoh:
  listen:
    endpoints: ["tcp/[::]:7447"]  # fixed port, opened in the firewall
  connect:
    endpoints: ["tcp/192.0.2.10:7447"]   # another runtime, in case multicast does not reach it

execution:
  tags: [greenhouse, bed-1]       # cells that require these tags can run here
  mailbox_poll_interval_ms: 200
  max_delivery_attempts: 5

db:
  directory: /srv/myrmic/db       # absolute paths: a detached runtime runs in /
  load_from:
    - path: /srv/myrmic/secrets
      scope: "p/secrets/tokens"
      prefix: "/secrets/"

onboarding: {}                    # run the onboarding installer with its defaults
```

Everything not in the file keeps its default.

## See Also

- [Myrmic CLI Reference](../02_myrmic-cli.md) - full reference for all CLI commands
- [Cell and Application Configuration](./02_cell-and-application-configuration.md) - Cells and Applications Configuration

## External Links

- [wasmtime `Store::set_fuel`](https://docs.rs/wasmtime/49.0.6/wasmtime/struct.Store.html#method.set_fuel) - how a fuel budget is set on a wasm store
- [wasmtime `Store::fuel_async_yield_interval`](https://docs.rs/wasmtime/49.0.6/wasmtime/struct.Store.html#method.fuel_async_yield_interval) - yielding to the async scheduler at a fuel interval
- [wasmtime deterministic fuel](https://docs.wasmtime.dev/examples-interrupting-wasm.html#deterministic-fuel) - background on interrupting wasm execution with fuel
