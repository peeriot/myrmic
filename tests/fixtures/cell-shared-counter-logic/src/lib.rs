//! Counter that every cell of the class shares, to make handler runs conflict.
//!
//! The `increment` command and the `bump` event take `(index: u32, wait_ms: u32)`, read the
//! counter, wait `wait_ms`, write it back plus one and publish `incremented` with
//! `"{sri}:{index}:{new value}:{runs}"`. Two cells that run it at once read the same value, so
//! one of their commits is refused and its handler runs again. `runs` counts every run of this
//! cell, in memory that a rolled-back run does not undo: it is ahead of the number of published
//! events once a run was refused.
#![no_std]

use core::sync::atomic::{AtomicU32, Ordering};
use core::time::Duration;

use myrmic_sdk::{
    Bytes, EventPublishRequest, Metadata, Result,
    db::{Scope, tree::Kv},
    format, publish_event, wait,
};

const COUNTER: Kv<u32> = Kv::new_in("counter/", Scope::public("shared_counter"));
const KEY: &str = "count";

static RUNS: AtomicU32 = AtomicU32::new(0);

#[myrmic_sdk::cmd]
fn increment(md: Metadata, payload: Bytes) -> Result<()> {
    count_up(&md, &payload)
}

#[myrmic_sdk::evt]
fn bump(md: Metadata, payload: Bytes) -> Result<()> {
    count_up(&md, &payload)
}

fn count_up(md: &Metadata, payload: &[u8]) -> Result<()> {
    let runs = RUNS.fetch_add(1, Ordering::Relaxed) + 1;
    let (index, wait_ms): (u32, u32) =
        postcard::from_bytes(payload).map_err(|_| "bad increment payload")?;

    let count = COUNTER.get(KEY)?.unwrap_or(0);
    wait(Duration::from_millis(u64::from(wait_ms)))?;
    COUNTER.put(KEY, &(count + 1))?;
    publish_event(&EventPublishRequest {
        event: "incremented".try_into()?,
        payload: Some(format!("{}:{}:{}:{}", md.id, index, count + 1, runs).into_bytes()),
    })?;

    Ok(())
}
