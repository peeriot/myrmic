//! Cell whose `fail` command and `dl_fail` event handlers always fail - used to test dead letters.
//!
//! `ok` and `dl_next` succeed and publish `dl_done`, so a test knows the failing
//! message ahead of them has been dealt with.
#![no_std]

use myrmic_sdk::{Bytes, Metadata, Result, publish};

#[myrmic_sdk::cmd]
fn fail(_md: Metadata) -> Result<()> {
    Err("handler deliberately failed")
}

#[myrmic_sdk::cmd]
fn ok(_md: Metadata) -> Result<()> {
    publish("dl_done", &Bytes::new())
}

#[myrmic_sdk::evt]
fn dl_fail(_md: Metadata, _payload: Bytes) -> Result<()> {
    Err("event handler deliberately failed")
}

#[myrmic_sdk::evt]
fn dl_next(_md: Metadata, _payload: Bytes) -> Result<()> {
    publish("dl_done", &Bytes::new())
}
