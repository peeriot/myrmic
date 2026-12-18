//! The per-cell runtime: owns a cell's Wasm instance and store and drives its
//! single message loop.

use std::time::{Duration, Instant};

use cell_mailbox::Settlement;
use cell_protocol::{AttemptLimits, Sri};
use db_client::application;
use sorg_common::{PoisonRcv, bail, supervision::jittered};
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
    limits: AttemptLimits,
    retry_delay: Duration,
}

impl CellRuntime {
    pub(crate) fn new(
        instance: Instance,
        store: Store<CellState>,
        msg_rcv: mpsc::Receiver<IncomingMessage>,
        sri: Sri,
        runner_fuel: u64,
        limits: AttemptLimits,
        retry_delay: Duration,
    ) -> Self {
        Self {
            instance,
            store,
            msg_rcv,
            sri,
            runner_fuel,
            limits,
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
            limits,
            retry_delay,
        } = self;

        tokio::select! {
            cell_result = Self::message_loop(&instance, &mut store, &mut msg_rcv, &sri, runner_fuel, limits, retry_delay) => {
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
        limits: AttemptLimits,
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
                        limits,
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
            let finished = finish_message(store, outcome).await;
            let outcome = finished.outcome;
            metrics::record_span(sri, span_open + finished.span_close);

            // Only a mailbox command runs again. A timer tick or a BLE callback is gone.
            if let (None, Outcome::Temporary(err)) = (&settle, &outcome) {
                tracing::error!("cell '{sri}' lost a timer tick or callback: {err}");
            }

            if let Some(settle) = settle {
                settle.settle(outcome.settlement());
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
                (Some(name), Outcome::Failed(_) | Outcome::Trapped(_) | Outcome::Temporary(_)) => {
                    metrics::record_command_failed(sri, &name);
                }
                (Some(_), Outcome::NoHandler) | (None, _) => {}
            }

            let trapped = matches!(outcome, Outcome::Trapped(_));
            if let Some(ready) = ready {
                let _ = ready.send(outcome);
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
    /// The run could not commit, for a reason that running it again can fix: a conflict with
    /// another transaction, or data that cannot be reached. Not the handler's fault, so it does
    /// not count as a delivery attempt.
    Temporary(String),
}

impl Outcome {
    /// What the mailbox is told: only a committed run consumes its command.
    fn settlement(&self) -> Settlement {
        match self {
            Self::Succeeded => Settlement::Consumed,
            Self::Failed(_) | Self::Trapped(_) | Self::NoHandler | Self::Temporary(_) => {
                Settlement::Retry
            }
        }
    }
}

/// The pause after temporary failure number `failures`, doubling up to [`MAX_RETRY_DELAY`].
pub(crate) fn temporary_retry_delay(sri: &Sri, failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(6);
    let base = (FIRST_RETRY_DELAY * (1 << doublings)).min(MAX_RETRY_DELAY);

    jittered_retry_delay(sri, base, failures)
}

/// `base` give or take 20 %, varying by cell and `attempt`, so cells do not retry in lockstep.
fn jittered_retry_delay(sri: &Sri, base: Duration, attempt: u32) -> Duration {
    jittered(base, sri.as_uuid().as_u64_pair().0 ^ u64::from(attempt))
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
    /// What the run came to once its transaction was closed. The mailbox delete rides the
    /// handler's transaction, so only its commit says whether the command is gone.
    outcome: Outcome,
}

/// Finalizes a message: closes its observability span, clears per-message
/// state, and closes the transaction the call opened, if any - committed when
/// the call succeeded, rolled back when it failed or trapped.
async fn finish_message(store: &mut Store<CellState>, outcome: Outcome) -> Finished {
    let sri = *store.data().sri();
    let closing = Instant::now();
    let span = store.data_mut().take_current_span();
    observability::finish_observability(span);
    let span_close = closing.elapsed();

    store.data_mut().clear_arguments();

    let unreadable = store.data_mut().take_placement_error();
    let succeeded = matches!(outcome, Outcome::Succeeded);

    // No transaction means nothing was deferred into one, the mailbox delete
    // included, so a command is still there.
    let Some(application) = store.data_mut().take_application() else {
        let outcome = if succeeded {
            outcome
        } else {
            final_outcome(outcome, unreadable.as_ref())
        };

        return Finished {
            span_close,
            outcome,
        };
    };

    if !succeeded {
        let died_of = application.failure().or(unreadable);
        if let Err(err) = application.rollback().await {
            tracing::error!("failed to roll back handler transaction: {err}");
        }

        return Finished {
            span_close,
            outcome: final_outcome(outcome, died_of.as_ref()),
        };
    }

    // The one round trip a command's service time is made of: the handler
    // itself runs in microseconds, so whatever a cell's throughput ceiling is,
    // it is this. Recorded as a sum and a count — a mean is enough to tell
    // "about a millisecond" from "about seven".
    let started = Instant::now();
    let committed = application.commit().await;
    metrics::record_commit(&sri, started.elapsed());

    let refused = committed.err();
    if let Some(err) = refused.as_ref().filter(|err| !err.is_temporary()) {
        tracing::error!("failed to commit handler transaction: {err}");
    }

    Finished {
        span_close,
        outcome: final_outcome(outcome, refused.as_ref()),
    }
}

/// What a run came to once its transaction is closed. `refused` is why the transaction did
/// not commit, or what it had died of before a failed run was rolled back.
fn final_outcome(outcome: Outcome, refused: Option<&application::Error>) -> Outcome {
    match (outcome, refused) {
        (Outcome::Succeeded, Some(err)) if err.is_temporary() => {
            Outcome::Temporary(err.to_string())
        }
        (Outcome::Succeeded, Some(err)) => {
            Outcome::Failed(format!("handler transaction did not commit: {err}"))
        }
        (Outcome::Failed(reason), Some(err)) if err.is_temporary() => {
            Outcome::Temporary(format!("{err}; the handler returned: {reason}"))
        }
        (
            outcome @ (Outcome::Succeeded
            | Outcome::Failed(_)
            | Outcome::Trapped(_)
            | Outcome::NoHandler
            | Outcome::Temporary(_)),
            _,
        ) => outcome,
    }
}

const FIRST_RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests {
    use std::error::Error;

    use db_client::v1::models::tx_apply::{Error as Refusal, ErrorKind};
    use wasmtime::Engine;

    use super::*;

    #[test]
    fn a_closed_transaction_decides_the_final_outcome() {
        assert!(matches!(
            final_outcome(Outcome::Succeeded, None),
            Outcome::Succeeded
        ));

        for kind in [ErrorKind::Conflict, ErrorKind::Unavailable] {
            let err = refusal(kind);

            assert!(
                matches!(final_outcome(Outcome::Succeeded, Some(&err)), Outcome::Temporary(reason) if reason.contains("refused"))
            );

            assert!(
                matches!(final_outcome(failed(), Some(&err)), Outcome::Temporary(reason) if reason.contains("handler error"))
            );

            assert!(matches!(
                final_outcome(trapped(), Some(&err)),
                Outcome::Trapped(_)
            ));

            assert!(matches!(
                final_outcome(Outcome::NoHandler, Some(&err)),
                Outcome::NoHandler
            ));
        }

        let other = refusal(ErrorKind::Other);
        assert!(matches!(
            final_outcome(Outcome::Succeeded, Some(&other)),
            Outcome::Failed(reason) if reason.contains("did not commit")
        ));

        assert!(matches!(final_outcome(failed(), None), Outcome::Failed(_)));
        assert!(matches!(
            final_outcome(failed(), Some(&other)),
            Outcome::Failed(reason) if reason == "handler error"
        ));
    }

    #[test]
    fn the_pause_after_a_temporary_failure_doubles_up_to_five_seconds() -> Result<(), Box<dyn Error>>
    {
        let sri = Sri::from_target("cell_a")?;

        assert!(within_a_fifth_of(&sri, 1, Duration::from_millis(100)));
        assert!(within_a_fifth_of(&sri, 2, Duration::from_millis(200)));
        assert!(within_a_fifth_of(&sri, 3, Duration::from_millis(400)));
        assert!(within_a_fifth_of(&sri, 7, MAX_RETRY_DELAY));
        assert!(within_a_fifth_of(&sri, u32::MAX, MAX_RETRY_DELAY));
        assert_ne!(
            temporary_retry_delay(&sri, 1),
            temporary_retry_delay(&Sri::from_target("cell_b")?, 1)
        );

        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_placement_makes_a_failed_run_temporary_for_its_message_only()
    -> zenoh::Result<()> {
        let sri = Sri::from_target("cell_a")?;
        let mut store = Store::new(&Engine::default(), CellState::for_test(sri).await?);

        store.data_mut().note_unreadable_placement(&sri);
        let committed = finish_message(&mut store, Outcome::Succeeded).await;
        assert!(matches!(committed.outcome, Outcome::Succeeded));

        let after = finish_message(&mut store, failed()).await;
        assert!(matches!(after.outcome, Outcome::Failed(_)));

        store.data_mut().note_unreadable_placement(&sri);
        let failing = finish_message(&mut store, failed()).await;
        assert!(
            matches!(failing.outcome, Outcome::Temporary(reason) if reason.contains("placement"))
        );

        store.data_mut().note_unreadable_placement(&sri);
        store.data_mut().application();
        let with_application = finish_message(&mut store, failed()).await;
        assert!(matches!(with_application.outcome, Outcome::Temporary(_)));

        store.data_mut().note_unreadable_placement(&sri);
        let trap = finish_message(&mut store, trapped()).await;
        assert!(matches!(trap.outcome, Outcome::Trapped(_)));

        Ok(())
    }

    fn refusal(kind: ErrorKind) -> application::Error {
        application::Error::Refused(Refusal::new(kind, "refused".to_owned()))
    }

    fn failed() -> Outcome {
        Outcome::Failed("handler error".to_owned())
    }

    fn trapped() -> Outcome {
        Outcome::Trapped("trap".to_owned())
    }

    fn within_a_fifth_of(sri: &Sri, failures: u32, base: Duration) -> bool {
        let delay = temporary_retry_delay(sri, failures);

        delay >= base * 8 / 10 && delay <= base * 12 / 10
    }
}
