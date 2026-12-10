//! Cell and firmware project scaffolds.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use myrmic_build::firmware::Chip;
use textus::Template;

use crate::models;

#[derive(textus::Template)]
#[template(path = "templates/new", strip_suffix = ".tmpl")]
struct TemplateNew<'a> {
    name: &'a str,
    myrmic_sdk: models::CargoDep,
    toolchain: &'a str,
}

#[derive(textus::Template)]
#[template(path = "templates/firmware", strip_suffix = ".tmpl")]
struct TemplateNewFirmware<'a> {
    name: &'a str,
    chip: &'a str,
    firmware_sdk: models::CargoDep,
    firmware_build: models::CargoDep,
    toolchain: &'a str,
}

/// Renders the cell or firmware template into `path`, with the partition
/// layout next to a firmware.
pub(super) fn render(
    repo: &models::Repo,
    name: &str,
    firmware: Option<Chip>,
    path: &Path,
    overwrite: Overwrite,
) -> anyhow::Result<()> {
    let dep = |known_path: &str| repo.clone().resolve_or_assume_correct(known_path);

    match firmware {
        Some(chip) => {
            render_project(
                &TemplateNewFirmware {
                    name,
                    chip: chip.name(),
                    firmware_sdk: dep("embedded/esp-hal/crates/esp-firmware"),
                    firmware_build: dep("embedded/esp-hal/crates/esp-firmware-build"),
                    toolchain: myrmic_build::TOOLCHAIN,
                },
                &[PARTITIONS_FILE],
                path,
                overwrite,
            )?;
            write_partitions(chip, path)?;
        }
        None => render_project(
            &TemplateNew {
                name,
                myrmic_sdk: dep("sdk/myrmic-sdk"),
                toolchain: myrmic_build::TOOLCHAIN,
            },
            &[],
            path,
            overwrite,
        )?,
    }

    seed_lockfile(repo, path)
}

/// The partition layout a firmware scaffold writes next to its template.
pub(crate) const PARTITIONS_FILE: &str = "partitions.toml";

/// What a scaffold does with a file that is already where it wants to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Overwrite {
    Refuse,
    Replace,
}

impl Overwrite {
    pub(crate) fn from_force(force: bool) -> Self {
        if force { Self::Replace } else { Self::Refuse }
    }
}

/// Renders `template` into `path`, cleaning the directory up on failure. Only
/// a directory we create is ours to clean up; a directory the user pointed us
/// at that already held files is left alone.
///
/// `also_written` names the files the caller writes into `path` afterwards.
/// Unless `overwrite` allows it, nothing is written when any of them or any
/// file of the template already exists.
pub(crate) fn render_project(
    template: &impl Template,
    also_written: &[&str],
    path: &Path,
    overwrite: Overwrite,
) -> anyhow::Result<()> {
    let files = template.render();

    if overwrite == Overwrite::Refuse {
        let destinations = files
            .iter()
            .map(|(file, _)| *file)
            .chain(also_written.iter().copied());
        refuse_conflicts(path, &conflicts(path, destinations))?;
    }

    let preexisting = path.exists();

    if let Err(err) = write_files(path, &files) {
        if !preexisting && let Err(io_err) = std::fs::remove_dir_all(path) {
            return Err(anyhow::Error::new(io_err).context(format!(
                "unable to cleanup after template render failure: {err}"
            )));
        }
        return Err(anyhow::Error::new(err).context("failed to render template"));
    }

    Ok(())
}

fn write_files(
    target: &Path,
    files: &[(&'static str, std::borrow::Cow<'static, str>)],
) -> std::io::Result<()> {
    for (file, content) in files {
        let destination = target.join(file);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(destination, content.as_ref())?;
    }
    Ok(())
}

/// The paths under `target`, relative to it, that stand in the way of writing
/// `destinations`: a destination that already exists, or a file where one of
/// its directories has to go.
fn conflicts<'a>(target: &Path, destinations: impl Iterator<Item = &'a str>) -> BTreeSet<PathBuf> {
    let mut found = BTreeSet::new();
    for destination in destinations {
        let destination = Path::new(destination);
        if target.join(destination).symlink_metadata().is_ok() {
            found.insert(destination.to_path_buf());
        }
        for directory in destination.ancestors().skip(1) {
            let occupied = target
                .join(directory)
                .symlink_metadata()
                .is_ok_and(|metadata| !metadata.is_dir());
            if occupied && !directory.as_os_str().is_empty() {
                found.insert(directory.to_path_buf());
            }
        }
    }
    found
}

fn refuse_conflicts(target: &Path, conflicts: &BTreeSet<PathBuf>) -> anyhow::Result<()> {
    if conflicts.is_empty() {
        return Ok(());
    }
    let listing = conflicts
        .iter()
        .map(|conflict| format!("  {}", conflict.display()))
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::bail!(
        "{} already holds files this would overwrite:\n{listing}\nNothing was changed. Pass \
         --force to overwrite them.",
        target.display()
    )
}

/// Copies a local SDK's `Cargo.lock` into a fresh scaffold, so the first build
/// starts from the versions the SDK is tested with rather than pulling in a
/// crate released since. A lockfile the user already has is left alone; a
/// registry or git SDK seeds nothing.
pub(crate) fn seed_lockfile(repo: &models::Repo, path: &Path) -> anyhow::Result<()> {
    let sdk_lock = match repo {
        models::Repo::Path(sdk) => sdk.join("Cargo.lock"),
        models::Repo::Version(_) | models::Repo::Git(..) => return Ok(()),
    };
    let dst = path.join("Cargo.lock");
    if sdk_lock.exists() && !dst.exists() {
        std::fs::copy(&sdk_lock, &dst)
            .with_context(|| format!("failed to copy {}", sdk_lock.display()))?;
    }
    Ok(())
}

/// Writes the partition layout for `chip` next to a firmware scaffold: the same
/// per-chip files `modem-esp32` builds with (C5/C6 = 4 MB, C61 = 8 MB).
pub(crate) fn write_partitions(chip: Chip, path: &Path) -> anyhow::Result<()> {
    let partitions = match chip {
        Chip::Esp32c5 => {
            include_str!("../../../../../embedded/esp-hal/modem-esp32/partitions/esp32c5.toml")
        }
        Chip::Esp32c6 => {
            include_str!("../../../../../embedded/esp-hal/modem-esp32/partitions/esp32c6.toml")
        }
        Chip::Esp32c61 => {
            include_str!("../../../../../embedded/esp-hal/modem-esp32/partitions/esp32c61.toml")
        }
    };
    let dst = path.join(PARTITIONS_FILE);
    std::fs::write(&dst, partitions).with_context(|| format!("failed to write {}", dst.display()))
}
