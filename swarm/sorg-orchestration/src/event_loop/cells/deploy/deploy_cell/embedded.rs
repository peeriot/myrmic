use cell_protocol::{
    ArtifactPlatform, BlobHash, DeploymentCommand, DeploymentConfirmation, ExecRuntimeInfo, Gen,
    PlacementKind, RuntimeId, Sri,
};
use sorg_common::{SpawnLineage, bail, class_registry};
use tokio::time::Instant;
use tracing::warn;

use crate::Result;
use crate::error::Error;
use crate::event_loop::Runtime;
use crate::event_loop::cells::embedded_mailbox::{BOUNDED_WRITE_TIMEOUT, ConfirmationBound};

impl Runtime {
    /// Deploys a wasm cell onto an embedded runtime via the DB-mailbox protocol:
    /// writes a [`DeploymentCommand`] into the runtime's deployment table, then
    /// awaits the [`DeploymentConfirmation`]s it writes back in stages: the
    /// first progress or final confirmation within `init_timeout`, the module
    /// download for as long as the runtime's node lease is alive, and the
    /// final confirmation within `init_timeout` of the module being loaded.
    /// Every stage also ends at the requester's `request_deadline`.
    /// A timeout in any stage cancels the deploy on the runtime with a
    /// [`DeploymentCommand::Delete`] and returns [`Error::DeploymentTimeout`].
    #[expect(clippy::too_many_arguments, reason = "one parameter per deploy input")]
    pub(super) async fn deploy_wasm_cell_embedded(
        &self,
        cell_sri: &Sri,
        class: BlobHash,
        runtime: &ExecRuntimeInfo,
        gen_id: Gen,
        lineage: SpawnLineage,
        payload: Option<Vec<u8>>,
        request_deadline: Option<Instant>,
    ) -> Result<PlacementKind> {
        let target = runtime.id();
        let sri = *cell_sri;

        // The board fetches the AOT binary by id and checks it against the CRC,
        // without reading the registry itself. Placement admitted this runtime
        // only for a class with an AOT for its platform.
        let Some((aot, crc)) =
            class_registry::aot_for(&self.session, class, ArtifactPlatform::Riscv32imac).await?
        else {
            bail!(
                "class {} has no AOT binary for {} (removed since placement?)",
                class.to_hex(),
                ArtifactPlatform::Riscv32imac
            );
        };

        // The firmware writes the instance row itself (before confirming),
        // so the command carries the full edge.
        let command = DeploymentCommand::Deploy {
            class,
            aot,
            crc,
            sri,
            payload,
            gen_id,
            lineage,
        };

        self.send_deployment_command(target, sri, command, None)
            .await?;

        // Each step is bounded on its own; the module download only by the
        // board's lease, so a slow link is not cut off while the board lives.
        let mut waiting = ("sent", ConfirmationBound::InitTimeout);
        let failure = loop {
            let (stage, bound) = waiting;
            let progress = self
                .await_confirmation(
                    target,
                    bound,
                    request_deadline,
                    format!(
                        "timed out in stage '{stage}' waiting for deployment confirmation from runtime '{target}' for cell '{sri}'"
                    ),
                    |c| match c {
                        DeploymentConfirmation::Downloading { sri: s } if s == sri => {
                            Some(Progress::Downloading)
                        }
                        DeploymentConfirmation::Initializing { sri: s } if s == sri => {
                            Some(Progress::Initializing)
                        }
                        DeploymentConfirmation::Deployed { failure, sri: s } if s == sri => {
                            Some(Progress::Deployed(failure))
                        }
                        _ => None,
                    },
                )
                .await;
            waiting = match progress {
                Ok(Progress::Downloading) => ("downloading", ConfirmationBound::TargetLease),
                Ok(Progress::Initializing) => ("initializing", ConfirmationBound::InitTimeout),
                Ok(Progress::Deployed(failure)) => break failure,
                Err(err) => {
                    if matches!(err, Error::DeploymentTimeout(_)) {
                        self.cancel_embedded_deploy(target, sri).await;
                    }

                    return Err(err);
                }
            };
        };

        match failure {
            None => Ok(PlacementKind::Wasm {
                runtime: runtime.clone(),
            }),
            Some(msg) => bail!(
                "embedded runtime '{target}' reported a deployment failure for '{sri}': {msg}"
            ),
        }
    }

    /// Tells the board to drop a deploy that timed out, so it does not start
    /// the cell later. Best effort: the failure is logged, the caller reports
    /// the timeout.
    async fn cancel_embedded_deploy(&self, target: RuntimeId, sri: Sri) {
        // The requester's reply waits behind this write, so a stuck database
        // must not hold it past the margin.
        let delete = self.send_deployment_command(
            target,
            sri,
            DeploymentCommand::Delete { sri },
            Some(BOUNDED_WRITE_TIMEOUT),
        );
        if let Err(err) = delete.await {
            warn!("failed to cancel timed-out deploy of '{sri}' on '{target}': {err}");
        }
    }
}

enum Progress {
    Downloading,
    Initializing,
    Deployed(Option<String>),
}
