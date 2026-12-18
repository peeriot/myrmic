use std::io::IsTerminal as _;
use std::path::PathBuf;

use anyhow::Context as _;
use espflash::cli::ConnectArgs;
use myrmic_build::firmware;

use crate::args::Ctx;
use crate::cmd::build::FeatureArgs;
use crate::flash::{self, Board};
use crate::utils::{PathType, determine_wd};
use crate::{build, models};

#[derive(clap::Parser)]
pub struct Flash {
    /// Path to the firmware crate directory or Cargo.toml to build and flash (defaults to the current directory).
    path: Option<PathBuf>,

    #[clap(flatten)]
    connect: ConnectArgs,

    /// Which cargo target to build: a binary name. Omit for a crate with a single binary.
    #[clap(long)]
    target: Option<models::CargoTarget>,

    /// The name the device registers with, baked into the image. Otherwise the chip's name.
    #[clap(short = 'n', long)]
    name: Option<String>,

    #[clap(flatten)]
    features: FeatureArgs,

    /// After flashing, stream the board's serial output until interrupted.
    #[clap(short, long)]
    monitor: bool,
}

pub fn handle(ctx: &Ctx, cmd: Flash) -> anyhow::Result<()> {
    let Flash {
        path,
        mut connect,
        target,
        name,
        features,
        monitor,
    } = cmd;

    let path = determine_wd(ctx, path)?;
    let (manifest, ty) = PathType::from_path(&path)?;
    if !matches!(ty, PathType::Toml) {
        anyhow::bail!("not a firmware crate: {}", path.display());
    }
    let cargo_target = build::to_build_cargo_target(target.unwrap_or(models::CargoTarget::Auto));
    // espflash's `--chip` forces the chip it connects as; here it names the chip
    // the firmware is built for, and the board is detected and checked against
    // it as usual.
    let chip_override = connect
        .chip
        .take()
        .map(|chip| {
            firmware_chip(chip).with_context(|| format!("myrmic builds no firmware for the {chip}"))
        })
        .transpose()?;
    let features = firmware::Features {
        chip: chip_override,
        ..firmware::Features::from(features)
    };
    let family = build::firmware_of(ctx, &manifest, &cargo_target)?;
    let chip = firmware::resolve_chip(&manifest, &cargo_target, features.chip)?;
    if family.is_none() && chip.is_none() {
        anyhow::bail!(match features.chip {
            Some(chip) => format!(
                "`{}` declares no `{chip}` feature: not a firmware crate for that chip",
                manifest.display()
            ),
            None => format!(
                "`{}` is not a firmware crate: `[package.metadata.myrmic] firmware` is not set \
                 (a cell is deployed with `myrmic deploy`, not flashed; a crate that selects \
                 its chip by feature alone is flashed with `--chip`)",
                manifest.display()
            ),
        });
    }

    crate::log::adopt_log_crate(ctx.clone());
    // With nobody to ask, espflash refuses a choice of ports and points at --port.
    if !std::io::stdin().is_terminal() {
        connect.non_interactive = true;
    }
    let config = flash::config()?;
    let mut board = Board::connect(&connect, &config)?;
    let info = board.info()?;

    // Known before the build: refuse a mismatch now rather than after it. The
    // ELF check at flash time stays the backstop for a crate whose features
    // pick the chip.
    if let Some(chip) = chip
        && board.chip() != espflash_chip(chip)
    {
        anyhow::bail!(
            "the board is an {}, but `{}` would be built for the {chip}",
            board.chip(),
            manifest.display()
        );
    }
    build::report_building(ctx, chip, &manifest, name.as_deref());
    let flash_size = u64::from(info.flash_size.size());
    let built = firmware::build(
        &manifest,
        &cargo_target,
        Some(flash_size),
        name.as_deref(),
        &features,
    )?;
    build::report_layout(ctx, &built);

    crate::info!(ctx, "Flashing {}...", built.elf.display());
    let elf = std::fs::read(&built.elf)
        .with_context(|| format!("failed to read {}", built.elf.display()))?;
    let port_name = board.flash(&elf, built.partition_table.as_deref(), &info)?;
    crate::info!(ctx, "Flashed; the board is booting");

    if monitor {
        let rom = info.rom();
        let elfs = std::iter::once(elf.as_slice())
            .chain(rom.as_deref())
            .collect();
        flash::monitor(ctx, &port_name, elfs)?;
    }
    Ok(())
}

/// The espflash flavour of a firmware chip.
fn espflash_chip(chip: firmware::Chip) -> espflash::target::Chip {
    match chip {
        firmware::Chip::Esp32c5 => espflash::target::Chip::Esp32c5,
        firmware::Chip::Esp32c6 => espflash::target::Chip::Esp32c6,
        firmware::Chip::Esp32c61 => espflash::target::Chip::Esp32c61,
    }
}

/// The firmware chip an espflash chip stands for; `None` for a chip myrmic
/// builds no firmware for.
fn firmware_chip(chip: espflash::target::Chip) -> Option<firmware::Chip> {
    firmware::Chip::ALL
        .into_iter()
        .find(|candidate| espflash_chip(*candidate) == chip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;

    #[test]
    fn n_is_short_for_the_runtime_name() {
        let flash = Flash::try_parse_from(["flash", "-n", "kitchen"]).unwrap();
        assert_eq!(flash.name.as_deref(), Some("kitchen"));
        let flash = Flash::try_parse_from(["flash", "--name", "kitchen"]).unwrap();
        assert_eq!(flash.name.as_deref(), Some("kitchen"));
    }

    #[test]
    fn features_split_on_commas_and_repeat() {
        let flash =
            Flash::try_parse_from(["flash", "--features", "pipeline,wdt-selftest"]).unwrap();
        assert_eq!(flash.features.features, ["pipeline", "wdt-selftest"]);

        let flash = Flash::try_parse_from([
            "flash",
            "--features",
            "pipeline",
            "--features",
            "wdt-selftest",
        ])
        .unwrap();
        assert_eq!(flash.features.features, ["pipeline", "wdt-selftest"]);
    }

    #[test]
    fn default_features_stay_on_unless_disabled() {
        let flash = Flash::try_parse_from(["flash"]).unwrap();
        assert!(!flash.features.no_default_features);

        let flash = Flash::try_parse_from(["flash", "--no-default-features"]).unwrap();
        assert!(flash.features.no_default_features);
    }

    /// `--chip` is espflash's connect flag, reused as the firmware's chip.
    #[test]
    fn chip_is_taken_from_the_espflash_connect_args() {
        let flash = Flash::try_parse_from(["flash", "--chip", "esp32c61"]).unwrap();
        assert_eq!(
            flash.connect.chip.map(firmware_chip),
            Some(Some(firmware::Chip::Esp32c61))
        );
        let flash = Flash::try_parse_from(["flash", "-c", "esp32"]).unwrap();
        assert_eq!(flash.connect.chip.map(firmware_chip), Some(None));
    }

    #[test]
    fn every_supported_chip_maps_to_its_espflash_namesake() {
        for chip in firmware::Chip::ALL {
            assert_eq!(espflash_chip(chip).to_string(), chip.name());
            assert_eq!(firmware_chip(espflash_chip(chip)), Some(chip));
        }
        assert_eq!(firmware_chip(espflash::target::Chip::Esp32c3), None);
    }
}
