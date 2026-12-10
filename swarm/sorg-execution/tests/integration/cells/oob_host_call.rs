//! A host call with a range outside the cell's memory is refused with `EFAULT`
//! and never takes the cell or the exec plugin down, in `#[init]` and in a
//! command handler alike.

use cell_protocol::{Sri, scope_of_cell};
use myrmic_common::types::error::{EFAULT, EINVAL};
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::{SorgExt, Swarm},
    wait::{DEFAULT_TIMEOUT, wait_for},
};

const OOB: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-oob-logic",
    name: "oob",
};
const COUNTER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-counter-logic",
    name: "counter",
};
const OOB_SRI: &str = "oob_cell";
const COUNTER_SRI: &str = "oob_counter_cell";
const OTHER_SRI: &str = "oob_other_cell";
const CHILD_LOCAL: &str = "oob_child";
/// The keys the oob cell stores its codes under, after `init_` or `cmd_`, and
/// the code each bad call must get.
const EXPECTED: [(&str, i32); 5] = [
    ("log_straddle", EFAULT),
    ("log_far", EFAULT),
    ("log_level", EINVAL),
    ("db_straddle", EFAULT),
    ("spawn_straddle", EFAULT),
];
/// `Kv::new("counter/")` stores `counter//count`.
const COUNT_KEY: &str = "counter//count";
const COMMANDS: i32 = 10;

#[test_framework::test(worker_threads = 1)]
async fn out_of_range_host_calls_are_refused_and_the_cell_runs_on() -> anyhow::Result<()> {
    // Arrange - the oob and counter classes
    let t = start_cell_node([OOB, COUNTER]).await?;
    let sorg = t.swarm.get_sorg();

    // Act - deploy the oob cell, whose init makes the bad calls, and the counter
    sorg.deploy_by_name("oob.wasm", OOB_SRI).await?;
    sorg.deploy_by_name("counter.wasm", COUNTER_SRI).await?;

    // Assert - init got the expected code for every bad call and the deploy succeeded
    assert_eq!(get_codes(&t.swarm, "init").await?, EXPECTED, "init codes");

    // Act - the same bad calls from a command handler
    sorg.send(OOB_SRI, "probe_cmd", None).await?;

    // Assert - the handler got the same codes and committed its writes
    assert_eq!(get_codes(&t.swarm, "cmd").await?, EXPECTED, "handler codes");

    // Assert - the refused spawn deployed no child
    let child = Sri::of_path(OOB_SRI)?.child(CHILD_LOCAL)?;
    assert!(!sorg.placement_exists(&child).await?, "orphan child");

    // Act - ten commands to the counter cell
    let one = serde_json::to_vec(&1i32)?;
    for _ in 0..COMMANDS {
        sorg.send(COUNTER_SRI, "increment", Some(&one)).await?;
    }

    // Assert - all of them counted, and another deploy still works
    wait_for(
        DEFAULT_TIMEOUT,
        &format!("the counter to count {COMMANDS} after the oob calls"),
        || async {
            let count = get_stored(&t.swarm, COUNTER_SRI, COUNT_KEY).await?;
            anyhow::Ok((count == Some(COMMANDS)).then_some(()))
        },
    )
    .await??;
    sorg.deploy_by_name("counter.wasm", OTHER_SRI).await?;
    Ok(())
}

/// The codes the oob cell stored after `prefix`, once it stored all of them.
async fn get_codes(swarm: &Swarm, prefix: &str) -> anyhow::Result<Vec<(&'static str, i32)>> {
    let codes = wait_for(
        DEFAULT_TIMEOUT,
        &format!("the oob cell to store its {prefix} codes"),
        || async {
            let mut codes = vec![];
            for (name, _) in EXPECTED {
                let key = format!("oob/{prefix}_{name}");
                let code = get_stored(swarm, OOB_SRI, &key).await?;
                codes.push(code.map(|code| (name, code)));
            }
            anyhow::Ok(codes.into_iter().collect::<Option<Vec<_>>>())
        },
    )
    .await??;
    Ok(codes)
}

/// An `i32` the cell `sri` stored under `key`, or `None` while it hasn't.
async fn get_stored(swarm: &Swarm, sri: &str, key: &str) -> anyhow::Result<Option<i32>> {
    let raw = swarm
        .get_db()
        .get(scope_of_cell(Sri::from_target(sri)?), key)
        .await?;
    Ok(raw.map(|raw| postcard::from_bytes(&raw)).transpose()?)
}
