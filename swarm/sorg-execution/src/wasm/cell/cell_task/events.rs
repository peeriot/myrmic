use std::time::Duration;

use cell_mailbox::{Mailbox, Settlement};
use cell_protocol::{
    DeadLetter, DeadLetterType, MailboxEvent, Sri, attempt_failed_reason, attempts_exhausted,
};
use myrmic_common::cells::Event;
use sorg_common::supervision::jittered;
use tokio::time::sleep;
use wasmtime::{Instance, Store};

use crate::Result;
use crate::wasm::cell::cell_task::{Outcome, finish_message, log_crash, metrics};
use crate::wasm::cell::state::CellState;
use crate::wasm::cell::{CellEvent, sri_parts};

/// Delivers an event, running its handler again after each failure, `retry_delay` apart, until
/// it succeeds or `max` attempts are used (`0` = unlimited, so an always-failing event blocks
/// the cell's other messages), then moves it to the cell's dead letters. The retry state lives
/// in this call, so a restart of the cell starts counting again. A trap ends the incarnation,
/// which would lose the event, so a trapped event goes to the dead letters at once.
///
/// Returns the span close time (only the first attempt closes one) and the time spent waiting
/// between attempts, so the caller can leave that out of the turn's dispatch time. The wait is
/// `retry_delay` give or take 20%, varying by cell and attempt, so cells do not retry in lockstep.
///
/// # Errors
///
/// Fails when fuel cannot be set for an attempt.
pub(crate) async fn deliver_event(
    instance: &Instance,
    store: &mut Store<CellState>,
    sri: &Sri,
    event: CellEvent,
    runner_fuel: u64,
    max: u32,
    retry_delay: Duration,
) -> Result<EventTurn> {
    let name = event.event.as_ref().to_owned();
    let mut first_close = None;
    let mut attempt = 0_u32;
    let mut slept = Duration::ZERO;

    loop {
        attempt = attempt.saturating_add(1);
        store.set_fuel(runner_fuel)?;
        let outcome = handle_event(instance, store, sri, event.clone()).await;
        let finished = finish_message(store, &outcome).await;
        let span_close = *first_close.get_or_insert(finished.span_close);
        if matches!(outcome, Outcome::Succeeded) && finished.settlement == Settlement::Consumed {
            metrics::record_event_processed(sri, &name);

            return Ok(EventTurn {
                span_close,
                slept,
                trapped: false,
            });
        }

        let trapped = matches!(outcome, Outcome::Trapped(_));
        let err = match outcome {
            Outcome::Failed(err) | Outcome::Trapped(err) => err,
            Outcome::Succeeded | Outcome::NoHandler => {
                "handler transaction did not commit".to_owned()
            }
        };
        metrics::record_event_failed(sri, &name);

        if trapped || attempts_exhausted(attempt, max) {
            let letter = DeadLetter {
                reason: attempt_failed_reason(attempt, max, &err),
                ty: DeadLetterType::Event(MailboxEvent {
                    event: event.event,
                    payload: event.payload,
                    attachment: event.attachment,
                }),
            };
            match Mailbox::new(store.data().session())
                .dead_letter(*sri, &letter)
                .await
            {
                Ok(()) => {
                    tracing::warn!("cell '{sri}' moved event '{name}' to dead letters: {err}");
                    metrics::record_event_dead_lettered(sri, &name);
                }
                Err(write_err) => {
                    tracing::error!(
                        "cell '{sri}' failed to dead-letter event '{name}': {write_err}"
                    );
                }
            }

            return Ok(EventTurn {
                span_close,
                slept,
                trapped,
            });
        }

        tracing::warn!(
            "cell '{sri}' event '{name}' attempt {attempt}/{max} failed: {err}; retrying"
        );
        let wait = jittered(
            retry_delay,
            sri.as_uuid().as_u64_pair().0 ^ u64::from(attempt),
        );
        sleep(wait).await;
        slept += wait;
    }
}

/// What the caller needs from a delivered event to record its turn.
pub(crate) struct EventTurn {
    /// How long closing the observability span took.
    pub(crate) span_close: Duration,
    /// Time spent waiting between attempts.
    pub(crate) slept: Duration,
    /// The handler trapped, which ends the incarnation.
    pub(crate) trapped: bool,
}

/// Runs an event's handler. A failed or trapped run rolls the event's
/// transaction back; a trapped one also ends the incarnation. A missing export
/// is a success, as nothing ran.
pub(super) async fn handle_event(
    instance: &Instance,
    store: &mut Store<CellState>,
    sri: &Sri,
    event: CellEvent,
) -> Outcome {
    let CellEvent {
        event,
        payload,
        attachment,
    } = event;
    let sender = attachment.sender();

    let fn_name = event_fn_name(&event);

    // The subscriber's own identity and the publisher's identity, split into
    // the `(hi, lo)` i64 pairs the guest recombines into `Metadata`.
    let (id_hi, id_lo) = sri_parts(Some(store.data().sri().as_uuid()));
    let (sender_hi, sender_lo) = sri_parts(sender);

    let n_bytes: i32 = payload
        .len()
        .try_into()
        .expect("event payload should be reasonably small");

    if let Err(err) = store.data_mut().store_arguments(payload) {
        tracing::error!("cell '{sri}' failed to store event arguments: {err}");
        return Outcome::Failed(format!("unable to store event arguments: {err}"));
    }

    let params = (id_hi, id_lo, sender_hi, sender_lo, n_bytes);
    let exit_code =
        match instance.get_typed_func::<(i64, i64, i64, i64, i32), i32>(&mut (*store), &fn_name) {
            Ok(func) => match func.call_async(&mut (*store), params).await {
                Ok(code) => code,
                Err(trap) => {
                    log_crash(sri, "event", event.as_ref(), &trap);
                    return Outcome::Trapped(format!("trap: {trap:#}"));
                }
            },
            Err(err) => {
                // Nothing ran, so there is nothing to undo.
                tracing::warn!("cell '{sri}' event export '{fn_name}' not found: {err}");
                return Outcome::Succeeded;
            }
        };

    if exit_code != 0 {
        let stored_err_msg = store
            .data_mut()
            .take_err_msg()
            .unwrap_or("Module error; No err msg stored".to_owned());
        tracing::warn!(
            "cell '{sri}' error handling event '{e}': {stored_err_msg}",
            e = event.as_ref()
        );
        return Outcome::Failed(stored_err_msg);
    }

    Outcome::Succeeded
}

fn event_fn_name(event: &Event) -> String {
    format!("event_{event_name}", event_name = event.as_ref())
}
