use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::args::Ctx;
use crate::pid::*;

#[derive(clap::Parser)]
pub struct Delete {
    /// Directory holding runtime PID files, or a single PID file.
    ///
    /// Defaults to `$XDG_RUNTIME_DIR/myrmic/` when that directory exists (the
    /// per-user runtime tmpfs under systemd), otherwise
    /// `<tempdir>/myrmic-<user>/`.
    #[clap(long = "pid-path")]
    pub pid_path: Option<PathBuf>,

    #[clap(short = 'y')]
    pub yes: bool,

    /// Signal sent to the runtime.
    ///
    /// `term` lets the runtime shut down: it says goodbye to the swarm and
    /// cleans up. `kill` ends it abruptly, as a crash or power loss would.
    #[clap(long, value_enum, default_value_t = Signal::Term)]
    pub signal: Signal,

    /// Name of this runtime instance.
    /// Must be unique among runtimes sharing the same pid directory.
    #[clap(num_args = 1, value_delimiter = ' ')]
    pub name: Vec<String>,
}

/// The signals [`Delete`] can send: both end the runtime, so the delete can
/// wait for it to exit.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Signal {
    /// SIGTERM
    Term,
    /// SIGKILL
    Kill,
}

impl Signal {
    fn number(self) -> libc::c_int {
        match self {
            Self::Term => libc::SIGTERM,
            Self::Kill => libc::SIGKILL,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Term => "SIGTERM",
            Self::Kill => "SIGKILL",
        }
    }
}

pub fn handle(ctx: &Ctx, cmd: Delete) -> anyhow::Result<()> {
    let Delete {
        pid_path,
        yes: _,
        signal,
        name: mut names,
    } = cmd;

    let pid_path = pid_path.unwrap_or_else(|| default_pid_dir(super::DEFAULT_PID_DIR));

    if names.is_empty() {
        names.push(super::implicit_runtime_name(&pid_path)?);
    }

    names
        .iter()
        .try_for_each(|name| super::validate_runtime_name(name))?;

    let Some(mut all_pids) = super::discover_pids(&pid_path)? else {
        anyhow::bail!("no runtimes at {}", pid_path.display());
    };

    // A name that fails does not keep the others from being stopped. The caller
    // reports the error returned here, so report the ones before it.
    let mut failure = None;
    for name in &names {
        let position = all_pids
            .iter()
            .position(|pid| pid.file_stem() == name.as_str());

        let result = match position {
            Some(position) => stop(ctx, &all_pids.swap_remove(position), signal),
            None => Err(anyhow::anyhow!(
                "no runtime {name:?} found in {}",
                pid_path.display()
            )),
        };

        if let Err(err) = result
            && let Some(previous) = failure.replace(err)
        {
            crate::error!(ctx, "{}", crate::format_error(&previous));
        }
    }

    failure.map_or(Ok(()), Err)
}

/// Signal a runtime and wait for it to exit, or remove the PID file of one that
/// is already gone.
fn stop(ctx: &Ctx, pid: &Pid, signal: Signal) -> anyhow::Result<()> {
    match pid.send_signal(signal.number())? {
        SignalOutcome::Sent(p) => {
            crate::info!(
                ctx,
                "sent {} to runtime {:?} (pid {p})",
                signal.name(),
                pid.file_stem()
            );
            wait_for_exit(pid, p)?;
        }
        SignalOutcome::Unreachable => {
            anyhow::bail!(
                "runtime {:?} is running in another pid namespace; stop it from there",
                pid.file_stem()
            );
        }
        SignalOutcome::Stale => {
            crate::warn!(
                ctx,
                "runtime {:?} is not running; removing stale pid file {}",
                pid.file_stem(),
                pid.path.display()
            );
            if let Err(err) = pid.remove() {
                crate::warn!(
                    ctx,
                    "failed to remove stale pid file {}: {err}",
                    pid.path.display()
                );
            }
        }
        SignalOutcome::NotFound => {
            anyhow::bail!(
                "no runtime {:?} (pid file {} not found)",
                pid.file_stem(),
                pid.path.display()
            );
        }
    }

    Ok(())
}

/// Wait for a signalled runtime's process to exit, then remove its PID file.
///
/// Waits on the process, not on the lock: the process may still be releasing
/// resources after it drops the PID file lock. SIGKILL, or SIGTERM before the
/// shutdown handler is installed, can leave a stale PID file behind.
fn wait_for_exit(pid: &Pid, process: libc::pid_t) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while process_is_alive(process) {
        if Instant::now() >= deadline {
            anyhow::bail!(
                "runtime {:?} (pid {process}) did not stop within 10 seconds",
                pid.file_stem()
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    match pid.status() {
        PidStatus::Stale => pid.remove(),
        // Removed on shutdown, or taken over by a runtime started since.
        PidStatus::Absent | PidStatus::Running(_) | PidStatus::Unreachable => Ok(()),
    }
}
