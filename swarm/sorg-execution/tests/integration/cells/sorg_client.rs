use cell_protocol::Sri;
use sorg_common::RequirementTags;

use super::ROOM;
use test_framework::setup::start_cell_node;

const ROOM_SRI: &str = "room-cell-001";

/// Loading a cell via sorg-client should register it in the cell registry.
#[test_framework::test(worker_threads = 1)]
pub async fn deploy_cell_via_client() -> anyhow::Result<()> {
    // Arrange - register the room cell, start the swarm
    let t = start_cell_node([ROOM]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target(ROOM_SRI)?;
    let [class] = t.classes;

    // Act - load the room cell via the sorg-client
    sorg.deploy_wasm_cell(sri, class, RequirementTags::default())
        .await?;

    // Assert - the room cell should have a placement
    let present = sorg.placement_exists(&sri).await?;
    assert!(present, "room cell should have a placement after loading");
    Ok(())
}

/// Deleting a cell via sorg-client should remove its placement.
#[test_framework::test(worker_threads = 1)]
pub async fn undeploy_cell_via_client() -> anyhow::Result<()> {
    // Arrange - register, start, and deploy the room cell
    let t = start_cell_node([ROOM]).await?;
    let sorg = t.swarm.get_sorg();
    let sri = Sri::from_target(ROOM_SRI)?;
    let [class] = t.classes;
    sorg.deploy_wasm_cell(sri, class, RequirementTags::default())
        .await?;
    assert!(
        sorg.placement_exists(&sri).await?,
        "room cell should have a placement after loading"
    );

    // Act - delete the room cell
    sorg.undeploy_cell(sri).await?;

    // Assert - the room cell should no longer have a placement
    let present = sorg.placement_exists(&sri).await?;
    assert!(
        !present,
        "room cell should have no placement after deletion"
    );
    Ok(())
}
