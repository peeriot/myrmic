//! Tools for end-to-end tests of myrmic. A test starts real runtimes on real machines, operates
//! them through the `myrmic` CLI as a user would, and injects the faults a deployed swarm can
//! meet: crashes, freezes, network splits, full disks and clock steps.
//!
//! # A first test
//!
//! ```ignore
//! use test_framework::{
//!     overlay::MulticastGroup,
//!     start_runtimes,
//!     swarm::{Swarm, rt::Stopped},
//! };
//!
//! #[test_framework::test] // a tokio test that also reports the swarm's plugin checks
//! async fn a_killed_runtime_comes_back() -> anyhow::Result<()> {
//!     // only the test's machine, and a multicast group that no other test uses
//!     let group = MulticastGroup::new_local();
//!     let swarm = Swarm::new(&group).await;
//!     // two runtimes on the test's machine, started with `myrmic runtimes start`
//!     let a = swarm.add(swarm.get_myrmic().runtime());
//!     let b = swarm.add(swarm.get_myrmic().runtime());
//!     start_runtimes!(swarm; a, b); // both run and are linked to each other
//!
//!     let cell = swarm.get_myrmic().cell("cells/counter").deploy().await?;
//!     cell.send("inc", None).await?;
//!
//!     let a = a.stop_with(|rt| rt.kill()).await?; // a crash: no goodbye, no cleanup
//!     let a = a.start().await?; // returns once the swarm is connected again
//!     Ok(())
//! }
//! ```
//!
//! Tests clean up after themselves, also when they fail: dropping the handle of a running runtime
//! deletes the runtime, and dropping a deployed cell deletes the cell. Before the delete, the
//! swarm checks that the runtime's plugins still answer ([`test`]).
//!
//! Tests can run in parallel without disturbing each other. Each test uses a multicast group of its
//! own, and each CLI on the test's machine keeps its state in directories of its own.
//!
//! The sections below explain the parts of this test, starting with the machines and ending with
//! the swarm. After them come the faults a test can inject, and a swarm in docker containers.
//!
//! # Machines: hosts and the world
//!
//! Every runtime runs on a host ([`host`]). A host is the test's own machine ([`host::Local`]), a
//! docker container ([`host::Docker`]), or a machine the test reaches over SSH ([`host::Ssh`]).
//!
//! Hosts belong to host sets ([`host_set`]). A host set is a group of hosts that can dial each
//! other directly, for example a docker network ([`host_set::Docker`], which also creates the
//! containers on it) or a network of SSH machines ([`host_set::Ip`]). All host sets of a test
//! together form its [`World`]. The world answers whether one host can dial another, and how. A
//! test whose runtimes all run on the test's machine uses [`World::local`]. [`world!`] builds a
//! world from several host sets.
//!
//! # Links: the overlay
//!
//! The [`overlay::Overlay`] decides which runtimes link to each other over zenoh. It sits on top of
//! the world: a link only exists if the world lets one host dial the other. Every runtime becomes
//! a member of an overlay when it is created, in one of two ways:
//!
//! - on a multicast group of the overlay: the runtime links to every other member of the group;
//! - by a connect to one other member ([`overlay::Overlay::connect_to`]): that member is the
//!   runtime's only link.
//!
//! The test's own zenoh session, its CLI and a swarm attach to the overlay in the same two ways
//! ([`overlay::Attachment`]).
//!
//! # Runtimes
//!
//! A [`myrmic::Myrmic`] wraps the `myrmic` CLI on one host; these docs call it the shim. A test
//! gets one from the host: [`host::Local::myrmic_isolated`], [`host::Docker::myrmic`] or
//! [`host::Ssh::myrmic_isolated`]. The CLI operates a swarm: it deploys cells and apps, sends
//! commands, and reads status. It also starts runtimes: [`myrmic::Myrmic::runtime`]
//! returns a runtime that is not started yet, and starting it runs `myrmic runtimes start`.
//!
//! A shim's type says where its CLI runs, by its backend: [`myrmic::Local`], [`myrmic::Docker`]
//! or [`myrmic::Ssh`], one for each kind of host. The backend is part of the type of every runtime
//! the shim starts. A running CLI runtime in a container, as a runtime of a swarm, is a
//! `swarm::Rt<myrmic::RunningRt<myrmic::Docker>>`. So three types are named `Docker`: the
//! container ([`host::Docker`]), the network ([`host_set::Docker`]) and the backend
//! ([`myrmic::Docker`]), and likewise for `Local`. The module path tells them apart.
//!
//! A runtime has two states, stopped and running, and each state is a type of its own
//! ([`swarm::rt`] tells the whole story). Starting a runtime consumes the stopped value and
//! returns a running one; stopping it does the opposite. A call in the wrong state therefore
//! doesn't compile.
//!
//! The traits [`swarm::rt::Stopped`] and [`swarm::rt::Running`] hold the transitions that every kind
//! of runtime has. A test imports them to call those methods. What only some kinds of runtimes can
//! do is a method of that kind, e.g. [`myrmic::RunningRt::kill`] (see [Faults](#faults)).
//!
//! The other kind of runtime is a node that runs inside the test process ([`in_process`]). A test
//! uses one for what a CLI runtime can't do: run only some plugins, run under a zid the test
//! chooses, or send its log events to the test process.
//!
//! # The swarm
//!
//! A [`swarm::Swarm`] holds the runtimes a test added to it, which can be of different kinds, and
//! what the test needs to operate them:
//!
//! - a CLI on the test's machine ([`swarm::Swarm::get_myrmic`]);
//! - for what the CLI doesn't cover: the swarm's sorg client ([`swarm::Swarm::get_sorg`]; sorg is
//!   myrmic's self-organization layer, which deploys and places cells and delivers commands), its
//!   db ([`swarm::Swarm::get_db`]), and a zenoh session that is part of the swarm
//!   ([`swarm::Swarm::get_session`]).
//!
//! The swarm checks its connectivity. When a test starts a runtime through the swarm, the start
//! only returns once exactly the running runtimes answer, and each of them is linked to exactly
//! the runtimes the overlay links it to. So a test can rely on its setup being the one it
//! described.
//!
//! When a test drops a running runtime of the swarm, the swarm first checks that the runtime's
//! plugins still answer, so a plugin that died or hangs fails the test even if the test never asks
//! it anything. The check reports its failures through the test attribute [`test`], which every
//! test that runs a swarm uses instead of `#[tokio::test]`; code other than a test runs the swarm
//! in [`run_checked`].
//!
//! A running runtime of the swarm dereferences to the handle of its own kind, so a test calls that
//! kind's methods directly (`a.pause()`). To stop the runtime in a way only its kind supports, a
//! test uses [`swarm::Rt::stop_with`].
//!
//! A cell is addressed by its SRI (stable resource identifier), which is derived from the cell's
//! name, its SRN. A test usually deploys a cell through the CLI ([`myrmic::Myrmic::cell`]). In
//! three cases it registers a class and deploys from it instead ([`swarm::cell`]): for many cells
//! of one class, for several cells in one request, and for AOT compilations the test built itself.
//! [`swarm::Swarm::get_host_of`] tells which runtime a cell runs on. A cell's data is in the db,
//! where [`swarm::DbHandle`] reads it.
//!
//! # Faults
//!
//! - **Crash:** [`myrmic::RunningRt::kill`] ends a CLI runtime without a goodbye. Starting the
//!   stopped handle brings the same runtime back.
//! - **Freeze:** [`myrmic::RunningRt::pause`] stops a CLI runtime's process, and
//!   [`myrmic::RunningRt::resume`] lets it continue. Through a swarm's handle, `resume` doesn't
//!   wait for the swarm; [`swarm::Swarm::wait_until_connected`] does.
//! - **Power loss:** cutting the power needs hardware that switches it, which this crate doesn't
//!   control. Once a runtime's host lost its power, [`myrmic::RunningRt::mark_lost`] turns the
//!   handle into a stopped one.
//! - **Network split, right away:** [`host::Docker::isolate`] cuts a docker host off its network,
//!   and [`host::Docker::heal`] undoes that. [`host::Docker::block`] cuts two docker hosts apart,
//!   and [`host::Block::unblock`] undoes that. [`host::Docker::readdress`] gives a docker host a
//!   new address.
//! - **Network split, at the next start:** [`overlay::Overlay::set_group`] moves a runtime of any
//!   host to another group, e.g. one of its own, and takes effect when the runtime starts the next
//!   time. Moving it back the same way undoes it.
//! - **Bad link:** [`host::Docker::degrade`] delays, loses or slows down the traffic a docker
//!   host sends to another, and [`host::Degraded::restore`] undoes that.
//! - **Full disk:** [`host::Docker::fill_disk`] fills the disk of a docker host's runtimes, and
//!   [`host::Docker::free_disk`] frees it.
//! - **Little memory:** [`host::Docker::set_memory_limit`] limits a docker host's memory. A host
//!   whose runtimes hold more data than fits in it keeps that data on a volume
//!   ([`host_set::Docker::new_volume_host`]).
//! - **Clock step:** [`host::Docker::skew_clock`] steps a docker host's clock, and
//!   `skew_clock(0)` puts it back in step.
//! - **Held back replication:** [`myrmic::StoppedRt::replication_delay`] makes a CLI runtime's
//!   copies lag behind the others', a test hook (see [below](#test-hooks)).
//!
//! # Measuring
//!
//! - [`host::Docker::count_traffic`] counts the bytes between two docker hosts.
//! - [`myrmic::RunningRt::get_peak_memory`] reads the most memory a CLI runtime has held.
//! - [`myrmic::log`] reads what CLI runtimes logged, from files of their handles' own, also after
//!   a runtime stopped or was killed; a [`myrmic::log::Cursor`] follows several runtimes' logs
//!   from now on, e.g. a cell's lines wherever it runs.
//!
//! # A swarm in docker
//!
//! Faults that act on a host's network, disk or clock need the runtimes in docker containers. A
//! docker network ([`host_set::Docker`]) creates the containers. The swarm is best attached
//! through a router on a container of its own ([`host::Router`]), so that faults on the runtimes'
//! hosts never cut the test off from the swarm. The router has to outlive the running runtimes:
//! dropping them checks their plugins through it (see [the swarm](#the-swarm)). As locals, it is
//! declared first, as below; in a struct, it comes after the runtimes.
//!
//! ```ignore
//! use test_framework::{docker, host_set, overlay::Overlay, start_runtimes, swarm::Swarm, world};
//!
//! let network = host_set::Docker::new(&docker::Daemon::connect()).await;
//! let overlay = Overlay::new(&world![network]);
//! let group = overlay.new_multicast_group();
//! let router = network.new_host().await.router(&group).await;
//! let swarm = Swarm::new(overlay.connect_to(&router)).await;
//! let a = swarm.add(network.new_host().await.myrmic(&group).runtime());
//! let b = swarm.add(network.new_host().await.myrmic(&group).runtime());
//! start_runtimes!(swarm; a, b);
//!
//! a.get_host().isolate().await; // the host of `a`'s container
//! swarm.wait_until_connected().await?; // `b` without `a`
//! ```
//!
//! # Waiting
//!
//! Most of what a test checks in a swarm only becomes true some time after the action that causes
//! it. So a test waits for it instead of checking once:
//!
//! - [`wait_for_value!`] waits for a state and returns a value from it;
//! - [`wait_until!`] waits for a condition and returns whether it became true;
//! - [`loop_for_duration!`] checks that a state holds for a whole period.
//!
//! They are macros whose body is polled like the body of a loop, so a `?` in it ends the test
//! (see [`wait`]).
//!
//! # The binaries under test
//!
//! Runtimes run the `myrmic` binary built in this workspace, and routers ([`host::Router`]) run
//! its `zenoh-router`. [`resolve_binary!`] finds the most recent build, or the binary an
//! environment variable points to. A test copies binaries to an SSH machine with
//! [`host::Ssh::upload`].
//!
//! # Test hooks
//!
//! Some states a test needs can't be brought about from outside a runtime. A runtime's copy of a
//! scope that lags behind the others is one: the other runtimes send their replication messages to
//! all holders at once, so no fault on a host or a link holds back what one runtime receives,
//! while the rest of its traffic flows. For such states, the runtime itself has test hooks: code
//! that misbehaves on purpose when a key in its config asks for it. A test sets one on a CLI
//! runtime with a method of [`myrmic::StoppedRt`] named after it, e.g.
//! [`myrmic::StoppedRt::replication_delay`].
//!
//! The hooks, their code and their config keys, are behind the `swarm` crate's `test-hooks`
//! feature, one feature for all of them. Nothing in the workspace switches it on, so neither a
//! release nor a plain `cargo build` contains any of them. A test that uses them needs a `myrmic`
//! built with the feature: `cargo build --bin myrmic --features swarm/test-hooks`, as the test
//! pipelines build it. A `myrmic` without the feature rejects a config that names a hook, and
//! starting a runtime with a test hook on it panics with that command. A runtime without test
//! hooks runs on either build.
//!
//! # Smaller pieces
//!
//! - [`myrmic::mqtt`] runs an MQTT broker in the test process, for cells that talk MQTT through a
//!   bridge.
//! - [`docker`] holds the docker images, containers and networks behind [`host::Docker`] and
//!   [`host_set::Docker`].
//! - [`setup`] has ready-made setups that many tests share, e.g. a swarm of one in-process node.
//! - [`swarm::SorgExt`] shortens what tests do through a swarm's sorg client: deploy, send and
//!   subscribe by name.
//! - [`enable_test_logging`] shows the test process's own log events, in-process nodes' included,
//!   in the test's output, filtered.

pub mod binary;
pub mod docker;
pub mod host;
pub mod in_process;
pub mod myrmic;
pub mod overlay;
pub mod setup;
pub mod swarm;
pub mod wait;
mod world;

use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

/// The environment variable naming a directory that keeps the logs of a test's processes after the
/// test, e.g. for CI to upload when a run fails: each CLI runtime's and router's, on their hosts,
/// and the test process's own ([`enable_test_logging`]). They go into `<dir>/<test binary>/<test>/`,
/// named after the test as nextest gives it (`NEXTEST_BINARY_ID`, `NEXTEST_TEST_NAME`), so it
/// needs the tests run by nextest. Each `::` in those names is a directory level, e.g.
/// `e2e-tests/docker/cells_are_placed_on_every_runtime`: CI artifacts take no `:` in their paths.
/// In there, each runtime and router logs into a directory of its own, and the test process into
/// `test.log`.
/// Unset, a runtime logs into a temporary directory that goes with its handle, a router into the
/// test's output, and the test process only into the test's output.
///
/// The hosts of the docker backend reach the directory only if it is one of
/// [`crate::world::host_set::CONTAINER_SHARED_DIRS`]. An SSH host's logs stay on the host, in the
/// directory of that path there.
pub const KEPT_LOGS_DIR: &str = "MYRMIC_TEST_LOG_DIR";

/// [`ZENOH_LINK_LOG_FILTER`] as a literal, which `concat!` takes into [`MYRMIC_LOG_FILTER`]
macro_rules! zenoh_link_log_filter {
    () => {
        "zenoh=warn,zenoh::net::runtime::interface_monitor=debug,\
        zenoh::net::runtime::orchestrator=trace,zenoh::net::protocol::gossip=trace,\
        zenoh_transport::unicast::manager=debug,zenoh_transport::unicast::universal::transport=debug"
    };
}

/// The log filter of a test's processes: Myrmic's own crates at `debug`, the other crates at
/// `info` but for a few noisy ones, which are off, and how zenoh links the process
/// ([`ZENOH_LINK_LOG_FILTER`]). A failed test's logs then show what the runtimes decided and why,
/// and how their sessions found each other. A CLI runtime logs with it unless its test gives it a
/// filter of its own ([`myrmic::StoppedRt::telemetry`]).
pub const MYRMIC_LOG_FILTER: &str = concat!(
    "info,swarm=debug,sorg_orchestration=debug,sorg_execution=debug,sorg_common=debug,\
    cell_mailbox=debug,cell_protocol=debug,db=debug,db_client=debug,h2=warn,wasmtime=off,\
    cranelift_codegen=off,swarm_telemetry=off,opentelemetry_sdk=off,hyper_util=off,rustls=off,",
    zenoh_link_log_filter!()
);

/// The log filter for how zenoh links a process to its peers: the interfaces it scouts on, every
/// scout and hello it receives with its sender, the peers it learns of from another peer's gossip,
/// and its transports opening and closing. It shows how a process reached a peer, also one of
/// another test's swarm. The rest of zenoh logs its warnings and errors, e.g. why it couldn't
/// listen. Routers log with it ([`host::Router`]).
pub const ZENOH_LINK_LOG_FILTER: &str = zenoh_link_log_filter!();

/// Show the test process's log events in the test's output, filtered by `filter` (an env filter,
/// e.g. `"info"` or `"my_crate=debug"`): the test's own, and those of in-process nodes. With
/// [`KEPT_LOGS_DIR`] set, they also go into the test's `test.log` there, one JSON object per line
/// as the runtimes log them. Call it before the first in-process node starts, which otherwise
/// installs an unfiltered subscriber. Once a subscriber is installed, e.g. by an earlier test in
/// the same process, later calls change nothing.
pub fn enable_test_logging(filter: &str) {
    let kept_log = get_kept_logs_dir().map(|dir| {
        std::fs::create_dir_all(&dir)
            .unwrap_or_else(|err| panic!("failed to create {}: {err}", dir.display()));
        let path = dir.join("test.log");
        // appended: a test nextest retries runs again in a new process, and the earlier
        // attempt's lines stay
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|err| panic!("failed to open {}: {err}", path.display()));
        tracing_subscriber::fmt::layer()
            .json()
            .with_thread_ids(true)
            .with_current_span(true)
            .with_span_list(true)
            .with_file(true)
            .with_line_number(true)
            .flatten_event(true)
            .with_writer(std::sync::Arc::new(file))
    });
    if let Err(err) = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(filter))
        .with(tracing_subscriber::fmt::layer().with_test_writer())
        .with(kept_log)
        .try_init()
    {
        // the only reason a test should meet: a subscriber is installed already, and it stays
        assert!(
            swarm_telemetry::TelemetryConfig::has_global(),
            "failed to install a tracing subscriber for the test: {err}"
        );
    }
}
pub use world::*;

/// The directory that keeps the current test's logs: the test's directory in the one
/// [`KEPT_LOGS_DIR`] names, if it names one. On every host the same path, e.g. for a setup that
/// fetches what its SSH hosts kept there.
pub fn get_kept_logs_dir() -> Option<std::path::PathBuf> {
    match std::env::var(KEPT_LOGS_DIR) {
        Ok(kept) => {
            let binary = get_nextest_var("NEXTEST_BINARY_ID");
            let test = get_nextest_var("NEXTEST_TEST_NAME");
            let mut dir = std::path::PathBuf::from(kept);
            dir.extend(binary.split("::").chain(test.split("::")));
            Some(dir)
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(err) => panic!("invalid ${KEPT_LOGS_DIR}: {err}"),
    }
}

/// The variable `name` that nextest gives each test it runs. Panics without it: [`KEPT_LOGS_DIR`]
/// is for runs of nextest.
fn get_nextest_var(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|err| {
        panic!("${KEPT_LOGS_DIR} needs the tests run by nextest, which sets ${name}: {err}")
    })
}

/// Run the cleanup `command` of the drop guard `guard`. A failure is reported, not raised, because
/// a panic during unwinding aborts the process and hides the original panic.
fn run_cleanup(guard: &str, mut command: std::process::Command) {
    let invocation = format!("{command:?}");
    match command.output() {
        Ok(output) if output.status.success() => {}
        Ok(output) => eprintln!(
            "{guard} drop-guard: {invocation} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ),
        Err(err) => eprintln!("{guard} drop-guard: failed to run {invocation}: {err}"),
    }
}

/// for [`start_runtimes!`], which expands to `futures::join!` in the caller's crate
#[doc(hidden)]
pub use futures as __futures;

/// for the wait macros ([`wait`]), which expand to tokio's timers in the caller's crate
#[doc(hidden)]
pub use tokio as __tokio;

/// Mark an `async fn` without arguments that returns `anyhow::Result<()>` as a test, which runs on
/// a multi-threaded tokio runtime, like `#[tokio::test(flavor = "multi_thread")]`. It takes one
/// optional argument, `worker_threads = N`.
///
/// Every test that runs a [`swarm::Swarm`] uses it, because the swarm's plugin checks need it: it
/// runs the test in [`run_checked`], and reports what the checks found when the test has returned.
/// A test that failed with an error fails with that error, and the checks' failures are printed.
/// A test that passed fails with the checks' failures.
///
/// Put it above other test attributes, e.g. `#[allure_test]`: it hands them the test as
/// `#[tokio::test]` would, so the checks' failures happen inside what they record.
pub use test_framework_macros::test;

tokio::task_local! {
    /// The failures of the plugin checks while [`run_checked`] runs. Set exactly while it runs, so
    /// the checks also know whether they run in it.
    static CHECK_FAILURES: std::cell::RefCell<Vec<String>>;
}

/// Run `work`, which drops running runtimes of a [`swarm::Swarm`], and return its output with
/// the failures of the plugin checks those drops ran (see
/// [`swarm::rt`'s design notes](swarm::rt#checking-the-plugins-on-drop)). Dropping a running
/// runtime of a swarm anywhere else panics, also in a task that `work` spawns: the checks report
/// their failures here, so that they don't hide the error `work` may end with.
///
/// A test runs in it through [`test`]. Other code that runs a swarm, e.g. a benchmark, calls it
/// itself, within the task that drops the runtimes.
pub async fn run_checked<T>(work: impl Future<Output = T>) -> (T, Vec<String>) {
    CHECK_FAILURES
        .scope(std::cell::RefCell::new(vec![]), async {
            let output = work.await;
            (output, CHECK_FAILURES.with(std::cell::RefCell::take))
        })
        .await
}

/// The outcome of a test of [`test`] that ended with `result`, while the plugin checks found
/// `failures`.
#[doc(hidden)]
pub fn __get_test_outcome(result: anyhow::Result<()>, failures: &[String]) -> anyhow::Result<()> {
    if failures.is_empty() {
        result
    } else {
        let failures = failures.join("\n");
        match result {
            Ok(()) => Err(anyhow::anyhow!(failures)),
            Err(err) => {
                eprintln!("{failures}");
                Err(err)
            }
        }
    }
}

/// Resolve a binary by name, built for the host or for a target triple, in the target directory
/// of the workspace test-framework is built in (see [`binary::resolve`]).
///
/// Resolution order:
/// 1. the `{NAME_UPPER}_BINARY` env var (e.g. `MYRMIC_BINARY`, `ZENOH_ROUTER_BINARY`), or
///    `{NAME_UPPER}_{TRIPLE_UPPER}_BINARY` for a triple
/// 2. `<workspace>/target/<profile>/<name>` for a pinned profile, otherwise the most recently
///    built `<name>` of any profile (`<workspace>/target/<triple>/…` for a triple)
///
/// `triple` and `profile` are optional, in that order:
/// - `resolve_binary!("myrmic")`: the host's newest build
/// - `resolve_binary!("myrmic", profile = "release")`: the host's release build
/// - `resolve_binary!("myrmic", triple = "aarch64-unknown-linux-gnu", profile = "dist")`
#[macro_export]
macro_rules! resolve_binary {
    ($name:expr $(, triple = $triple:expr)? $(, profile = $profile:expr)?) => {
        $crate::binary::resolve(
            $name,
            None::<&str> $(.or(Some($triple)))?,
            None::<&str> $(.or(Some($profile)))?,
        )
    };
}

/// Captured output of a finished command (on the host, over SSH or inside a container).
#[derive(Debug, Clone)]
pub struct CommandOutput {
    /// whether the command exited with code 0
    pub success: bool,
    /// captured stdout, lossily decoded as UTF-8
    pub stdout: String,
    /// captured stderr, lossily decoded as UTF-8
    pub stderr: String,
}

impl From<std::process::Output> for CommandOutput {
    fn from(output: std::process::Output) -> Self {
        Self {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}
