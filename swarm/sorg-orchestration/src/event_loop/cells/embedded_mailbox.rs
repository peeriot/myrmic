use std::time::{Duration, Instant as StdInstant};

use cell_protocol::{
    DEPLOYMENT_RESPONSES_TABLE, DEPLOYMENT_TABLE, DeploymentCommand, DeploymentConfirmation,
    RuntimeId, Sri, scope_of_deployment,
};
use sorg_common::supervision::SupervisionTiming;
use sorg_common::{DbClient, SorgPayload, TxId, tb_delete, tb_insert, tb_list};
use tokio::time::{Instant, timeout};
use tracing::warn;

use crate::Result;
use crate::error::Error;
use crate::event_loop::Runtime;
use crate::supervision::lock_tracker;

const CONFIRMATION_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Longest a command write may take where the requester's reply waits behind it.
pub(crate) const BOUNDED_WRITE_TIMEOUT: Duration = Duration::from_secs(1);

/// How long [`Runtime::await_confirmation`] waits for a confirmation.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ConfirmationBound {
    /// Until `init_timeout` has passed.
    InitTimeout,
    /// As long as the target's node lease is alive, i.e. not silent for more
    /// than its ttl plus the supervision margin. A target whose lease the
    /// lease tracker does not know is bound by `init_timeout` instead.
    TargetLease,
}

impl Runtime {
    /// Polls the embedded runtime's responses mailbox until a confirmation
    /// matching `predicate` arrives, consumes the entry, and returns the
    /// extracted value. Returns [`Error::DeploymentTimeout`] if no match
    /// arrives within `bound` or before the requester's `request_deadline`.
    pub(crate) async fn await_confirmation<T>(
        &self,
        target: RuntimeId,
        bound: ConfirmationBound,
        request_deadline: Option<Instant>,
        timeout_msg: String,
        predicate: impl Fn(DeploymentConfirmation) -> Option<T>,
    ) -> Result<T> {
        let deadline = Instant::now() + self.init_timeout;
        loop {
            // Poll before judging the deadlines, so a confirmation that
            // arrived just in time is taken.
            if let Some(value) = self.poll_once(target, &predicate).await? {
                return Ok(value);
            }
            if request_deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(Error::DeploymentTimeout(format!(
                    "requester's deadline reached: {timeout_msg}"
                )));
            }
            let lapsed = match bound {
                ConfirmationBound::InitTimeout => None,
                ConfirmationBound::TargetLease => self.lease_lapsed(target),
            };
            if lapsed.unwrap_or_else(|| Instant::now() >= deadline) {
                return Err(Error::DeploymentTimeout(timeout_msg));
            }
            tokio::time::sleep(CONFIRMATION_POLL_INTERVAL).await;
        }
    }

    /// Inserts `command` for `sri` into the embedded runtime's deployment
    /// table. The stale responses of `sri` are purged first in a transaction
    /// of their own, best effort, so only answers to this command are read
    /// back. The insert itself is a blind insert; a board write to the
    /// responses table landing between purge and insert is not caught, the
    /// same limit as any purge.
    ///
    /// With `bound` set the whole send is abandoned after that long. The purge
    /// gets at most half of it, so a slow purge cannot starve the insert, which
    /// gets the remaining time. A purge timeout or error is only logged; only
    /// the insert can fail the send. A dropped transaction blocks nobody, the
    /// db is optimistic, and the server reaps it once idle.
    pub(crate) async fn send_deployment_command(
        &self,
        target: RuntimeId,
        sri: Sri,
        command: DeploymentCommand,
        bound: Option<Duration>,
    ) -> Result<()> {
        let bytes = command.to_bytes()?;
        let db = DbClient::new(&self.session);
        let purge = async {
            let purge = db.write_tx_in(scope_of_deployment(target), async |client, tx_id| {
                Ok(purge_stale_responses(client, tx_id, target, sri).await)
            });
            match purge.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    warn!("failed to purge stale responses of '{sri}' on '{target}': {err}");
                }
                Err(err) => warn!("failed to open purge tx of '{sri}' on '{target}': {err}"),
            }
        };
        let insert = db.write_tx_in(scope_of_deployment(target), async |client, tx_id| {
            Ok(insert_command(client, tx_id, target, bytes).await)
        });
        let written = match bound {
            Some(bound) => {
                let start = Instant::now();
                if timeout(bound / 2, purge).await.is_err() {
                    warn!("timed out purging stale responses of '{sri}' on '{target}'");
                }
                let remaining = bound.saturating_sub(start.elapsed());
                timeout(remaining, insert).await.map_err(|_| {
                    sorg_common::custom_err!(
                        "timed out writing the deployment command for '{sri}' to '{target}'"
                    )
                })?
            }
            None => {
                purge.await;
                insert.await
            }
        };
        written.map_err(|err| {
            sorg_common::custom_err!("failed to open deployment command tx for '{target}': {err}")
        })?
    }

    /// Whether the target's lease has been silent past its ttl plus margin,
    /// judged like placement does; `None` if the tracker does not know it.
    fn lease_lapsed(&self, target: RuntimeId) -> Option<bool> {
        let tracker = lock_tracker(&self.lease_tracker);
        let stale = tracker.stale_for(target, StdInstant::now())?;
        let ttl = tracker.ttl_of(target)?;

        Some(stale > ttl.saturating_add(SupervisionTiming::default().margin))
    }

    async fn poll_once<T>(
        &self,
        target: RuntimeId,
        predicate: &impl Fn(DeploymentConfirmation) -> Option<T>,
    ) -> Result<Option<T>> {
        let db = DbClient::new(&self.session);

        // Claiming a confirmation is read-then-delete, so both halves share one
        // transaction and no two passes can take the same entry.
        db.write_tx_in(scope_of_deployment(target), async |client, tx_id| {
            Ok(claim(client, tx_id, target, predicate).await)
        })
        .await
        .map_err(|err| sorg_common::custom_err!("failed to claim a deployment response: {err}"))?
    }
}

async fn claim<T>(
    client: &DbClient,
    tx_id: TxId,
    target: RuntimeId,
    predicate: &impl Fn(DeploymentConfirmation) -> Option<T>,
) -> Result<Option<T>> {
    let scope = scope_of_deployment(target);
    let entities = tb_list(
        client.clone(),
        tx_id,
        scope.clone(),
        DEPLOYMENT_RESPONSES_TABLE.to_owned(),
        None,
        None,
        None,
    )
    .await
    .map_err(|err| {
        sorg_common::custom_err!("failed to read deployment responses from '{target}': {err}")
    })?;

    let Some((eid, value)) = entities.into_iter().find_map(|(eid, bytes)| {
        let confirmation =
            DeploymentConfirmation::from_slice(&bytes, "orch: deser confirmation").ok()?;
        predicate(confirmation).map(|v| (eid, v))
    }) else {
        return Ok(None);
    };

    tb_delete(
        client.clone(),
        tx_id,
        scope,
        DEPLOYMENT_RESPONSES_TABLE.to_owned(),
        eid,
    )
    .await
    .map_err(|err| {
        sorg_common::custom_err!("failed to delete confirmation entry from '{target}': {err}")
    })?;

    Ok(Some(value))
}

async fn purge_stale_responses(
    client: &DbClient,
    tx_id: TxId,
    target: RuntimeId,
    sri: Sri,
) -> Result<()> {
    let scope = scope_of_deployment(target);
    let entities = tb_list(
        client.clone(),
        tx_id,
        scope.clone(),
        DEPLOYMENT_RESPONSES_TABLE.to_owned(),
        None,
        None,
        None,
    )
    .await
    .map_err(|err| {
        sorg_common::custom_err!("failed to read deployment responses from '{target}': {err}")
    })?;

    // Rows that do not decode are not ours to judge and stay.
    for (eid, row) in entities {
        let Ok(confirmation) = DeploymentConfirmation::from_slice(&row, "orch: deser confirmation")
        else {
            continue;
        };
        let (DeploymentConfirmation::Deployed { sri: row_sri, .. }
        | DeploymentConfirmation::Deleted { sri: row_sri }
        | DeploymentConfirmation::Downloading { sri: row_sri }
        | DeploymentConfirmation::Initializing { sri: row_sri }) = confirmation;
        if row_sri == sri {
            tb_delete(
                client.clone(),
                tx_id,
                scope.clone(),
                DEPLOYMENT_RESPONSES_TABLE.to_owned(),
                eid,
            )
            .await
            .map_err(|err| {
                sorg_common::custom_err!("failed to purge stale response from '{target}': {err}")
            })?;
        }
    }

    Ok(())
}

async fn insert_command(
    client: &DbClient,
    tx_id: TxId,
    target: RuntimeId,
    bytes: Vec<u8>,
) -> Result<()> {
    let scope = scope_of_deployment(target);

    tb_insert(
        client.clone(),
        tx_id,
        scope,
        DEPLOYMENT_TABLE.to_owned(),
        None,
        bytes,
    )
    .await
    .map_err(|err| {
        sorg_common::custom_err!("failed to send deployment command to '{target}': {err}")
    })?;

    Ok(())
}
