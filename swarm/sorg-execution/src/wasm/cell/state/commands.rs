//! The task that feeds a cell's inbound command queue into its message channel.
//!
//! The mailbox mechanics (batched polling, dead-lettering, the receipt that
//! consumes a message) live in [`cell_mailbox::CommandStream`]; this only adapts
//! each command into an [`IncomingMessage`] and applies per-cell backpressure.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cell_mailbox::CommandStream;
use cell_protocol::{
    AttemptLimits, DeadLetter, DeadLetterType, DeliveryAttempts, HandlerResult, MailboxCommand,
    Sri, attempts_exhausted, temporary_failed_reason,
};
use db_client::v1::models::Id;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{AbortHandle, JoinHandle};
use tokio::time::sleep;

use crate::wasm::cell::cell_task::{Outcome, metrics, temporary_retry_delay};
use crate::wasm::cell::{CellCommand, CellMessage, CommandOrigin, IncomingMessage};

/// The delivery attempts of one cell's commands. Owned by the exec event loop, so the counts
/// outlive a cell incarnation.
pub(crate) type Attempts = Arc<Mutex<DeliveryAttempts>>;

/// Spawns the task that pulls commands off the cell's mailbox and forwards them
/// on `message_tx`. Serialized: it waits for each command to be fully handled
/// before offering the next, so the stream never re-reads a message that is
/// still in flight. A command whose handler keeps failing, or that has no
/// handler, is moved to the cell's dead letters. One that could not commit for a reason a retry
/// can fix is retried after a growing pause, before the commands behind it. The returned
/// receiver fires once the command subscription is live.
pub(crate) fn spawn_command_producer(
    db: &db_client::v1::Client,
    sri: Sri,
    message_tx: mpsc::Sender<IncomingMessage>,
    poll_interval: Duration,
    batch_size: usize,
    limits: AttemptLimits,
    attempts: Attempts,
) -> (DropHandle, oneshot::Receiver<()>) {
    let db = db.clone();
    let (ready_tx, ready_rx) = oneshot::channel();

    let task = tokio::spawn(async move {
        let mut stream = CommandStream::open(db, sri, poll_interval, batch_size).await;
        let max = limits.delivery;

        // Subscription is live — the cell can now be reported as ready.
        let _ = ready_tx.send(());

        while let Some(incoming) = stream.next().await {
            let msg_id = incoming.id().clone();
            // Kept so the letter can be written if the command ends up dead-lettered.
            let kept = incoming.command().clone();

            if let Some(reason) = with_attempts(&attempts, |a| a.crashed_out(&msg_id, max)) {
                move_to_dead_letters(&mut stream, &attempts, &sri, msg_id, kept, reason).await;
                continue;
            }

            // The receipt travels with the command: the cell removes the message
            // inside the transaction its handler ran in, so consumption and the
            // handler's writes land together — or neither does.
            let (command, receipt) = incoming.into_parts();
            let MailboxCommand {
                cmd,
                payload,
                attachment,
            } = command;

            let (ready, handled) = oneshot::channel();
            let queued_at = std::time::Instant::now();
            let incoming = IncomingMessage {
                span_context: attachment.span_context(),
                message: CellMessage::Command(CellCommand {
                    cmd,
                    payload,
                    origin: CommandOrigin::Mailbox(receipt),
                    ready: Some(ready),
                    sender: attachment.sender(),
                }),
                queued_at: Some(queued_at),
            };

            // Counted only once the cell has it: a command that never reached the
            // cell must not be charged an attempt.
            let Some(attempt) = hand_over(&message_tx, incoming, &attempts, &msg_id).await else {
                // The cell task is gone. The message was never consumed, so it
                // is still in the mailbox for whoever takes over.
                tracing::warn!("cell message receiver dropped");
                return;
            };
            if attempt == 1 {
                tracing::debug!(
                    "cell {sri} cmd {} attempt {attempt}/{max}",
                    kept.cmd.as_ref()
                );
            } else {
                tracing::warn!(
                    "cell {sri} cmd {} attempt {attempt}/{max}",
                    kept.cmd.as_ref()
                );
            }

            // Backpressure: don't offer the next command until this one has been
            // handled, so the stream cannot re-read one that is in flight.
            let outcome = handled.await;
            metrics::record_turn(&sri, queued_at.elapsed());

            let result = match &outcome {
                Ok(Outcome::Succeeded) => HandlerResult::Succeeded,
                Ok(Outcome::NoHandler) => HandlerResult::NoHandler,
                Ok(Outcome::Failed(err) | Outcome::Trapped(err)) => HandlerResult::Failed(err),
                Ok(Outcome::Temporary(err)) => {
                    back_off_and_retry(
                        &mut stream,
                        &attempts,
                        &sri,
                        msg_id,
                        kept,
                        err,
                        limits.temporary,
                    )
                    .await;

                    continue;
                }
                // The cell went away mid-turn: the count stays, the next
                // incarnation continues from it. Nothing more goes to it.
                Err(_) => return,
            };
            let reason = with_attempts(&attempts, |a| a.settle(&msg_id, attempt, max, result));
            if let Some(reason) = reason {
                move_to_dead_letters(&mut stream, &attempts, &sri, msg_id, kept, reason).await;
            }
        }
    });

    (DropHandle::from(task), ready_rx)
}

/// Counts a temporary failure of the command and waits out the pause for it, then rewinds
/// the stream so the command is read again from the head, before the ones behind it, and only
/// if it is still there. At its bound `max` the command is moved to the dead letters instead.
async fn back_off_and_retry(
    stream: &mut CommandStream,
    attempts: &Attempts,
    sri: &Sri,
    msg_id: Id,
    command: MailboxCommand,
    err: &str,
    max: u32,
) {
    let failures = with_attempts(attempts, |a| a.temporary(&msg_id));

    if attempts_exhausted(failures, max) {
        let reason = temporary_failed_reason(failures, max, err);
        if move_to_dead_letters(stream, attempts, sri, msg_id, command, reason).await {
            return;
        }
    } else {
        tracing::warn!(
            "cell {sri} cmd {} {}; retrying",
            command.cmd.as_ref(),
            temporary_failed_reason(failures, max, err)
        );
    }

    sleep(temporary_retry_delay(sri, failures)).await;
    stream.rewind();
}

/// Moves the command to the cell's dead letters, and says whether that worked. The count is
/// forgotten only once that committed: on failure the command stays in the mailbox and is
/// retried.
async fn move_to_dead_letters(
    stream: &mut CommandStream,
    attempts: &Attempts,
    sri: &Sri,
    msg_id: Id,
    command: MailboxCommand,
    reason: String,
) -> bool {
    let name = command.cmd.as_ref().to_owned();
    let letter = DeadLetter {
        reason,
        ty: DeadLetterType::Command(command),
    };

    match stream.dead_letter(msg_id.clone(), &letter).await {
        Ok(()) => {
            with_attempts(attempts, |a| a.forget(&msg_id));
            tracing::warn!(
                "cell {sri} moved cmd {name} to dead letters: {}",
                letter.reason
            );
            metrics::record_command_dead_lettered(sri, &name);

            true
        }
        Err(err) => {
            tracing::error!("cell {sri} unable to move cmd {name} to dead letters: {err}");

            false
        }
    }
}

/// Offers `message` to the cell and counts the attempt only if it was taken; `None` = cell gone.
async fn hand_over<T>(
    message_tx: &mpsc::Sender<T>,
    message: T,
    attempts: &Attempts,
    id: &[u8],
) -> Option<u32> {
    message_tx.send(message).await.ok()?;

    Some(with_attempts(attempts, |a| a.begin(id)))
}

/// Runs `f` on the attempts map, never across an await; a poisoned lock still holds a valid map.
fn with_attempts<T, F>(attempts: &Attempts, f: F) -> T
where
    F: FnOnce(&mut DeliveryAttempts) -> T,
{
    f(&mut attempts.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Aborts the wrapped task when dropped.
pub struct DropHandle(AbortHandle);

impl DropHandle {
    #[allow(dead_code)]
    pub fn forget(self) {
        let Self(_) = self;
    }

    pub fn abort(&self) {
        self.0.abort();
    }
}

impl Drop for DropHandle {
    fn drop(&mut self) {
        self.abort();
    }
}

impl From<AbortHandle> for DropHandle {
    fn from(value: AbortHandle) -> Self {
        Self(value)
    }
}

impl<T> From<JoinHandle<T>> for DropHandle {
    fn from(value: JoinHandle<T>) -> Self {
        Self::from(value.abort_handle())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_the_cell_never_took_is_not_charged_an_attempt() {
        // Arrange
        let attempts = Attempts::default();
        let (live_tx, _live_rx) = mpsc::channel(1);
        let (gone_tx, gone_rx) = mpsc::channel(1);
        drop(gone_rx);

        // Act
        let gone = hand_over(&gone_tx, (), &attempts, b"b").await;
        let first = hand_over(&live_tx, (), &attempts, b"a").await;

        // Assert
        assert_eq!(gone, None);
        assert_eq!(first, Some(1));
        assert_eq!(with_attempts(&attempts, |a| a.begin(b"b")), 1);
    }
}
