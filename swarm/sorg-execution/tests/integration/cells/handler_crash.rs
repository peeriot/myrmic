//! A panic in a child's command handler crashes the child, and its parent's
//! monitor handler is told it `Crashed`.

use std::time::Duration;

use cell_protocol::{Sri, scope_of_cell};
use myrmic_common::cells::{ClassRef, LostReason, SpawnRequest};
use test_framework::{
    swarm::{SorgExt, Swarm},
    wait::wait_for,
};

use super::spawning::wait_for_presence;
use crate::integration::{Fixture, start_with_classes};

const CRASH: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-crash-logic",
    name: "crash",
};
const CRASH_PARENT: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-crash-parent",
    name: "crash_parent",
};

const PARENT_SRN: &str = "crash_parent_cell";
const CHILD_LOCAL: &str = "crashing_child";
/// `Kv::new("crash_parent")` stores `"crash_parent/<key>"`.
const LOST_REASON_KEY: &str = "crash_parent/lost";

fn child_sri() -> anyhow::Result<Sri> {
    Ok(Sri::of_path(PARENT_SRN)?.child(CHILD_LOCAL)?)
}

/// The reason the parent's monitor handler stored, once it has.
async fn get_lost_reason(swarm: &Swarm) -> anyhow::Result<LostReason> {
    let scope = scope_of_cell(Sri::from_target(PARENT_SRN)?);
    let raw = wait_for(
        Duration::from_secs(10),
        "the parent to store its child's lost reason",
        || async { swarm.get_db().get(scope.clone(), LOST_REASON_KEY).await },
    )
    .await??;
    Ok(postcard::from_bytes(&raw)?)
}

#[test_framework::test(worker_threads = 1)]
async fn child_handler_panic_reports_crashed_to_parent() -> anyhow::Result<()> {
    // Arrange - the parent deployed, the crash cell spawned as its child
    let t = start_with_classes([CRASH, CRASH_PARENT]).await?;
    t.sorg
        .deploy_by_name("crash_parent.wasm", PARENT_SRN)
        .await?;
    let payload = postcard::to_allocvec(&SpawnRequest {
        class: ClassRef::Name("crash.wasm".into()),
        local_name: Some(CHILD_LOCAL.into()),
        tags: None,
        arguments: None,
        detached: false,
        grace_ms: None,
        deadline_ms: None,
    })?;
    t.sorg.send(PARENT_SRN, "spawn", Some(&payload)).await?;
    wait_for_presence(&t.sorg, &child_sri()?, true).await?;

    // Act - a command whose handler panics
    t.sorg
        .send(&child_sri()?.to_string(), "panic_always", None)
        .await?;

    // Assert - the parent was told its child crashed
    assert_eq!(
        get_lost_reason(&t.swarm).await?,
        LostReason::Crashed,
        "the parent's monitor handler was not told the child crashed"
    );
    Ok(())
}
