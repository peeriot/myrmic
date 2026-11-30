//! What CLI runtimes log, read from the files they log into.
//!
//! Every runtime the framework starts logs into a file of its own on its host, one JSON object per
//! line: a [`Handle`] says where, and the runtime's handle hands one out
//! ([`crate::myrmic::StoppedRt::get_log`], in either state). Every run of the runtime from one
//! handle logs into the same file, and the file outlives the runtime: after a kill, it holds
//! everything up to the kill. The files depend neither on the network nor on the db, so they also
//! hold what a runtime logged while it was cut off or frozen.
//!
//! A test that waits for what the runtimes log from now on follows their logs with a [`Cursor`],
//! which hands out each new [`Line`] once, in the order the lines were logged. A cell's lines carry
//! the cell's SRI ([`Line::sri`]), so a test follows a cell by the lines with its SRI, in whichever
//! runtime's log they are.
//!
//! ```ignore
//! let mut cursor = log::Cursor::start([a.get_log(), b.get_log()]).await;
//! cell.send("inc", None).await?;
//! let line = cursor.get_next_timeout(Duration::from_secs(10)).await; // the next line of `a` or `b`
//! ```

use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use tokio::sync::OnceCell;

use crate::myrmic::{Myrmic, MyrmicBackend, cell::TargetTempDir};

/// The file a runtime logs into in its log directory: the CLI's log appender names it
/// `runtime.log` when it never rotates it.
const LOG_FILE: &str = "runtime.log";

/// How often a [`Cursor`] reads its logs again while it waits for a line.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Where a CLI runtime logs: its log file, on its host. It reads the file independently of the
/// runtime handle's state, so a test can keep one while the handle moves through starts and stops,
/// and it keeps the file as long as it lives.
#[derive(Clone)]
pub struct Handle<B>
where
    B: MyrmicBackend,
{
    myrmic: Myrmic<B>,
    /// the runtime's log directory, created at its first start
    dir: Arc<OnceCell<TargetTempDir<B>>>,
    /// the runtime's name, for messages
    runtime: String,
}

/// A position in the lines of one or more runtimes' logs, merged in the order the lines were
/// logged: it hands out every line logged after it started, once. See [the module docs](self).
pub struct Cursor<B>
where
    B: MyrmicBackend,
{
    /// each log, with how many of its lines were read
    logs: Vec<(Handle<B>, usize)>,
    /// lines read but not handed out yet, oldest first
    pending: VecDeque<Line>,
}

/// A line a runtime logged: the fields a test reads of it. A runtime's lines have more (where in
/// the code, the thread, each log call's own fields); one of those gets a field here once a test
/// needs it.
pub struct Line {
    /// when the runtime logged it, by the runtime's clock
    pub time: SystemTime,
    /// how severe it is (`ERROR` .. `TRACE`)
    pub level: tracing::Level,
    /// where in the runtime it was logged, e.g. `sorg_execution::wasm::host_functions::logging`
    /// for a cell's line
    pub target: String,
    /// what was logged; `None` for an event of fields only
    pub message: Option<String>,
    /// the SRI of the cell that logged it, for a cell's line
    pub sri: Option<String>,
}

impl<B> Handle<B>
where
    B: MyrmicBackend,
{
    /// the log in `dir`, of the runtime `runtime` that `myrmic` starts
    pub(super) fn new(
        myrmic: Myrmic<B>,
        dir: Arc<OnceCell<TargetTempDir<B>>>,
        runtime: String,
    ) -> Self {
        Self {
            myrmic,
            dir,
            runtime,
        }
    }

    /// Every line the runtime logged so far, in order, as it wrote it. Empty before its first
    /// start. Reads the whole file on each call.
    pub async fn get_lines(&self) -> Vec<String> {
        // a runtime that never started logged nothing
        let Some(dir) = self.dir.get() else {
            return vec![];
        };
        let path = dir.get_path().join(LOG_FILE);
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
            self.runtime, output.stderr
        );
        output.stdout.lines().map(str::to_owned).collect()
    }
}

impl<B> Cursor<B>
where
    B: MyrmicBackend,
{
    /// A cursor at the end of `logs`: it hands out what they log from now on, not what they logged
    /// before.
    pub async fn start(logs: impl IntoIterator<Item = Handle<B>>) -> Self {
        let mut followed = vec![];
        for log in logs {
            let read = log.get_lines().await.len();
            followed.push((log, read));
        }
        Self {
            logs: followed,
            pending: VecDeque::new(),
        }
    }

    /// the next line within `timeout`, or `None` if none comes
    pub async fn get_next_timeout(&mut self, timeout: Duration) -> Option<Line> {
        let deadline = Instant::now() + timeout;
        self.read_new_lines().await;
        while self.pending.is_empty() && Instant::now() < deadline {
            tokio::time::sleep(POLL_INTERVAL).await;
            self.read_new_lines().await;
        }
        self.pending.pop_front()
    }

    /// Read what the runtimes logged since the last read, and queue it in the order it was logged.
    async fn read_new_lines(&mut self) {
        let mut new = vec![];
        for (log, read) in &mut self.logs {
            let lines = log.get_lines().await;
            assert!(
                lines.len() >= *read,
                "the log of `{}` shrank from {read} to {} lines",
                log.runtime,
                lines.len()
            );
            new.extend(lines[*read..].iter().map(|line| parse_line(line)));
            *read = lines.len();
        }
        // the lines of each log are in order already, but not those of several
        new.sort_by_key(|line| line.time);
        self.pending.extend(new);
    }
}

/// `line` of a runtime's log. Panics if it isn't a log line as the runtimes write them: the
/// framework starts them logging JSON.
fn parse_line(line: &str) -> Line {
    let entry: serde_json::Value = serde_json::from_str(line)
        .unwrap_or_else(|err| panic!("a runtime logged a line that isn't JSON ({err}): {line}"));
    // a field that is text if the line has it
    let get_text = |name: &str| match &entry[name] {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Null => None,
        other => panic!("a log line's `{name}` is no text but {other}: {line}"),
    };
    // a field every line has
    let get_given_text =
        |name: &str| get_text(name).unwrap_or_else(|| panic!("a log line has no `{name}`: {line}"));
    let timestamp = get_given_text("timestamp");
    let time = humantime::parse_rfc3339(&timestamp)
        .unwrap_or_else(|err| panic!("a log line's timestamp isn't RFC 3339 ({err}): {line}"));
    let level = get_given_text("level");
    let level = level
        .parse()
        .unwrap_or_else(|err| panic!("a log line's level `{level}` is no level ({err}): {line}"));
    Line {
        time,
        level,
        target: get_given_text("target"),
        // an event logged with fields only has none
        message: get_text("message"),
        // only a cell's lines have one
        sri: get_text("sri"),
    }
}
