//! Integration tests for the cell limits: a runaway handler runs out of fuel,
//! which crashes its cell while a second cell keeps answering, a cell that
//! declares more memory than the node allows is not deployed, and growing
//! memory past the limit fails instead of ending the cell.

use std::time::Duration;

use anyhow::Context as _;
use sorg_client::EventQueue;
use test_fixtures::register_fixture_class_with;
use test_framework::{
    in_process,
    setup::{Fixture, start_in_process_node},
    swarm::{self, SorgExt, Swarm},
};
use tokio::time::timeout;

const FUEL_HOG: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-fuel-hog-logic",
    name: "fuel_hog",
};
const RUNTIME_TAGS: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-runtime-tags-logic",
    name: "runtime_tags",
};

const CELL_CLASS: &str = "fuel_hog.wasm";
const HOG_SRI: &str = "hog_a";
const NEIGHBOUR_SRI: &str = "hog_b";

/// A runner fuel small enough that one runaway run ends within milliseconds.
const SMALL_RUNNER_FUEL: u64 = 10_000_000;
/// How long the crashed hog cell must stay silent for the test to take it as dead.
const HOG_SILENCE: Duration = Duration::from_secs(3);
/// 6 pages, a few above the 2 pages the hog fixture starts with.
const SIX_PAGES: u64 = 393_216;
/// 1 page, below the 2 pages the runtime-tags fixture declares.
const ONE_PAGE: u64 = 65_536;

/// Start a swarm of one in-process node that runs cells with `execution`, and register the class
/// of `fixture`.
async fn start(
    fixture: Fixture,
    execution: sorg_common::ExecConfig,
) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
    let (swarm, node) = start_in_process_node(|rt| {
        rt.orchestration(Default::default())
            .execution(execution)
            .db()
    })
    .await?;
    register_fixture_class_with(fixture.dir, fixture.name, swarm.get_session()).await;

    Ok((swarm, node))
}

async fn receive_tag(queue: &mut EventQueue, limit: Duration) -> anyhow::Result<i32> {
    let bytes = timeout(limit, queue.receive())
        .await
        .context("timed out waiting for an event")??;

    Ok(serde_json::from_slice(&bytes)?)
}

/// With a small fuel budget an endless handler runs out of fuel, which is a trap and so a crash of
/// its cell, and a second cell must answer within 1 s while the first one is spinning.
#[test_framework::test(worker_threads = 1)]
pub async fn runaway_handler_crashes_its_cell_and_neighbour_keeps_answering() -> anyhow::Result<()>
{
    // Arrange - the hog fixture deployed twice
    let mut execution = sorg_common::ExecConfig::default();
    execution
        .set_runner_fuel(SMALL_RUNNER_FUEL)
        .set_cell_memory(SIX_PAGES);
    let (swarm, _node) = start(FUEL_HOG, execution).await?;
    let sorg = swarm.get_sorg();
    let mut ping_q = sorg.subscribe("hog_ping").await?;
    sorg.deploy_by_name(CELL_CLASS, HOG_SRI).await?;
    sorg.deploy_by_name(CELL_CLASS, NEIGHBOUR_SRI).await?;

    // Act - start the runaway handler, then ping the neighbour
    sorg.send(HOG_SRI, "hog", None).await?;
    sorg.send(NEIGHBOUR_SRI, "ping", Some(&serde_json::to_vec(&2i32)?))
        .await?;

    // Assert - the neighbour answers within 1 s ...
    assert_eq!(receive_tag(&mut ping_q, Duration::from_secs(1)).await?, 2);

    // ... and the hog cell is dead rather than carrying on: it was deployed without a restart policy,
    // so its own ping stays unanswered
    sorg.send(HOG_SRI, "ping", Some(&serde_json::to_vec(&1i32)?))
        .await?;
    assert!(
        receive_tag(&mut ping_q, HOG_SILENCE).await.is_err(),
        "the crashed hog cell answered a ping"
    );

    Ok(())
}

/// The hog fixture starts with 2 pages and the node allows 6, so growing by one page succeeds and
/// reports the old size, while growing past the limit reports `-1`.
#[test_framework::test(worker_threads = 1)]
pub async fn memory_grow_past_the_limit_fails() -> anyhow::Result<()> {
    // Arrange
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_cell_memory(SIX_PAGES);
    let (swarm, _node) = start(FUEL_HOG, execution).await?;
    let sorg = swarm.get_sorg();
    let mut grow_q = sorg.subscribe("hog_grow").await?;
    sorg.deploy_by_name(CELL_CLASS, HOG_SRI).await?;

    // Act
    sorg.send(HOG_SRI, "grow", Some(&serde_json::to_vec(&1u32)?))
        .await?;
    let within = receive_tag(&mut grow_q, Duration::from_secs(5)).await?;
    sorg.send(HOG_SRI, "grow", Some(&serde_json::to_vec(&10u32)?))
        .await?;
    let past = receive_tag(&mut grow_q, Duration::from_secs(5)).await?;

    // Assert
    assert_eq!(within, 2);
    assert_eq!(past, -1);

    Ok(())
}

/// The runtime-tags fixture declares 128 `KiB` of initial memory, so a node limited to 64 `KiB`
/// must refuse the deployment and name the limit.
#[test_framework::test(worker_threads = 1)]
pub async fn cell_declaring_more_memory_than_the_limit_is_not_deployed() -> anyhow::Result<()> {
    // Arrange - a node whose cell memory limit is below the fixture's memory
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_cell_memory(ONE_PAGE);
    let (swarm, _node) = start(RUNTIME_TAGS, execution).await?;

    // Act
    let err = swarm
        .get_sorg()
        .deploy_by_name("runtime_tags.wasm", "memory_limited")
        .await
        .expect_err("deploy must fail");

    // Assert
    let err = format!("{err:?}");
    assert!(err.contains("cell_memory"), "{err}");
    assert!(err.contains("65536"), "{err}");

    Ok(())
}
