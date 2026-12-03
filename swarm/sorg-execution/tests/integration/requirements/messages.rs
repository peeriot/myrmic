use std::time::Duration;

use anyhow::Context as _;
use cell_protocol::Sri;
use sorg_client::EventQueue;
use test_fixtures::register_fixture_class_with;
use test_framework::enable_test_logging;
use test_framework::{
    in_process,
    setup::start_in_process_node,
    swarm::{self, SorgExt, Swarm},
};

use crate::integration::Fixture;

// --- Scenario 1 constants ---
const COUNTER_DELAY: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-counter-delay-logic",
    name: COUNTER_CELL_NAME,
};
const COUNTER_CELL_NAME: &str = "counter_delay";
const EVENT_PROCESSED: &str = "processed";
const SRI_A: &str = "cell_a";
const SRI_B: &str = "cell_b";

// --- Scenario 2 constants ---
const SEQ_MAIN: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-seq-main-logic",
    name: SEQ_MAIN_NAME,
};
const SEQ_HELPER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-seq-helper-logic",
    name: SEQ_HELPER_NAME,
};
const SEQ_MAIN_NAME: &str = "seq_main";
const SEQ_HELPER_NAME: &str = "seq_helper";
const MAIN_SRI: &str = "main_cell";
const HELPER_SRI: &str = "helper_cell";
const EVENT_COUNTER_READ: &str = "counter_read";

// --- Scenario 3 constants ---
/// How long cell B stays busy. Long enough to outlast an A round trip and the
/// 10 ms gap in the parallelism test, so A's event can only come second if B blocks A.
const BUSY_MS: u32 = 500;

/// Start a swarm of one in-process node that runs cells and polls their mailboxes every 50 ms,
/// and register the classes of `fixtures`.
async fn start(fixtures: &[Fixture]) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_mailbox_poll_interval(Duration::from_millis(50));
    let (swarm, node) = start_in_process_node(|rt| {
        rt.orchestration(Default::default())
            .execution(execution)
            .db()
    })
    .await?;
    for fixture in fixtures {
        register_fixture_class_with(fixture.dir, fixture.name, swarm.get_session()).await;
    }
    Ok((swarm, node))
}

/// The cells publish `"{md.id}:{count}"`, and `md.id` renders as the cell's SRI
/// (a UUID), not its human name. Derive the expected string from the same SRI
/// the cell was deployed under so host and guest agree.
fn expected_event(cell_name: &str, count: u32) -> anyhow::Result<String> {
    Ok(format!("{}:{}", Sri::from_target(cell_name)?, count))
}

/// Waits for the next event, named `step` in errors, and returns its payload as text.
async fn receive_event(event_queue: &mut EventQueue, step: &str) -> anyhow::Result<String> {
    let received = tokio::time::timeout(Duration::from_secs(10), event_queue.receive())
        .await
        .with_context(|| format!("timed out waiting for {step}"))?
        .with_context(|| format!("error receiving {step}"))?;

    String::from_utf8(received).with_context(|| format!("{step} payload is not utf-8"))
}

/// Requirement 1: Per-cell independent queuing (#376)
///
/// Messages to different cells are queued and processed independently. Steps are
/// driven by received events; the only timing assumption is that B's `BUSY_MS`
/// outlasts A's first two round trips. Cell A (no delay) then processes its second
/// message while cell B is still busy with its first, and both cells keep queuing
/// afterwards.
#[test_framework::test(worker_threads = 1)]
pub async fn per_cell_independent_queuing() -> anyhow::Result<()> {
    // Arrange — register the cell module and deploy two instances
    enable_test_logging("warn");
    let (swarm, _node) = start(&[COUNTER_DELAY]).await?;
    let sorg = swarm.get_sorg();
    let mut event_queue = sorg.subscribe(EVENT_PROCESSED).await?;

    let class = format!("{COUNTER_CELL_NAME}.wasm");
    sorg.deploy_by_name(&class, SRI_A).await?;
    sorg.deploy_by_name(&class, SRI_B).await?;

    let payload_0 = postcard::to_allocvec(&0u32)?;
    let payload_busy = postcard::to_allocvec(&BUSY_MS)?;

    // Act - each step is driven by the event received before it
    let mut received_events = Vec::new();

    // A(0) answers at once while B is busy
    sorg.send(SRI_A, "process", Some(&payload_0)).await?;
    sorg.send(SRI_B, "process", Some(&payload_busy)).await?;
    received_events.push(receive_event(&mut event_queue, "A:0").await?);

    // A must not queue behind B's running handler (B is busy for `BUSY_MS`)
    sorg.send(SRI_A, "process", Some(&payload_0)).await?;
    received_events.push(receive_event(&mut event_queue, "A:1").await?);
    received_events.push(receive_event(&mut event_queue, "B:0").await?);

    // Both cells accept further messages after their first round
    sorg.send(SRI_A, "process", Some(&payload_0)).await?;
    sorg.send(SRI_B, "process", Some(&payload_busy)).await?;
    received_events.push(receive_event(&mut event_queue, "A:2").await?);
    received_events.push(receive_event(&mut event_queue, "B:1").await?);

    // Assert — events arrive in order proving A and B are processed independently
    let expected = [
        expected_event(SRI_A, 0)?,
        expected_event(SRI_A, 1)?,
        expected_event(SRI_B, 0)?,
        expected_event(SRI_A, 2)?,
        expected_event(SRI_B, 1)?,
    ];
    assert_eq!(received_events, expected);

    Ok(())
}

/// Requirement 2: Sequential processing per cell (#376)
///
/// Messages to the same cell are processed one at a time, in order. Command A
/// fires a helper call then increments a counter; command B reads the counter.
/// Sending B, A, B proves A's state change is visible to the subsequent B.
///
/// NOTE: the original test relied on a *synchronous* cross-cell call to block
/// A until the helper finished. Synchronous sends were removed, so `call_helper`
/// is now fire-and-forget; this test now verifies per-cell FIFO ordering only.
#[test_framework::test(worker_threads = 1)]
pub async fn sequential_processing_per_cell() -> anyhow::Result<()> {
    // Arrange — register both cell modules and deploy them
    enable_test_logging("warn");
    let (swarm, _node) = start(&[SEQ_HELPER, SEQ_MAIN]).await?;
    let sorg = swarm.get_sorg();
    let mut event_queue = sorg.subscribe(EVENT_COUNTER_READ).await?;

    sorg.deploy_by_name(&format!("{SEQ_HELPER_NAME}.wasm"), HELPER_SRI)
        .await?;
    sorg.deploy_by_name(&format!("{SEQ_MAIN_NAME}.wasm"), MAIN_SRI)
        .await?;

    // `call_helper` takes a bare `u32`, carried on the wire as a JSON number.
    let payload_50 = serde_json::to_vec(&50u32)?;

    // Act — send B, A, B (all fire-and-forget to main cell)
    sorg.send(MAIN_SRI, "read_counter", None).await?;
    sorg.send(MAIN_SRI, "call_helper", Some(&payload_50))
        .await?;
    sorg.send(MAIN_SRI, "read_counter", None).await?;

    // Assert — events arrive in order: counter=0 then counter=1
    let expected = [expected_event(MAIN_SRI, 0)?, expected_event(MAIN_SRI, 1)?];

    let mut received_events = Vec::new();
    for _ in 0..expected.len() {
        let received = event_queue.receive().await?;
        let received_str = String::from_utf8(received)?;
        dbg!(&received_str);
        received_events.push(received_str);
    }
    assert_eq!(received_events, expected);
    Ok(())
}

/// Requirement 3: Cross-cell parallelism (#376)
///
/// A long-running handler in one cell does not prevent other cells from
/// making progress. Cell B (`BUSY_MS` delay) receives a message first, then
/// cell A (no delay) receives one 10ms later. A's event must arrive
/// before B's.
#[test_framework::test(worker_threads = 1)]
pub async fn cross_cell_parallelism() -> anyhow::Result<()> {
    // Arrange — register the cell module and deploy two instances
    enable_test_logging("warn");
    let (swarm, _node) = start(&[COUNTER_DELAY]).await?;
    let sorg = swarm.get_sorg();
    let mut event_queue = sorg.subscribe(EVENT_PROCESSED).await?;

    let class = format!("{COUNTER_CELL_NAME}.wasm");
    sorg.deploy_by_name(&class, SRI_A).await?;
    sorg.deploy_by_name(&class, SRI_B).await?;

    let payload_0 = postcard::to_allocvec(&0u32)?;
    let payload_busy = postcard::to_allocvec(&BUSY_MS)?;

    // Act — send to B first, then to A after a short gap
    sorg.send(SRI_B, "process", Some(&payload_busy)).await?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    sorg.send(SRI_A, "process", Some(&payload_0)).await?;

    // Assert — A's event arrives before B's despite being sent later
    let first = String::from_utf8(event_queue.receive().await?)?;
    let second = String::from_utf8(event_queue.receive().await?)?;

    assert_eq!(first, expected_event(SRI_A, 0)?);
    assert_eq!(second, expected_event(SRI_B, 0)?);
    Ok(())
}
