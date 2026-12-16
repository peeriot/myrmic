//! What CLI runtimes log, read from the files they log into.
//!
//! Every CLI runtime the framework starts logs into a file of its own on its host, one JSON object
//! per line: a [`Handle`] says where, and the runtime's handle hands one out
//! ([`crate::myrmic::StoppedRt::get_log`], in either state). Every run of the runtime from one
//! handle logs into the same file, and the file outlives the runtime: after a kill, it holds
//! everything up to the kill. The files depend neither on the network nor on the db, so they also
//! hold what a runtime logged while it was cut off or frozen.
//!
//! A test that waits for what the runtimes log from now on follows their logs with a [`Cursor`],
//! which hands out each new [`Line`] once, ordered by the time each runtime's clock gave it: the
//! order the lines were logged, unless the hosts' clocks differ (e.g. after
//! [`crate::host::Docker::skew_clock`]). Besides what every line has, a line carries the fields its
//! log call added ([`Line::get_field`]). A cell's lines carry the cell's SRI (`sri`), so a test
//! follows a cell by the lines with its SRI, in whichever runtime's log they are.
//!
//! ```ignore
//! let mut cursor = log::Cursor::start([a.get_log(), b.get_log()]).await;
//! cell.send("inc", None).await?;
//! let line = cursor.get_next_timeout(Duration::from_secs(10)).await; // the next line of `a` or `b`
//! let sri: Result<String, log::FieldError> = line.unwrap().get_field("sri");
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

/// A position in the lines of one or more runtimes' logs, merged by the time each runtime's clock
/// gave them: it hands out every line logged after it started, once. See [the module docs](self).
pub struct Cursor<B>
where
    B: MyrmicBackend,
{
    /// each log, with how many of its bytes were read: always up to the end of a line
    logs: Vec<(Handle<B>, usize)>,
    /// lines read but not handed out yet, oldest first
    pending: VecDeque<Line>,
}

/// A line a runtime logged: what every line has, and the fields its log call added
/// ([`Self::get_field`]).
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
    /// the line's other fields, by name
    fields: serde_json::Map<String, serde_json::Value>,
}

/// Why [`Line::get_field`] has no value.
#[derive(Debug, thiserror::Error)]
pub enum FieldError {
    /// the line has no field of that name
    #[error("the line has no field `{0}`")]
    Missing(String),
    /// the line has the field, but its value isn't of the type asked for
    #[error("the line's field `{name}` is of another type: {source}")]
    WrongType {
        name: String,
        source: serde_json::Error,
    },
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

    /// Every line the runtime logged so far, in order, as it wrote it, but for a line it is still
    /// writing. Empty before its first start. Reads the whole file on each call.
    pub async fn get_lines(&self) -> Vec<String> {
        self.get_complete_text_from(0)
            .await
            .split_terminator('\n')
            .map(str::to_owned)
            .collect()
    }

    /// The text of the log from byte `offset` on, up to the end of its last complete line: empty,
    /// or ending in `\n`. Transfers only what comes after `offset`. Panics if the log has fewer
    /// than `offset` bytes: it only grows.
    async fn get_complete_text_from(&self, offset: usize) -> String {
        // a runtime that never started logged nothing
        let Some(dir) = self.dir.get() else {
            assert_eq!(offset, 0, "the log of `{}` has no file", self.runtime);
            return String::new();
        };
        let path = dir.get_path().join(LOG_FILE);
        let path = path
            .to_str()
            .expect("the directory came from `mktemp` output, which is UTF-8");
        // `$1`: the file, missing until the runtime first logs something; `$2`: the offset
        let read = r#"
            size=0
            [ ! -e "$1" ] || size=$(wc -c < "$1")
            [ "$size" -ge "$2" ] || { echo "it shrank from $2 to $size bytes" >&2; exit 1; }
            [ "$size" -eq "$2" ] || tail -c "+$(($2 + 1))" "$1"
        "#;
        let mut output = self
            .myrmic
            .run_program("sh", &["-c", read, "sh", path, &offset.to_string()])
            .await;
        assert!(
            output.success,
            "failed to read the log of `{}`: {}",
            self.runtime, output.stderr
        );
        // the runtime may be writing its last line: only a line that ends in `\n` is complete
        let complete = output.stdout.rfind('\n').map_or(0, |end| end + 1);
        output.stdout.truncate(complete);
        output.stdout
    }
}

/// Create the directory the runtime `runtime` that `myrmic` starts logs into: in the directory
/// [`crate::KEPT_LOGS_DIR`] names, if it names one, else a temporary one.
pub(super) async fn create_dir<B: MyrmicBackend>(
    myrmic: &Myrmic<B>,
    runtime: &str,
) -> TargetTempDir<B> {
    match crate::get_kept_logs_dir() {
        Some(test_dir) => TargetTempDir::create_kept(myrmic, &test_dir, runtime).await,
        None => TargetTempDir::create(myrmic, "myrmic-runtime-logs").await,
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
            let read = log.get_complete_text_from(0).await.len();
            followed.push((log, read));
        }
        Self {
            logs: followed,
            pending: VecDeque::new(),
        }
    }

    /// the next line within `timeout`, or `None` if none comes. A line already read comes at once,
    /// even with no time left.
    pub async fn get_next_timeout(&mut self, timeout: Duration) -> Option<Line> {
        let deadline = Instant::now() + timeout;
        // Each read takes all that is new in every log, so the lines of one read are handed out
        // before the next: a read per line falls behind busy logs.
        if self.pending.is_empty() {
            self.read_new_lines().await;
        }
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
            let text = log.get_complete_text_from(*read).await;
            *read += text.len();
            new.extend(text.split_terminator('\n').map(parse_line));
        }
        // the lines of each log are in order already, but not those of several
        new.sort_by_key(|line| line.time);
        self.pending.extend(new);
    }
}

impl Line {
    /// The field `name` that the line's log call added, e.g. `sri` on a cell's lines, as a `T`.
    /// A field logged with `%` or `?` is text, so it is read as a `String`.
    pub fn get_field<T>(&self, name: &str) -> Result<T, FieldError>
    where
        T: serde::de::DeserializeOwned,
    {
        let value = self
            .fields
            .get(name)
            .ok_or_else(|| FieldError::Missing(name.to_owned()))?;
        T::deserialize(value).map_err(|source| FieldError::WrongType {
            name: name.to_owned(),
            source,
        })
    }
}

/// `line` of a runtime's log. Panics if it isn't a log line as the runtimes write them: the
/// framework starts them logging JSON.
fn parse_line(line: &str) -> Line {
    let mut fields: serde_json::Map<String, serde_json::Value> = serde_json::from_str(line)
        .unwrap_or_else(|err| {
            panic!("a runtime logged a line that isn't a JSON object ({err}): {line}")
        });
    let timestamp = take_given_text(&mut fields, "timestamp", line);
    let time = humantime::parse_rfc3339(&timestamp)
        .unwrap_or_else(|err| panic!("a log line's timestamp isn't RFC 3339 ({err}): {line}"));
    let level = take_given_text(&mut fields, "level", line);
    let level = level
        .parse()
        .unwrap_or_else(|err| panic!("a log line's level `{level}` is no level ({err}): {line}"));
    let target = take_given_text(&mut fields, "target", line);
    // an event logged with fields only has none
    let message = take_text(&mut fields, "message", line);
    Line {
        time,
        level,
        target,
        message,
        fields,
    }
}

/// Take the field `name` that every line of the runtimes has out of `fields`, those of `line`.
fn take_given_text(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    line: &str,
) -> String {
    take_text(fields, name, line).unwrap_or_else(|| panic!("a log line has no `{name}`: {line}"))
}

/// Take the field `name`, which is text if `line` has it, out of `fields`, those of `line`.
fn take_text(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    name: &str,
    line: &str,
) -> Option<String> {
    match fields.remove(name) {
        Some(serde_json::Value::String(text)) => Some(text),
        Some(other) => panic!("a log line's `{name}` is no text but {other}: {line}"),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use anyhow::Context;

    use super::*;
    use crate::{host, overlay::MulticastGroup};

    /// a line as a runtime's JSON appender writes it, logging `message`
    fn json_line(message: &str) -> String {
        format!(
            r#"{{"timestamp":"2026-12-08T10:00:00Z","level":"INFO","target":"test","message":"{message}"}}"#
        )
    }

    /// Bug reproduction and regression test: a cursor that started while the runtime was writing
    /// a line counted the half line as read, so it never handed the line out once complete.
    #[tokio::test]
    async fn a_line_read_half_written_is_handed_out_once_complete() -> anyhow::Result<()> {
        let myrmic = host::Local.myrmic_isolated(&MulticastGroup::new_local());
        let dir = TargetTempDir::create(&myrmic, "log-test").await;
        let (first, second) = (json_line("first"), json_line("second"));
        dir.write(LOG_FILE, &format!("{first}\n{}", &second[..10]))
            .await;
        let log = Handle::new(
            myrmic,
            Arc::new(OnceCell::new_with(Some(dir))),
            "test".to_owned(),
        );
        let mut cursor = Cursor::start([log.clone()]).await;

        let dir = log.dir.get().context("the log has its directory")?;
        dir.write(LOG_FILE, &format!("{first}\n{second}\n")).await;
        let line = cursor
            .get_next_timeout(Duration::from_secs(1))
            .await
            .context("the completed line wasn't handed out")?;
        assert_eq!(line.message.as_deref(), Some("second"));
        Ok(())
    }
}
