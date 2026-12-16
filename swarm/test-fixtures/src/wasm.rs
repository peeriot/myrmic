//! Registration of the prebuilt cell fixture wasm modules used in the integration tests of sorg components

use std::path::{Path, PathBuf};

use cell_protocol::BlobHash;
use zenoh::Session;

/// Env var through which the `build-cell-fixtures` nextest setup script hands
/// the tests a `PATH`-style list of `<crate dir>=<wasm module>` entries.
const CELL_FIXTURES_ENV: &str = "CELL_FIXTURES";

/// Registers the prebuilt wasm module of a cell fixture as the class
/// `{cell_name}.wasm`, through `session`. Returns the class's id.
pub async fn register_fixture_class_with(
    logic_crate_path: impl Into<PathBuf>,
    cell_name: &str,
    session: &Session,
) -> BlobHash {
    let wasm = prebuilt_cell_wasm(logic_crate_path);
    let class_name = format!("{cell_name}.wasm");
    register_class_artifact(wasm.to_str().unwrap(), &class_name, session).await
}

/// Looks up the wasm module the `build-cell-fixtures` nextest setup script
/// (`test-fixtures/build-cell-fixtures.sh`) built for the cell crate at
/// `logic_crate_path`. Tests never run cargo themselves: every build contends
/// for the same target dir lock, which made fixture builds dominate test time.
pub fn prebuilt_cell_wasm(logic_crate_path: impl Into<PathBuf>) -> PathBuf {
    let crate_dir = logic_crate_path.into();
    let crate_dir = crate_dir
        .canonicalize()
        .unwrap_or_else(|err| panic!("no cell crate at {}: {err}", crate_dir.display()));
    let fixtures = std::env::var(CELL_FIXTURES_ENV).unwrap_or_else(|_| {
        panic!(
            "{CELL_FIXTURES_ENV} is not set; run the tests with `cargo nextest run`, whose \
             setup script builds the cell fixtures"
        )
    });

    let Some((_, wasm)) = fixtures
        .split(':')
        .map(|entry| {
            entry
                .split_once('=')
                .expect("cell fixture entries are `<crate dir>=<wasm module>`")
        })
        .find(|(dir, _)| Path::new(dir) == crate_dir)
    else {
        panic!(
            "{} is not in {CELL_FIXTURES_ENV}; only crates in `tests/fixtures` are prebuilt",
            crate_dir.display()
        )
    };
    PathBuf::from(wasm)
}

async fn register_class_artifact(wasm_path: &str, class_name: &str, session: &Session) -> BlobHash {
    let bytes = std::fs::read(wasm_path).expect("failed to read wasm file");
    sorg_common::class_registry::add_class(session, class_name, bytes, vec![])
        .await
        .expect("failed to register class")
}
