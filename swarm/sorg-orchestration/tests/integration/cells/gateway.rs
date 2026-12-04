//! Gateway routes and assets are a cell's own resources: declared in its
//! `#[init]`, they are there after a successful deploy and gone once the cell
//! is rolled back as part of a failed batch.

use cell_protocol::BlobHash;
use claims::assert_err;
use sorg_common::gateway_config::{list_cell_assets, list_gateway_routes};
use sorg_common::{CellConfig, CellDeployment, DeployRequest, DeploymentError};
use test_framework::swarm::SorgExt;
use zenoh::Session;

use super::start_with_class;
use crate::integration::to_sri;

const GATEWAY_LOGIC: &str = "../../tests/fixtures/cell-gateway-mount-logic";
const GATEWAY_CLASS: &str = "gateway_mount";
const GATEWAY_SRI: &str = "gateway_cell";
/// Garbage wasm: the exec fails at load time, which fails the whole batch.
const FAILING_CLASS: &str = "failing_cell";
const FAILING_SRI: &str = "failing_cell";

/// What the fixture declares in its `#[init]`.
const MOUNT: &str = "/gateway-mount-test";
const INDEX: &str = "/index.html";

fn wasm_cell(sri: &str, class: BlobHash) -> CellDeployment {
    CellDeployment::new(to_sri(sri), CellConfig::Wasm { class })
}

async fn routes_owned_by(session: &Session, sri: &str) -> anyhow::Result<Vec<String>> {
    let owner = to_sri(sri);
    Ok(list_gateway_routes(session)
        .await?
        .into_iter()
        .filter(|route| route.owner == owner)
        .map(|route| route.mount)
        .collect())
}

async fn assets_owned_by(session: &Session, sri: &str) -> anyhow::Result<Vec<String>> {
    Ok(list_cell_assets(session, &to_sri(sri)).await?)
}

// A cell that mounts a route and uploads an asset in `#[init]` owns both once
// deployed — the positive control for the rollback test below.
#[test_framework::test(worker_threads = 1)]
async fn deploy_keeps_gateway_resources() -> anyhow::Result<()> {
    let t = start_with_class(GATEWAY_LOGIC, GATEWAY_CLASS).await?;
    let sorg = t.swarm.get_sorg();

    sorg.deploy_by_name("gateway_mount.wasm", GATEWAY_SRI)
        .await?;

    assert!(sorg.placement_exists(&to_sri(GATEWAY_SRI)).await?);
    assert_eq!(
        routes_owned_by(t.swarm.get_session(), GATEWAY_SRI).await?,
        vec![MOUNT.to_owned()]
    );
    assert_eq!(
        assets_owned_by(t.swarm.get_session(), GATEWAY_SRI).await?,
        vec![INDEX.to_owned()]
    );
    Ok(())
}

// A batch where one cell fails rolls the others back — including the routes
// and assets a rolled-back cell already declared in its `#[init]`.
#[test_framework::test(worker_threads = 1)]
async fn rollback_releases_gateway_resources() -> anyhow::Result<()> {
    let t = start_with_class(GATEWAY_LOGIC, GATEWAY_CLASS).await?;
    let sorg = t.swarm.get_sorg();
    let failing = sorg
        .add_class(FAILING_CLASS, vec![0xFF, 0xFF], vec![])
        .await?;

    let err = assert_err!(
        sorg.deploy_cells(DeployRequest::new(vec![
            wasm_cell(GATEWAY_SRI, t.class),
            wasm_cell(FAILING_SRI, failing),
        ]))
        .await,
        "deploy should fail when the garbage cell fails to load"
    );
    assert!(
        matches!(err, DeploymentError::DeploymentFailed(_)),
        "expected DeploymentFailed, got: {err:?}"
    );

    assert!(!sorg.placement_exists(&to_sri(GATEWAY_SRI)).await?);
    assert!(!sorg.placement_exists(&to_sri(FAILING_SRI)).await?);
    assert!(
        routes_owned_by(t.swarm.get_session(), GATEWAY_SRI)
            .await?
            .is_empty(),
        "rollback should release the rolled-back cell's routes"
    );
    assert!(
        assets_owned_by(t.swarm.get_session(), GATEWAY_SRI)
            .await?
            .is_empty(),
        "rollback should purge the rolled-back cell's assets"
    );
    Ok(())
}
