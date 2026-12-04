//! Integration tests for cells implemented with the cell attribute macros.
//!
//! Migrated to the new model: commands are fire-and-forget, cross-cell replies
//! use `Callback` + `send_cmd_raw`, and results are observed via events the
//! cells publish (there is no synchronous command reply). Each host test
//! subscribes to the relevant event topic and asserts on the payload.
//!
//! Bare scalar payloads (a plain `i32`, `String`, ...) travel as JSON — the same
//! form an external caller such as the gateway would send — so this file encodes
//! and decodes them with `serde_json`. Wrapper message structs that opt into
//! `#[codec(Postcard)]` (e.g. `CountChanged`) still use postcard, and the
//! `Temperature` payload carries its own explicit postcard framing.

use std::time::Duration;

use anyhow::Context as _;
use module_examples_common::Temperature;
use serde::Deserialize;
use test_framework::{
    setup::{Fixture, start_cell_node},
    swarm::SorgExt,
};

use super::ROOM;

const ROOM_SRI: &str = "room_cell";
const THERMOSTAT_SRI: &str = "thermostat_cell";

// --- Host-side mirror of the postcard `count_changed` event payload ---

#[derive(Deserialize)]
struct Counter {
    count: i32,
}

#[derive(Deserialize)]
struct CountChanged {
    counter: Counter,
}

// --- Room (single cell): default + set/get via the `temperature` event ---

#[test_framework::test(worker_threads = 1)]
pub async fn room_returns_default_temperature() -> anyhow::Result<()> {
    let t = start_cell_node([ROOM]).await?;
    let sorg = t.swarm.get_sorg();
    let mut temp_q = sorg.subscribe("temperature").await?;

    sorg.deploy_by_name("room.wasm", ROOM_SRI).await?;
    sorg.send(ROOM_SRI, "get_temperature", None).await?;

    let received = temp_q.receive().await?;
    let temp = Temperature::from_payload(&received).map_err(anyhow::Error::msg)?;
    assert_eq!(temp.degrees_celsius, 20);
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn room_set_and_get_temperature() -> anyhow::Result<()> {
    let t = start_cell_node([ROOM]).await?;
    let sorg = t.swarm.get_sorg();
    let mut temp_q = sorg.subscribe("temperature").await?;

    sorg.deploy_by_name("room.wasm", ROOM_SRI).await?;

    let payload = Temperature::new(25)
        .to_payload()
        .map_err(anyhow::Error::msg)?;
    sorg.send(ROOM_SRI, "set_temperature", Some(&payload))
        .await?;
    sorg.send(ROOM_SRI, "get_temperature", None).await?;

    let received = temp_q.receive().await?;
    let temp = Temperature::from_payload(&received).map_err(anyhow::Error::msg)?;
    assert_eq!(temp.degrees_celsius, 25);
    Ok(())
}

// --- Thermostat delegates a set to the room cell (cross-cell fire-and-forget) ---

const THERMOSTAT: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-thermostat-logic",
    name: "thermostat",
};

#[test_framework::test(worker_threads = 1)]
pub async fn thermostat_sets_temperature() -> anyhow::Result<()> {
    let t = start_cell_node([ROOM, THERMOSTAT]).await?;
    let sorg = t.swarm.get_sorg();
    let mut confirm_q = sorg.subscribe("room_temperature_set").await?;

    sorg.deploy_by_name("room.wasm", ROOM_SRI).await?;
    sorg.deploy_by_name("thermostat.wasm", THERMOSTAT_SRI)
        .await?;

    // `set_room_temperature` takes a bare `String`, carried as a JSON string.
    let payload = serde_json::to_vec("25")?;
    sorg.send(THERMOSTAT_SRI, "set_room_temperature", Some(&payload))
        .await?;

    // The thermostat confirms the value it forwarded to the room cell.
    let received = confirm_q.receive().await?;
    let confirmed: String = serde_json::from_slice(&received)?;
    assert_eq!(confirmed, "25");
    Ok(())
}

// --- Counter caller delegates increment + read to the counter cell via Callback ---

const COUNTER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-counter-logic",
    name: "counter",
};
const COUNTER_CALLER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-counter-caller-logic",
    name: "counter_caller",
};
const COUNTER_SRI: &str = "counter_cell";
const COUNTER_CALLER_SRI: &str = "counter_caller_cell";

#[test_framework::test(worker_threads = 1)]
pub async fn counter_caller_increments_via_api() -> anyhow::Result<()> {
    let t = start_cell_node([COUNTER, COUNTER_CALLER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut value_q = sorg.subscribe("counter_value").await?;

    sorg.deploy_by_name("counter.wasm", COUNTER_SRI).await?;
    sorg.deploy_by_name("counter_caller.wasm", COUNTER_CALLER_SRI)
        .await?;

    // Increment by 5, then by 3; the caller publishes the accumulated count each
    // time as a bare `i32` (a JSON number).
    let payload1 = serde_json::to_vec(&5i32)?;
    sorg.send(COUNTER_CALLER_SRI, "increment_and_get", Some(&payload1))
        .await?;
    let received1 = value_q.receive().await?;
    let count1: i32 = serde_json::from_slice(&received1)?;
    assert_eq!(count1, 5);

    let payload2 = serde_json::to_vec(&3i32)?;
    sorg.send(COUNTER_CALLER_SRI, "increment_and_get", Some(&payload2))
        .await?;
    let received2 = value_q.receive().await?;
    let count2: i32 = serde_json::from_slice(&received2)?;
    assert_eq!(count2, 8);
    Ok(())
}

// --- Nested domain types read back through a Callback reply ---

const NESTED: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-nested-logic",
    name: "nested",
};
const NESTED_CALLER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-nested-caller-logic",
    name: "nested_caller",
};
const NESTED_SRI: &str = "nested_cell";
const NESTED_CALLER_SRI: &str = "nested_caller_cell";

#[test_framework::test(worker_threads = 1)]
pub async fn nested_caller_reads_nested_value() -> anyhow::Result<()> {
    let t = start_cell_node([NESTED, NESTED_CALLER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut value_q = sorg.subscribe("measurement_value").await?;

    sorg.deploy_by_name("nested.wasm", NESTED_SRI).await?;
    sorg.deploy_by_name("nested_caller.wasm", NESTED_CALLER_SRI)
        .await?;

    sorg.send(NESTED_CALLER_SRI, "read_value", None).await?;

    let received = value_q.receive().await?;
    let value: String = serde_json::from_slice(&received)?;
    assert_eq!(value, "42");
    Ok(())
}

// --- Event macro tests ---

const EVENT_PUB: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-event-pub-logic",
    name: "event_pub",
};
const EVENT_PUB_SRI: &str = "event_pub_cell";

#[test_framework::test(worker_threads = 1)]
pub async fn event_pub_publishes_event() -> anyhow::Result<()> {
    let t = start_cell_node([EVENT_PUB]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe("count_changed").await?;

    sorg.deploy_by_name("event_pub.wasm", EVENT_PUB_SRI).await?;
    sorg.send(EVENT_PUB_SRI, "trigger", None).await?;

    // `count_changed` is a `#[codec(Postcard)]` message struct.
    let received = event_queue.receive().await?;
    let count_changed: CountChanged = postcard::from_bytes(&received)?;
    assert_eq!(count_changed.counter.count, 1);
    Ok(())
}

const EVENT_SUB: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-event-sub-logic",
    name: "event_sub",
};
const EVENT_SUB_SRI: &str = "event_sub_cell";

#[test_framework::test(worker_threads = 1)]
pub async fn event_sub_forwards_event() -> anyhow::Result<()> {
    let t = start_cell_node([EVENT_PUB, EVENT_SUB]).await?;
    let sorg = t.swarm.get_sorg();
    let mut forward_queue = sorg.subscribe("count_forwarded").await?;

    sorg.deploy_by_name("event_pub.wasm", EVENT_PUB_SRI).await?;
    sorg.deploy_by_name("event_sub.wasm", EVENT_SUB_SRI).await?;

    sorg.send(EVENT_PUB_SRI, "trigger", None).await?;

    // The subscriber forwards the bare counter value as a JSON number.
    let received = forward_queue.receive().await?;
    let forwarded: i32 = serde_json::from_slice(&received)?;
    assert_eq!(forwarded, 1);
    Ok(())
}

// --- Fire-and-forget tests ---

const FF_RECEIVER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-ff-receiver-logic",
    name: "ff_receiver",
};
const FF_SENDER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-ff-sender-logic",
    name: "ff_sender",
};
const FF_SENDER_SRI: &str = "ff_sender_cell";
const FF_RECEIVER_SRI: &str = "ff_receiver_cell";

/// The sender fires two commands to the receiver and then publishes its own
/// event. Because sends are non-blocking (and the receiver delays), the
/// sender's event arrives before the receiver's echoes.
#[test_framework::test(worker_threads = 1)]
pub async fn ff_macro_non_blocking_with_ordered_delivery() -> anyhow::Result<()> {
    let t = start_cell_node([FF_RECEIVER, FF_SENDER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe("ff_echo").await?;

    sorg.deploy_by_name("ff_receiver.wasm", FF_RECEIVER_SRI)
        .await?;
    sorg.deploy_by_name("ff_sender.wasm", FF_SENDER_SRI).await?;

    sorg.send(FF_SENDER_SRI, "trigger", None).await?;

    let msg1: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg1, "sender_done");

    let msg2: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg2, "first");

    let msg3: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg3, "second");
    Ok(())
}

#[test_framework::test(worker_threads = 1)]
pub async fn ff_macro_no_args_command() -> anyhow::Result<()> {
    let t = start_cell_node([FF_RECEIVER, FF_SENDER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe("ff_echo").await?;

    sorg.deploy_by_name("ff_receiver.wasm", FF_RECEIVER_SRI)
        .await?;
    sorg.deploy_by_name("ff_sender.wasm", FF_SENDER_SRI).await?;

    sorg.send(FF_SENDER_SRI, "trigger_ping", None).await?;

    let msg1: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg1, "ping_done");

    let msg2: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg2, "pong");
    Ok(())
}

// --- Callback command tests ---

const CB_RECEIVER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-cb-receiver-logic",
    name: "cb_receiver",
};
const CB_SENDER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-cb-sender-logic",
    name: "cb_sender",
};
const CB_SENDER_SRI: &str = "cb_sender_cell";
const CB_RECEIVER_SRI: &str = "cb_receiver_cell";

/// Happy path: sender fires a callback command and publishes an immediate
/// event; the callback handler fires after the receiver completes.
#[test_framework::test(worker_threads = 1)]
pub async fn cb_macro_happy_path() -> anyhow::Result<()> {
    let t = start_cell_node([CB_RECEIVER, CB_SENDER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe("cb_echo").await?;

    sorg.deploy_by_name("cb_receiver.wasm", CB_RECEIVER_SRI)
        .await?;
    sorg.deploy_by_name("cb_sender.wasm", CB_SENDER_SRI).await?;

    sorg.send(CB_SENDER_SRI, "trigger", None).await?;

    let msg1: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg1, "sender_immediate");

    let msg2: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg2, "receiver_done");

    let msg3: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg3, "callback_done");
    Ok(())
}

/// No-args void-return callback path.
#[test_framework::test(worker_threads = 1)]
pub async fn cb_macro_no_args_void_return() -> anyhow::Result<()> {
    let t = start_cell_node([CB_RECEIVER, CB_SENDER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe("cb_echo").await?;

    sorg.deploy_by_name("cb_receiver.wasm", CB_RECEIVER_SRI)
        .await?;
    sorg.deploy_by_name("cb_sender.wasm", CB_SENDER_SRI).await?;

    sorg.send(CB_SENDER_SRI, "trigger_ping", None).await?;

    let msg1: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg1, "sender_immediate");

    let msg2: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg2, "pong");

    let msg3: String = serde_json::from_slice(&event_queue.receive().await?)?;
    assert_eq!(msg3, "ping_done");
    Ok(())
}

/// `myrmic send <cell> <cmd>` carries no callback and no identity to answer.
/// An optional callback payload has to let the handler run anyway.
#[test_framework::test(worker_threads = 1)]
pub async fn cb_macro_optional_callback_from_a_non_cell_caller() -> anyhow::Result<()> {
    let t = start_cell_node([CB_RECEIVER]).await?;
    let sorg = t.swarm.get_sorg();
    let mut event_queue = sorg.subscribe("cb_echo").await?;

    sorg.deploy_by_name("cb_receiver.wasm", CB_RECEIVER_SRI)
        .await?;

    // No payload at all: the argument buffer reaching the guest is empty.
    sorg.send(CB_RECEIVER_SRI, "ping", None).await?;

    let msg1 = tokio::time::timeout(Duration::from_secs(10), event_queue.receive())
        .await
        .context("timed out waiting for cb_echo from the no-payload send")??;
    let msg1: String = serde_json::from_slice(&msg1)?;
    assert_eq!(msg1, "pong");

    // A valid callback name with a nil sender: it decodes, but there is nobody
    // to invoke it on. `myrmic send <cell> ping 6f6e5f70696e67 --raw` sends
    // exactly these bytes.
    sorg.send(CB_RECEIVER_SRI, "ping", Some(b"on_ping")).await?;

    let msg2 = tokio::time::timeout(Duration::from_secs(10), event_queue.receive())
        .await
        .context("timed out waiting for cb_echo from the raw-callback send")??;
    let msg2: String = serde_json::from_slice(&msg2)?;
    assert_eq!(msg2, "pong");
    Ok(())
}

// --- PARKED / DELETED (new-model) ---
//
// DELETED: room_manual_* / thermostat_manual_* (the low-level manual state API
// they mirrored is gone); cb_macro_error_handler & cb_macro_correlation (the
// callback error channel and correlation attachment were removed); and
// event_sub_forwards_event_when_deployed_from_stored_state (pre-storing an
// instance via `create_instance` — the single-blob stored-state model — is gone).
//
// PARKED: heater_checks_room_temperature — a deep synchronous heater/room
// callback chain with no direct fire-and-forget equivalent. Revisit.
