mod embedded;
mod linux;

use cell_protocol::{ExecRuntimeInfo, Gen, PlacementKind, RuntimeKind, Sri};
use sorg_common::{
    CellUndeployRequest, FenceOutcome, bail, gateway_config, get_placement, remove_placement,
    zenoh_err,
};
use tokio::time::Instant;
use tracing::warn;
use zenoh::query::Query;

use super::deploy::terminate_bridge_cell;
use super::{get_request, reply_err};
use crate::Result;
use crate::event_loop::Runtime;

impl Runtime {
    pub(in crate::event_loop) async fn handle_undeploy_cell_query(
        &self,
        query: Query,
    ) -> Result<()> {
        let request: CellUndeployRequest =
            match get_request(&query, "orch: deser cell undeploy request") {
                Ok(request) => request,
                Err(err) => {
                    let err_msg = err.to_string();
                    warn!("{err_msg}");
                    reply_err(&query, err_msg).await;
                    return Ok(());
                }
            };
        let cell_sri = &request.cell_sri;

        // A single-cell undeploy always tears down just that cell — a cell can
        // always delete itself (the path `terminate_cell` uses). The "don't
        // dismantle an app one cell at a time" guard lives CLI-side, where the
        // user overrides it with an explicit flag.
        match self.undeploy_cell(cell_sri).await {
            Ok(()) => {
                query
                    .reply(query.key_expr(), vec![])
                    .await
                    .map_err(|zen_err| {
                        zenoh_err!("orch failed to reply to cell undeploy query", zen_err)
                    })?;
                Ok(())
            }
            Err(err) => {
                let err_msg = err.to_string();
                warn!("{err_msg}");
                reply_err(&query, err_msg).await;
                Ok(())
            }
        }
    }

    pub(in crate::event_loop) async fn undeploy_cell(&self, cell_sri: &Sri) -> Result<()> {
        let Some(entry) = get_placement(&self.session, cell_sri).await? else {
            bail!("cell '{cell_sri}' is not deployed");
        };
        // Everything below acts on the incarnation read here and nothing else.
        let gen_id = entry.gen_id;

        match entry.kind {
            PlacementKind::Wasm { ref runtime } => {
                // Releasing the rows below is the authoritative delete;
                // the exec teardown is only the fast-path kill. If the exec no
                // longer hosts the cell (its map was cleared by a restart) or is
                // unreachable, release the rows anyway — otherwise the corpse
                // blocks its SRI from ever being redeployed. Fencing reaps any
                // still-live remnant once its placement row is gone.
                if let Err(err) = self
                    .undeploy_wasm_cell(cell_sri, gen_id, runtime, None)
                    .await
                {
                    warn!(
                        "undeploy '{cell_sri}': exec teardown failed ({err}); releasing rows anyway"
                    );
                }
            }
            PlacementKind::Bridge { ref sri } => {
                // A miss means no bridge task runs in this process — typically
                // the orchestrator restarted and the row outlived it. The row is
                // what blocks the SRI and the app name, so releasing it below
                // stays the authoritative delete, as for wasm cells. A bridge
                // still alive in another orchestrator process is not reaped here.
                if !terminate_bridge_cell(sri) {
                    warn!(
                        "undeploy '{cell_sri}': no live bridge registered on this orchestrator; \
                         releasing rows anyway"
                    );
                }
            }
            PlacementKind::Native { runtime } => {
                // The node's firmware is the authority on its own cell: there is
                // no module to unload and no deploy to reverse. Releasing the row
                // below is all the orchestrator can do, and a live node re-claims
                // it on its next reconcile — so this only sticks once the node is
                // gone (or reflashed without the cell).
                warn!(
                    "undeploy '{cell_sri}': native firmware cell on node {runtime}; \
                     releasing rows, but a live node will re-claim them"
                );
            }
            PlacementKind::Placeholder => {}
        }

        let mut leftovers = self.release_cell_resources(cell_sri, true).await;

        // Only this incarnation's rows are removed, even when the cell was
        // redeployed concurrently: that is reported once both are gone.
        let placement = remove_placement(&self.session, cell_sri, gen_id).await?;
        // Embedded cells have no exec-side cleanup to remove their instance
        // row; for Linux cells this races the exec's own removal, so an absent
        // row is expected and not an error.
        if let Err(err) =
            sorg_common::instance_registry::remove_instance(&self.session, cell_sri, gen_id).await
        {
            leftovers.push(format!("instance row: {err}"));
        }
        match placement {
            FenceOutcome::Applied | FenceOutcome::Absent => {}
            FenceOutcome::Superseded { current } => bail!(
                "cell '{cell_sri}' was redeployed concurrently (generation {current}); \
                 the new incarnation was left untouched"
            ),
        }

        // The cell is gone and, with its placement released, a retry has
        // nothing left to act on; the caller still must not hear of a clean
        // removal. The leftovers are the reconcilers' to drop.
        if !leftovers.is_empty() {
            bail!(
                "cell '{cell_sri}' was undeployed, but some of its records could not be removed: {}",
                leftovers.join("; ")
            );
        }
        Ok(())
    }

    /// Drops the resources a cell declared for itself: its gateway routes and
    /// the assets it uploaded to serve on them. Runs on undeploy and on deploy
    /// rollback alike.
    ///
    /// `erase_spec` says whether the cell's restart spec goes too. An undeploy
    /// is an operator removal, so it does; a deploy rollback must not, because
    /// the spec may predate the deploy — a restart replays an existing spec,
    /// and erasing it on a failed attempt would cancel the restart for good.
    /// The rollback erases only the specs it wrote itself.
    ///
    /// Every step runs regardless — a cell that is going away must not be kept
    /// alive by a failing cleanup — and what could not be removed is returned.
    /// Gateways also drop routes whose owner has lost its placement, so a
    /// missed route here is corrected within a reconcile.
    pub(super) async fn release_cell_resources(
        &self,
        cell_sri: &Sri,
        erase_spec: bool,
    ) -> Vec<String> {
        let mut leftovers = vec![];

        if erase_spec {
            match sorg_common::root_restart::erase_spec(&self.session, cell_sri).await {
                Ok(true) => {
                    tracing::debug!("removed restart spec owned by '{cell_sri}'",);
                }
                Ok(false) => {}
                Err(err) => leftovers.push(format!("restart spec: {err}")),
            }
        }
        match gateway_config::deregister_cell_routes(&self.session, cell_sri).await {
            Ok(mounts) if !mounts.is_empty() => {
                tracing::debug!(
                    "released gateway route(s) {} owned by '{cell_sri}'",
                    mounts.join(", ")
                );
            }
            Ok(_) => {}
            Err(err) => leftovers.push(format!("gateway routes: {err}")),
        }

        match gateway_config::purge_cell_assets(&self.session, cell_sri).await {
            Ok(count) if count > 0 => {
                tracing::debug!("purged {count} gateway asset(s) owned by '{cell_sri}'");
            }
            Ok(_) => {}
            Err(err) => leftovers.push(format!("gateway assets: {err}")),
        }

        leftovers
    }

    pub(super) async fn teardown_cell_on_exec(
        &self,
        sri: &cell_protocol::Sri,
        gen_id: Gen,
        kind: &PlacementKind,
        request_deadline: Option<Instant>,
    ) {
        let result = match kind {
            PlacementKind::Wasm { runtime } => {
                self.undeploy_wasm_cell(sri, gen_id, runtime, request_deadline)
                    .await
            }
            // A bridge that never registered has nothing to roll back.
            PlacementKind::Bridge { sri: bridge_sri } => {
                terminate_bridge_cell(bridge_sri);
                return;
            }
            // Nothing the orchestrator deployed, so nothing for it to roll back.
            PlacementKind::Native { .. } | PlacementKind::Placeholder => return,
        };
        if let Err(err) = result {
            warn!("deploy rollback: failed to tear down cell '{sri}' on its exec: {err}");
        }
    }

    async fn undeploy_wasm_cell(
        &self,
        cell_sri: &Sri,
        gen_id: Gen,
        runtime: &ExecRuntimeInfo,
        request_deadline: Option<Instant>,
    ) -> Result<()> {
        match runtime.runtime_kind() {
            RuntimeKind::Linux | RuntimeKind::Unknown => {
                self.undeploy_wasm_cell_linux(cell_sri, gen_id, runtime.id())
                    .await
            }
            // The embedded mailbox protocol names cells by SRI alone; a node
            // hosts one cell, so there is no successor to protect there.
            RuntimeKind::Esp32c5 | RuntimeKind::Esp32c6 | RuntimeKind::Esp32c61 => {
                self.undeploy_wasm_cell_embedded(cell_sri, runtime, request_deadline)
                    .await
            }
        }
    }
}
