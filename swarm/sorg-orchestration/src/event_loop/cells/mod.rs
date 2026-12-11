mod app_delete;
mod deploy;
mod embedded_mailbox;
mod undeploy;

use sorg_common::{Error, Result, SorgPayload};
use tracing::warn;
use zenoh::{bytes::ZBytes, query::Query};

/// The request `query` carries. An error here is the querier's (no payload, or one that doesn't
/// decode), so its handler replies with it instead of failing.
fn get_request<T: SorgPayload>(query: &Query, context: &'static str) -> Result<T> {
    let payload = query
        .payload()
        .ok_or_else(|| Error::Custom(format!("{context}: query without payload")))?;
    T::from_payload(payload, context)
}

/// Replies to `query` with an error. A reply that can't be sent is only logged: the querier then
/// times out, and there is nobody else to tell.
async fn reply_err(query: &Query, payload: impl Into<ZBytes>) {
    if let Err(err) = query.reply_err(payload).await {
        warn!(
            "failed to send an error reply on {}: {err}",
            query.key_expr()
        );
    }
}
