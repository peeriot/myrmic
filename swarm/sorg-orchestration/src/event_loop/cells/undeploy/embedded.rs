use cell_protocol::{DeploymentCommand, DeploymentConfirmation, ExecRuntimeInfo, Sri};

use crate::Result;
use crate::event_loop::Runtime;
use crate::event_loop::cells::embedded_mailbox::ConfirmationBound;

impl Runtime {
    pub(super) async fn undeploy_wasm_cell_embedded(
        &self,
        cell_sri: &Sri,
        runtime: &ExecRuntimeInfo,
    ) -> Result<()> {
        let target = runtime.id();
        let sri = *cell_sri;

        self.send_deployment_command(target, sri, DeploymentCommand::Delete { sri }, None)
            .await?;

        self.await_confirmation(
            target,
            ConfirmationBound::InitTimeout,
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
