//! The per-cell runtime: owns a cell's Wasm instance and store and drives its
//! single message loop.

use std::time::{Duration, Instant};

use cell_mailbox::Settlement;
use cell_protocol::Sri;
use sorg_common::{PoisonRcv, bail};
use tokio::sync::mpsc;
use tracing::debug;
use wasmtime::{Instance, Store};

use crate::{
    Result,
    wasm::cell::{
        CellCommand, CellMessage, CommandOrigin, IncomingMessage,
        cell_task::{
            commands::handle_command,
            events::{deliver_event, handle_event},
            timers::handle_timer_tick,
        },
        observability,
        state::CellState,
    },
};

pub(crate) mod commands;
pub(crate) mod events;
pub(crate) mod metrics;
mod timers;

/// Owns everything needed to run one cell: its Wasm instance and store, and the
/// channel that command/event/timer sources feed into. [`run`](Self::run) is
/// the cell's single message loop — the one place inbound messages are
/// dispatched (replacing the separate real-cell and bridge loops that used to
/// exist).
pub(crate) struct CellRuntime {
    instance: Instance,
    store: Store<CellState>,
    msg_rcv: mpsc::Receiver<IncomingMessage>,
    sri: Sri,
    runner_fuel: u64,
    max_delivery_attempts: u32,
    retry_delay: Duration,
}

impl CellRuntime {
    pub(crate) fn new(
        instance: Instance,
        store: Store<CellState>,
        msg_rcv: mpsc::Receiver<IncomingMessage>,
        sri: Sri,
        runner_fuel: u64,
        max_delivery_attempts: u32,
        retry_delay: Duration,
    ) -> Self {
        Self {
            instance,
            store,
            msg_rcv,
            sri,
            runner_fuel,
            max_delivery_attempts,
            retry_delay,
        }
    }

    /// Runs the message loop until the cell is poisoned (actively terminated),
    /// its message channel closes, or a handler traps.
    pub(crate) async fn run(self, poison_rcv: PoisonRcv) -> Result<()> {
        let Self {
            instance,
            mut store,
            mut msg_rcv,
            sri,
            runner_fuel,
            max_delivery_attempts,
            retry_delay,
        } = self;

        tokio::select! {
            cell_result = Self::message_loop(&instance, &mut store, &mut msg_rcv, &sri, runner_fuel, max_delivery_attempts, retry_delay) => {
                cell_result
            }
            poison_result = poison_rcv => {
                match poison_result {
                    Ok(()) => debug!("cell actively terminated"),
                    Err(err) => debug!("cell terminated during cleanup: {err}"),
                }
                Ok(())
            }
        }
    }

    async fn message_loop(
        instance: &Instance,
        store: &mut Store<CellState>,
        msg_rcv: &mut mpsc::Receiver<IncomingMessage>,
        sri: &Sri,
        runner_fuel: u64,
        max_delivery_attempts: u32,
        retry_delay: Duration,
    ) -> Result<()> {
        loop {
            let Some(incoming) = msg_rcv.recv().await else {
                bail!("message channel closed for cell {sri}");
            };

            // Fresh fuel per turn: the budget caps a single handler run, not the
            // cell's cumulative lifetime.
            store.set_fuel(runner_fuel)?;

            let recv_lag = incoming.queued_at.map(|queued_at| queued_at.elapsed());
            let began = Instant::now();
            let message = store.data_mut().begin_message(incoming);
            let span_open = began.elapsed();

            // Events are retried in place, so they bypass the one-shot dispatch.
            let mut message = match message {
                CellMessage::Event(event) => {
                    let dispatched = Instant::now();
                    let turn = deliver_event(
                        instance,
                        store,
                        sri,
                        event,
                        runner_fuel,
                        max_delivery_attempts,
                        retry_delay,
                    )
                    .await?;
                    let dispatch_time = dispatched.elapsed().saturating_sub(turn.slept);
                    metrics::record_turn_split(sri, recv_lag, dispatch_time);
                    metrics::record_span(sri, span_open + turn.span_close);
                    // A trap leaves the instance memory undefined: end the
                    // incarnation, the watcher reports it Crashed.
                    if turn.trapped {
                        return Ok(());
                    }
                    continue;
                }
                message => message,
            };

            let ready = match &mut message {
                CellMessage::Command(cmd) => cmd.ready.take(),
                _ => None,
            };

            // Captured before the receipt goes into the handler's transaction:
            // whether that transaction commits is only known afterwards, and
            // until the stream is told it keeps suppressing redelivery.
            let settle = match &message {
                CellMessage::Command(CellCommand {
                    origin: CommandOrigin::Mailbox(receipt),
                    ..
                }) => Some(receipt.settle_handle()),
                _ => None,
            };

            // Captured before `message` is moved into the handler below, so it survives to
            // record the `*_processed` metric once the message has actually finished (as
            // opposed to `*_queued`, recorded when it first arrived — see `cell_task::metrics`).
            let processed = match &message {
                CellMessage::Command(cmd) => Some(cmd.cmd.as_ref().to_owned()),
                CellMessage::Event(_)
                | CellMessage::TimerTick(_)
                | CellMessage::TimerFinished(_) => None,
            };

            let dispatched = Instant::now();
            let outcome = dispatch(instance, store, sri, message).await;
            metrics::record_turn_split(sri, recv_lag, dispatched.elapsed());

            // Always finish — the span and per-message state are cleaned up
            // whichever way the call went; only the transaction's fate differs.
            let finished = finish_message(store, &outcome).await;
            metrics::record_span(sri, span_open + finished.span_close);

            if let Some(settle) = settle {
                settle.settle(finished.settlement);
            }

            // A failed call's transaction is rolled back and the mailbox message it
            // came from stays put for retry (at-least-once) — recording it here
            // regardless of `outcome` counted every retry attempt as its own
            // "processed" command/event, inflating the total past what was ever
            // actually injected. Only a committed outcome is one.
            // A retried command is still counted, just separately: keeping it out
            // of `processed` is what lets `loss` mean anything, and the retry
            // volume is worth a number of its own rather than vanishing.
            match (processed, &outcome) {
                (Some(name), Outcome::Succeeded) => {
                    metrics::record_command_processed(sri, &name);
                }
                (Some(name), Outcome::Failed(_) | Outcome::Trapped(_)) => {
                    metrics::record_command_failed(sri, &name);
                }
                (Some(_), Outcome::NoHandler) | (None, _) => {}
            }

            let trapped = matches!(outcome, Outcome::Trapped(_));
            if let Some(ready) = ready {
                // The producer decides on the retry, so tell it a handler that ran
                // but whose transaction did not commit has failed too.
                let reported = match outcome {
                    Outcome::Succeeded if finished.settlement == Settlement::Retry => {
                        Outcome::Failed("handler transaction did not commit".to_owned())
                    }
                    outcome => outcome,
                };
                let _ = ready.send(reported);
            }

            // A trap leaves the instance memory undefined: end the incarnation,
            // the watcher reports it Crashed.
            if trapped {
                return Ok(());
            }
        }
    }
}

/// How a cell function's run ended. Only a succeeded call commits: a failed or
/// trapped call's transaction is rolled back, so nothing it did - writes,
/// emitted messages, the mailbox delete that consumed it - survives.
pub(crate) enum Outcome {
    Succeeded,
    /// The handler returned an error code, or the host could not run it.
    Failed(String),
    /// The call itself errored: the guest trapped. Ends the incarnation, see
    /// [`CellRuntime::message_loop`].
    Trapped(String),
    /// The cell exports no handler for a command.
    NoHandler,
}

async fn dispatch(
    instance: &Instance,
    store: &mut Store<CellState>,
    sri: &Sri,
    message: CellMessage,
) -> Outcome {
    match message {
        CellMessage::Command(cmd) => handle_command(instance, store, sri, cmd).await,
        CellMessage::Event(event) => handle_event(instance, store, sri, event).await,
        CellMessage::TimerTick(tick) => handle_timer_tick(instance, store, sri, tick).await,
        CellMessage::TimerFinished(tick) => {
            store.data_mut().remove_finished_timer(tick.timer_id);
            Outcome::Succeeded
        }
    }
}

/// Logs why a trap ends the incarnation.
fn log_crash(sri: &Sri, kind: &str, handler: &str, trap: &wasmtime::Error) {
    tracing::error!("cell '{sri}' crashed: trap in {kind} handler '{handler}': {trap:#}");
}

/// What finishing a message cost and what became of it.
struct Finished {
    /// Closing the observability span, paired by the caller with opening it
    /// (see [`metrics::record_span`]).
    span_close: std::time::Duration,
    /// Reported to the mailbox, which cannot work it out by reading — the
    /// mailbox delete rides the handler's transaction, so only its commit says
    /// whether the command is gone.
    settlement: Settlement,
}

/// Finalizes a message: closes its observability span, clears per-message
/// state, and closes the transaction the call opened, if any - committed when
/// the call succeeded, rolled back when it failed or trapped.
async fn finish_message(store: &mut Store<CellState>, outcome: &Outcome) -> Finished {
    let sri = *store.data().sri();
    let closing = Instant::now();
    let span = store.data_mut().take_current_span();
    observability::finish_observability(span);
    let span_close = closing.elapsed();

    store.data_mut().clear_arguments();

    // No transaction means nothing was deferred into one, the mailbox delete
    // included, so a command is still there.
    let Some(application) = store.data_mut().take_application() else {
        let settlement = match outcome {
            Outcome::Succeeded => Settlement::Consumed,
            Outcome::Failed(_) | Outcome::Trapped(_) | Outcome::NoHandler => Settlement::Retry,
        };

        return Finished {
            span_close,
            settlement,
        };
    };

    if !matches!(outcome, Outcome::Succeeded) {
        if let Err(err) = application.rollback().await {
            tracing::error!("failed to roll back handler transaction: {err}");
        }
        return Finished {
            span_close,
            settlement: Settlement::Retry,
        };
    }

    // The one round trip a command's service time is made of: the handler
    // itself runs in microseconds, so whatever a cell's throughput ceiling is,
    // it is this. Recorded as a sum and a count — a mean is enough to tell
    // "about a millisecond" from "about seven".
    let started = Instant::now();
    let committed = application.commit().await;
    metrics::record_commit(&sri, started.elapsed());

    let settlement = match committed {
        Ok(()) => Settlement::Consumed,
        Err(err) => {
            tracing::error!("failed to commit handler transaction: {err}");
            Settlement::Retry
        }
    };

    Finished {
        span_close,
        settlement,
    }
}
