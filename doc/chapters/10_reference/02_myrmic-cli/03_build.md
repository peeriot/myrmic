---
covers:
  - swarm/myrmic-cli/src/cmd/build.rs          # args, FeatureArgs
  - swarm/myrmic-cli/src/build.rs              # crate, workspace, app, firmware
  - swarm/myrmic-cli/src/nest.rs               # bundle contents
  - swarm/myrmic-build/src/compile.rs          # target, toolchain, --target
  - swarm/myrmic-build/src/firmware.rs         # firmware builds
  - swarm/myrmic-build/src/cargo.rs            # CARGO, toolchain pin
  - swarm/myrmic-build/src/platform_family.rs  # --platform default
status: partial  # cli-reference-drift.py: --features and --no-default-features missing
---

# myrmic build

## Name
`myrmic build` - build a cell, workspace, firmware, or application suite

## Synopsis
```
myrmic build [OPTIONS] [PATH]
```

## Description
Build a cell crate, a workspace of cells, or an application suite from source.

`PATH` specifies what to build:

- A cell crate directory - compiles the cell to a `.wasm` binary in the crate's `target` directory.
- A cell crate `Cargo.toml` - same as above, specified explicitly.
- A workspace directory - compiles all member crates to `.wasm` binaries in the workspace's `target` directory.
- A workspace `Cargo.toml` - same as above, specified explicitly.
- A `.yml` / `.yaml` application specification file - builds every cell class defined in the specification and bundles it into a `.nest` bundle placed in the working directory. The bundle carries the wasm and any AOT artifact of every class, every instance with its name, `tags`, `init` arguments and `restart` policy, and the bridge configurations, so deploying the bundle gives the same result as deploying the specification from source.
- A firmware crate directory - a crate whose `[package.metadata.myrmic]` sets `firmware = "esp32"` compiles to an ESP firmware image (ELF plus a generated partition table). `--platform` is ignored (the crate's cargo features pick the chip; `myrmic flash` refuses an image built for a different chip than the board's); `--name` sets the runtime name baked into the image. A crate scaffolded with `myrmic signal-layer new --firmware` also generates its Signal Layer pipeline at build time.

If `PATH` is not provided, the current directory is used.

All cell builds run in release mode for the `wasm32v1-none` target using `cargo +1.100.1` internally. Firmware builds use the same toolchain for the `riscv32imac-unknown-none-elf` target. A cell or firmware crate that pins its own toolchain in a `rust-toolchain.toml` builds with that pin instead, and when the pin is a nightly toolchain, `-Z build-std=core,alloc` is added. Set the `CARGO` environment variable to use a specific `cargo` binary.

To learn about the application specification file, see [Cell and Application Configuration](../01_configuration/02_cell-and-application-configuration.md).

## Options
`--platform PLATFORMS`

Build for the specified platforms. Multiple platforms may be specified as a comma-separated list. Defaults to `linux`. See [`myrmic platforms`](02_platforms.md) for the full list.

Ignored for application suite builds (set `platform` per cell class in the application specification instead).

`--target TARGET`

Cargo target to build, accepts `lib` or the name of a binary declared in `Cargo.toml`. When omitted, auto-selects:
- Exactly one binary - use it.
- No binaries, exactly one library - use the library.
- Otherwise - returns an error.

Applies to cell crate and cell workspace builds. Ignored for app suite builds - use `target` per class in the app spec instead.

`-v` / `--verbose`

Verbose mode, shows more detail about what the command is doing. Useful for debugging. Can be set to `-vv` for even more detail.

`-h`, `--help`

Prints help information.

## Examples

1. Build a cell:

```bash
myrmic build ./my-cell
```

2. Build for multiple platforms:

```bash
myrmic build --platform linux,riscv32imac
```

3. Build a workspace (all member crates):

```bash
myrmic build ./my-workspace
```

4. Build an application suite from a specification file:

```bash
myrmic build ./my-app/app_specs.yml
```

5. Select a specific cargo target:

```toml
[lib]
name = "my-cell"

[[bin]]
name = "server"
```

```bash
myrmic build --target lib        # build the library target
myrmic build --target server     # build the binary named "server"
```
