//! A host call with a range outside the cell's memory is refused with `EFAULT`
//! and never takes the cell or the exec plugin down, in `#[init]` and in a
//! command handler alike.

use std::time::Duration;

use cell_protocol::Sri;
use claims::assert_ok;
use myrmic_common::types::error::{EFAULT, EINVAL};
use sorg_client::Client;
use sorg_tests::{TestApp, register_fixture_class, swarm_config};

use crate::integration::spawn_test_app_with_swarm;

const COUNTER_LOGIC: &str = "../../tests/fixtures/cell-counter-logic";
const COUNTER_CLASS: &str = "counter";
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

/// The codes the oob cell stored under `prefix`, once all of them are there.
async fn codes(app: &TestApp, prefix: &str) -> Vec<(&'static str, i32)> {
    for _ in 0..100 {
        let mut found = Vec::new();
        for (name, _) in EXPECTED {
            let key = format!("oob/{prefix}_{name}");
            let Some(raw) = app.read_cell_kv(OOB_SRI, &key).await else {
                break;
            };
            found.push((name, assert_ok!(postcard::from_bytes::<i32>(&raw))));
        }
        if found.len() == EXPECTED.len() {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Vec::new()
}

async fn count(app: &TestApp) -> Option<i32> {
    let raw = app.read_cell_kv(COUNTER_SRI, COUNT_KEY).await?;
    Some(assert_ok!(postcard::from_bytes(&raw)))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn out_of_range_host_calls_are_refused_and_the_cell_runs_on() {
    // Arrange - the oob cell, a counter cell and a class for a later deploy
    let swarm = swarm_config!("cells/macros/swarm.jsonnet");
    register_fixture_class("../../tests/fixtures/cell-oob-logic", "oob", &swarm).await;
    register_fixture_class(COUNTER_LOGIC, COUNTER_CLASS, &swarm).await;
    let app = spawn_test_app_with_swarm(swarm).await;

    // Act - deploy the oob cell, whose init makes the bad calls, and the counter
    app.deploy_wasm_cell("oob.wasm", OOB_SRI).await;
    app.deploy_wasm_cell("counter.wasm", COUNTER_SRI).await;

    // Assert - init got the expected code for every bad call and the deploy succeeded
    assert_eq!(codes(&app, "init").await, EXPECTED, "init codes");

    // Act - the same bad calls from a command handler
    app.command_send(OOB_SRI, "probe_cmd", None).await;

    // Assert - the handler got the same codes and committed its writes
    assert_eq!(codes(&app, "cmd").await, EXPECTED, "handler codes");

    // Assert - the refused spawn deployed no child
    let client = Client::new(app.session().clone());
    let child = assert_ok!(assert_ok!(Sri::of_path(OOB_SRI)).child(CHILD_LOCAL));
    assert!(
        !assert_ok!(client.placement_exists(&child).await),
        "orphan child"
    );

    // Act - ten commands to the counter cell
    for _ in 0..COMMANDS {
        app.command_send(
            COUNTER_SRI,
            "increment",
            Some(assert_ok!(serde_json::to_vec(&1i32))),
        )
        .await;
    }

    // Assert - all of them counted, and another deploy still works
    let mut counted = None;
    for _ in 0..100 {
        counted = count(&app).await;
        if counted == Some(COMMANDS) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(counted, Some(COMMANDS), "counter after the oob calls");
    assert_ok!(app.try_deploy_wasm_cell("counter.wasm", OTHER_SRI).await);
}
