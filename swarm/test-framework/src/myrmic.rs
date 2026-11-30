//! A wrapper around the `myrmic` CLI, also called the shim. It runs the CLI on the test's machine,
//! on a remote machine over SSH, or inside a docker container, for runtimes, deploys and
//! telemetry.
//!
//! The CLI does two different jobs for a test, and this module has a type for each:
//!
//! - [`Myrmic`] operates a swarm: it deploys cells and apps, sends commands, and reads status and
//!   telemetry. It works the same whether or not it ever starts a runtime itself. Many shims only
//!   operate a swarm, e.g. [`crate::swarm::Swarm::get_myrmic`].
//! - [`StoppedRt`] and [`RunningRt`] are the two states of one runtime started with
//!   `myrmic runtimes start` (see [`crate::runtime`] for how a test moves it between them). A test
//!   gets one from [`Myrmic::runtime`]. The stopped state holds the runtime's options (name, tags,
//!   `persistent`), so starting it again starts the same runtime. Which other runtimes it links
//!   to is not one of its options: the runtime is a member of an [`crate::overlay::Overlay`], which
//!   tells it when it starts.
//!
//! Both jobs go through the CLI. That is why a runtime handle holds a clone of the [`Myrmic`] that
//! created it: starting and stopping are `runtimes start` and `runtimes delete` on the same shim,
//! so they run on the same machine and in the same isolation.
//!
//! # Design notes
//!
//! The two jobs are separate types because a runtime a test controls need not be a CLI runtime
//! (e.g. a node running inside the test process), while every swarm is operated through the CLI.
//! So the runtime side is expressed as the [`crate::runtime`] traits, which [`StoppedRt`] and
//! [`RunningRt`] implement, and [`Myrmic`] is the operator.
//!
//! [`MyrmicBackend`] requires `Send + Sync` because the transitions of the runtime handles return
//! `Send` futures (see [`crate::runtime`]), and each handle holds a shim with its backend.

use std::{path::Path, time::Duration};

pub use backend::{Docker, Local, MyrmicBackend, Ssh};
use cell_protocol::Sri;
pub use debug::{DebugEntry, DebugListener, DebugLog};
use myrmic_build::PlatformFamily;
use sorg_common::RestartType;

use crate::{
    CommandOutput, host,
    myrmic::cell::{CellSpec, DeployedApp, DeployedCell, TargetTempDir},
    overlay, runtime,
    wait::{DEFAULT_TIMEOUT, Timeout, wait_for},
};

pub mod backend;
pub mod cell;
mod debug;
pub mod mqtt;

/// Prefix of the CLI's info lines on stderr (the label is padded to the width of `ERROR`).
const INFO_PREFIX: &str = "INFO  ";

/// What `myrmic runtimes delete` prints when no runtime of that name is running: there is no pid
/// file for it, or no pid directory at all.
const RUNTIME_GONE: [&str; 2] = ["no runtime \"", "no runtimes at "];

/// The key in the db plugin's config of [`StoppedRt::replication_delay`], a test hook: only a
/// `myrmic` built with the `test-hooks` feature knows it, and any other rejects the config.
const REPLICATION_DELAY_KEY: &str = "replication_delay";

/// The file a runtime logs into in its log directory ([`StoppedRt::get_log`]): the CLI's log
/// appender names it `runtime.log` when it never rotates it.
const LOG_FILE: &str = "runtime.log";

/// What `myrmic delete` prints when nothing by that name is deployed (any more).
const DEPLOYMENT_GONE: [&str; 2] = ["nothing named '", "no deployed cell '"];

/// whether a delete's `stderr` says there was nothing left to delete, i.e. contains one of `texts`
/// ([`RUNTIME_GONE`] or [`DEPLOYMENT_GONE`])
fn already_gone(stderr: &str, texts: &[&str]) -> bool {
    texts.iter().any(|text| stderr.contains(text))
}

/// Why a myrmic operation failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// the CLI exited unsuccessfully; `stderr` starts with the invocation and its exit code
    #[error("{stderr}")]
    Cli { stderr: String },
    /// the CLI succeeded, but the state it leads to did not show up in time
    #[error(transparent)]
    Timeout(#[from] Timeout),
}

/// A shim around the myrmic CLI. It knows the CLI's commands and runs them through any
/// [`MyrmicBackend`]: on the test's machine, on a remote machine over SSH, or inside a container.
///
/// Every operation returns a [`Result`]; a test `.unwrap()`s or `.expect(..)`s what it assumes to
/// succeed. A command that can't be started at all (the binary, `ssh` or `docker` is missing, the
/// host or the docker daemon is unreachable) means the test infrastructure is broken, which is not
/// a result, so it panics.
///
/// A shim attaches to an [`crate::overlay::Overlay`] in one way ([`overlay::Attachment`]). Every
/// CLI call finds the runtimes that way (`--multicast-group` or `--connect`), and every runtime the
/// shim starts attaches that way, so the two can't drift apart. Runtimes on one machine that attach
/// in two different ways need two shims.
///
/// A test gets a shim from the host it runs on (see [`crate::host`]).
#[derive(Clone)]
pub struct Myrmic<B> {
    backend: B,
    /// the myrmic binary, as the backend's commands find it on the target
    binary: String,
    attachment: overlay::Attachment,
    /// how long each call waits for the runtimes to answer (see [`Self::timeout`])
    timeout: Duration,
}

impl<B> Myrmic<B>
where
    B: MyrmicBackend,
{
    /// A shim that runs `binary` (the myrmic binary, as `backend`'s commands find it on the target)
    /// through `backend`, attached by `attachment`. Hosts create shims with it.
    pub(crate) fn new(backend: B, binary: String, attachment: overlay::Attachment) -> Self {
        Self {
            backend,
            binary,
            attachment,
            timeout: DEFAULT_CLI_TIMEOUT,
        }
    }

    /// The shim with every call waiting up to `timeout` for the runtimes to answer. This is the
    /// CLI's `--timeout`, which limits both finding the runtimes and each request the call makes,
    /// e.g. a deploy. [`DEFAULT_CLI_TIMEOUT`] by default. A [`DebugListener`] doesn't get it:
    /// `telemetry debug` would end its stream after it.
    ///
    /// A deploy is answered once the runtime that runs the cell has confirmed it, and the swarm's
    /// orchestration waits for that up to its own timeout (see [`StoppedRt::orchestration`]). A
    /// call that should see the orchestration give up has to wait at least that long.
    #[must_use]
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// where this shim's commands run
    pub fn get_backend(&self) -> &B {
        &self.backend
    }

    /// A new runtime of this shim, not started yet. It is a new member of the shim's overlay and
    /// attaches the same way as the shim. Start it with [`runtime::Stopped::start`].
    pub fn runtime(&self) -> StoppedRt<B> {
        StoppedRt {
            myrmic: self.clone(),
            ovl_member: self.attachment.add_member(self.backend.get_host_id()),
            tags: vec![],
            name: uuid::Uuid::new_v4().to_string(),
            persistent: false,
            telemetry: swarm_telemetry::TelemetryConfig::default(),
            execution: sorg_common::ExecConfig::default(),
            orchestration: swarm::OrchestrationConfig::default(),
            replication_delay: None,
            log_dir: tokio::sync::OnceCell::new(),
        }
    }

    /// run: myrmic runtimes list
    pub async fn list_runtimes(&self) -> Result<Vec<String>, Error> {
        let output = self.run_local(&["runtimes", "list"]).await?;
        Ok(parse_runtime_list(&output.stdout))
    }

    /// run: myrmic runtimes delete `name`
    ///
    /// Returns once the runtime has exited; the CLI waits for that. Deleting a runtime that isn't
    /// running fails with an [`Error::Cli`], like any other failed delete.
    pub async fn delete_runtime(&self, name: &str) -> Result<(), Error> {
        self.run_local(&["runtimes", "delete", name]).await?;
        Ok(())
    }

    /// run: myrmic new --name `name` [--sdk `sdk`] into a temporary directory on the target
    pub async fn new_cell(&self, name: &str, sdk: Option<&str>) -> Result<CellSpec<B>, Error> {
        let dir = TargetTempDir::create(self, name).await;
        let cell = CellSpec::Temporary(dir);
        let mut args = vec!["new"];
        if let Some(sdk) = sdk {
            args.extend(["--sdk", sdk]);
        }
        args.extend(["--name", name, path_arg(cell.as_path())]);
        self.run_local(&args).await?;
        Ok(cell)
    }

    /// run: myrmic send `sri` `command` [`payload` --raw]
    ///
    /// `payload` is delivered as it is, so the test encodes it in the handler's codec (e.g.
    /// `serde_json::to_vec` for the default JSON codec). The CLI only hands the command over and
    /// prints no response, so a success carries no value.
    pub async fn send(
        &self,
        sri: &str,
        command: &str,
        payload: Option<&[u8]>,
    ) -> Result<(), Error> {
        let payload = payload.map(hex::encode);
        let mut args = vec!["send", sri, command];
        if let Some(payload) = &payload {
            args.extend([payload.as_str(), "--raw"]);
        }
        self.run(&args).await?;
        Ok(())
    }

    /// describe a `myrmic deploy` of `cell`; finish with [`CellDeployBuilder::deploy`]
    pub fn cell(&self, cell: impl Into<CellSpec<B>>) -> CellDeployBuilder<'_, B> {
        CellDeployBuilder {
            myrmic: self,
            cell: cell.into(),
            srn: format!("e2e-{}", uuid::Uuid::new_v4().simple()),
            tags: &[],
            platforms: None,
            init: None,
            policy: None,
        }
    }

    /// run: myrmic deploy `app-spec.yml`; the app spec defines the SRIs
    ///
    /// Returns once every cell that the CLI reports as deployed shows up in `myrmic cells status`.
    pub async fn deploy_app(&self, app_spec: impl AsRef<Path>) -> Result<DeployedApp<B>, Error> {
        let output = self.run(&["deploy", path_arg(app_spec.as_ref())]).await?;
        let name = deployed_app_name(&output.stderr);
        let sris = deployed_sris(&output.stderr);
        for sri in &sris {
            self.wait_until_deployed(sri, true).await?;
        }
        Ok(DeployedApp::new(self.clone(), name, sris, output.stderr))
    }

    /// whether `sri` is listed by `myrmic cells status`
    pub async fn is_sri_deployed(&self, sri: &str) -> Result<bool, Error> {
        let output = self.run(&["cells", "status"]).await?;
        Ok(output.stdout.lines().any(|line| line.contains(sri)))
    }

    /// run: myrmic telemetry set-db-retention `retention`
    ///
    /// Log records only reach a [`DebugListener`] while they are persisted.
    pub async fn set_db_retention(&self, retention: &str) -> Result<(), Error> {
        self.run(&["telemetry", "set-db-retention", retention])
            .await?;
        Ok(())
    }

    /// Describe a `myrmic telemetry debug --json`; finish with [`DebugListenerBuilder::start`].
    ///
    /// The listener only gets the runtimes' log records while they are persisted, which takes a
    /// retention set with [`Self::set_db_retention`] first.
    pub fn debug_listener(&self) -> DebugListenerBuilder<'_, B> {
        DebugListenerBuilder {
            myrmic: self,
            id: None,
            level: None,
        }
    }

    /// Run `myrmic <args>` for a command that looks for the runtimes over zenoh, which it finds
    /// the way the shim is attached (see [`attached`]); an unsuccessful exit is [`Error::Cli`].
    async fn run(&self, args: &[&str]) -> Result<CommandOutput, Error> {
        let attachment = self.attachment.get_cli_args(&self.backend.get_host_id());
        let timeout = timeout_arg(self.timeout);
        self.run_local(&attached(&attachment, &timeout, args)).await
    }

    /// Run `myrmic <args>` as they are, for a command that doesn't look for runtimes over zenoh:
    /// `new`, and the commands about the runtimes on the shim's machine (`runtimes start`, `list`,
    /// `delete`), which find them by their pid files.
    /// The shim's attachment would be wrong there: `runtimes start` would write it into the
    /// runtime's config, overriding the links the overlay gave that runtime. An unsuccessful exit
    /// is [`Error::Cli`].
    async fn run_local(&self, args: &[&str]) -> Result<CommandOutput, Error> {
        let output = self.run_program(&self.binary, args).await;
        if output.success {
            Ok(output)
        } else {
            Err(Error::Cli {
                stderr: output.stderr,
            })
        }
    }

    /// Run `program args` on the target and capture its output. Panics if the program can't be
    /// started or its wrapper failed: that means the test infrastructure is broken, which is not a
    /// result.
    async fn run_program(&self, program: &str, args: &[&str]) -> CommandOutput {
        let command = self.backend.command(program, args);
        let invocation = format!("{command:?}");
        let output = tokio::process::Command::from(command)
            .output()
            .await
            .unwrap_or_else(|err| panic!("failed to start {invocation}: {err}"));
        self.captured(&invocation, output)
            .unwrap_or_else(|stderr| panic!("{stderr}"))
    }

    /// [`Self::run`], blocking, for `Drop` (see [`Self::run_program_blocking`])
    fn run_blocking(&self, args: &[&str]) -> std::io::Result<CommandOutput> {
        let attachment = self.attachment.get_cli_args(&self.backend.get_host_id());
        let timeout = timeout_arg(self.timeout);
        self.run_local_blocking(&attached(&attachment, &timeout, args))
    }

    /// [`Self::run_local`], blocking, for `Drop` (see [`Self::run_program_blocking`])
    fn run_local_blocking(&self, args: &[&str]) -> std::io::Result<CommandOutput> {
        self.run_program_blocking(&self.binary, args)
    }

    /// Run `program args` on the target and block until it ends, for `Drop`; returns the raw
    /// output. If the program can't be started or its wrapper failed, this returns an error instead
    /// of panicking, because a panic during unwinding aborts the process and hides the original
    /// panic.
    fn run_program_blocking(&self, program: &str, args: &[&str]) -> std::io::Result<CommandOutput> {
        let mut command = self.backend.command(program, args);
        let invocation = format!("{command:?}");
        let output = command.output()?;
        self.captured(&invocation, output)
            .map_err(std::io::Error::other)
    }

    /// `output`, with the invocation and the exit code added to the stderr of a failed command,
    /// because the program's own message doesn't say which host or wrapper it came from. If the
    /// wrapper failed rather than the program, that stderr is the error.
    fn captured(
        &self,
        invocation: &str,
        output: std::process::Output,
    ) -> Result<CommandOutput, String> {
        let code = output.status.code();
        let mut output = CommandOutput::from(output);
        if !output.success {
            output.stderr = format!("{invocation} (exit {code:?}): {}", output.stderr);
        }
        // no exit code means killed by a signal, which is not a wrapper's exit status
        if code.is_some_and(|code| self.backend.wrapper_exit_codes().contains(&code)) {
            Err(output.stderr)
        } else {
            Ok(output)
        }
    }

    /// Wait until `sri` is `deployed` according to `myrmic cells status`, or no longer is.
    async fn wait_until_deployed(&self, sri: &str, deployed: bool) -> Result<(), Error> {
        let waited_for = if deployed {
            format!("SRI `{sri}` to show up in `cells status`")
        } else {
            format!("SRI `{sri}` to leave `cells status`")
        };
        // a failing `cells status` ends the wait with its error
        wait_for(DEFAULT_TIMEOUT, &waited_for, || async {
            match self.is_sri_deployed(sri).await {
                Ok(is_deployed) => (is_deployed == deployed).then_some(Ok(())),
                Err(err) => Some(Err(err)),
            }
        })
        .await?
    }
}

/// How long a `myrmic` call waits for the runtimes to answer before it gives up (its `--timeout`),
/// unless the shim sets another timeout ([`Myrmic::timeout`]). The CLI's own default, 500 ms, is
/// too short for a swarm across a VPN: a fresh session plus a reply through a router at about 30 ms
/// round trip don't always fit in it. A runtime that answers sooner ends the wait sooner, so a fast
/// swarm loses nothing.
pub const DEFAULT_CLI_TIMEOUT: Duration = Duration::from_secs(5);

/// `timeout` as the value of the CLI's `--timeout`
fn timeout_arg(timeout: Duration) -> String {
    format!("{}ms", timeout.as_millis())
}

/// `args` of a `myrmic` call, preceded by `attachment` (the shim's
/// [`overlay::Attachment::get_cli_args`], with which the CLI finds the runtimes) and `timeout` (its
/// `--timeout`, see [`timeout_arg`])
fn attached<'a>(attachment: &'a [String; 2], timeout: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut attached: Vec<&str> = attachment.iter().map(String::as_str).collect();
    attached.extend(["--timeout", timeout]);
    attached.extend(args);
    attached
}

/// `path` as a CLI argument; arguments are strings so the ssh backend can quote them
fn path_arg(path: &Path) -> &str {
    path.to_str()
        .unwrap_or_else(|| panic!("{} is not UTF-8", path.display()))
}

/// the runtime names in `myrmic runtimes list` output (`<name>\t<details>` per line)
fn parse_runtime_list(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(runtime, _)| runtime.trim().to_owned())
        .collect()
}

/// the app name from `myrmic deploy <app-spec>`'s `deploying app (name = <name>)` line
fn deployed_app_name(stderr: &str) -> String {
    stderr
        .lines()
        .find_map(|line| {
            line.strip_prefix(INFO_PREFIX)?
                .strip_prefix("deploying app (name = ")?
                .strip_suffix(')')
        })
        .unwrap_or_else(|| {
            panic!("`myrmic deploy` reported no app name; did the spec deploy any cells?\n{stderr}")
        })
        .to_owned()
}

/// the SRIs from `myrmic deploy <app-spec>`'s `deployed cell (sri = <sri>, …)` lines
fn deployed_sris(stderr: &str) -> Vec<String> {
    stderr
        .lines()
        .filter_map(|line| {
            let (sri, _) = line
                .strip_prefix(INFO_PREFIX)?
                .strip_prefix("deployed cell (sri = ")?
                .split_once(',')?;
            Some(sri.to_owned())
        })
        .collect()
}

/// the zid from `myrmic runtimes start -d`'s `runtime "<name>" ready (<zid>)` line; `None` if
/// there is no such line or it holds no valid zid
fn started_runtime_zid(stderr: &str, name: &str) -> Option<zenoh::config::ZenohId> {
    let ready = format!("runtime {name:?} ready (");
    stderr.lines().find_map(|line| {
        line.strip_prefix(INFO_PREFIX)?
            .strip_prefix(&ready)?
            .strip_suffix(')')?
            .parse()
            .ok()
    })
}

/// A runtime of `myrmic runtimes start` that isn't running: created by [`Myrmic::runtime`], or
/// returned when a [`RunningRt`] stops. It holds the options that `runtimes start` runs with, so
/// starting it again brings back the same runtime: the same name, and so the same zid.
///
/// The options belong to the runtime, not to the [`Myrmic`]: one shim can start a temporary runtime
/// and a persistent one.
///
/// It isn't `Clone`: it is the one handle of its runtime (see
/// [`crate::runtime`'s design notes](crate::runtime#one-handle-per-runtime)).
pub struct StoppedRt<B>
where
    B: MyrmicBackend,
{
    myrmic: Myrmic<B>,
    /// the runtime as a member of its overlay, which tells it its links at start
    ovl_member: overlay::Member,
    tags: Vec<String>,
    name: String,
    persistent: bool,
    telemetry: swarm_telemetry::TelemetryConfig,
    execution: sorg_common::ExecConfig,
    orchestration: swarm::OrchestrationConfig,
    /// `None`: the config doesn't name it, so `myrmic` needs no `test-hooks` feature
    replication_delay: Option<Duration>,
    /// The directory the runtime logs into ([`Self::get_log`]), created at its first start. The
    /// handle passes from state to state, so every run logs into the same file. It goes with the
    /// handle.
    log_dir: tokio::sync::OnceCell<TargetTempDir<B>>,
}

impl<B> StoppedRt<B>
where
    B: MyrmicBackend,
{
    /// `--tag` for each of `tags`; defaults to none
    pub fn tags(mut self, tags: &[&str]) -> Self {
        self.tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
        self
    }

    /// `--name`; defaults to a random UUID. Set a fixed name for a runtime that is started again
    /// under the same identity (restarts, rack hosts).
    pub fn name(mut self, name: &str) -> Self {
        name.clone_into(&mut self.name);
        self
    }

    /// Whether the runtime keeps its database across restarts; defaults to `false`, i.e. `--tmp` is
    /// passed. `--tmp` forces an in-memory database and overrides a configured `db.directory`, so a
    /// test that restarts a runtime and expects its data back has to turn it off. Temporary
    /// runtimes also don't leave database directories with random names under
    /// `$XDG_DATA_HOME/myrmic`.
    pub fn persistent(mut self, persistent: bool) -> Self {
        self.persistent = persistent;
        self
    }

    /// How the runtime exports its telemetry (logs, metrics, traces): where to, how often, how
    /// much; defaults to the runtime's own defaults. Its log directory and rotation are replaced
    /// at the start: the runtime logs into a file of this handle's ([`Self::get_log`]).
    pub fn telemetry(mut self, telemetry: swarm_telemetry::TelemetryConfig) -> Self {
        self.telemetry = telemetry;
        self
    }

    /// How the runtime runs its cells (mailbox batch size, event buffer size, fuel, ...); defaults
    /// to the runtime's own defaults. Set the runtime's name and tags with [`Self::name`] and
    /// [`Self::tags`], not here: the CLI replaces a name set here, and adds tags set here to the
    /// runtime's.
    pub fn execution(mut self, execution: sorg_common::ExecConfig) -> Self {
        self.execution = execution;
        self
    }

    /// How the runtime's orchestration works, e.g. how long it waits for a runtime to confirm a
    /// cell it was told to run; defaults to the runtime's own defaults. Any runtime of a swarm may
    /// lead the orchestration, so a swarm that needs a setting gives it to every runtime.
    ///
    /// A client that should see the orchestration give up has to wait at least as long itself (see
    /// [`Myrmic::timeout`] and [`crate::swarm::Swarm::sorg_query_timeout`]).
    pub fn orchestration(mut self, orchestration: swarm::OrchestrationConfig) -> Self {
        self.orchestration = orchestration;
        self
    }

    /// Hold back everything replication brings into the runtime by `delay`, so that its copies
    /// lag behind the other runtimes' while everything else travels without delay (see
    /// `replication_delay` in the db plugin's config); by default it holds back nothing.
    ///
    /// A test hook: only a `myrmic` built with the `test-hooks` feature has it, so starting the
    /// runtime panics if the binary lacks it (see the [crate docs](crate#test-hooks)).
    pub fn replication_delay(mut self, delay: Duration) -> Self {
        self.replication_delay = Some(delay);
        self
    }

    /// What the runtime logged so far, line by line: everything every run of it from this handle
    /// wrote into its log file, at the level its telemetry config sets. The file outlives the
    /// runtime, so after a kill it holds everything up to the kill. Reads the whole file on each
    /// call.
    pub async fn get_log(&self) -> Vec<String> {
        // a runtime that never started logged nothing
        let Some(log_dir) = self.log_dir.get() else {
            return vec![];
        };
        let path = log_dir.get_path().join(LOG_FILE);
        let path = path
            .to_str()
            .expect("the directory came from `mktemp` output, which is UTF-8");
        // `$1`: the file, missing until the runtime first logs something
        let read = r#"[ ! -e "$1" ] || cat "$1""#;
        let output = self
            .myrmic
            .run_program("sh", &["-c", read, "sh", path])
            .await;
        assert!(
            output.success,
            "failed to read the log of `{}`: {}",
            self.name, output.stderr
        );
        output.stdout.lines().map(str::to_owned).collect()
    }
}

impl<B> runtime::Stopped for StoppedRt<B>
where
    B: MyrmicBackend,
{
    type Error = Error;

    type Running = RunningRt<B>;

    /// run: myrmic runtimes start -d --name `name` [--tmp] [--tag `tag`...] `config`, where
    /// `config` holds what the overlay tells the runtime (the group it scouts on, the runtimes it
    /// connects to, the port it listens on), its telemetry, execution and orchestration settings,
    /// and its test hooks if it has any
    ///
    /// Returns once the runtime is ready: `runtimes start -d` only returns once cells can be placed
    /// on the runtime. Panics if the runtime has test hooks, but `myrmic` was built without them.
    async fn start(self) -> Result<RunningRt<B>, Error> {
        let log_dir = self
            .log_dir
            .get_or_init(|| TargetTempDir::create(&self.myrmic, "myrmic-runtime-logs"))
            .await;
        // one file, so that every run logs into it and it has a name known in advance
        let mut telemetry = self.telemetry.clone();
        telemetry.logs.directory = Some(log_dir.get_path().to_owned());
        telemetry.logs.rotation = swarm_telemetry::config::logs::Rotation::Never;
        // JSON is YAML, which `runtimes start` parses
        let mut config = serde_json::json!({
            "zenoh": self.ovl_member.get_zenoh_settings(),
            "telemetry": telemetry,
            "execution": self.execution,
            "orchestration": self.orchestration,
        });
        if let Some(delay) = self.replication_delay {
            config["db"] = serde_json::json!({
                (REPLICATION_DELAY_KEY): format!("{}us", delay.as_micros()),
            });
        }
        let config = config.to_string();
        // `runtimes start` reads its config before it daemonizes, so the file may go once the
        // start returns
        let config_dir = TargetTempDir::create(&self.myrmic, "myrmic-runtime-config").await;
        let config_path = config_dir.write("runtime.yaml", &config).await;
        let mut args = vec!["runtimes", "start", "-d", "--name", &self.name];
        if !self.persistent {
            args.push("--tmp");
        }
        for tag in &self.tags {
            args.extend(["--tag", tag]);
        }
        args.push(path_arg(&config_path));
        let output = match self.myrmic.run_local(&args).await {
            Err(Error::Cli { stderr })
                if self.replication_delay.is_some()
                    && stderr.contains(&format!("unknown field `{REPLICATION_DELAY_KEY}`")) =>
            {
                panic!(
                    "`{}` was built without the `test-hooks` feature, which the runtime's test hooks \
                 need: build it with `cargo build --bin myrmic --features swarm/test-hooks`",
                    self.myrmic.binary
                )
            }
            result => result?,
        };
        let Some(zid) = started_runtime_zid(&output.stderr, &self.name) else {
            // The daemon runs, but there is no RunningRt yet whose drop would delete it.
            let deleted = self.myrmic.delete_runtime(&self.name).await;
            panic!(
                "`myrmic runtimes start` reported no zid for `{}` (deleting it: {deleted:?})\n{}",
                self.name, output.stderr
            );
        };
        // a CLI runtime is a zenoh peer
        let ovl_up = self.ovl_member.come_up(zenoh::config::WhatAmI::Peer);
        Ok(RunningRt {
            delete_guard: DeleteGuard {
                myrmic: self.myrmic.clone(),
                name: self.name.clone(),
            },
            _ovl_up: ovl_up,
            stopped: self,
            zid,
        })
    }

    fn get_overlay_member(&self) -> &overlay::Member {
        &self.ovl_member
    }
}

/// Options for one `myrmic deploy` of a cell, created by [`Myrmic::cell`].
pub struct CellDeployBuilder<'a, B>
where
    B: MyrmicBackend,
{
    myrmic: &'a Myrmic<B>,
    cell: CellSpec<B>,
    srn: String,
    tags: &'a [&'a str],
    platforms: Option<&'a [PlatformFamily]>,
    init: Option<&'a [u8]>,
    policy: Option<RestartType>,
}

impl<'a, B> CellDeployBuilder<'a, B>
where
    B: MyrmicBackend,
{
    /// `--name`, the SRN the cell is deployed under; defaults to a random `e2e-<uuid>` (see
    /// [`DeployedCell::get_sri`])
    pub fn srn(mut self, srn: &str) -> Self {
        srn.clone_into(&mut self.srn);
        self
    }

    /// `--tag`s the runtime must carry; defaults to none
    pub fn tags(mut self, tags: &'a [&'a str]) -> Self {
        self.tags = tags;
        self
    }

    /// `--platform`: the platforms a cell crate is built for; defaults to the CLI's (`linux`)
    pub fn platforms(mut self, platforms: &'a [PlatformFamily]) -> Self {
        self.platforms = Some(platforms);
        self
    }

    /// `--init` with `--raw`: the arguments delivered as-is to the cell's `#[init]`, encoded in
    /// its codec (see [`Myrmic::send`]); defaults to none
    pub fn init(mut self, init: &'a [u8]) -> Self {
        self.init = Some(init);
        self
    }

    /// `--policy`: the cell's restart policy; defaults to the CLI's ([`RestartType::Never`])
    pub fn policy(mut self, policy: RestartType) -> Self {
        self.policy = Some(policy);
        self
    }

    /// run: myrmic deploy --name `srn` `cell` [--tag `tag`...] [--platform `platforms`]
    /// [--init `init` --raw] [--policy `policy`]
    ///
    /// Returns once the SRI shows up in `myrmic cells status`.
    pub async fn deploy(self) -> Result<DeployedCell<B>, Error> {
        let platforms = self.platforms.map(|platforms| {
            platforms
                .iter()
                .map(|platform| platform.name())
                .collect::<Vec<_>>()
                .join(",")
        });
        let init = self.init.map(hex::encode);
        let mut args = vec!["deploy", "--name", &self.srn, path_arg(self.cell.as_path())];
        for tag in self.tags {
            args.extend(["--tag", tag]);
        }
        if let Some(platforms) = &platforms {
            args.extend(["--platform", platforms.as_str()]);
        }
        if let Some(init) = &init {
            args.extend(["--init", init.as_str(), "--raw"]);
        }
        if let Some(policy) = self.policy {
            args.extend(["--policy", policy.spelling()]);
        }
        let output = self.myrmic.run(&args).await?;
        let sri = Sri::of_path(&self.srn)
            .expect("myrmic accepted an SRN that cannot be converted to an SRI")
            .to_string();
        self.myrmic.wait_until_deployed(&sri, true).await?;
        Ok(DeployedCell::new(
            self.myrmic.clone(),
            sri,
            Some(output.stderr),
        ))
    }
}

/// How long [`DebugListenerBuilder::start`] waits before it returns. The CLI doesn't report when
/// its subscriptions are in place (it prints `starting debug stream` before it even opens its
/// session), so the wait is a guess. Measured with [`crate::host::Local::myrmic_isolated`]: without
/// the wait, most runs missed a command sent right after the start; with 5 s, none did.
pub const DEBUG_LISTENER_SETTLE: Duration = Duration::from_secs(5);

/// Options for one `myrmic telemetry debug --json`, created by [`Myrmic::debug_listener`].
pub struct DebugListenerBuilder<'a, B> {
    myrmic: &'a Myrmic<B>,
    id: Option<String>,
    level: Option<String>,
}

impl<B> DebugListenerBuilder<'_, B>
where
    B: MyrmicBackend,
{
    /// `--id`: only entries of this cell (SRI or SRN); defaults to every cell
    pub fn id(mut self, id: &str) -> Self {
        self.id = Some(id.to_owned());
        self
    }

    /// `--level`: raise the cell log level on all connected nodes for as long as the listener
    /// lives. When the listener is dropped, the CLI restores the previous filter. By default the
    /// level isn't changed.
    pub fn level(mut self, level: &str) -> Self {
        self.level = Some(level.to_owned());
        self
    }

    /// run: myrmic telemetry debug --json [--id `id`] [--level `level`]
    ///
    /// Returns after [`DEBUG_LISTENER_SETTLE`], so the listener sees what happens after the return.
    /// Start it before whatever it should observe. The CLI keeps running for as long as the
    /// returned listener lives.
    pub async fn start(self) -> DebugListener {
        let mut args = vec!["telemetry", "debug", "--json"];
        if let Some(id) = &self.id {
            args.extend(["--id", id]);
        }
        if let Some(level) = &self.level {
            args.extend(["--level", level]);
        }
        let listener = DebugListener::spawn(self.myrmic, &args).await;
        tokio::time::sleep(DEBUG_LISTENER_SETTLE).await;
        listener
    }
}

/// A running runtime, started with `myrmic runtimes start` (see [`StoppedRt`]).
///
/// Dropping a `RunningRt` deletes the runtime, best effort, so cleanup also happens when the test
/// panics. This also happens after an explicit [`runtime::Running::delete`]; a runtime that is
/// already gone counts as deleted. Delete the runtime explicitly when the test checks what happens
/// after the delete.
///
/// The delete on drop is a guard of its own (`DeleteGuard`), not a `Drop` of this type, so that a
/// transition can hand out the stopped handle it holds instead of a copy (see
/// [`crate::runtime`'s design notes](crate::runtime#one-handle-per-runtime)).
pub struct RunningRt<B>
where
    B: MyrmicBackend,
{
    /// deletes the runtime when dropped; first, so the delete comes before the other fields go
    delete_guard: DeleteGuard<B>,
    /// records the runtime as running in its overlay while it exists; dropped after the
    /// runtime's delete, and before `stopped`, whose backend may hold the last handle to the
    /// runtime's host, which the overlay reads while it counts the runtime running
    _ovl_up: overlay::UpGuard,
    /// what it was started from, handed back when it stops
    stopped: StoppedRt<B>,
    zid: zenoh::config::ZenohId,
}

/// Deletes a running runtime when dropped, best effort (see [`RunningRt`]). A field of its own
/// rather than a `Drop` of [`RunningRt`]: that would keep a transition from moving the stopped
/// handle out of the running one.
struct DeleteGuard<B>
where
    B: MyrmicBackend,
{
    myrmic: Myrmic<B>,
    /// the runtime's name, as its stopped handle has it
    name: String,
}

impl<B> RunningRt<B>
where
    B: MyrmicBackend,
{
    /// the runtime name passed to `myrmic runtimes start --name`
    pub fn get_name(&self) -> &str {
        &self.stopped.name
    }

    /// What the runtime logged so far, line by line (see [`StoppedRt::get_log`])
    pub async fn get_log(&self) -> Vec<String> {
        self.stopped.get_log().await
    }

    /// End the runtime as a crash or a power loss would: it neither says goodbye to the swarm nor
    /// cleans up. Returns once the runtime is gone.
    ///
    /// run: myrmic runtimes delete --signal kill
    pub async fn kill(self) -> Result<StoppedRt<B>, Error> {
        self.stopped
            .myrmic
            .run_local(&["runtimes", "delete", "--signal", "kill", self.get_name()])
            .await?;
        Ok(self.into_stopped())
    }

    /// Turn the handle of a runtime that is already gone, e.g. because its host lost power, into a
    /// stopped one. Starting the result starts the same runtime again.
    ///
    /// Call it once the target is reachable again: it drops the running handle, and the drop runs
    /// `myrmic runtimes delete` on the target, which then finds nothing left to delete.
    pub fn mark_lost(self) -> StoppedRt<B> {
        self.into_stopped()
    }

    /// The stopped handle this one was started from, once the runtime is gone. Drops the rest in
    /// the order of a drop of the whole handle: the delete first, which finds nothing left to
    /// delete, then the overlay's record of the runtime as running.
    fn into_stopped(self) -> StoppedRt<B> {
        let RunningRt {
            delete_guard,
            _ovl_up: ovl_up,
            stopped,
            zid: _,
        } = self;
        drop(delete_guard);
        drop(ovl_up);
        stopped
    }

    /// Freeze the runtime, as a stalled machine would: it keeps its state and connections, but does
    /// nothing until [`Self::resume`], including timers and lease renewals. Sends `SIGSTOP` to the
    /// runtime's process.
    pub async fn pause(&self) -> Result<(), Error> {
        self.signal("-STOP").await
    }

    /// Let the runtime [`Self::pause`] froze run again: `SIGCONT` to its process.
    pub async fn resume(&self) -> Result<(), Error> {
        self.signal("-CONT").await
    }

    /// The most memory the runtime's process has held since it started, in bytes: the peak of its
    /// resident set (`VmHWM` in `/proc/<pid>/status`). The pages of files it maps count, the
    /// kernel's cache of the files it reads and writes doesn't.
    pub async fn get_peak_memory(&self) -> Result<u64, Error> {
        let pid = self.get_pid().await?;
        let status_file = format!("/proc/{pid}/status");
        let status = self
            .stopped
            .myrmic
            .run_program("cat", &[&status_file])
            .await;
        assert!(
            status.success,
            "failed to read the status of `{}`: {}",
            self.get_name(),
            status.stderr
        );
        Ok(parse_peak_memory(&status.stdout))
    }

    /// Send `signal` to the runtime's process on the target.
    async fn signal(&self, signal: &str) -> Result<(), Error> {
        let pid = self.get_pid().await?;
        let killed = self
            .stopped
            .myrmic
            .run_program("kill", &[signal, &pid])
            .await;
        assert!(
            killed.success,
            "failed to send {signal} to `{}`: {}",
            self.get_name(),
            killed.stderr
        );
        Ok(())
    }

    /// The pid of the runtime's process on the target. It comes from `myrmic runtimes list`, so
    /// this works on every backend.
    async fn get_pid(&self) -> Result<String, Error> {
        let name = self.get_name();
        let output = self
            .stopped
            .myrmic
            .run_local(&["runtimes", "list", name])
            .await?;
        // `<name>\trunning\tpid=<pid>`
        let pid = output
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{name}\trunning\tpid=")))
            .unwrap_or_else(|| {
                panic!(
                    "`runtimes list` shows no running `{name}`: {}",
                    output.stdout
                )
            });
        Ok(pid.to_owned())
    }
}

/// the peak resident set in a process's `/proc/<pid>/status`, in bytes
fn parse_peak_memory(status: &str) -> u64 {
    // `VmHWM:\t  123456 kB`
    let kib = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.trim().strip_suffix(" kB"))
        .unwrap_or_else(|| panic!("a process's status has its peak resident set: {status}"));
    let kib: u64 = kib
        .parse()
        .unwrap_or_else(|err| panic!("`VmHWM` is a number of kB, not `{kib}`: {err}"));
    kib * 1024
}

impl<S> RunningRt<Docker<S>> {
    /// the host the runtime runs on, e.g. for its network's faults
    pub fn get_host(&self) -> &host::Docker<S> {
        self.stopped.myrmic.get_backend().get_host()
    }
}

impl<B> runtime::Running for RunningRt<B>
where
    B: MyrmicBackend,
{
    type Error = Error;

    type Stopped = StoppedRt<B>;

    /// the zenoh id the runtime runs under; kept across restarts under the same name
    fn get_zid(&self) -> zenoh::config::ZenohId {
        self.zid
    }

    /// run: myrmic runtimes delete; returns once the runtime has exited
    async fn delete(self) -> Result<StoppedRt<B>, Error> {
        self.stopped.myrmic.delete_runtime(self.get_name()).await?;
        Ok(self.into_stopped())
    }
}

impl<B> Drop for DeleteGuard<B>
where
    B: MyrmicBackend,
{
    fn drop(&mut self) {
        let name = &self.name;
        match self
            .myrmic
            .run_local_blocking(&["runtimes", "delete", name])
        {
            Ok(output) if output.success || already_gone(&output.stderr, &RUNTIME_GONE) => {}
            Ok(output) => eprintln!(
                "Runtime drop-guard: failed to delete runtime `{name}`: {}",
                output.stderr
            ),
            Err(err) => {
                eprintln!(
                    "Runtime drop-guard: failed to run the delete of runtime `{name}`: {err}"
                );
            }
        }
    }
}
