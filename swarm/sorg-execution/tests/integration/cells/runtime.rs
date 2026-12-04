//! Integration test for the `runtime` host functions: a cell reading the host
//! runtime's id and effective tag set.

use anyhow::Context as _;
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::SorgExt,
};

const RUNTIME_TAGS: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-runtime-tags-logic",
    name: "runtime_tags",
};

const CELL_CLASS: &str = "runtime_tags.wasm";
const CELL_SRI: &str = "runtime_tags_test";

/// A cell deployed on a Linux runtime should read that runtime's id (non-empty)
/// and its effective tags (including the intrinsic `linux` tag) through the
/// `runtime` host functions.
#[test_framework::test(worker_threads = 1)]
pub async fn cell_reads_runtime_id_and_tags() -> anyhow::Result<()> {
    // Arrange — register the runtime-tags cell, start a Linux swarm, subscribe to
    // the event it reports on.
    let t = start_cell_node([RUNTIME_TAGS]).await?;
    let sorg = t.swarm.get_sorg();
    let mut report_q = sorg.subscribe("runtime_report").await?;

    // Act — deploy the cell and ask it to report what it sees of its runtime.
    sorg.deploy_by_name(CELL_CLASS, CELL_SRI).await?;
    sorg.send(CELL_SRI, "report_runtime", None).await?;

    // Assert — payload is "<id>|<tag>,<tag>,…"; the id is non-empty and the
    // effective tags carry the intrinsic `linux` tag.
    let received = report_q.receive().await?;
    let text = String::from_utf8(received)?;
    let (id, tags) = text
        .split_once('|')
        .context("payload should be '<id>|<tags>'")?;
    assert!(!id.is_empty(), "runtime id should be non-empty");
    let tags: Vec<&str> = tags.split(',').collect();
    assert!(
        tags.contains(&"linux"),
        "effective tags should contain the intrinsic `linux` tag, got: {tags:?}"
    );
    Ok(())
}
