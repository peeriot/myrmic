use cell_protocol::Sri;
use sorg_common::{list_placements, zenoh_err};
use tracing::warn;
use zenoh::query::Query;

use super::{get_request, reply_err};
use crate::{Result, event_loop::Runtime};

impl Runtime {
    /// Tears down every cell that shares the given app name (the `--app` /
    /// tree-delete path). Membership is derived from the placements — no
    /// separate app record exists — so this also catches cells spawned at
    /// runtime under the same app.
    pub(in crate::event_loop) async fn delete_app(&self, query: Query) -> Result<()> {
        let app_name: String = match get_request(&query, "orch: deser app delete request") {
            Ok(app_name) => app_name,
            Err(err) => {
                let err_msg = err.to_string();
                warn!("{err_msg}");
                reply_err(&query, err_msg).await;
                return Ok(());
            }
        };

        let members: Vec<Sri> = list_placements(&self.session)
            .await?
            .into_iter()
            .filter(|cell| cell.app.as_deref() == Some(app_name.as_str()))
            .map(|cell| cell.sri)
            .collect();

        if members.is_empty() {
            let err_msg = format!("app '{app_name}' is not deployed");
            warn!("{err_msg}");
            reply_err(&query, err_msg).await;
            return Ok(());
        }

        let mut errors = Vec::new();
        for sri in &members {
            if let Err(err) = self.undeploy_cell(sri).await {
                errors.push(format!("cell '{sri}': {err}"));
            }
        }

        if errors.is_empty() {
            query
                .reply(query.key_expr(), vec![])
                .await
                .map_err(|zen_err| {
                    zenoh_err!("orch failed to reply to app delete query", zen_err)
                })?;
        } else {
            let err_msg = format!("app delete partially failed: {}", errors.join("; "));
            warn!("{err_msg}");
            reply_err(&query, err_msg).await;
        }
        Ok(())
    }
}
