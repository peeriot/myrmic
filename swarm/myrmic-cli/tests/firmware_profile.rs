//! Pins the build profiles of a scaffolded firmware to the workspace's. Cargo
//! reads `[profile]` only from the root manifest of the workspace being built,
//! and a scaffolded project is a workspace of its own, so the firmware
//! templates carry their own copy of the workspace's overrides, with the
//! project's crate in place of `modem-esp32`.
//!
//! Like `scaffold_drift`, this reads the workspace's root manifest from outside
//! the package directory, which only resolves in an unpackaged checkout.

use std::path::{Path, PathBuf};
use std::process::Command;

#[test]
fn a_scaffolded_firmware_carries_the_workspace_profiles() {
    check(&["new", "--firmware=esp32c6"], "fw");
}

#[test]
fn a_scaffolded_firmware_pipeline_carries_the_workspace_profiles() {
    check(&["signal-layer", "new", "--firmware=esp32c6"], "fw");
}

/// A crate name that is not a bare TOML key still yields a manifest that
/// parses, with its overrides keyed by that name.
#[test]
fn a_non_ascii_firmware_name_carries_the_workspace_profiles() {
    check(&["new", "--firmware=esp32c6"], "fw_é");
    check(&["signal-layer", "new", "--firmware=esp32c6"], "fw_é");
}

/// Scaffolds a firmware named `name` with `myrmic <args>` and compares its
/// profiles with the workspace's.
fn check(args: &[&str], name: &str) {
    let dir = tempfile::TempDir::with_prefix("myrmic-").expect("can always create a tempdir");
    let fw = dir.path().join(name);
    let output = Command::new(env!("CARGO_BIN_EXE_myrmic"))
        .args(args)
        .arg(&fw)
        .arg("--sdk")
        .arg(repo_root())
        .output()
        .expect("failed to run myrmic");
    assert!(
        output.status.success(),
        "myrmic {} failed\nstderr:\n{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr),
    );

    let scaffold = profiles(&fw.join("Cargo.toml"), None);
    let workspace = profiles(&repo_root().join("Cargo.toml"), Some(name));

    assert_eq!(
        scaffold,
        workspace,
        "the profiles of `myrmic {}` have drifted from the workspace's root \
         Cargo.toml. If the change concerns the firmware, copy it into the \
         template, with the project's crate in place of `{WORKSPACE_FIRMWARE}`; \
         if it only concerns host builds, add its key or package to `HOST_ONLY`",
        args.join(" "),
    );
}

/// The `PROFILES` tables of the manifest at `path`. For the workspace's
/// manifest (`rename` given), the `HOST_ONLY` keys and packages are dropped
/// and the per-package override of `modem-esp32` is renamed to `rename`.
fn profiles(path: &Path, rename: Option<&str>) -> toml::Table {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} must be readable: {e}", path.display()));
    let manifest: toml::Table = text
        .parse()
        .unwrap_or_else(|e| panic!("{} must parse: {e}", path.display()));
    let all = manifest
        .get("profile")
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("{} has no [profile] table", path.display()));

    let mut picked = toml::Table::new();
    for name in PROFILES {
        let mut profile = all
            .get(name)
            .and_then(toml::Value::as_table)
            .cloned()
            .unwrap_or_else(|| panic!("{} has no [profile.{name}]", path.display()));
        if let Some(rename) = rename {
            for key in HOST_ONLY {
                profile.remove(*key);
            }
            if let Some(packages) = profile
                .get_mut("package")
                .and_then(toml::Value::as_table_mut)
            {
                for package in HOST_ONLY {
                    packages.remove(*package);
                }
                if let Some(firmware) = packages.remove(WORKSPACE_FIRMWARE) {
                    packages.insert(rename.to_owned(), firmware);
                }
            }
        }
        picked.insert(name.to_owned(), toml::Value::Table(profile));
    }

    picked
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const WORKSPACE_FIRMWARE: &str = "modem-esp32";

const PROFILES: [&str; 2] = ["release", "dev"];

/// Profile keys and per-package overrides of the workspace's `PROFILES` that
/// only concern host builds, and so are not expected in a firmware scaffold.
const HOST_ONLY: &[&str] = &[];
