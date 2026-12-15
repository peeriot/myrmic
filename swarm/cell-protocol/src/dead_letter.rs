//! Dead letters: messages a cell could not process, and the decision of when to give up.
//!
//! A [`DeadLetter`] is stored in a cell's `errors` table as a version byte followed by its
//! postcard encoding. [`DeliveryAttempts`] counts handler attempts per message in memory, so the
//! Linux executor and the board runtime share one rule for when a message is dead-lettered.

use thiserror::Error;

use crate::sys::collections::BTreeMap;
use crate::sys::format;
use crate::sys::string::{String, ToString};
use crate::sys::vec::Vec;
use crate::{MailboxCommand, MailboxEvent};

use serde::{Deserialize, Serialize};

/// Default for the node-level cap on handler attempts per message. `0` means unlimited.
pub const DEFAULT_MAX_DELIVERY_ATTEMPTS: u32 = 3;

/// Default for the node-level cap on temporary failures per message. `0` means unlimited.
pub const DEFAULT_MAX_TEMPORARY_ATTEMPTS: u32 = 100;

/// Reason recorded for a command the cell has no handler for.
pub const NO_HANDLER_REASON: &str = "NoHandler";

/// A message that could not be delivered or processed, preserved for inspection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeadLetter {
    /// Human-readable explanation of why the message was dead-lettered.
    pub reason: String,
    /// The original message content that failed delivery.
    pub ty: DeadLetterType,
}

/// The original content of a dead-lettered message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DeadLetterType {
    /// Raw bytes that could not be deserialized into a known message type.
    Payload(Vec<u8>),
    /// A well-formed command that failed to be delivered or processed.
    Command(MailboxCommand),
    /// A well-formed event whose handler kept failing.
    Event(MailboxEvent),
}

/// Why a stored dead letter could not be decoded.
#[derive(Debug, Error)]
pub enum DeadLetterError {
    /// The version byte is not one this build understands.
    #[error("unknown dead letter version {0}")]
    Version(u8),
    /// The bytes after the version byte are not a valid dead letter.
    #[error("dead letter decoding failed: {0}")]
    Serde(postcard::Error),
}

impl DeadLetter {
    /// Version byte stored in front of the encoding. Rows written before versioning start with
    /// the length of a never empty reason, so they can not be mistaken for this version.
    pub const VERSION: u8 = 0;

    /// Encodes the letter as the version byte followed by its postcard bytes.
    ///
    /// # Errors
    /// Returns the postcard error if serialization fails.
    pub fn encode(&self) -> Result<Vec<u8>, postcard::Error> {
        let mut bytes = Vec::from([Self::VERSION]);
        bytes.extend(postcard::to_allocvec(self)?);

        Ok(bytes)
    }

    /// Decodes a letter written by [`encode`](Self::encode).
    ///
    /// # Errors
    /// [`DeadLetterError::Version`] for an unknown version byte, [`DeadLetterError::Serde`] for
    /// empty or malformed bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, DeadLetterError> {
        match bytes.split_first() {
            Some((&Self::VERSION, rest)) => {
                postcard::from_bytes(rest).map_err(DeadLetterError::Serde)
            }
            Some((&version, _)) => Err(DeadLetterError::Version(version)),
            None => Err(DeadLetterError::Serde(
                postcard::Error::DeserializeUnexpectedEnd,
            )),
        }
    }
}

/// The outcome of one handler attempt.
#[derive(Debug, Clone, Copy)]
pub enum HandlerResult<'a> {
    /// The handler finished and its transaction committed.
    Succeeded,
    /// The handler trapped or returned an error.
    Failed(&'a str),
    /// The cell has no handler for the message.
    NoHandler,
}

/// The two bounds on retrying one message. `0` is unlimited for either.
#[derive(Clone, Copy, Debug)]
pub struct AttemptLimits {
    /// Handler attempts that count: an error, a trap, an uncommitted run that cannot succeed.
    pub delivery: u32,
    /// Runs whose transaction a retry can fix, like a conflict or an unreachable db.
    pub temporary: u32,
}

impl Default for AttemptLimits {
    fn default() -> Self {
        Self {
            delivery: DEFAULT_MAX_DELIVERY_ATTEMPTS,
            temporary: DEFAULT_MAX_TEMPORARY_ATTEMPTS,
        }
    }
}

/// In-memory counts of handler attempts and temporary failures per message id.
///
/// The counts outlive a cell incarnation but not a node restart.
#[derive(Debug, Default)]
pub struct DeliveryAttempts(BTreeMap<Vec<u8>, Counts>);

impl DeliveryAttempts {
    /// `Some(reason)` when the count already reached `max` at read time: the last attempt ended
    /// without a result.
    #[must_use]
    pub fn crashed_out(&self, id: &[u8], max: u32) -> Option<String> {
        let attempts = self.0.get(id).map_or(0, |counts| counts.attempts);

        attempts_exhausted(attempts, max).then(|| {
            format!("attempt limit {max} reached, last attempt ended without a result (crash)")
        })
    }

    /// Counts a new attempt and returns its number, starting at 1.
    pub fn begin(&mut self, id: &[u8]) -> u32 {
        let counts = self.0.entry(id.to_vec()).or_default();
        counts.attempts = counts.attempts.saturating_add(1);

        counts.attempts
    }

    /// Takes the current attempt of `id` back and counts a temporary failure instead.
    ///
    /// Returns how many there were.
    pub fn temporary(&mut self, id: &[u8]) -> u32 {
        let counts = self.0.entry(id.to_vec()).or_default();
        counts.attempts = counts.attempts.saturating_sub(1);
        counts.temporary = counts.temporary.saturating_add(1);

        counts.temporary
    }

    /// Records the result of `attempt`. Forgets the id on success; `Some(reason)` means the
    /// message is to be dead-lettered now, after which the caller calls [`forget`](Self::forget).
    pub fn settle(
        &mut self,
        id: &[u8],
        attempt: u32,
        max: u32,
        result: HandlerResult<'_>,
    ) -> Option<String> {
        match result {
            HandlerResult::Succeeded => {
                self.forget(id);

                None
            }
            HandlerResult::NoHandler => Some(NO_HANDLER_REASON.to_string()),
            HandlerResult::Failed(err) => {
                attempts_exhausted(attempt, max).then(|| attempt_failed_reason(attempt, max, err))
            }
        }
    }

    /// Drops the count of `id`, once a dead-letter move has committed.
    pub fn forget(&mut self, id: &[u8]) {
        self.0.remove(id);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.0.len()
    }
}

/// What [`DeliveryAttempts`] counts per message.
#[derive(Debug, Default)]
struct Counts {
    /// Handler attempts, the running one included.
    attempts: u32,
    /// Runs that ended in a temporary failure.
    temporary: u32,
}

/// Whether `attempts` handler attempts used up the budget `max`. `0` is unlimited.
#[must_use]
pub fn attempts_exhausted(attempts: u32, max: u32) -> bool {
    max != 0 && attempts >= max
}

/// The reason recorded when temporary failure number `failures` of `max` ended with `err`.
#[must_use]
pub fn temporary_failed_reason(failures: u32, max: u32, err: &str) -> String {
    format!("temporary failure {failures}/{max}: {err}")
}

/// The reason recorded when attempt number `attempt` of `max` failed with `err`.
#[must_use]
pub fn attempt_failed_reason(attempt: u32, max: u32, err: &str) -> String {
    format!("attempt {attempt}/{max} failed: {err}")
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::{CellAttachment, Command, Event};

    #[test]
    fn dead_letter_round_trips_command_and_event() -> Result<(), Box<dyn Error>> {
        for ty in [
            DeadLetterType::Command(MailboxCommand {
                cmd: Command::try_from("fail")?,
                payload: Some(Vec::from([1, 2])),
                attachment: CellAttachment::default(),
            }),
            DeadLetterType::Event(MailboxEvent {
                event: Event::try_from("dl_fail")?,
                payload: Vec::from([3]),
                attachment: CellAttachment::default(),
            }),
        ] {
            let letter = DeadLetter {
                reason: "boom".to_string(),
                ty,
            };

            let bytes = letter.encode()?;
            let decoded = DeadLetter::decode(&bytes)?;

            assert_eq!(bytes.first(), Some(&0));
            assert_eq!(decoded.reason, "boom");
            assert_eq!(format!("{:?}", decoded.ty), format!("{:?}", letter.ty));
        }

        Ok(())
    }

    #[test]
    fn dead_letter_decode_refuses_unknown_version_and_empty() {
        assert!(matches!(
            DeadLetter::decode(&[2, 0]),
            Err(DeadLetterError::Version(2))
        ));
        assert!(matches!(
            DeadLetter::decode(&[]),
            Err(DeadLetterError::Serde(
                postcard::Error::DeserializeUnexpectedEnd
            ))
        ));
    }

    #[test]
    fn dead_letter_attempts_exhausted() {
        assert!(!attempts_exhausted(2, 3));
        assert!(attempts_exhausted(3, 3));
        assert!(!attempts_exhausted(1000, 0));
    }

    #[test]
    fn dead_letter_temporary_failure_takes_its_attempt_back() {
        let mut attempts = DeliveryAttempts::default();

        for expected in 1..=5 {
            assert_eq!(attempts.begin(b"a"), 1);
            assert_eq!(attempts.temporary(b"a"), expected);
        }

        assert!(attempts.crashed_out(b"a", 1).is_none());
        assert_eq!(
            temporary_failed_reason(5, 100, "Conflict: lost"),
            "temporary failure 5/100: Conflict: lost"
        );

        attempts.forget(b"a");
        attempts.begin(b"a");
        assert_eq!(attempts.temporary(b"a"), 1);
    }

    #[test]
    fn dead_letter_crash_is_detected_from_the_count() {
        let mut attempts = DeliveryAttempts::default();
        for _ in 0..3 {
            attempts.begin(b"a");
        }

        let reason = attempts.crashed_out(b"a", 3);

        assert!(reason.is_some_and(|r| r.contains("crash")));
        assert!(attempts.crashed_out(b"a", 0).is_none());
        assert!(attempts.crashed_out(b"other", 3).is_none());
    }

    #[test]
    fn dead_letter_settle_decides_per_result() {
        let mut attempts = DeliveryAttempts::default();
        attempts.begin(b"a");

        assert_eq!(
            attempts.settle(b"a", 1, 3, HandlerResult::Failed("boom")),
            None
        );
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts.settle(b"a", 3, 3, HandlerResult::Failed("boom")),
            Some("attempt 3/3 failed: boom".to_string())
        );
        assert_eq!(
            attempts.settle(b"a", 7, 0, HandlerResult::Failed("boom")),
            None
        );
        assert_eq!(
            attempts.settle(b"a", 1, 0, HandlerResult::NoHandler),
            Some("NoHandler".to_string())
        );
        assert_eq!(attempts.settle(b"a", 1, 3, HandlerResult::Succeeded), None);
        assert_eq!(attempts.len(), 0);
    }
}
