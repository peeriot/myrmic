//! Spawner cell: spawns and terminates child cells on command.
//!
//! `spawn` takes a postcard-encoded [`SpawnRequest`] payload; `terminate` takes a
//! postcard-encoded SRI string. Both are fire-and-forget, so each publishes its
//! outcome: `spawn` on the event `spawn_result`, `terminate` on the event
//! `terminate_result`. The payload is `b"ok"`, or the error's text (e.g.
//! `b"class not found"`). They publish a refusal and return `Ok`: returning the
//! error would roll the handler back, the event with it.
#![no_std]

use myrmic_sdk::{
    Bytes, Codec, EventPublishRequest, Metadata, Postcard, Result, SpawnRequest, String,
    publish_event,
};

const SPAWN_RESULT_EVENT: &str = "spawn_result";
const TERMINATE_RESULT_EVENT: &str = "terminate_result";

/// Spawns a child cell from a postcard-encoded `SpawnRequest` payload.
#[myrmic_sdk::cmd]
fn spawn(_md: Metadata, payload: Bytes) -> Result<()> {
    let request: SpawnRequest = Postcard::decode(&payload)?;
    let outcome = myrmic_sdk::spawn_cell(&request)
        .map(|_| ())
        .map_err(<&str>::from);
    publish_outcome(SPAWN_RESULT_EVENT, outcome)
}

/// Terminates the child whose SRI is the postcard-encoded string payload.
#[myrmic_sdk::cmd]
fn terminate(_md: Metadata, payload: Bytes) -> Result<()> {
    let sri: String = Postcard::decode(&payload)?;
    let outcome = myrmic_sdk::terminate_cell(&sri).map_err(<&str>::from);
    publish_outcome(TERMINATE_RESULT_EVENT, outcome)
}

/// Publish `outcome` on `event`: `b"ok"`, or the error's text.
fn publish_outcome(event: &str, outcome: core::result::Result<(), &str>) -> Result<()> {
    let text = match outcome {
        Ok(()) => "ok",
        Err(err) => err,
    };
    publish_event(&EventPublishRequest {
        event: event.try_into()?,
        payload: Some(text.as_bytes().to_vec()),
    })?;
    Ok(())
}
