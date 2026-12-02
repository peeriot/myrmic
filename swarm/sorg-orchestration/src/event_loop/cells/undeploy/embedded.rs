use cell_protocol::{DeploymentCommand, DeploymentConfirmation, ExecRuntimeInfo, Sri};
use tokio::time::Instant;

use crate::Result;
use crate::event_loop::Runtime;
use crate::event_loop::cells::embedded_mailbox::{BOUNDED_WRITE_TIMEOUT, ConfirmationBound};

impl Runtime {
    pub(super) async fn undeploy_wasm_cell_embedded(
        &self,
        cell_sri: &Sri,
        runtime: &ExecRuntimeInfo,
        request_deadline: Option<Instant>,
    ) -> Result<()> {
        let target = runtime.id();
        let sri = *cell_sri;

        // A deploy rollback replies to the requester after this write
        let bound = request_deadline.map(|_| BOUNDED_WRITE_TIMEOUT);
        self.send_deployment_command(target, sri, DeploymentCommand::Delete { sri }, bound)
            .await?;

        self.await_confirmation(
            target,
            ConfirmationBound::InitTimeout,
            request_deadline,
            format!(
                "timed out waiting for delete confirmation from runtime '{target}' for cell '{cell_sri}'"
            ),
            |c| match c {
                DeploymentConfirmation::Deleted { sri: ref s } if *s == sri => Some(()),
                _ => None,
            },
        )
        .await
    }
}
