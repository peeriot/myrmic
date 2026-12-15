---
covers:
  - swarm/myrmic-cli/src/cmd/deploy.rs                       # args, --init, --init-file
  - swarm/myrmic-cli/src/deploy.rs                           # names, --policy per instance
  - swarm/myrmic-cli/src/build.rs                            # --target on workspaces, default cell names
  - swarm/myrmic-cli/src/nest.rs                             # bundle version check
  - swarm/myrmic-cli/src/payload.rs                          # payload encoding
  - swarm/myrmic-cli/src/models.rs                           # app spec and bridge input
  - swarm/sorg-common/src/records/app_deployment/restart.rs  # restart policies and limits
  - swarm/myrmic-build/src/platform_family.rs                # --platform default
  - swarm/myrmic-build/src/compile.rs                        # --target
---

# myrmic deploy

## Name
`myrmic deploy` - Deploy cells, application suites, or bridges

## Synopsis
```
myrmic deploy [OPTIONS] [PATH]
```

## Description
Deploy cells, application suites, or bridges to the swarm.

`PATH` specifies what to deploy:

- A `.wasm` binary - deploys the cell directly, without building.
- A `.nest` bundle - deploys a pre-built application suite directly. Instance names, `tags`, `init` arguments and `restart` policies come from the bundle, exactly as the specification it was built from declared them. A bundle built by an older `myrmic` carries no instance settings and is refused; rebuild it with `myrmic build`.
- A `.yml` / `.yaml` bridge configuration file - deploys an MQTT or HTTP bridge.
- A cell crate directory or `Cargo.toml` - builds the cell and deploys it.
- A workspace directory or `Cargo.toml` - builds all member crates and deploys them.
- A `.yml` / `.yaml` application specification file - builds every cell class and deploys all instances atomically. If one instance fails, the entire deployment is rolled back.

When deploying from source (a crate, workspace, or app spec), the command builds automatically - no need to run `myrmic build` first.

If `PATH` is not provided, the current directory is used.

To learn about the bridge configuration file, see [Bridge Configuration](../01_configuration/05_bridge-configuration.md).

To learn about the application specification file, see [Cell and Application Configuration](../01_configuration/02_cell-and-application-configuration.md).

## Options
`--name SRN` (alias: `--srn`)

Sets the SRN (name) the deployment is registered under; the cell's SRI is derived from it. A UUID is rejected - the SRI cannot be set directly. How it is applied depends on what is being deployed:
- **Cell** - used as the cell's SRN. Defaults to the crate name when deploying from source. For a `.wasm` binary it defaults to the file name without its extension, so `./counter.wasm` registers as `counter`.
- **`.nest` bundle** - ignored; names are read from the bundle metadata.
- **Bridge** - overrides the bridge name from the given configuration file.
- **Workspace** - used as a prefix for each crate (`<name><crate-name>`). Defaults to each crate's own name.
- **Application specification file** - ignored; names are taken from the specification file.

`--tag TAG` / `-t TAG`

Adds a placement requirement tag to the deployment. Can be specified multiple times.
Ignored for application suite deployments (use the `tags` field in the specification file) and `.nest` bundles (tags are in the bundle metadata).

`--platform PLATFORMS`

Build for the specified platforms before deploying. Multiple platforms may be specified as a comma-separated list. Defaults to `linux`. See [`myrmic platforms`](02_platforms.md) for the full list.

Every platform produces the same wasm binary; embedded platforms additionally produce an AOT-compiled artifact, which is registered alongside the wasm so the cell can be placed on a matching runtime. Use `--tag` to require such a placement.

Applies to cell crate and cell workspace deployments. Ignored for app suite deployments (set `platform` per class in the app spec instead), `.nest` bundles, and `.wasm` binaries, which are deployed as-is.

`--target TARGET`

Cargo target to build: `lib` or the name of a binary declared in `Cargo.toml`. When omitted, auto-selects:
- Exactly one binary - use it.
- No binaries, exactly one library - use the library.
- Otherwise - error and name one explicitly.

Applies to cell crate and cell workspace deployments. Ignored for app suite deployments - use `target` per class in the app spec instead.

`--init PAYLOAD`

Initialization arguments delivered to the cell's initialization handler on deploy. Encoded as JSON by default - a value that is not valid JSON is automatically wrapped as a JSON string. Pass `--raw` to deliver raw bytes instead. Only applies to single-cell (`.wasm` or crate) deploys - set `init` per instance in the app spec for application suites.

`--raw`

Decodes the `--init` payload as a hex string (an optional `0x` prefix is allowed) and delivers those raw bytes as-is, bypassing JSON encoding. Use this when the initialization handler expects a non-JSON wire format. Requires `--init`.

`--init-file PATH`

Path to a file that contains the initialization arguments passed to the cell's initialization handler. The file content format must match what the cell's initialization handler expects - JSON by default. Mutually exclusive with `--init`. Only applies to single-cell (`.wasm` or crate) deploys - set `init_file` per instance in the app spec for application suites.

`--policy POLICY`

Restart policy for the root cells this deployment creates. One of:
- `never` (the default) - a dead root stays dead.
- `on-error` (also spelled `onerror`) - restart on an abnormal exit: a crash, a spawn failure, node loss, or a non-zero stop code. A clean self-stop is terminal.
- `always` - restart on any exit. Only an operator terminate or a cascade teardown is terminal.

A crash is a trap or panic in one of the cell's handlers, including a handler that runs out of fuel, or the cell's task ending unexpectedly in the runtime. A handler that returns an error is not a crash: the cell keeps running. The command whose handler crashed the cell stays in its mailbox and is delivered again to the restarted cell; a command that crashes it every time is bounded only by the crash-loop bounds. See [Trap or panic](../03_myrmic-sdk/11_error-model.md#trap-or-panic).

The crash-loop bounds keep their defaults (at most 5 restarts per 60s, 1s apart). To tune them, declare [`restart`](../01_configuration/02_cell-and-application-configuration.md#restart) per instance in the app spec instead.

Only roots are restarted - a cell spawned by another cell recovers through its parent's cell-lost handler, not this policy.

How it is applied depends on what is being deployed:
- **Cell**, **workspace** - applied to every root the deployment creates.
- **Application specification file**, **`.nest` bundle** - applied to every instance, replacing any `restart` the specification declares. Each instance whose declared policy is discarded is named in a warning.
- **Bridge** - ignored with a warning; bridges have no restart policy.

`-v` / `--verbose` - Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

`-h`, `--help`
  Prints help information.

## Examples
1. Deploy a cell under a specific name:

```bash
myrmic deploy ./my-cell --name my-cell-name
```

2. Deploy a cell with placement tags:

```bash
myrmic deploy ./my-cell --tag my-tag-1 --tag my-tag-2
```

3. Deploy a `.wasm` binary; it registers as `my-cell`:

```bash
myrmic deploy ./my-cell.wasm
```

4. Deploy an application suite:

```bash
myrmic deploy ./my-app/app_specs.yml
```

5. Deploy a pre-built application suite:

```bash
myrmic deploy ./my-app/myrmic.nest
```

6. Deploy an MQTT or HTTP bridge:

```bash
myrmic deploy ./my-bridge.yml
```

7. Deploy a cell with init arguments:

```bash
myrmic deploy ./my-cell --init '{"greeting":"hello"}'
```

8. Deploy a cell with raw (non-JSON) init arguments:

```bash
myrmic deploy ./my-cell --init 0xdeadbeef --raw
```

9. Deploy a cell with init arguments from a file:

```bash
myrmic deploy ./my-cell --init-file ./init
```

10. Deploy a cell built for an embedded platform:

```bash
myrmic deploy ./my-cell --platform riscv32imac --tag esp32c6
```

11. Deploy a cell that is restarted after a crash:

```bash
myrmic deploy ./my-cell --policy on-error
```
