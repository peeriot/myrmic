use std::time::Duration;

use anyhow::Context as _;
use cell_protocol::{
    DEADLETTER_TABLE, DeadLetter, DeadLetterType, MESSAGES_TABLE, Sri, scope_of_cell,
};
use db_client::v1::{Client, models::tb_list};
use sorg_client::EventQueue;
use test_fixtures::register_fixture_class_with;
use test_framework::enable_test_logging;
use test_framework::{
    in_process,
    setup::{Fixture, start_in_process_node},
    swarm::{self, SorgExt, Swarm},
};

// --- Scenario 1 constants ---
const COUNTER_DELAY: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-counter-delay-logic",
    name: COUNTER_CELL_NAME,
};
const COUNTER_CELL_NAME: &str = "counter_delay";
const EVENT_PROCESSED: &str = "processed";
const SRI_A: &str = "cell_a";
const SRI_B: &str = "cell_b";

// --- Dead letter constants ---
const DEAD_LETTER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-dead-letter-logic",
    name: DEAD_LETTER_CELL_NAME,
};
const DEAD_LETTER_CELL_NAME: &str = "dead_letter";
const DEAD_LETTER_SRI: &str = "dead_letter_cell";
const EVENT_DEAD_LETTER_DONE: &str = "dl_done";
const DEAD_LETTER_WAIT: Duration = Duration::from_secs(10);

// --- Temporary failure constants ---
const SHARED_COUNTER: Fixture = Fixture {
    dir: "../../tests/fixtures/cell-shared-counter-logic",
    name: SHARED_COUNTER_CELL_NAME,
};
const SHARED_COUNTER_CELL_NAME: &str = "shared_counter";
const EVENT_INCREMENTED: &str = "incremented";
const INCREMENT_WAIT_MS: u32 = 20;
/// How long the first pair of increments holds the counter before writing it back.
const FIRST_INCREMENT_WAIT_MS: u32 = 1000;
const INCREMENTS_PER_CELL: u32 = 25;
const INCREMENTS_DONE_WITHIN: Duration = Duration::from_secs(60);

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
    start_with(fixtures, sorg_common::ExecConfig::default()).await
}

/// [`start`] with the execution settings `execution`.
async fn start_with(
    fixtures: &[Fixture],
    mut execution: sorg_common::ExecConfig,
) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>)> {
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

/// A command whose handler keeps failing is dead-lettered after the third
/// attempt, a command without handler at once, and the mailbox is left empty.
#[test_framework::test(worker_threads = 1)]
pub async fn commands_that_keep_failing_end_in_the_dead_letters() -> anyhow::Result<()> {
    // Arrange
    enable_test_logging("warn");
    let (swarm, _node) = start(&[DEAD_LETTER]).await?;
    let sorg = swarm.get_sorg();
    let mut event_queue = sorg.subscribe(EVENT_DEAD_LETTER_DONE).await?;
    sorg.deploy_by_name(&format!("{DEAD_LETTER_CELL_NAME}.wasm"), DEAD_LETTER_SRI)
        .await?;

    // Act - a failed command only becomes eligible again on a later read, so `ok` can run
    // before the letters are written; wait for both rows instead of relying on that order
    sorg.send(DEAD_LETTER_SRI, "fail", None).await?;
    sorg.send(DEAD_LETTER_SRI, "missing", None).await?;
    sorg.send(DEAD_LETTER_SRI, "ok", None).await?;
    receive_event(&mut event_queue, "ok").await?;

    let sri = Sri::from_target(DEAD_LETTER_SRI)?;
    let rows = wait_for_rows(&swarm, &sri, DEADLETTER_TABLE, 2).await?;

    // Assert
    let letters = rows
        .iter()
        .map(|(_, value)| DeadLetter::decode(value))
        .collect::<Result<Vec<_>, _>>()?;
    let command_letter = |name: &str| {
        letters.iter().find_map(|letter| match &letter.ty {
            DeadLetterType::Command(command) if command.cmd.as_ref() == name => {
                Some(letter.reason.clone())
            }
            _ => None,
        })
    };

    assert_eq!(letters.len(), 2);
    let failed = command_letter("fail").context("the failing command is dead-lettered")?;
    assert!(failed.contains("attempt 3/3 failed"), "{failed}");
    assert!(failed.contains("handler deliberately failed"), "{failed}");
    assert_eq!(command_letter("missing").as_deref(), Some("NoHandler"));
    assert!(read_table(&swarm, &sri, MESSAGES_TABLE).await?.is_empty());
    Ok(())
}

/// An event whose handler keeps failing is retried in place and dead-lettered
/// after the third attempt, so the event behind it still runs.
#[test_framework::test(worker_threads = 1)]
pub async fn events_that_keep_failing_end_in_the_dead_letters() -> anyhow::Result<()> {
    // Arrange
    enable_test_logging("warn");
    let (swarm, _node) = start(&[DEAD_LETTER]).await?;
    let sorg = swarm.get_sorg();
    let mut event_queue = sorg.subscribe(EVENT_DEAD_LETTER_DONE).await?;
    sorg.deploy_by_name(&format!("{DEAD_LETTER_CELL_NAME}.wasm"), DEAD_LETTER_SRI)
        .await?;

    // Act - `dl_next` only runs once `dl_fail` is dealt with
    sorg.publish_cell_event("dl_fail", Some(Vec::new())).await?;
    sorg.publish_cell_event("dl_next", Some(Vec::new())).await?;
    receive_event(&mut event_queue, "dl_next").await?;

    // Assert
    let sri = Sri::from_target(DEAD_LETTER_SRI)?;
    let rows = read_table(&swarm, &sri, DEADLETTER_TABLE).await?;
    assert_eq!(rows.len(), 1);
    let letter = DeadLetter::decode(&rows[0].1)?;
    let DeadLetterType::Event(event) = &letter.ty else {
        anyhow::bail!("expected an event letter, got {:?}", letter.ty);
    };
    assert_eq!(event.event.as_ref(), "dl_fail");
    assert!(
        letter.reason.contains("attempt 3/3 failed"),
        "{}",
        letter.reason
    );
    assert!(
        letter.reason.contains("event handler deliberately failed"),
        "{}",
        letter.reason
    );
    Ok(())
}

/// Two cells that increment one counter at the same time conflict on commit. A conflict is no
/// handler error, so no increment is lost to the dead letters, and each cell's commands still
/// run in the order they were sent.
#[test_framework::test(worker_threads = 1)]
pub async fn concurrent_increments_lose_nothing() -> anyhow::Result<()> {
    // Arrange
    enable_test_logging("warn");
    let (swarm, _node, mut event_queue) =
        start_shared_counters(sorg_common::ExecConfig::default()).await?;
    let sorg = swarm.get_sorg();

    // Act - the first pair holds the counter long enough to overlap, whatever the scheduling
    for index in 0..INCREMENTS_PER_CELL {
        let wait_ms = if index == 0 {
            FIRST_INCREMENT_WAIT_MS
        } else {
            INCREMENT_WAIT_MS
        };

        let payload = postcard::to_allocvec(&(index, wait_ms))?;
        sorg.send(SRI_A, "increment", Some(&payload)).await?;
        sorg.send(SRI_B, "increment", Some(&payload)).await?;
    }

    let total = 2 * INCREMENTS_PER_CELL;
    let mut seen = Vec::new();
    tokio::time::timeout(INCREMENTS_DONE_WITHIN, async {
        while seen.len() < total as usize {
            let event = String::from_utf8(event_queue.receive().await?)?;
            seen.push(Increment::parse(&event)?);
        }

        anyhow::Ok(())
    })
    .await
    .with_context(|| format!("only {} of {total} increments were published", seen.len()))??;

    let mut values = seen
        .iter()
        .map(|increment| increment.value)
        .collect::<Vec<_>>();

    values.sort_unstable();
    assert_eq!(values, (1..=total).collect::<Vec<_>>());

    let mut runs = 0;
    for name in [SRI_A, SRI_B] {
        let sri = Sri::from_target(name)?;
        let own = seen
            .iter()
            .filter(|increment| increment.cell == sri.to_string())
            .collect::<Vec<_>>();

        let indices = own
            .iter()
            .map(|increment| increment.index)
            .collect::<Vec<_>>();

        assert_eq!(indices, (0..INCREMENTS_PER_CELL).collect::<Vec<_>>());
        runs += own
            .iter()
            .map(|increment| increment.runs)
            .max()
            .unwrap_or(0);

        assert!(read_table(&swarm, &sri, DEADLETTER_TABLE).await?.is_empty());
    }

    // A refused commit leaves a run behind that published nothing, so there were conflicts.
    assert!(
        runs > total,
        "{runs} runs for {total} increments: nothing conflicted"
    );
    Ok(())
}

/// A command that keeps conflicting is dead-lettered once the bound for temporary failures is
/// used up, naming the conflict, and the cell goes on with the commands behind it.
#[test_framework::test(worker_threads = 1)]
pub async fn a_command_that_keeps_conflicting_ends_in_the_dead_letters() -> anyhow::Result<()> {
    // Arrange
    enable_test_logging("warn");
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_max_temporary_attempts(1);
    let (swarm, _node, mut event_queue) = start_shared_counters(execution).await?;
    let sorg = swarm.get_sorg();

    // Act - both read the counter before either has written it
    let payload = postcard::to_allocvec(&(0u32, FIRST_INCREMENT_WAIT_MS))?;
    sorg.send(SRI_A, "increment", Some(&payload)).await?;
    sorg.send(SRI_B, "increment", Some(&payload)).await?;
    receive_event(&mut event_queue, "the winning increment").await?;

    let (loser, letter) = first_dead_letter(&swarm).await?;

    // Assert
    assert!(
        letter
            .reason
            .starts_with("temporary failure 1/1: Conflict: "),
        "{}",
        letter.reason
    );

    let other = if loser == SRI_A { SRI_B } else { SRI_A };
    let other_rows = read_table(&swarm, &Sri::from_target(other)?, DEADLETTER_TABLE).await?;
    assert!(other_rows.is_empty());

    let payload = postcard::to_allocvec(&(1u32, 0u32))?;
    sorg.send(loser, "increment", Some(&payload)).await?;
    let event = receive_event(&mut event_queue, "the increment behind the letter").await?;
    let increment = Increment::parse(&event)?;
    assert_eq!(increment.cell, Sri::from_target(loser)?.to_string());
    assert_eq!((increment.index, increment.value), (1, 2));
    Ok(())
}

/// An event handler whose commit conflicts is run again without using up the delivery attempts:
/// with a single one allowed, the cell that lost the conflict still ends up with its increment.
#[test_framework::test(worker_threads = 1)]
pub async fn a_conflicting_event_is_retried_without_using_up_delivery_attempts()
-> anyhow::Result<()> {
    // Arrange
    enable_test_logging("warn");
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_max_delivery_attempts(1);
    let (swarm, _node, mut event_queue) = start_shared_counters(execution).await?;
    let sorg = swarm.get_sorg();

    // Act - both cells read the counter before either has written it
    let payload = postcard::to_allocvec(&(0u32, FIRST_INCREMENT_WAIT_MS))?;
    sorg.publish_cell_event("bump", Some(payload)).await?;
    let first = receive_event(&mut event_queue, "the first increment").await?;
    let second = receive_event(&mut event_queue, "the second increment").await?;

    // Assert
    let first = Increment::parse(&first)?;
    let second = Increment::parse(&second)?;
    let mut values = [first.value, second.value];
    values.sort_unstable();
    assert_eq!(values, [1, 2]);
    assert!(first.runs + second.runs > 2, "nothing conflicted");

    for name in [SRI_A, SRI_B] {
        let sri = Sri::from_target(name)?;
        assert!(read_table(&swarm, &sri, DEADLETTER_TABLE).await?.is_empty());
    }
    Ok(())
}

/// An event that keeps conflicting is dead-lettered once the bound for temporary failures is used
/// up, naming the conflict.
#[test_framework::test(worker_threads = 1)]
pub async fn an_event_that_keeps_conflicting_ends_in_the_dead_letters() -> anyhow::Result<()> {
    // Arrange
    enable_test_logging("warn");
    let mut execution = sorg_common::ExecConfig::default();
    execution.set_max_temporary_attempts(1);
    let (swarm, _node, mut event_queue) = start_shared_counters(execution).await?;
    let sorg = swarm.get_sorg();

    // Act - both cells read the counter before either has written it
    let payload = postcard::to_allocvec(&(0u32, FIRST_INCREMENT_WAIT_MS))?;
    sorg.publish_cell_event("bump", Some(payload)).await?;
    receive_event(&mut event_queue, "the winning increment").await?;

    let (_, letter) = first_dead_letter(&swarm).await?;

    // Assert
    let DeadLetterType::Event(event) = &letter.ty else {
        anyhow::bail!("expected an event letter, got {:?}", letter.ty);
    };

    assert_eq!(event.event.as_ref(), "bump");
    assert!(
        letter
            .reason
            .starts_with("temporary failure 1/1: Conflict: "),
        "{}",
        letter.reason
    );
    Ok(())
}

/// An `incremented` event of the shared counter cell.
struct Increment {
    cell: String,
    index: u32,
    value: u32,
    /// How often the cell ran the handler by then, refused runs included.
    runs: u32,
}

impl Increment {
    /// Reads an `incremented` payload, `"{sri}:{index}:{new value}:{runs}"`.
    fn parse(event: &str) -> anyhow::Result<Self> {
        let mut parts = event.split(':');
        let (Some(cell), Some(index), Some(value), Some(runs), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            anyhow::bail!("malformed increment event: {event}");
        };

        Ok(Self {
            cell: cell.to_owned(),
            index: index.parse()?,
            value: value.parse()?,
            runs: runs.parse()?,
        })
    }
}

/// [`start_with`] for the shared counter: deploys [`SRI_A`] and [`SRI_B`] and subscribes to what
/// they publish.
async fn start_shared_counters(
    execution: sorg_common::ExecConfig,
) -> anyhow::Result<(Swarm, swarm::Rt<in_process::RunningRt>, EventQueue)> {
    let (swarm, node) = start_with(&[SHARED_COUNTER], execution).await?;
    let sorg = swarm.get_sorg();
    let event_queue = sorg.subscribe(EVENT_INCREMENTED).await?;
    let class = format!("{SHARED_COUNTER_CELL_NAME}.wasm");
    sorg.deploy_by_name(&class, SRI_A).await?;
    sorg.deploy_by_name(&class, SRI_B).await?;

    Ok((swarm, node, event_queue))
}

/// Polls the dead letters of [`SRI_A`] and [`SRI_B`] until one of them has a letter, failing
/// after [`DEAD_LETTER_WAIT`].
async fn first_dead_letter(swarm: &Swarm) -> anyhow::Result<(&'static str, DeadLetter)> {
    tokio::time::timeout(DEAD_LETTER_WAIT, async {
        loop {
            for name in [SRI_A, SRI_B] {
                let rows = read_table(swarm, &Sri::from_target(name)?, DEADLETTER_TABLE).await?;
                if let Some((_, value)) = rows.first() {
                    return Ok((name, DeadLetter::decode(value)?));
                }
            }

            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("nothing was dead-lettered in time")?
}

/// Polls `table` until it holds at least `count` rows, failing after [`DEAD_LETTER_WAIT`].
async fn wait_for_rows(
    swarm: &Swarm,
    sri: &Sri,
    table: &str,
    count: usize,
) -> anyhow::Result<Vec<(Vec<u8>, Vec<u8>)>> {
    tokio::time::timeout(DEAD_LETTER_WAIT, async {
        loop {
            let rows = read_table(swarm, sri, table).await?;
            if rows.len() >= count {
                return Ok(rows);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("the table did not reach the expected row count in time")?
}

/// All rows of `table` in the cell's scope.
async fn read_table(
    swarm: &Swarm,
    sri: &Sri,
    table: &str,
) -> anyhow::Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let scope = scope_of_cell(sri);

    let response = Client::new(swarm.get_session())
        .read_tx_in(scope.clone(), async move |client, tx| {
            client
                .send(tb_list::Request {
                    id: tx,
                    op: tb_list::Op {
                        scope,
                        table: table.into(),
                        cursor: None,
                        limit: None,
                        order: None,
                    },
                })
                .await
        })
        .await
        .map_err(|err| anyhow::anyhow!("{err}"))?
        .map_err(|err| anyhow::anyhow!(err.message))?;
    Ok(response.entities)
}
