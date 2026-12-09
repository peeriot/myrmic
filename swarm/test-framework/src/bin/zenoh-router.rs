//! A zenoh router for test setups that run one next to their runtimes (e.g. on a docker network),
//! as a member of the setup's overlay (see `test_framework::overlay`). Built from the workspace,
//! so its zenoh version is the runtimes' by construction, which a stock `zenohd` would not
//! guarantee.
//!
//! Its one argument is the `zenoh` section of its config as JSON, as the overlay gives it to every
//! member: the group it scouts on, the port it listens on, the members it connects to. It prints
//! `ready` on stdout once it listens, and runs until it is killed. It logs to stderr, one JSON
//! object per line as the runtimes log, filtered by `RUST_LOG`.

use zenoh::Wait;

fn main() {
    let mut args = std::env::args().skip(1);
    let settings = args
        .next()
        .expect("usage: zenoh-router <zenoh settings as JSON>");
    assert!(
        args.next().is_none(),
        "usage: zenoh-router <zenoh settings as JSON>"
    );

    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .json()
        .with_thread_ids(true)
        .with_current_span(true)
        .with_span_list(true)
        .with_file(true)
        .with_line_number(true)
        .flatten_event(true)
        .init();

    let mut config = zenoh::Config::from_json5(&settings)
        .unwrap_or_else(|err| panic!("`{settings}` is no zenoh config: {err}"));
    config
        .set_mode(Some(zenoh::config::WhatAmI::Router))
        .expect("setting zenoh mode cannot fail");
    let _session = zenoh::open(config)
        .wait()
        .expect("failed to open the zenoh router");
    println!("ready");
    loop {
        // `park` may return spuriously, so it is called again
        std::thread::park();
    }
}
