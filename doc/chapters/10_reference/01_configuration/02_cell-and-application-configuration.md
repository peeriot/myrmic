---
covers:
  - swarm/myrmic-build/src/compile.rs                        # memory keys, defaults, WASM_SDK_HEAP_SIZE
  - swarm/myrmic-build/src/cargo.rs                          # lib and bin.<name> tables, unknown binary
  - swarm/myrmic-build/src/firmware.rs                       # firmware key, aliases, deprecated chip names
  - swarm/myrmic-build/src/platform_family.rs                # platforms, linux default
  - swarm/myrmic-cli/src/models.rs                           # app spec keys, aliases, cell: rejected
  - swarm/myrmic-cli/src/build.rs                            # name defaults to the spec's directory
  - swarm/myrmic-cli/src/payload.rs                          # init as JSON, non-JSON as a string
  - swarm/myrmic-cli/src/deploy.rs                           # --policy replaces restart, warning
  - swarm/sorg-common/src/records/app_deployment/restart.rs  # policy names, onerror, bound defaults
  - sdk/myrmic-sdk/src/panic_handlers.rs                     # SDK heap default, kept in step with compile.rs
---

# Cell and Application Configuration
This page covers how to configure Cells and application suites during the build and the deployment process.

To read more about build and deploy commands, see [`myrmic build`](../02_myrmic-cli/03_build.md) and [`myrmic deploy`](../02_myrmic-cli/05_deploy.md).

## Single Cell
A Cell is configured in two stages, each covering different aspects: build time and deployment time.

1. During **deployment** using flags passed to the CLI deploy command - covers options like capability tags, name, and Cell SRI. See the [deploy command reference](../02_myrmic-cli/05_deploy.md) for details.
2. During the **build** process through the `Cargo.toml` file of the Cell's crate, using the `[package.metadata.myrmic]` section. This section is included in the Cell's manifest when scaffolded by the myrmic CLI. It controls the Cell's memory layout - heap, stack, and linear memory limits.

The section accepts four fields that define how much memory the Cell gets, and the values of these fields are compiled into the cell's Wasm binaries and can't be changed at runtime, the fields are the following:

- `heap_size` *(optional)* - Sets the amount of heap memory available to the cell during runtime in bytes. Can also be set through the `WASM_SDK_HEAP_SIZE` environment variable. Defaults to `32768` (32 KB).
- `stack_size` *(optional)* - Sets the amount of stack memory available to the cell during runtime in bytes. Defaults to `32_768`.
- `initial_memory` *(optional)* - Sets the amount of initial linear memory allocated to the cell at startup in bytes. Defaults to `131_072`.
- `max_memory` *(optional)* - Sets the maximum amount of linear memory the Cell can use, in bytes. Defaults to `131_072`.

**Example:**
```toml
[package.metadata.myrmic]
heap_size = 32_768
stack_size = 8_192
initial_memory = 131_072
max_memory = 262_144
```

A crate with several cargo targets can give each target its own settings. Keys in `[package.metadata.myrmic.lib]` apply to the library, and keys in `[package.metadata.myrmic.bin.<name>]` apply to that binary; either overrides the package-level value of the same key. A table for a binary the crate doesn't declare is an error.

**Example:**
```toml
[package.metadata.myrmic]
heap_size = 32_768

[package.metadata.myrmic.lib]
heap_size = 65_536

[package.metadata.myrmic.bin.sensor-node]
firmware = "esp32"
```

A firmware crate sets `firmware = "esp32"` (aliases: `firmware-family`, `family`) instead of the memory keys. Its own cargo features pick the chip, and `myrmic flash` refuses an image built for a different chip than the attached board's. The chip names `esp32c5`, `esp32c6` and `esp32c61` are still accepted, but are deprecated.

> **Note:** For workspaces there is no way to configure memory at the workspace level - only through the `Cargo.toml` of each member Cell.

## Application
An application groups multiple Cells that belong together into a single unit that is built and deployed together. It is defined through a **YAML application specification file** passed to the myrmic CLI build and deploy commands.

The file defines which Cells and bridges to build (`classes`) and which instances to deploy (`instances`).

The YAML application specification file accepts the following top-level keys:

### `name`
*(optional)* - Unique name used to identify the application in the swarm. Defaults to the spec file's parent directory name.

The name groups the cells of an application for deploy and delete. It does not namespace cell names (SRNs), event names, or gateway mount paths, which are all swarm-wide. To run two copies of one application, give each instance a distinct `srn`, and build the classes with distinct [event names](../../05_guides/03_events.md#event-names-are-swarm-wide) and [mount paths](../03_myrmic-sdk/06_external-systems/01_gateway-routes.md).

### `classes`
A list of buildable classes. Each entry has an `id` and is either a **cell** (built from a crate, key `build`) or a **bridge** (described by a spec file, key `spec` or its aliases `http` / `mqtt`). `build` and `spec` are mutually exclusive, and no other key is accepted: in particular `cell:` is rejected with a hint to use `build:`.

- `id` - **Required.** Identifier for the class, referenced from `instances`.
- `build` - Cell classes. Build configuration; a bare string is taken as the crate path. Omitting both `build` and `spec` builds the crate in the app-specs folder (`path: "."`) with automatic target selection.
  - `path` *(optional)* - Aliases: `source`, `directory`, `dir`. Path to the Cell's `Cargo.toml` or source directory. Defaults to `.`.
  - `target` *(optional)* - A single cargo target: `lib` or a target name. A class produces exactly one artifact, so at most one target may be named. Omit to auto-select (sole binary, else sole library).
  - `platforms` *(optional)* - One or a list of build platforms: `linux`, `esp32c5`, `esp32c6`, `esp32c61`. Defaults to `linux`.
- `spec` - Bridge classes. Aliases: `http`, `mqtt`. Path to the bridge specification YAML file, relative to the app-specs file.

### `instances`
A list of instances to deploy. Each entry references exactly one entry from `classes`:

- `class` - References a cell `classes` entry by `id`.
- `bridge` - References a bridge `classes` entry by `id`.
- `srn` *(optional)* - SRN to deploy this instance under. Defaults to the referenced class id.
- `tags` *(optional)* - Capability tags the target runtime must advertise - controls which runtimes this Cell is placed on. Defaults to an empty list, meaning it deploys to any runtime.
- `init` *(optional)* - **Cell instances only.** Arguments delivered to the Cell's initialization handler on deploy. Encoded as JSON by default; a value that isn't valid JSON is sent as a JSON string.
- `init_file` *(optional)* - **Cell instances only.** Path to a file relative to the app-spec directory, whose raw bytes are delivered verbatim to the Cell's initialization handler.
- `restart` *(optional, work in progress)* - **Cell instances only.** Restart policy for the Cell this instance deploys. Either a bare policy name or a mapping that also tunes the crash-loop bounds - see [`restart`](#restart) below. Defaults to `never`.

> `class` and `bridge` are mutually exclusive, and the referenced class must be of the matching kind.
>
> `init` and `init_file` are mutually exclusive.
>
> `init`/`init_file`/`restart` apply only to cell instances. Bridges have no restart policy.
>
> It is possible to deploy one class under different SRIs by listing multiple instances that reference it.

#### `restart`

> **Work in progress**
> Restart policies are being developed as part of the Basic Cell stage and are not yet covered by the [guarantee contract](../../08_guarantees.md). A restart is not continuity: Cell State and Mailboxes are held as one copy by default, so a Cell restarted after Node loss does not resume from where it stopped. See the [roadmap](../../09_roadmap.md) for the stages that add replicated authority and data.

The policy name is one of:

- `never` (the default) - a dead Cell stays dead.
- `on-error` (also spelled `onerror`) - restart on an abnormal exit: a crash, a spawn failure, Node loss, or a non-zero stop code. A clean self-stop is terminal.
- `always` - restart on any exit. Only an operator terminate or a cascade teardown is terminal.

A crash is a trap or panic in one of the Cell's handlers, including a handler that runs out of fuel, or the Cell's task ending unexpectedly in the runtime. A handler that returns an error is not a crash: the Cell keeps running. The Command whose handler crashed the Cell stays in its Mailbox and is delivered again to the restarted Cell; a Command that crashes it every time is bounded only by the crash-loop bounds below. See [Trap or panic](../03_myrmic-sdk/11_error-model.md#trap-or-panic).

Written as a bare string, the crash-loop bounds keep their defaults. Written as a mapping, the bounds can be tuned:

- `type` - **Required.** The policy name.
- `max` *(optional)* - Maximum number of restarts within `window` before the Cell is left dead. Defaults to `5`.
- `window` *(optional)* - Length of the crash-loop window, as a human-readable duration (`30s`, `500ms`, `1m`). Defaults to `60s`.
- `delay` *(optional)* - Pause between an exit and the next restart, as a human-readable duration. Defaults to `1s`.

```yaml
instances:
  - class: my-cell-class-id-1
    restart: always

  - class: my-cell-class-id-2
    restart:
      type: on-error
      max: 3
      window: 30s
      delay: 2s
```

Passing `--policy` to [`myrmic deploy`](../02_myrmic-cli/05_deploy.md) replaces the `restart` declared by every instance in the file; each instance whose declared policy is discarded is named in a warning.

To read more about the bridge specification format and how to configure them, see [Bridge Configuration](./05_bridge-configuration.md).

**Examples:**
```yaml
name: my-app

classes:
  - id: my-cell-class-id-1
    build:
      path: ./my-cell-1
      platforms:
        - linux
        - esp32c6

  - id: my-cell-class-id-2
    build:
      path: ./my-cell-2
      platforms: esp32c6

  - id: my-mqtt-bridge
    spec: my-mqtt_bridge.yml

instances:
  - class: my-cell-class-id-1
    srn: my-cell-1
    tags: [my-tag-1]

  - class: my-cell-class-id-2
    srn: my-cell-2
    tags: [my-tag-2]

  - bridge: my-mqtt-bridge
    srn: bridge.mqtt
```

## See Also
- [Runtime Configuration](./01_runtime-configuration.md) - runtime configuration
- [Bridge Configuration](./05_bridge-configuration.md) - MQTT and HTTP bridge specification format
- [Myrmic CLI Reference](../02_myrmic-cli.md) - full reference for all CLI commands
- [`myrmic gateway`](../02_myrmic-cli/10_gateway.md) - how a cell gets served over HTTP
