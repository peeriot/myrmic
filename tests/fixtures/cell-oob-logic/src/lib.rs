//! Cell for the out-of-range host call tests: in `#[init]` and in a command
//! handler it calls raw host imports with a range straddling the end of its
//! linear memory and with a range far past it, stores the returned codes in
//! its kv, and carries on. It also calls the log import with an unknown level.
#![no_std]

extern crate alloc;

use alloc::string::String;

use myrmic_sdk::db::tree::Kv;
use myrmic_sdk::{ClassRef, Codec, Metadata, Postcard, Result, SpawnRequest};

const KV: Kv<i32> = Kv::new("oob");

mod raw {
    #[link(wasm_import_module = "logging")]
    unsafe extern "C" {
        pub(super) fn log_host(buffer: *const u8, length: i32, log_level: i32) -> i32;
    }

    #[link(wasm_import_module = "db")]
    unsafe extern "C" {
        pub(super) fn key_put(buffer: *const u8, length: i32) -> i32;
    }

    #[link(wasm_import_module = "cell")]
    unsafe extern "C" {
        pub(super) fn spawn_cell_host(buffer: *const u8, length: i32, out_sri: *mut u8) -> i32;
    }
}

/// A pointer 4 bytes before the end of memory, so a length of 16 straddles it.
fn straddling() -> *const u8 {
    #[cfg(target_arch = "wasm32")]
    let end = core::arch::wasm32::memory_size(0) * 65_536;
    // The host build only lints the cell; it never runs there.
    #[cfg(not(target_arch = "wasm32"))]
    let end = 0_usize;
    end.saturating_sub(4) as *const u8
}

/// A pointer far past the end of any memory the cell can have.
fn far_past_end() -> *const u8 {
    0xFFFF_FFF0_usize as *const u8
}

/// A valid pointer, for a call whose length is 0.
fn valid() -> *const u8 {
    b"".as_ptr()
}

/// Calls the imports with bad arguments and stores the codes under `prefix`.
fn probe(prefix: &str) -> Result<()> {
    let spawn_request = Postcard::encode(&SpawnRequest {
        class: ClassRef::Name("counter.wasm".into()),
        local_name: Some("oob_child".into()),
        tags: None,
        arguments: None,
        detached: false,
        grace_ms: None,
        deadline_ms: None,
    })?;
    let spawn_len = i32::try_from(spawn_request.len()).map_err(|_| "spawn request too long")?;
    // SAFETY: the host must refuse these arguments; nothing is read or written
    // through them here.
    let codes = unsafe {
        [
            ("log_straddle", raw::log_host(straddling(), 16, 2)),
            ("log_far", raw::log_host(far_past_end(), 0x7FFF_FFFF, 2)),
            ("log_level", raw::log_host(valid(), 0, 99)),
            ("db_straddle", raw::key_put(straddling(), 16)),
            (
                "spawn_straddle",
                raw::spawn_cell_host(spawn_request.as_ptr(), spawn_len, straddling().cast_mut()),
            ),
        ]
    };
    let mut key = String::from(prefix);
    for (name, code) in codes {
        key.truncate(prefix.len());
        key.push_str(name);
        KV.put(&key, &code)?;
    }
    Ok(())
}

#[myrmic_sdk::init]
fn init(_md: Metadata) -> Result<()> {
    probe("init_")
}

#[myrmic_sdk::cmd]
fn probe_cmd(_md: Metadata) -> Result<()> {
    probe("cmd_")
}
