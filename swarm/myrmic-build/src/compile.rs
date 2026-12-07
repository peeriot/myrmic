//! Compiling a cell logic crate to a `wasm32v1-none` module.

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context as _;
use serde::Deserialize;
use which::which;

use crate::CargoTarget;
use crate::cargo;

/// The `WebAssembly` MVP target (plus mutable globals). Its prebuilt `core` and
/// `alloc` are built for the MVP feature set as well, so no post-MVP
/// instructions (bulk memory, sign extension, ...) reach the module.
const TARGET: &str = "wasm32v1-none";

/// The stable toolchain cells are compiled with. A cell scaffolded by `myrmic
/// new` ships a `rust-toolchain.toml` pinning this channel and declaring the
/// `wasm32v1-none` target (see the `new` template); the pin is rendered from here to keep a
/// single source of truth.
pub const TOOLCHAIN: &str = "1.100.1";

const DEFAULT_STACK_SIZE: usize = 32 * 1024;
const DEFAULT_INITIAL_MEMORY: usize = 64 * 1024;
const DEFAULT_MAX_MEMORY: usize = 64 * 1024;
// This is duplicated in the myrmic_sdk as well, but we can't easily get the constant to both crates.
const DEFAULT_HEAP_SIZE: usize = 32 * 1024;

const PAGE_SIZE: usize = 65_536;

const RUSTFLAGS_ENV: &str = "CARGO_TARGET_WASM32V1_NONE_RUSTFLAGS";
const HEAP_SIZE_ENV: &str = "WASM_SDK_HEAP_SIZE";

/// The memory keys a cell may set in `[package.metadata.myrmic]`. Values are
/// in bytes; an omitted key falls back to its default.
#[derive(Default, Deserialize)]
struct MemoryMetadata {
    heap_size: Option<usize>,
    stack_size: Option<usize>,
    initial_memory: Option<usize>,
    max_memory: Option<usize>,
}

/// Per-cell memory layout, resolved from [`MemoryMetadata`] with the linear
/// memory bounds in whole pages. Values are in bytes.
#[derive(Clone, Copy)]
struct MemoryConfig {
    heap_size: usize,
    stack_size: usize,
    initial_memory: usize,
    max_memory: usize,
}

impl From<MemoryMetadata> for MemoryConfig {
    fn from(metadata: MemoryMetadata) -> Self {
        let heap_size = metadata.heap_size.unwrap_or(DEFAULT_HEAP_SIZE);
        let stack_size = metadata.stack_size.unwrap_or(DEFAULT_STACK_SIZE);
        let total = heap_size + stack_size;

        Self {
            heap_size,
            stack_size,
            initial_memory: whole_pages(metadata.initial_memory, DEFAULT_INITIAL_MEMORY, total),
            max_memory: whole_pages(metadata.max_memory, DEFAULT_MAX_MEMORY, total),
        }
    }
}

/// A linear memory bound in whole pages. A declared bound that covers heap and
/// stack is rounded up and otherwise kept as declared. A bound the tool
/// computes, because none was declared or the declared one is below heap and
/// stack, gets the page past it, where the static data neither heap nor stack
/// account for lives.
fn whole_pages(declared: Option<usize>, default: usize, heap_and_stack: usize) -> usize {
    match declared {
        Some(bound) if bound >= heap_and_stack => bound.div_ceil(PAGE_SIZE) * PAGE_SIZE,
        Some(_) => (heap_and_stack / PAGE_SIZE + 1) * PAGE_SIZE,
        None => (default.max(heap_and_stack) / PAGE_SIZE + 1) * PAGE_SIZE,
    }
}

/// The concrete cargo target a [`CargoTarget`] selection resolves to.
#[derive(Debug)]
pub(crate) enum Selector {
    Lib,
    Bin(String),
}

/// Resolve a [`CargoTarget`] selection against the crate's declared targets,
/// erroring with the available options when the choice is ambiguous or missing.
pub(crate) fn resolve_selector(
    manifest_path: &Path,
    cargo_target: &CargoTarget,
) -> anyhow::Result<Selector> {
    let targets = cargo::package_targets(manifest_path)?;
    select_among(&targets, cargo_target)
        .with_context(|| format!("resolving build target for `{}`", manifest_path.display()))
}

/// [`resolve_selector`] over targets already read from the manifest.
pub(crate) fn select_among(
    targets: &[cargo::TargetInfo],
    cargo_target: &CargoTarget,
) -> anyhow::Result<Selector> {
    let (bins, libs) = cargo::bin_and_lib_names(targets);
    select(&bins, &libs, cargo_target)
}

/// Pick a concrete target from a crate's declared `bins`/`libs`.
///
/// `Auto` prefers the sole binary and falls back to the sole library, but
/// refuses to guess when a crate declares more than one binary — the choice is
/// ambiguous, so the caller must name one (`--target <name>` or `lib`). A
/// `Named` selector matches a binary first, then the library.
fn select(bins: &[&str], libs: &[&str], cargo_target: &CargoTarget) -> anyhow::Result<Selector> {
    match cargo_target {
        CargoTarget::Lib => {
            if libs.is_empty() {
                anyhow::bail!(
                    "no library target; name a binary instead, e.g. `--target {}`",
                    bins.first().copied().unwrap_or("<name>"),
                );
            }
            Ok(Selector::Lib)
        }
        CargoTarget::Named(name) => {
            if bins.contains(&name.as_str()) {
                Ok(Selector::Bin(name.clone()))
            } else if libs.contains(&name.as_str()) {
                Ok(Selector::Lib)
            } else {
                anyhow::bail!(
                    "no target `{name}`; available binaries: [{}], libraries: [{}]",
                    bins.join(", "),
                    libs.join(", "),
                );
            }
        }
        CargoTarget::Auto => match bins {
            [only] => Ok(Selector::Bin((*only).to_owned())),
            [] if libs.len() == 1 => Ok(Selector::Lib),
            [] => anyhow::bail!("no binary or library target to build"),
            many => anyhow::bail!(
                "multiple binaries ([{}]) make the target ambiguous; name one with \
                 `--target <name>` (or `target:` in app_specs)",
                many.join(", "),
            ),
        },
    }
}

/// Compiles the cell logic crate at `manifest_path` to wasm and returns the
/// produced wasm artifact paths.
pub(crate) fn compile_cell(
    manifest_path: &Path,
    cargo_target: &CargoTarget,
) -> anyhow::Result<Vec<PathBuf>> {
    ensure_c_linker()?;

    let memory: MemoryConfig =
        cargo::read_package_metadata::<MemoryMetadata>(manifest_path, cargo_target)?
            .with_context(|| {
                format!(
                    "manifest is a workspace, not a cell: {}",
                    manifest_path.display()
                )
            })?
            .into();

    let selector = resolve_selector(manifest_path, cargo_target)?;

    // Resolve to an absolute manifest path so `--manifest-path` stays correct
    // even after the command's working directory is changed below.
    let manifest_path = manifest_path
        .canonicalize()
        .with_context(|| format!("cell manifest not found: {}", manifest_path.display()))?;
    let manifest_arg = manifest_path
        .to_str()
        .context("manifest path is not valid UTF-8")?;

    let manifest_dir = manifest_path
        .parent()
        .context("cell manifest has no parent directory")?;

    // Cells without a pin fall back to the toolchain this crate declares; a
    // pinned one builds with its pin, picked up from `current_dir`.
    let toolchain = (!cargo::has_toolchain_pin(manifest_dir)).then_some(TOOLCHAIN);

    let mut cmd = Command::new("cargo");
    match toolchain {
        Some(toolchain) => {
            cmd.arg(format!("+{toolchain}"));
        }
        None => {
            cmd.current_dir(manifest_dir);
        }
    }
    cmd.args(["rustc", "--release"]);
    if cargo::is_nightly(manifest_dir, toolchain)? {
        // Build `core`/`alloc` from source with the cell's own flags.
        cmd.args(["-Z", "build-std=core,alloc"]);
    }
    cmd.args(["--target", TARGET, "--manifest-path", manifest_arg]);

    // A library must be linked as a `cdylib` to emit a standalone wasm module
    // (the manifest declares `rlib`); a binary already links to one.
    match &selector {
        Selector::Lib => {
            cmd.args(["--lib", "--crate-type", "cdylib"]);
        }
        Selector::Bin(name) => {
            cmd.args(["--bin", name]);
        }
    }

    cmd.env(HEAP_SIZE_ENV, memory.heap_size.to_string());
    cargo::set_target_rustflags(&mut cmd, RUSTFLAGS_ENV, &rustflags(&memory));
    cmd.env_remove("RUSTUP_TOOLCHAIN");

    let mut artifacts = Vec::new();

    cargo::process_cargo_build(cmd, |artifact| {
        let ext = artifact.path.extension();
        if ext.is_some_and(|ext| ext.eq_ignore_ascii_case("wasm")) {
            artifacts.push(artifact.path.clone());
        }
    })?;

    Ok(artifacts)
}

/// Fail before the cargo build runs when nothing on this machine can link a
/// host binary: a cell targets wasm32, but cargo still links every dependency's
/// build script for this machine.
fn ensure_c_linker() -> anyhow::Result<()> {
    if which("cc").is_ok() {
        return Ok(());
    }

    // The override cargo honours is named after the host triple, which only rustc knows.
    let hatch = Command::new("rustc")
        .arg("-vV")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|version| host_linker_var(&version));

    if hatch
        .as_deref()
        .is_some_and(|name| linker_configured_by_env(env::vars_os(), name))
    {
        return Ok(());
    }

    let (hatch, hint) = match hatch.as_deref() {
        Some(name) => (name, ""),
        None => (
            "CARGO_TARGET_<HOST_TRIPLE>_LINKER",
            " (resolve <HOST_TRIPLE> with `rustc -vV | sed -n 's/^host: //p'`, uppercased with \
             `-` replaced by `_`)",
        ),
    };

    anyhow::bail!(
        "no C linker found: `cc` is not on PATH, and building a cell links build scripts for \
         this machine - install a C toolchain (`sudo apt install build-essential` on \
         Debian/Ubuntu, `sudo dnf install gcc` on RHEL/Fedora), or set {hatch} to your \
         compiler driver{hint}"
    )
}

/// The `CARGO_TARGET_<HOST_TRIPLE>_LINKER` variable cargo honours for this
/// machine's build scripts.
fn host_linker_var(rustc_version: &str) -> Option<String> {
    let host = rustc_version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))?
        .trim();

    Some(format!(
        "CARGO_TARGET_{}_LINKER",
        host.to_ascii_uppercase().replace('-', "_")
    ))
}

/// Whether `vars` sets `name` to a non-empty value.
fn linker_configured_by_env<TVars>(vars: TVars, name: &str) -> bool
where
    TVars: IntoIterator<Item = (OsString, OsString)>,
{
    vars.into_iter()
        .any(|(var, value)| var == name && !value.is_empty())
}

fn rustflags(memory: &MemoryConfig) -> String {
    let stack_size = memory.stack_size;
    let initial_memory = memory.initial_memory;
    let max_memory = memory.max_memory;

    [
        "-C link-arg=--stack-first".to_owned(),
        format!("-C link-arg=-zstack-size={stack_size}"),
        format!("-C link-arg=--initial-memory={initial_memory}"),
        format!("-C link-arg=--max-memory={max_memory}"),
        // `s` rather than `z`: in WAMR AOT code every call that stays a call goes through the
        // function table and a stack-check wrapper, and `z` leaves many tiny helpers as calls.
        // `s` inlines them, which makes cells faster and usually smaller as well.
        // Keep the codegen flags below in sync with `[profile.wasm-release]` in the root
        // `Cargo.toml`.
        "-C opt-level=s".to_owned(),
        "-C lto".to_owned(),
        "-C embed-bitcode=yes".to_owned(),
        "-C codegen-units=1".to_owned(),
        "-C panic=abort".to_owned(),
    ]
    .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto(bins: &[&str], libs: &[&str]) -> anyhow::Result<Selector> {
        select(bins, libs, &CargoTarget::Auto)
    }

    #[test]
    fn auto_prefers_the_sole_binary_over_the_lib() {
        assert!(matches!(auto(&["srv"], &["lib"]).unwrap(), Selector::Bin(n) if n == "srv"));
    }

    #[test]
    fn auto_falls_back_to_the_lib_when_there_are_no_bins() {
        assert!(matches!(auto(&[], &["lib"]).unwrap(), Selector::Lib));
    }

    #[test]
    fn auto_errors_on_multiple_bins_rather_than_picking_the_lib() {
        let err = auto(&["parent", "child"], &["lib"])
            .unwrap_err()
            .to_string();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(err.contains("parent") && err.contains("child"), "{err}");
    }

    #[test]
    fn auto_errors_when_there_is_nothing_to_build() {
        assert!(auto(&[], &[]).is_err());
    }

    #[test]
    fn named_selects_the_matching_bin_among_many() {
        let s = select(
            &["parent", "child"],
            &["lib"],
            &CargoTarget::Named("child".into()),
        )
        .unwrap();
        assert!(matches!(s, Selector::Bin(n) if n == "child"));
    }

    #[test]
    fn named_resolves_to_the_lib_when_no_bin_matches() {
        let s = select(&[], &["my_cell"], &CargoTarget::Named("my_cell".into())).unwrap();
        assert!(matches!(s, Selector::Lib));
    }

    #[test]
    fn named_prefers_a_bin_over_a_lib_of_the_same_name() {
        let s = select(&["dup"], &["dup"], &CargoTarget::Named("dup".into())).unwrap();
        assert!(matches!(s, Selector::Bin(n) if n == "dup"));
    }

    #[test]
    fn named_rejects_an_unknown_name() {
        assert!(select(&["parent"], &[], &CargoTarget::Named("nope".into())).is_err());
    }

    #[test]
    fn explicit_lib_requires_a_lib_target() {
        assert!(matches!(
            select(&["a", "b"], &["l"], &CargoTarget::Lib).unwrap(),
            Selector::Lib
        ));
        assert!(select(&["a"], &[], &CargoTarget::Lib).is_err());
    }

    #[test]
    fn only_the_host_targets_linker_var_counts_as_configured() {
        const HOST_LINKER_VAR: &str = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER";

        let cases: &[(&[(&str, &str)], bool)] = &[
            (
                &[("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", "clang")],
                true,
            ),
            (
                &[("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", "")],
                false,
            ),
            (
                &[("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER", "cc")],
                false,
            ),
            (&[("CARGO_TARGET_WASM32V1_NONE_LINKER", "rust-lld")], false),
            // Would pass if matching became suffix-based instead of an exact name match.
            (&[("MY_LINKER", "clang")], false),
            // Neither of these reaches the host build-script link.
            (&[("CC", "clang")], false),
            (&[("RUSTFLAGS", "-Clinker=clang")], false),
            (&[], false),
            (&[("PATH", "/usr/bin"), ("HOME", "/root")], false),
        ];

        for (vars, expected) in cases {
            let owned: Vec<(OsString, OsString)> = vars
                .iter()
                .map(|(name, value)| (OsString::from(*name), OsString::from(*value)))
                .collect();
            assert_eq!(
                linker_configured_by_env(owned, HOST_LINKER_VAR),
                *expected,
                "{vars:?}"
            );
        }
    }

    #[test]
    fn host_linker_var_uppercases_the_triple_and_underscores_its_dashes() {
        let version = "rustc 1.100.1 (abcdef 2026-01-01)\nbinary: rustc\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\n";

        assert_eq!(
            host_linker_var(version).as_deref(),
            Some("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER")
        );
        assert_eq!(host_linker_var("rustc 1.100.1\n"), None);
    }

    fn memory_config_from(manifest: &str) -> MemoryConfig {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        std::fs::write(&path, manifest).unwrap();
        cargo::read_package_metadata::<MemoryMetadata>(&path, &CargoTarget::Auto)
            .unwrap()
            .unwrap()
            .into()
    }

    /// Where an undeclared bound lands: the page past the one `size` ends in.
    fn page_past(size: usize) -> usize {
        (size / PAGE_SIZE + 1) * PAGE_SIZE
    }

    #[test]
    fn missing_myrmic_table_yields_the_defaults_not_zeros() {
        // A cell with no `[package.metadata.myrmic]` must still get the real
        // defaults — a zeroed heap bakes `WASM_SDK_HEAP_SIZE=0` into the module
        // and traps in `init_allocator`.
        let memory = memory_config_from("[package]\nname = \"c\"\nversion = \"0.1.0\"\n");
        assert_eq!(memory.heap_size, DEFAULT_HEAP_SIZE);
        assert_eq!(memory.stack_size, DEFAULT_STACK_SIZE);
        assert_eq!(memory.initial_memory, page_past(DEFAULT_INITIAL_MEMORY));
        assert_eq!(memory.max_memory, page_past(DEFAULT_MAX_MEMORY));
    }

    #[test]
    fn partial_myrmic_table_fills_omitted_fields_with_defaults() {
        let memory = memory_config_from(
            "[package]\nname = \"c\"\nversion = \"0.1.0\"\n\
             [package.metadata.myrmic]\nheap_size = 2048\n",
        );
        assert_eq!(memory.heap_size, 2048);
        assert_eq!(memory.stack_size, DEFAULT_STACK_SIZE);
        assert_eq!(memory.initial_memory, page_past(DEFAULT_INITIAL_MEMORY));
        assert_eq!(memory.max_memory, page_past(DEFAULT_MAX_MEMORY));
    }

    fn rustflags_from(myrmic_table: &str) -> String {
        let memory = memory_config_from(&format!(
            "[package]\nname = \"c\"\nversion = \"0.1.0\"\n\
             [package.metadata.myrmic]\n{myrmic_table}"
        ));
        rustflags(&memory)
    }

    fn assert_linear_memory(flags: &str, initial: usize, max: usize) {
        assert!(
            flags.contains(&format!("-C link-arg=--initial-memory={initial} ")),
            "{flags}"
        );
        assert!(
            flags.contains(&format!("-C link-arg=--max-memory={max} ")),
            "{flags}"
        );
    }

    #[test]
    fn declared_whole_pages_are_linked_as_declared() {
        let flags = rustflags_from(&format!(
            "initial_memory = {}\nmax_memory = {}\n",
            2 * PAGE_SIZE,
            3 * PAGE_SIZE
        ));
        assert_linear_memory(&flags, 2 * PAGE_SIZE, 3 * PAGE_SIZE);
    }

    #[test]
    fn declared_partial_pages_round_up_to_whole_pages() {
        let flags = rustflags_from(&format!(
            "initial_memory = {}\nmax_memory = {}\n",
            PAGE_SIZE + 1,
            2 * PAGE_SIZE + 1
        ));
        assert_linear_memory(&flags, 2 * PAGE_SIZE, 3 * PAGE_SIZE);
    }

    #[test]
    fn undeclared_bounds_get_the_page_past_the_defaults() {
        // The defaults account for heap and stack only; the page beyond them
        // is where the static data lives.
        let flags = rustflags_from("");
        assert!(
            flags.contains(&format!("-C link-arg=-zstack-size={DEFAULT_STACK_SIZE} ")),
            "{flags}"
        );
        assert_linear_memory(
            &flags,
            page_past(DEFAULT_INITIAL_MEMORY),
            page_past(DEFAULT_MAX_MEMORY),
        );
    }

    #[test]
    fn a_declared_heap_leaves_undeclared_bounds_their_spare_page() {
        // What `myrmic new` scaffolds: the heap declared, the bounds not.
        let flags = rustflags_from(&format!("heap_size = {DEFAULT_HEAP_SIZE}\n"));
        assert_linear_memory(
            &flags,
            page_past(DEFAULT_INITIAL_MEMORY),
            page_past(DEFAULT_MAX_MEMORY),
        );
    }

    #[test]
    fn declared_bounds_below_heap_and_stack_are_raised_like_computed_ones() {
        // A bound the tool had to raise is no longer the declared one, so it
        // gets the spare page an undeclared bound gets.
        let heap_size = 2 * PAGE_SIZE - DEFAULT_STACK_SIZE;
        let flags = rustflags_from(&format!(
            "heap_size = {heap_size}\ninitial_memory = {PAGE_SIZE}\nmax_memory = {PAGE_SIZE}\n"
        ));
        assert_linear_memory(&flags, page_past(2 * PAGE_SIZE), page_past(2 * PAGE_SIZE));
    }
}
