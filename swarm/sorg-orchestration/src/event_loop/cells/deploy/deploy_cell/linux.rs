use cell_protocol::{BlobHash, ExecRuntimeInfo, Gen, PlacementKind, Sri};
use sorg_common::{
    SorgPayload, SpawnLineage, WasmCellDeployRequest, bail, is_query_timeout,
    topic_execution_cell_deploy, zenoh_err,
};
use tokio::time::Instant;
use tracing::debug;

use crate::Result;
use crate::error::Error;
use crate::event_loop::Runtime;

impl Runtime {
    #[expect(clippy::too_many_arguments, reason = "one parameter per deploy input")]
    pub(super) async fn deploy_wasm_cell_linux(
        &self,
        cell_sri: &Sri,
        class: BlobHash,
        runtime: &ExecRuntimeInfo,
        gen_id: Gen,
        lineage: SpawnLineage,
        arguments: Option<Vec<u8>>,
        request_deadline: Option<Instant>,
    ) -> Result<PlacementKind> {
        let exec_request = WasmCellDeployRequest {
            cell_sri: *cell_sri,
            class,
            arguments,
            gen_id,
            lineage,
        };

        let target = runtime.id();
        let topic = topic_execution_cell_deploy(target);
        let fwd_payload = exec_request.to_payload()?;
        debug!("forwarding cell deploy to exec runtime '{target}' on topic '{topic}'");

        let started = Instant::now();
        let remaining = request_deadline.map(|d| d.saturating_duration_since(started));
        let timeout = remaining.map_or(self.init_timeout, |r| self.init_timeout.min(r));
        let timeout_err = || {
            let bound = if remaining.is_some_and(|r| r < self.init_timeout) {
                "the requester's deadline"
            } else {
                "init_timeout"
            };
            Error::DeploymentTimeout(format!(
                "deploy of cell '{cell_sri}' on runtime '{target}' timed out after {timeout:?} ({bound})"
            ))
        };
        if timeout.is_zero() {
            return Err(Error::DeploymentTimeout(format!(
                "requester's deadline reached before deploying cell '{cell_sri}' on runtime '{target}'"
            )));
        }

        let reply = self
            .session
            .get(&topic)
            .payload(fwd_payload)
            .timeout(timeout)
            .await
            .map_err(|zen_err| zenoh_err!("orch cell deploy query to exec", zen_err))?;

        match reply.recv_async().await {
            Ok(reply) => match reply.result() {
                Ok(_sample) => Ok(PlacementKind::Wasm {
                    runtime: runtime.clone(),
                }),
                Err(err_reply) => {
                    let bytes = err_reply.payload().to_bytes();
                    if is_query_timeout(err_reply) {
                        return Err(timeout_err());
                    }
                    let msg = String::from_utf8_lossy(&bytes);
                    bail!("exec runtime failed to deploy cell: {msg}");
                }
            },
            Err(_) if started.elapsed() >= timeout => Err(timeout_err()),
            Err(err) => {
                bail!("no response from exec runtime for cell deploy: {err}");
            }
        }
    }
}
