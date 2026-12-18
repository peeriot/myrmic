//! Manages inbound message delivery for a cell.
//!
//! Listens on Zenoh for commands (via queryables) and events (via
//! subscribers), translates the raw Zenoh payloads and attachments into
//! [`IncomingMessage`]s, and feeds them through a single mpsc channel to
//! the cell task. The [`IncomingMessage`] carries both the cell-level
//! payload ([`CellMessage`]) and transport-level metadata (e.g., span
//! context from attachments) that the middleware processes before dispatch.

use std::collections::{HashMap, HashSet};
#[cfg(feature = "gpio-linux")]
use std::sync::Arc;
use std::time::Duration;

use cell_protocol::{AttemptLimits, Gen, MailboxEvent, Sri};
use myrmic_common::cells::{CreateTimerRequest, Event};
use opentelemetry::KeyValue;
use sorg_common::{bail, custom_err};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::{Instant, MissedTickBehavior};
use zenoh::Session;

use crate::Result;
use crate::wasm::cell::state::{Attempts, DropHandle};
#[cfg(any(feature = "ble-linux", feature = "gpio-linux"))]
use crate::wasm::cell::{CellCommand, CommandOrigin};
use crate::wasm::cell::{
    CellEvent, CellMessage, CellTimerFinished, CellTimerTick, IncomingMessage,
};
#[cfg(feature = "gpio-linux")]
use crate::wasm::host_functions::{GpioTable, OutputsGuard};

/// A clonable handle the BLE backend uses to deliver a result to the cell: it
/// enqueues the `command_<export_name>` handler the cell named as its callback,
/// with `payload` as the argument.
#[cfg(feature = "ble-linux")]
#[derive(Clone)]
pub(crate) struct BleCallbackSink {
    snd: mpsc::Sender<IncomingMessage>,
    sri: Sri,
}

#[cfg(feature = "ble-linux")]
impl BleCallbackSink {
    /// Delivers a callback, awaiting channel capacity. Drops it if the cell's
    /// message channel has closed (the cell is gone).
    pub(crate) async fn deliver(&self, export_name: String, payload: Vec<u8>) {
        let cmd = match myrmic_common::cells::Command::new(export_name) {
            Ok(cmd) => cmd,
            Err(err) => {
                tracing::error!(
                    "cell {sri} named an unusable ble callback: {err}",
                    sri = self.sri
                );
                return;
            }
        };

        // The cell is acting on its own registration, so it is its own sender.
        let message = CellMessage::Command(CellCommand {
            cmd,
            payload: Some(payload),
            origin: CommandOrigin::Local,
            ready: None,
            sender: Some(self.sri.as_uuid()),
        });

        let _ = self
            .snd
            .send(IncomingMessage {
                span_context: None,
                message,
                queued_at: None,
            })
            .await;
    }
}

/// A clonable handle the GPIO backend uses to deliver a watch result to the
/// cell: it enqueues the `command_<export_name>` handler the cell named as
/// its callback, with `payload` as the argument. Same shape and delivery path
/// as [`BleCallbackSink`].
#[cfg(feature = "gpio-linux")]
#[derive(Clone)]
pub(crate) struct GpioCallbackSink {
    snd: mpsc::Sender<IncomingMessage>,
    sri: Sri,
}

#[cfg(feature = "gpio-linux")]
impl GpioCallbackSink {
    /// Delivers a callback, awaiting channel capacity. Drops it if the cell's
    /// message channel has closed (the cell is gone).
    pub(crate) async fn deliver(&self, export_name: String, payload: Vec<u8>) {
        let cmd = match myrmic_common::cells::Command::new(export_name) {
            Ok(cmd) => cmd,
            Err(err) => {
                tracing::error!(
                    "cell {sri} named an unusable gpio callback: {err}",
                    sri = self.sri
                );
                return;
            }
        };

        // The cell is acting on its own registration, so it is its own sender.
        let message = CellMessage::Command(CellCommand {
            cmd,
            payload: Some(payload),
            origin: CommandOrigin::Local,
            ready: None,
            sender: Some(self.sri.as_uuid()),
        });

        let _ = self
            .snd
            .send(IncomingMessage {
                span_context: None,
                message,
                queued_at: None,
            })
            .await;
    }
}

// @TODO jezza - 15 Sept 2026: Make this configurable at some point.
const QUEUE_CAPACITY: usize = 16;

/// Manages command queryable and dynamic event subscriptions for a cell, providing all messages through one channel served by the cell task
pub(crate) struct CellMessageHandler {
    session: Session,
    sri: Sri,
    /// Cell incarnation, paired with `sri` to release the signal-layer claim;
    /// only the exact owning `(sri, gen_id)` releases it.
    gen_id: Gen,

    message_snd: mpsc::Sender<IncomingMessage>,
    command_task: DropHandle,
    event_tasks: HashMap<String, JoinHandle<()>>,
    event_handlers: HashSet<String>,
    timer_tasks: HashMap<u32, AbortHandle>,
    /// Background tasks of armed GPIO watches, keyed by pin, aborted on
    /// teardown so a watch never outlives its cell. Only one watch can be
    /// active per pin, so a pin's entry is simply replaced when it is re-armed.
    #[cfg(feature = "gpio-linux")]
    watch_tasks: HashMap<u32, AbortHandle>,
    /// Releases the GPIO output claims of this cell when it is torn down; set
    /// once the cell first drives a pin.
    #[cfg(feature = "gpio-linux")]
    gpio_outputs: Option<OutputsGuard>,
    next_timer_id: u32,
    mailbox_poll_interval: Duration,
    mailbox_batch_size: usize,
}

/// Maximum number of concurrent timers per cell. Just a chosen number for now
pub const MAX_TIMERS: usize = 8;

impl CellMessageHandler {
    #[expect(
        clippy::too_many_arguments,
        reason = "a cell's runtime settings are threaded through as is"
    )]
    pub(crate) fn new(
        session: Session,
        sri: Sri,
        gen_id: Gen,
        event_handlers: HashSet<String>,
        mailbox_poll_interval: Duration,
        mailbox_batch_size: usize,
        limits: AttemptLimits,
        attempts: Attempts,
    ) -> (Self, mpsc::Receiver<IncomingMessage>, oneshot::Receiver<()>) {
        let (message_tx, message_rx) = mpsc::channel(QUEUE_CAPACITY);

        let db = db_client::v1::Client::new(&session);

        // TODO: If we want to optimize, we could check whether a cell serves any commands / queries at all and only spin up the tasks if it does
        let (command_task, ready_rcv) = super::commands::spawn_command_producer(
            &db,
            sri,
            message_tx.clone(),
            mailbox_poll_interval,
            mailbox_batch_size,
            limits,
            attempts,
        );

        let msg_handler = Self {
            session,
            sri,
            gen_id,
            message_snd: message_tx,
            command_task,
            event_tasks: HashMap::new(),
            event_handlers,
            timer_tasks: HashMap::new(),
            #[cfg(feature = "gpio-linux")]
            watch_tasks: HashMap::new(),
            #[cfg(feature = "gpio-linux")]
            gpio_outputs: None,
            next_timer_id: 0,
            mailbox_poll_interval,
            mailbox_batch_size,
        };

        (msg_handler, message_rx, ready_rcv)
    }

    /// Returns a sink the BLE backend uses to deliver callbacks into this cell's
    /// message loop.
    #[cfg(feature = "ble-linux")]
    pub(crate) fn ble_sink(&self) -> BleCallbackSink {
        BleCallbackSink {
            snd: self.message_snd.clone(),
            sri: self.sri,
        }
    }

    /// Returns a sink the GPIO backend uses to deliver watch callbacks into
    /// this cell's message loop.
    #[cfg(feature = "gpio-linux")]
    pub(crate) fn gpio_sink(&self) -> GpioCallbackSink {
        GpioCallbackSink {
            snd: self.message_snd.clone(),
            sri: self.sri,
        }
    }

    /// Registers the background task of an armed GPIO watch on `pin` so it is
    /// aborted when this cell is torn down. Replaces any prior entry for `pin`,
    /// whose one-shot watch has already resolved.
    #[cfg(feature = "gpio-linux")]
    pub(crate) fn register_gpio_watch(&mut self, pin: u32, handle: AbortHandle) {
        self.watch_tasks.insert(pin, handle);
    }

    /// Makes sure the GPIO output claims this cell holds in `table` are
    /// released when this cell is torn down.
    #[cfg(feature = "gpio-linux")]
    pub(crate) fn track_gpio_outputs(&mut self, table: &Arc<GpioTable>) {
        self.gpio_outputs
            .get_or_insert_with(|| OutputsGuard::new(Arc::clone(table), self.sri, self.gen_id));
    }

    /// Subscribe to an event - spawns a task that listens and forwards events
    pub(crate) fn subscribe_event(&mut self, event: Event) -> Result<()> {
        if !self.event_handlers.contains(event.as_ref()) {
            tracing::error!("bailing on subscribe");
            bail!(
                "cell {id} tried to subscribe to event for which it lacks a handler: {e}",
                id = self.sri,
                e = event.as_ref()
            );
        }

        if self.event_tasks.contains_key(event.as_ref()) {
            tracing::debug!(
                "cell {id} tried to repeatedly subscribe to event {e}",
                id = self.sri,
                e = event.as_ref()
            );
            return Ok(());
        }

        let key = event.as_ref().to_owned();
        let task = {
            let snd = self.message_snd.clone();
            let session = self.session.clone();
            let sri = self.sri;
            let poll_interval = self.mailbox_poll_interval;
            let batch_size = self.mailbox_batch_size;

            tokio::spawn(async move {
                if let Err(e) =
                    event_listener(session, sri, event, snd, poll_interval, batch_size).await
                {
                    tracing::error!("event listener error: {e}");
                }
            })
        };

        self.event_tasks.insert(key, task);
        Ok(())
    }

    /// Creates a timer that sends `TimerTick` messages on a schedule.
    /// Returns the timer ID, or an error if the per-cell limit is exceeded.
    pub(crate) fn create_timer(&mut self, request: CreateTimerRequest) -> Result<u32> {
        if request.count == Some(0) {
            bail!("timer count of 0 is invalid — timer would never fire");
        }
        if self.timer_tasks.len() >= MAX_TIMERS {
            bail!(
                "timer limit exceeded: cell already has {} active timers (max {})",
                self.timer_tasks.len(),
                MAX_TIMERS,
            );
        }

        let id = self.next_timer_id;
        self.next_timer_id += 1;

        let handle = tokio::spawn(run_timer(self.message_snd.clone(), self.sri, id, request));

        self.timer_tasks.insert(id, handle.abort_handle());
        Ok(id)
    }

    /// Returns whether a timer with the given ID is still active.
    pub(crate) fn is_timer_active(&self, id: u32) -> bool {
        self.timer_tasks.contains_key(&id)
    }

    /// Removes a finished timer from the registry. Called when a
    /// `TimerFinished` message is processed.
    pub(crate) fn remove_finished_timer(&mut self, id: u32) {
        self.timer_tasks.remove(&id);
    }

    /// Cancels an active timer. Returns an error if the ID is not found.
    pub(crate) fn cancel_timer(&mut self, id: u32) -> Result<()> {
        let Some(handle) = self.timer_tasks.remove(&id) else {
            bail!("timer {id} not found");
        };
        handle.abort();
        Ok(())
    }
}

/// Drives one timer: a tick per period on `snd` until the count runs out, then
/// `TimerFinished`.
///
/// Delivery waits for inbox capacity like every other producer (the channel is
/// FIFO-fair), but the schedule does not follow the inbox: a tick the inbox
/// held up is delivered late once, the periods that passed meanwhile are
/// skipped rather than burst, and the next tick lands on the original phase. A
/// `fixed_delay` timer instead measures its period from the handler's
/// completion, so it re-bases after every tick. Either way the wait is counted
/// and logged at the edges of each late streak.
async fn run_timer(
    snd: mpsc::Sender<IncomingMessage>,
    sri: Sri,
    id: u32,
    request: CreateTimerRequest,
) {
    let CreateTimerRequest {
        export_name,
        delay_ms,
        period_ms,
        count,
        fixed_delay,
    } = request;

    let first = Instant::now() + Duration::from_millis(delay_ms);
    let period = Duration::from_millis(period_ms);
    // A zero period is a one-shot: nothing to keep in step with.
    let mut schedule = (period_ms > 0).then(|| {
        let mut interval = tokio::time::interval_at(first, period);
        // Backstop for the task itself being woken late; a held inbox is
        // handled explicitly below.
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        interval
    });
    let mut remaining = count;
    let mut streak = LateStreak::default();

    loop {
        let due = match &mut schedule {
            Some(interval) => interval.tick().await,
            None => {
                tokio::time::sleep_until(first).await;
                first
            }
        };

        let (completed_tx, completed_rx) = if fixed_delay {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };

        let incoming = IncomingMessage {
            span_context: None,
            queued_at: None,
            message: CellMessage::TimerTick(CellTimerTick {
                timer_id: id,
                export_name: export_name.clone(),
                completed: completed_tx,
            }),
        };
        if snd.send(incoming).await.is_err() {
            // The cell is gone, and with it anyone to tell.
            return;
        }

        if let Some(interval) = &mut schedule {
            let waited = due.elapsed();
            // How many ticks we skipped...
            let skipped = u32::try_from(waited.as_nanos() / period.as_nanos()).unwrap_or(u32::MAX);
            if skipped > 0 {
                crate::wasm::cell::cell_task::metrics::record_late_tick(&sri, waited);
                if !fixed_delay
                    && let Some(next) =
                        due.checked_add(period.saturating_mul(skipped.saturating_add(1)))
                {
                    interval.reset_at(next);
                }
            }
            match streak.observe(skipped > 0) {
                Some(StreakEdge::Began) => tracing::warn!(
                    "cell {sri} timer {id} ({export_name}): tick waited {waited:?} for inbox capacity, {skipped} period(s) of {period:?} lost"
                ),
                Some(StreakEdge::Ended { late_ticks }) => tracing::info!(
                    "cell {sri} timer {id} ({export_name}): back on schedule after {late_ticks} late tick(s)"
                ),
                None => {}
            }
        }

        if let Some(completed_rx) = completed_rx {
            let _ = completed_rx.await;
            if let Some(interval) = &mut schedule {
                interval.reset();
            }
        }

        if let Some(n) = &mut remaining {
            *n -= 1;
            if *n == 0 {
                break;
            }
        }
        if schedule.is_none() {
            break;
        }
    }

    // notify the cell task that this timer completed naturally
    let _ = snd
        .send(IncomingMessage {
            span_context: None,
            message: CellMessage::TimerFinished(CellTimerFinished { timer_id: id }),
            queued_at: None,
        })
        .await;
}

/// Rate-limits the late-tick log to the edges of a streak: the first late tick
/// warns, the first on-time tick after it reports how long the streak ran.
#[derive(Default)]
struct LateStreak {
    late_ticks: u32,
}

enum StreakEdge {
    Began,
    Ended { late_ticks: u32 },
}

impl LateStreak {
    fn observe(&mut self, late: bool) -> Option<StreakEdge> {
        match (late, self.late_ticks) {
            (true, 0) => {
                self.late_ticks = 1;
                Some(StreakEdge::Began)
            }
            (true, n) => {
                self.late_ticks = n.saturating_add(1);
                None
            }
            (false, 0) => None,
            (false, late_ticks) => {
                self.late_ticks = 0;
                Some(StreakEdge::Ended { late_ticks })
            }
        }
    }
}

impl Drop for CellMessageHandler {
    fn drop(&mut self) {
        // Free this cell's signal-layer claim so the next cell can take it; a
        // no-op unless this exact `(sri, gen_id)` is the owner.
        crate::wasm::host_functions::release_sl_claim(self.sri, self.gen_id);
        for (_, task) in self.event_tasks.drain() {
            task.abort();
        }
        for (_, handle) in self.timer_tasks.drain() {
            handle.abort();
        }
        // Aborting drops each watch task's future, whose `WatchGuard` then
        // releases the pin's reservation back to the table.
        #[cfg(feature = "gpio-linux")]
        for (_, handle) in self.watch_tasks.drain() {
            handle.abort();
        }
        self.command_task.abort();
    }
}

// Internal: listens for events and forwards to channel
async fn event_listener(
    session: Session,
    sri: Sri,
    event: Event,
    snd: mpsc::Sender<IncomingMessage>,
    poll_interval: Duration,
    batch_size: usize,
) -> Result<()> {
    let mut queue = cell_mailbox::Mailbox::new(&session)
        .events(event)
        .await
        .map_err(|err| custom_err!("unable to subscribe to event: {err}"))?;

    // captured before `sri` is shadowed by a `KeyValue` below.
    let cell_sri = sri.to_string();

    let meter = opentelemetry::global::meter("cell_interaction");
    // named "queued" rather than "processed": this fires once an event is pulled off the
    // subscription and handed to the cell's message channel, not once the cell has actually run
    // it — see `cell_events_processed`, emitted from the cell task itself once the handler
    // completes.
    let events_queued = meter.u64_counter("cell_events_queued").build();
    let kind = KeyValue::new("kind", "event");
    let pid = KeyValue::new("pid", std::process::id().to_string());
    let sri = KeyValue::new("sri", sri.to_string());

    'event_processing: loop {
        // Covers one full loop iteration — the DB poll and every event's dispatch it produced —
        // as a single span, with one child span per event (see below) rather than a flat list.
        // Not linked into any call's distributed trace (unlike `cell_task::message_handler`):
        // this is for inspecting the batch loop's own local behavior, not the benchmark's
        // per-call latency numbers. Entered manually (rather than via `.instrument()`, which
        // re-enters/exits on every poll) around each phase separately — wrapping the DB poll in
        // an `.instrument()`-held span reproducibly kept it from ever being exported; this
        // mirrors how `cell_task::message_handler` (`observability::begin_observability`) holds
        // its span across its own multi-await handler execution.
        let batch_span = tracing::info_span!("cell_task::event_batch", sri = %cell_sri);

        let entered = batch_span.enter();
        let events = queue.receive_batch(poll_interval, batch_size);
        drop(entered);
        let events = events
            .await
            .map_err(|err| custom_err!("unable to receive event: {err}"))?;

        let entered = batch_span.enter();
        tracing::info!(count = events.len(), "received event batch");
        drop(entered);

        let mut stop = false;
        for event in events {
            let event_name = event.event.as_ref().to_owned();
            let attributes = &[
                KeyValue::new("event", event_name.clone()),
                kind.clone(),
                pid.clone(),
                sri.clone(),
            ];
            events_queued.add(1, attributes);

            let entered = batch_span.enter();
            let dispatch_span =
                tracing::info_span!("cell_task::event_dispatch", event = %event_name);
            let dispatch_entered = dispatch_span.enter();
            drop(dispatch_entered);
            drop(entered);

            let MailboxEvent {
                event,
                payload,
                attachment,
            } = event;

            let span_context = attachment.span_context();
            let event = CellEvent {
                event,
                payload,
                attachment,
            };

            let msg = IncomingMessage {
                span_context,
                message: CellMessage::Event(event),
                queued_at: None,
            };

            let sent = snd.send(msg).await;
            drop(dispatch_span);

            if sent.is_err() {
                tracing::warn!("cell message receiver dropped");
                stop = true;
                break;
            }
        }
        drop(batch_span);

        if stop {
            break 'event_processing;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(period_ms: u64, count: Option<u32>, fixed_delay: bool) -> CreateTimerRequest {
        CreateTimerRequest {
            export_name: "tick".to_owned(),
            delay_ms: 0,
            period_ms,
            count,
            fixed_delay,
        }
    }

    fn sri() -> Sri {
        Sri::from_uuid(uuid::Uuid::nil())
    }

    /// Receives the next message, which must be a tick, and hands back its
    /// completion sender.
    async fn next_tick(rcv: &mut mpsc::Receiver<IncomingMessage>) -> Option<oneshot::Sender<()>> {
        match rcv.recv().await.expect("timer task ended early").message {
            CellMessage::TimerTick(tick) => tick.completed,
            other => panic!("expected a tick, got {}", other.ty()),
        }
    }

    async fn next_finished(rcv: &mut mpsc::Receiver<IncomingMessage>) -> u32 {
        match rcv.recv().await.expect("timer task ended early").message {
            CellMessage::TimerFinished(finished) => finished.timer_id,
            other => panic!("expected the timer to finish, got {}", other.ty()),
        }
    }

    /// A tick held up by a full inbox is delivered late, but the next one still
    /// lands on the schedule's original phase, not one period after the inbox
    /// drained.
    #[tokio::test(start_paused = true)]
    async fn held_inbox_does_not_shift_the_schedule() {
        let (snd, mut rcv) = mpsc::channel(1);
        let start = Instant::now();
        tokio::spawn(run_timer(snd, sri(), 0, request(100, None, false)));

        // The tick due at 0 fills the inbox; the one due at 100 blocks on it
        // until the inbox is read, ten and a half periods later.
        tokio::time::sleep(Duration::from_millis(1050)).await;
        next_tick(&mut rcv).await;
        next_tick(&mut rcv).await;
        assert_eq!(start.elapsed(), Duration::from_millis(1050));

        next_tick(&mut rcv).await;
        assert_eq!(start.elapsed(), Duration::from_millis(1100));
    }

    /// With `fixed_delay` the period is measured from the handler's completion,
    /// so a slow handler pushes the next tick out rather than being skipped.
    #[tokio::test(start_paused = true)]
    async fn fixed_delay_measures_the_period_from_handler_completion() {
        let (snd, mut rcv) = mpsc::channel(1);
        let start = Instant::now();
        tokio::spawn(run_timer(snd, sri(), 0, request(100, None, true)));

        let completed = next_tick(&mut rcv)
            .await
            .expect("fixed-delay ticks carry a completion");
        tokio::time::sleep(Duration::from_millis(250)).await;
        drop(completed);

        next_tick(&mut rcv).await;
        assert_eq!(start.elapsed(), Duration::from_millis(350));
    }

    #[tokio::test(start_paused = true)]
    async fn bounded_timer_finishes_after_its_last_tick() {
        let (snd, mut rcv) = mpsc::channel(4);
        let start = Instant::now();
        tokio::spawn(run_timer(snd, sri(), 7, request(100, Some(2), false)));

        next_tick(&mut rcv).await;
        next_tick(&mut rcv).await;
        assert_eq!(next_finished(&mut rcv).await, 7);
        assert_eq!(start.elapsed(), Duration::from_millis(100));
        assert!(
            rcv.recv().await.is_none(),
            "a finished timer must not tick again"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn one_shot_fires_once_after_its_delay() {
        let (snd, mut rcv) = mpsc::channel(4);
        let start = Instant::now();
        let request = CreateTimerRequest {
            delay_ms: 40,
            ..request(0, None, false)
        };
        tokio::spawn(run_timer(snd, sri(), 3, request));

        next_tick(&mut rcv).await;
        assert_eq!(start.elapsed(), Duration::from_millis(40));
        assert_eq!(next_finished(&mut rcv).await, 3);
        assert!(rcv.recv().await.is_none());
    }

    /// The late-tick log line fires once when a streak begins and once, with
    /// the count, when it ends, so a saturated inbox does not log every period.
    #[test]
    fn late_streak_reports_only_its_edges() {
        let mut streak = LateStreak::default();
        assert!(streak.observe(false).is_none());
        assert!(matches!(streak.observe(true), Some(StreakEdge::Began)));
        assert!(streak.observe(true).is_none());
        assert!(streak.observe(true).is_none());
        assert!(matches!(
            streak.observe(false),
            Some(StreakEdge::Ended { late_ticks: 3 })
        ));
        assert!(streak.observe(false).is_none());
    }
}
