//! Building a firmware crate — an `esp-firmware` binary.
//!
//! A firmware crate names its chip family in `[package.metadata.myrmic]
//! firmware`, which is what tells it apart from a cell crate; its own cargo
//! features pick the chip. A chip given on the command line swaps the crate's
//! default chip feature for the override, and makes a firmware of a crate that
//! only declares the chip as a cargo feature. It compiles in release mode for
//! the family's bare-metal RISC-V target with the flags esp-hal needs, and hands
//! `esp-firmware-build` a default partition layout when the crate ships no
//! `partitions.toml` of its own.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context as _;
use esp_firmware_build::{PARTITIONS_ENV, read_partitions_toml};
pub use esp_firmware_build::{Partitions, spell_size};
use serde::Deserialize;

use crate::CargoTarget;
use crate::cargo;
use crate::compile::{Selector, TOOLCHAIN, resolve_selector};

/// The bare-metal target every supported chip compiles for.
pub const TARGET: &str = "riscv32imac-unknown-none-elf";
const RUSTFLAGS_ENV: &str = "CARGO_TARGET_RISCV32IMAC_UNKNOWN_NONE_ELF_RUSTFLAGS";
/// Frame pointers for esp-hal's backtraces, and lld. esp-hal's linker script
/// comes from the crate's build script (`esp_firmware_build::configure`).
const RUSTFLAGS: &str = "-C force-frame-pointers -C linker=rust-lld";
/// Compile-time configuration the firmware expects. A value already in the
/// caller's environment wins, so `ESP_LOG=debug myrmic build` works.
const DEFAULT_ENV: [(&str, &str); 2] = [
    ("ESP_LOG", "info"),
    ("ESP_HAL_CONFIG_ENSURE_MAIN_STACK_MINIMUM", "4096"),
];
/// The name the device registers with, baked into the image at compile time;
/// without it the firmware falls back to its chip's name.
pub const RUNTIME_NAME_ENV: &str = "RUNTIME_NAME";

/// A supported target SoC, spelled as its cargo feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Chip {
    Esp32c5,
    Esp32c6,
    Esp32c61,
}

impl Chip {
    pub const ALL: [Self; 3] = [Self::Esp32c5, Self::Esp32c6, Self::Esp32c61];

    pub fn name(self) -> &'static str {
        match self {
            Self::Esp32c5 => "esp32c5",
            Self::Esp32c6 => "esp32c6",
            Self::Esp32c61 => "esp32c61",
        }
    }
}

impl std::fmt::Display for Chip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::str::FromStr for Chip {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|chip| chip.name() == s.trim())
            .with_context(|| {
                let names: Vec<_> = Self::ALL.iter().map(|chip| chip.name()).collect();
                format!("unknown chip `{s}`; expected one of {}", names.join(", "))
            })
    }
}

/// The chip family a firmware crate targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(try_from = "String")]
pub enum Firmware {
    Esp32,
    /// A single chip: the deprecated spelling of [`Firmware::Esp32`].
    Chip(Chip),
}

impl Firmware {
    /// The chip a deprecated `firmware = "<chip>"` names.
    pub fn deprecated_chip(self) -> Option<Chip> {
        match self {
            Self::Esp32 => None,
            Self::Chip(chip) => Some(chip),
        }
    }
}

impl std::fmt::Display for Firmware {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Esp32 => f.write_str("esp32"),
            Self::Chip(chip) => chip.fmt(f),
        }
    }
}

impl std::str::FromStr for Firmware {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "esp32" => Ok(Self::Esp32),
            other => other
                .parse()
                .map(Self::Chip)
                .map_err(|_| anyhow::anyhow!("unknown firmware family `{s}`; expected `esp32`")),
        }
    }
}

impl TryFrom<String> for Firmware {
    type Error = anyhow::Error;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

/// The `[package.metadata.myrmic]` keys a firmware crate sets.
#[derive(Deserialize, Default)]
struct Metadata {
    #[serde(alias = "firmware-family", alias = "family")]
    firmware: Option<Firmware>,
}

/// The family named by `[package.metadata.myrmic] firmware` for the target
/// `cargo_target` selects, or `None` for a cell (or a manifest with no
/// `[package]` at all).
pub fn firmware_of(
    manifest_path: &Path,
    cargo_target: &CargoTarget,
) -> anyhow::Result<Option<Firmware>> {
    Ok(
        cargo::read_package_metadata::<Metadata>(manifest_path, cargo_target)?
            .and_then(|m| m.firmware),
    )
}

/// The chip `manifest_path` is known to build for before it is built, or
/// `None` when that is only settled by the crate's own features.
///
/// An override applies to a firmware crate (one that sets
/// `[package.metadata.myrmic] firmware`) or to any crate that declares the
/// override's chip feature, so a crate selecting its chip by feature alone is
/// a firmware for it. Without an override, only the deprecated
/// `firmware = "<chip>"` spelling names a chip; `firmware = "esp32"` leaves
/// the choice to the crate's default features.
pub fn resolve_chip(
    manifest_path: &Path,
    cargo_target: &CargoTarget,
    override_chip: Option<Chip>,
) -> anyhow::Result<Option<Chip>> {
    let firmware = firmware_of(manifest_path, cargo_target)?;
    match override_chip {
        Some(chip)
            if firmware.is_some()
                || cargo::read_features(manifest_path)?.contains_key(chip.name()) =>
        {
            Ok(Some(chip))
        }
        Some(_) => Ok(None),
        None => Ok(firmware.and_then(Firmware::deprecated_chip)),
    }
}

/// What a firmware build produced.
pub struct FirmwareBuild {
    /// The linked ELF, ready for `espflash flash`.
    pub elf: PathBuf,
    /// The app partition table `esp-firmware-build` generated for the layout,
    /// as recorded in the crate's `espflash.toml`.
    pub partition_table: Option<PathBuf>,
    /// The layout supplied in place of a `partitions.toml`; `None` when the
    /// crate has its own.
    pub default_partitions: Option<Partitions>,
}

/// The cargo features a firmware build enables.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Features {
    /// Extra features to enable, on top of the defaults unless
    /// `no_default_features` is set.
    pub features: Vec<String>,
    /// Leaves the crate's default features off.
    pub no_default_features: bool,
    /// Builds for this chip instead of the one the crate's default features
    /// select.
    pub chip: Option<Chip>,
}

impl Features {
    /// Whether the build uses exactly the crate's default features.
    pub fn is_default(&self) -> bool {
        self.features.is_empty() && !self.no_default_features && self.chip.is_none()
    }
}

/// The feature flags handed to cargo.
#[derive(Debug, PartialEq, Eq)]
struct FeatureFlags {
    no_default_features: bool,
    features: Vec<String>,
}

/// The cargo feature flags for `features` against the crate's `[features]`
/// table. Without a chip override the flags pass through. A chip is a cargo
/// feature and exactly one may be on, so with an override the default set is
/// spelled out with its chip entry swapped for the override, and an extra
/// feature naming another chip is refused.
fn resolve_features(
    declared: &BTreeMap<String, Vec<String>>,
    features: &Features,
) -> anyhow::Result<FeatureFlags> {
    let Some(chip) = features.chip else {
        return Ok(FeatureFlags {
            no_default_features: features.no_default_features,
            features: features.features.clone(),
        });
    };
    if !declared.contains_key(chip.name()) {
        anyhow::bail!(
            "the crate declares no `{chip}` feature, so it cannot be built for that chip"
        );
    }
    if let Some(other) = features
        .features
        .iter()
        .find(|feature| feature.parse::<Chip>().is_ok_and(|named| named != chip))
    {
        anyhow::bail!(
            "--features {other} conflicts with --chip {chip}: exactly one chip may be on"
        );
    }

    let mut resolved: Vec<String> = Vec::new();
    if !features.no_default_features {
        for feature in declared.get("default").into_iter().flatten() {
            let feature = if feature.parse::<Chip>().is_ok() {
                chip.name()
            } else {
                feature.as_str()
            };
            if !resolved.iter().any(|seen| seen == feature) {
                resolved.push(feature.to_owned());
            }
        }
    }
    for feature in std::iter::once(chip.name().to_owned()).chain(features.features.iter().cloned())
    {
        if !resolved.contains(&feature) {
            resolved.push(feature);
        }
    }
    Ok(FeatureFlags {
        no_default_features: true,
        features: resolved,
    })
}

/// Builds the firmware crate at `manifest_path` in release mode for [`TARGET`],
/// compiling the binary `cargo_target` selects.
///
/// `flash_size` is the attached board's flash in bytes, when a board is at
/// hand: it sizes the default partition layout, and a `partitions.toml` that
/// claims more flash than that is rejected. `runtime_name` names the device on
/// the network; given, it overrides a [`RUNTIME_NAME_ENV`] in the environment.
/// `features` selects the cargo features to enable.
pub fn build(
    manifest_path: &Path,
    cargo_target: &CargoTarget,
    flash_size: Option<u64>,
    runtime_name: Option<&str>,
    features: &Features,
) -> anyhow::Result<FirmwareBuild> {
    let manifest_dir = manifest_path.parent().with_context(|| {
        format!(
            "manifest has no parent directory: {}",
            manifest_path.display()
        )
    })?;

    let bin = match resolve_selector(manifest_path, cargo_target)? {
        Selector::Bin(name) => name,
        Selector::Lib => anyhow::bail!("a firmware is a binary; `lib` is not a firmware target"),
    };

    // A crate without a pin falls back to the toolchain this crate declares; a
    // pinned one builds with its pin, picked up from `current_dir`.
    let toolchain = (!cargo::has_toolchain_pin(manifest_dir)).then_some(TOOLCHAIN);
    let mut cmd = Command::new("cargo");
    cmd.current_dir(manifest_dir);
    if let Some(toolchain) = toolchain {
        cmd.arg(format!("+{toolchain}"));
    }
    cmd.args(["build", "--release"]);
    if cargo::is_nightly(manifest_dir, toolchain)? {
        // Build `core`/`alloc` from source with the firmware's own flags.
        cmd.args(["-Z", "build-std=core,alloc"]);
    }
    cmd.args(["--target", TARGET, "--manifest-path"])
        .arg(manifest_path)
        .args(["--bin", &bin]);
    let flags = resolve_features(&cargo::read_features(manifest_path)?, features)
        .with_context(|| format!("cannot build {}", manifest_path.display()))?;
    if flags.no_default_features {
        cmd.arg("--no-default-features");
    }
    if !flags.features.is_empty() {
        cmd.args(["--features", &flags.features.join(",")]);
    }
    let default_partitions = configure(&mut cmd, manifest_dir, flash_size, runtime_name, |key| {
        std::env::var_os(key).is_some()
    })?;
    cmd.env_remove("RUSTUP_TOOLCHAIN");

    let mut elf = None;
    cargo::process_cargo_build(cmd, |artifact| {
        if artifact.executable {
            elf = Some(artifact.path.clone());
        }
    })?;
    let elf = elf.context("firmware build produced no executable")?;

    Ok(FirmwareBuild {
        elf,
        partition_table: partition_table(manifest_dir),
        default_partitions,
    })
}

/// Sets the target's link flags, the compile-time environment (only the keys
/// `already_set` says the caller hasn't), the runtime name when one is given,
/// and — for a crate without a `partitions.toml` — the default partition
/// layout for `flash_size`, which is returned.
fn configure(
    cmd: &mut Command,
    manifest_dir: &Path,
    flash_size: Option<u64>,
    runtime_name: Option<&str>,
    already_set: impl Fn(&str) -> bool,
) -> anyhow::Result<Option<Partitions>> {
    cargo::set_target_rustflags(cmd, RUSTFLAGS_ENV, RUSTFLAGS);
    for (key, value) in DEFAULT_ENV {
        if !already_set(key) {
            cmd.env(key, value);
        }
    }
    if let Some(name) = runtime_name {
        cmd.env(RUNTIME_NAME_ENV, name);
    }

    if let Some(file) = read_partitions_toml(manifest_dir).map_err(anyhow::Error::msg)? {
        if let (Some(claimed), Some(device)) = (file.flash_size, flash_size)
            && claimed > device
        {
            anyhow::bail!(
                "partitions.toml sets flash_size = \"{}\", but the board has {} of flash",
                spell_size(claimed),
                spell_size(device)
            );
        }
        return Ok(None);
    }
    let partitions = Partitions::default_layout(flash_size);
    cmd.env(PARTITIONS_ENV, partitions.to_compact());
    Ok(Some(partitions))
}

#[derive(Deserialize)]
struct EspflashConfig {
    idf_format_args: Option<IdfFormatArgs>,
}

#[derive(Deserialize)]
struct IdfFormatArgs {
    partition_table: Option<PathBuf>,
}

/// The partition table the crate's `espflash.toml` points at, if it has one.
fn partition_table(manifest_dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(manifest_dir.join("espflash.toml")).ok()?;
    let config: EspflashConfig = toml::from_str(&text).ok()?;
    config.idf_format_args?.partition_table
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::process::Command;

    fn manifest_with(metadata: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cargo.toml");
        std::fs::write(
            &path,
            format!("[package]\nname = \"fw\"\nversion = \"0.1.0\"\n{metadata}"),
        )
        .unwrap();
        (dir, path)
    }

    fn env_of(cmd: &Command, key: &str) -> Option<String> {
        cmd.get_envs()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.map(|v| v.to_string_lossy().into_owned()))
    }

    fn firmware_in(metadata: &str) -> anyhow::Result<Option<Firmware>> {
        let (_dir, path) = manifest_with(metadata);
        firmware_of(&path, &CargoTarget::Auto)
    }

    #[test]
    fn firmware_of_reads_the_family_under_each_key() {
        for key in ["firmware", "firmware-family", "family"] {
            let firmware = firmware_in(&format!("[package.metadata.myrmic]\n{key} = \"esp32\"\n"));
            assert_eq!(firmware.unwrap(), Some(Firmware::Esp32), "{key}");
        }
    }

    #[test]
    fn firmware_of_accepts_a_chip_as_deprecated() {
        let firmware = firmware_in("[package.metadata.myrmic]\nfirmware = \"esp32c6\"\n")
            .unwrap()
            .unwrap();
        assert_eq!(firmware.deprecated_chip(), Some(Chip::Esp32c6));
        assert_eq!(Firmware::Esp32.deprecated_chip(), None);
    }

    #[test]
    fn firmware_of_is_none_for_a_cell_crate() {
        assert_eq!(
            firmware_in("[package.metadata.myrmic]\nheap_size = 2048\n").unwrap(),
            None
        );
        assert_eq!(firmware_in("").unwrap(), None);
    }

    #[test]
    fn firmware_of_rejects_an_unknown_family() {
        let err = firmware_in("[package.metadata.myrmic]\nfirmware = \"esp32c3\"\n").unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("esp32c3"), "{err}");
    }

    #[test]
    fn chip_parses_and_prints_its_feature_name() {
        assert_eq!("esp32c61".parse::<Chip>().unwrap(), Chip::Esp32c61);
        assert_eq!(Chip::Esp32c5.to_string(), "esp32c5");
        assert!("esp32c3".parse::<Chip>().is_err());
    }

    fn declared(entries: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        entries
            .iter()
            .map(|(name, deps)| {
                (
                    (*name).to_owned(),
                    deps.iter().map(|dep| (*dep).to_owned()).collect(),
                )
            })
            .collect()
    }

    /// The `[features]` table of a firmware-pipeline scaffold.
    fn chips_and_pipeline() -> BTreeMap<String, Vec<String>> {
        declared(&[
            ("default", &["esp32c6", "pipeline"]),
            ("esp32c5", &["esp-firmware/esp32c5", "ble"]),
            ("esp32c6", &["esp-firmware/esp32c6"]),
            ("esp32c61", &["esp-firmware/esp32c61", "ble"]),
            ("ble", &["esp-firmware/ble"]),
            ("pipeline", &[]),
        ])
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn features_pass_through_without_a_chip_override() {
        let features = Features {
            features: strings(&["ble"]),
            no_default_features: true,
            chip: None,
        };
        assert_eq!(
            resolve_features(&chips_and_pipeline(), &features).unwrap(),
            FeatureFlags {
                no_default_features: true,
                features: strings(&["ble"]),
            }
        );
    }

    #[test]
    fn a_chip_override_swaps_the_default_chip_feature() {
        let features = Features {
            chip: Some(Chip::Esp32c5),
            ..Default::default()
        };
        assert_eq!(
            resolve_features(&chips_and_pipeline(), &features).unwrap(),
            FeatureFlags {
                no_default_features: true,
                features: strings(&["esp32c5", "pipeline"]),
            }
        );
    }

    #[test]
    fn a_chip_override_keeps_the_extra_features() {
        let features = Features {
            features: strings(&["ble"]),
            no_default_features: false,
            chip: Some(Chip::Esp32c5),
        };
        let flags = resolve_features(&chips_and_pipeline(), &features).unwrap();
        assert_eq!(flags.features, strings(&["esp32c5", "pipeline", "ble"]));
    }

    #[test]
    fn a_chip_override_without_defaults_enables_the_chip_and_the_extras_only() {
        let features = Features {
            features: strings(&["ble"]),
            no_default_features: true,
            chip: Some(Chip::Esp32c5),
        };
        assert_eq!(
            resolve_features(&chips_and_pipeline(), &features).unwrap(),
            FeatureFlags {
                no_default_features: true,
                features: strings(&["esp32c5", "ble"]),
            }
        );
    }

    #[test]
    fn a_chip_override_is_added_when_no_default_names_a_chip() {
        let table = declared(&[
            ("default", &["pipeline"]),
            ("esp32c5", &[]),
            ("pipeline", &[]),
        ]);
        let features = Features {
            chip: Some(Chip::Esp32c5),
            ..Default::default()
        };
        assert_eq!(
            resolve_features(&table, &features).unwrap().features,
            strings(&["pipeline", "esp32c5"])
        );
    }

    #[test]
    fn a_chip_override_spelled_as_an_extra_feature_is_not_duplicated() {
        let features = Features {
            features: strings(&["esp32c5"]),
            no_default_features: false,
            chip: Some(Chip::Esp32c5),
        };
        assert_eq!(
            resolve_features(&chips_and_pipeline(), &features)
                .unwrap()
                .features,
            strings(&["esp32c5", "pipeline"])
        );
    }

    #[test]
    fn a_chip_override_rejects_a_conflicting_chip_feature() {
        let features = Features {
            features: strings(&["esp32c6"]),
            no_default_features: false,
            chip: Some(Chip::Esp32c5),
        };
        let err = format!(
            "{:#}",
            resolve_features(&chips_and_pipeline(), &features).unwrap_err()
        );
        assert!(err.contains("esp32c6") && err.contains("esp32c5"), "{err}");
    }

    #[test]
    fn a_chip_override_rejects_a_crate_without_that_chip_feature() {
        let table = declared(&[("default", &["esp32c6"]), ("esp32c6", &[])]);
        let features = Features {
            chip: Some(Chip::Esp32c5),
            ..Default::default()
        };
        let err = format!("{:#}", resolve_features(&table, &features).unwrap_err());
        assert!(err.contains("esp32c5"), "{err}");
    }

    #[test]
    fn features_are_default_only_without_extras_defaults_off_or_a_chip() {
        assert!(Features::default().is_default());
        assert!(
            !Features {
                chip: Some(Chip::Esp32c5),
                ..Default::default()
            }
            .is_default()
        );
    }

    #[test]
    fn resolve_chip_prefers_the_override_over_the_manifest() {
        let (_dir, path) = manifest_with(
            "[package.metadata.myrmic]\nfirmware = \"esp32\"\n\n[features]\nesp32c5 = []\nesp32c6 = []\n",
        );
        assert_eq!(
            resolve_chip(&path, &CargoTarget::Auto, Some(Chip::Esp32c5)).unwrap(),
            Some(Chip::Esp32c5)
        );
    }

    #[test]
    fn resolve_chip_takes_the_override_for_a_crate_declaring_the_chip_feature() {
        let (_dir, path) =
            manifest_with("[features]\ndefault = [\"esp32c6\"]\nesp32c5 = []\nesp32c6 = []\n");
        assert_eq!(firmware_of(&path, &CargoTarget::Auto).unwrap(), None);
        assert_eq!(
            resolve_chip(&path, &CargoTarget::Auto, Some(Chip::Esp32c5)).unwrap(),
            Some(Chip::Esp32c5)
        );
    }

    #[test]
    fn resolve_chip_leaves_a_cell_crate_alone() {
        let (_dir, path) = manifest_with("[package.metadata.myrmic]\nheap_size = 2048\n");
        assert_eq!(
            resolve_chip(&path, &CargoTarget::Auto, Some(Chip::Esp32c5)).unwrap(),
            None
        );
    }

    #[test]
    fn resolve_chip_names_no_chip_for_a_family_without_an_override() {
        let (_dir, path) = manifest_with("[package.metadata.myrmic]\nfirmware = \"esp32\"\n");
        assert_eq!(resolve_chip(&path, &CargoTarget::Auto, None).unwrap(), None);
        let (_dir, path) = manifest_with("");
        assert_eq!(resolve_chip(&path, &CargoTarget::Auto, None).unwrap(), None);
    }

    #[test]
    fn resolve_chip_reads_a_deprecated_chip_spelling() {
        let (_dir, path) = manifest_with("[package.metadata.myrmic]\nfirmware = \"esp32c6\"\n");
        assert_eq!(
            resolve_chip(&path, &CargoTarget::Auto, None).unwrap(),
            Some(Chip::Esp32c6)
        );
    }

    const M: u64 = 1024 * 1024;

    #[test]
    fn configure_sets_the_esp_flags_without_the_linker_script() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        configure(&mut cmd, dir.path(), None, None, |_| false).unwrap();

        // The firmware's build script links the script; passing it here too
        // would define every memory region twice.
        let rustflags = env_of(&cmd, RUSTFLAGS_ENV).expect("rustflags are set");
        assert!(!rustflags.contains("linkall"), "{rustflags}");
        for flag in ["force-frame-pointers", "linker=rust-lld"] {
            assert!(rustflags.contains(flag), "{rustflags}");
        }
        assert_eq!(env_of(&cmd, "ESP_LOG").as_deref(), Some("info"));
        assert_eq!(
            env_of(&cmd, "ESP_HAL_CONFIG_ENSURE_MAIN_STACK_MINIMUM").as_deref(),
            Some("4096")
        );
    }

    #[test]
    fn configure_leaves_env_the_caller_already_set_alone() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        configure(&mut cmd, dir.path(), None, None, |key| key == "ESP_LOG").unwrap();

        assert_eq!(env_of(&cmd, "ESP_LOG"), None);
        assert_eq!(
            env_of(&cmd, "ESP_HAL_CONFIG_ENSURE_MAIN_STACK_MINIMUM").as_deref(),
            Some("4096")
        );
    }

    #[test]
    fn configure_bakes_in_the_runtime_name_it_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        configure(&mut cmd, dir.path(), None, Some("kitchen"), |_| false).unwrap();

        assert_eq!(env_of(&cmd, RUNTIME_NAME_ENV).as_deref(), Some("kitchen"));
    }

    #[test]
    fn configure_leaves_the_runtime_name_to_the_environment_without_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        configure(&mut cmd, dir.path(), None, None, |_| false).unwrap();

        assert_eq!(env_of(&cmd, RUNTIME_NAME_ENV), None);
    }

    #[test]
    fn an_explicit_runtime_name_overrides_one_already_in_the_environment() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        configure(&mut cmd, dir.path(), None, Some("kitchen"), |key| {
            key == RUNTIME_NAME_ENV
        })
        .unwrap();

        assert_eq!(env_of(&cmd, RUNTIME_NAME_ENV).as_deref(), Some("kitchen"));
    }

    #[test]
    fn configure_supplies_the_default_partitions_only_without_a_partitions_toml() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        let supplied = configure(&mut cmd, dir.path(), None, None, |_| false).unwrap();
        assert_eq!(supplied, Some(Partitions::default_layout(None)));
        assert_eq!(
            env_of(&cmd, PARTITIONS_ENV),
            Some(Partitions::default_layout(None).to_compact())
        );

        std::fs::write(dir.path().join("partitions.toml"), "[partitions]\n").unwrap();
        let mut cmd = Command::new("cargo");
        assert_eq!(
            configure(&mut cmd, dir.path(), None, None, |_| false).unwrap(),
            None
        );
        assert_eq!(env_of(&cmd, PARTITIONS_ENV), None);
    }

    #[test]
    fn configure_sizes_the_default_layout_to_the_device_flash() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("cargo");
        let supplied = configure(&mut cmd, dir.path(), Some(8 * M), None, |_| false).unwrap();
        assert_eq!(supplied, Some(Partitions::default_layout(Some(8 * M))));
        assert_eq!(
            env_of(&cmd, PARTITIONS_ENV),
            Some(Partitions::default_layout(Some(8 * M)).to_compact())
        );
    }

    #[test]
    fn configure_rejects_a_partitions_toml_that_claims_more_flash_than_the_device_has() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("partitions.toml"),
            "[partitions]\nflash_size = \"8M\"\n",
        )
        .unwrap();

        let mut cmd = Command::new("cargo");
        let err = configure(&mut cmd, dir.path(), Some(4 * M), None, |_| false).unwrap_err();
        let err = format!("{err:#}");
        assert!(err.contains("8M") && err.contains("4M"), "{err}");

        // The same file is fine on a board that has the flash it claims, or
        // when no device size is known (`myrmic build`).
        let mut cmd = Command::new("cargo");
        assert_eq!(
            configure(&mut cmd, dir.path(), Some(8 * M), None, |_| false).unwrap(),
            None
        );
        let mut cmd = Command::new("cargo");
        assert_eq!(
            configure(&mut cmd, dir.path(), None, None, |_| false).unwrap(),
            None
        );
    }

    #[test]
    fn partition_table_is_read_from_the_generated_espflash_toml() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(partition_table(dir.path()), None);

        std::fs::write(
            dir.path().join("espflash.toml"),
            "[idf_format_args]\npartition_table = \"/out/partitions.generated.csv\"\n",
        )
        .unwrap();
        assert_eq!(
            partition_table(dir.path()),
            Some(std::path::PathBuf::from("/out/partitions.generated.csv"))
        );
    }
}
