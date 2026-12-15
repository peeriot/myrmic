//! The structs defining the configuration of the exec plugin live in common, since they also need to be known to
//! the orchestration plugins (they need to know about exec plugin presence and configuration from the info provided
//! by the plugin system).

use std::time::Duration;

use cell_protocol::{AttemptLimits, DEFAULT_MAX_DELIVERY_ATTEMPTS, DEFAULT_MAX_TEMPORARY_ATTEMPTS};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::CapabilityTag;

const DEFAULT_INIT_TIMEOUT: Duration = Duration::from_secs(10); // same as zenoh's default
const DEFAULT_FUEL: u64 = 1_000_000_000;
const DEFAULT_CELL_MEMORY: u64 = 16 * 1024 * 1024;
// Tried at 1_000_000 on 2026-09-01 (a2213793) chasing the ~1.4-7ms dispatch
// wall around 13µs handlers, on the theory that yields every ~1000 operators
// cost a run-queue turn each. Run 33463140540 came back identical to the
// 1000-interval run at every load, so fuel yields are not where that time
// goes; reverted.
const DEFAULT_FUEL_YIELD_INTERVAL: u64 = 1000;
// Best-effort backstop; promptness comes from the mailbox event subscription.
const DEFAULT_MAILBOX_POLL_INTERVAL: Duration = Duration::from_secs(5);
// 8 until 2026-08-29: with the multi-round-trip mailbox transactions of the
// time, per-event db cost dominated and batching measurably did not amortize
// (rack run 33182700124 — batch duration grew with batch size). The one-shot
// mailbox ops changed that: a poll now costs two zenoh queries however many
// entries it returns, so a deeper batch amortizes the poll instead of
// stretching it, and 8 hard-capped a saturated fan-in cell at ~8 events per
// ~5 ms cycle.
const DEFAULT_MAILBOX_BATCH_SIZE: usize = 64;
const DEFAULT_EVENT_BUFFER_SIZE: usize = 10;

/// The exec plugin's configuration, as the `execution` section of a runtime's config file has
/// it: a field the file leaves out takes its default. The durations are kept in the file's units
/// (seconds, milliseconds), which their getters and setters convert. A default above its maximum
/// is rejected on every way in, so deserializing checks the limits too.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, remote = "Self")]
pub struct Config {
    name: Option<String>,
    #[serde(alias = "max_fuel_per_handler")]
    runner_fuel: Option<u64>,
    runner_fuel_max: Option<u64>,
    cell_memory: Option<u64>,
    cell_memory_max: Option<u64>,
    fuel_yield_interval: Option<u64>,
    init_timeout_secs: Option<f64>,
    mailbox_poll_interval_ms: Option<u64>,
    mailbox_batch_size: Option<usize>,
    max_delivery_attempts: Option<u32>,
    max_temporary_attempts: Option<u32>,
    event_buffer_size: Option<usize>,
    tags: Vec<CapabilityTag>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: None,
            runner_fuel: Some(DEFAULT_FUEL),
            runner_fuel_max: None,
            cell_memory: Some(DEFAULT_CELL_MEMORY),
            cell_memory_max: None,
            fuel_yield_interval: Some(DEFAULT_FUEL_YIELD_INTERVAL),
            init_timeout_secs: None,
            mailbox_poll_interval_ms: Some(millis(DEFAULT_MAILBOX_POLL_INTERVAL)),
            mailbox_batch_size: Some(DEFAULT_MAILBOX_BATCH_SIZE),
            max_delivery_attempts: Some(DEFAULT_MAX_DELIVERY_ATTEMPTS),
            max_temporary_attempts: None,
            event_buffer_size: Some(DEFAULT_EVENT_BUFFER_SIZE),
            tags: vec![],
        }
    }
}

impl Serialize for Config {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for Config {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let config = Self::deserialize(deserializer)?;
        config.check_limits().map_err(D::Error::custom)?;

        Ok(config)
    }
}

impl Config {
    fn check_limits(&self) -> Result<(), String> {
        if self.runner_fuel() > self.runner_fuel_max() {
            return Err(format!(
                "execution.runner_fuel ({}) exceeds execution.runner_fuel_max ({})",
                self.runner_fuel(),
                self.runner_fuel_max()
            ));
        }
        if self.cell_memory() > self.cell_memory_max() {
            return Err(format!(
                "execution.cell_memory ({}) exceeds execution.cell_memory_max ({})",
                self.cell_memory(),
                self.cell_memory_max()
            ));
        }

        Ok(())
    }

    pub fn set_capability_tags(&mut self, tags: Vec<CapabilityTag>) -> &mut Self {
        self.tags = tags;
        self
    }

    pub fn set_runner_fuel(&mut self, fuel: u64) -> &mut Self {
        self.runner_fuel = Some(fuel);
        self
    }

    pub fn set_runner_fuel_max(&mut self, fuel: u64) -> &mut Self {
        self.runner_fuel_max = Some(fuel);
        self
    }

    pub fn set_cell_memory(&mut self, bytes: u64) -> &mut Self {
        self.cell_memory = Some(bytes);
        self
    }

    pub fn set_cell_memory_max(&mut self, bytes: u64) -> &mut Self {
        self.cell_memory_max = Some(bytes);
        self
    }

    pub fn set_fuel_yield_interval(&mut self, interval: u64) -> &mut Self {
        self.fuel_yield_interval = Some(interval);
        self
    }

    pub fn set_init_timeout(&mut self, init_timeout: Duration) -> &mut Self {
        self.init_timeout_secs = Some(init_timeout.as_secs_f64());
        self
    }

    pub fn set_mailbox_poll_interval(&mut self, interval: Duration) -> &mut Self {
        self.mailbox_poll_interval_ms = Some(millis(interval));
        self
    }

    pub fn set_mailbox_batch_size(&mut self, size: usize) -> &mut Self {
        self.mailbox_batch_size = Some(size);
        self
    }

    /// Sets how often a failing message is delivered before it is dead-lettered
    /// (`0` = unlimited).
    pub fn set_max_delivery_attempts(&mut self, attempts: u32) -> &mut Self {
        self.max_delivery_attempts = Some(attempts);
        self
    }

    /// Sets how often a message may fail temporarily, as on a conflict (`0` = unlimited).
    pub fn set_max_temporary_attempts(&mut self, attempts: u32) -> &mut Self {
        self.max_temporary_attempts = Some(attempts);
        self
    }

    pub fn set_event_buffer_size(&mut self, size: usize) -> &mut Self {
        self.event_buffer_size = Some(size);
        self
    }

    pub fn set_name(&mut self, name: String) -> &mut Self {
        self.name = Some(name);
        self
    }

    #[must_use]
    pub fn capability_tags(&self) -> &[CapabilityTag] {
        &self.tags
    }

    pub fn take_capability_tags(&mut self) -> Vec<CapabilityTag> {
        std::mem::take(&mut self.tags)
    }

    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    #[must_use]
    pub fn init_timeout(&self) -> Duration {
        self.init_timeout_secs
            .map_or(DEFAULT_INIT_TIMEOUT, Duration::from_secs_f64)
    }

    #[must_use]
    pub fn runner_fuel(&self) -> u64 {
        self.runner_fuel.unwrap_or(DEFAULT_FUEL)
    }

    #[must_use]
    pub fn runner_fuel_max(&self) -> u64 {
        self.runner_fuel_max.unwrap_or_else(|| self.runner_fuel())
    }

    #[must_use]
    pub fn cell_memory(&self) -> u64 {
        self.cell_memory.unwrap_or(DEFAULT_CELL_MEMORY)
    }

    #[must_use]
    pub fn cell_memory_max(&self) -> u64 {
        self.cell_memory_max.unwrap_or_else(|| self.cell_memory())
    }

    #[must_use]
    pub fn fuel_yield_interval(&self) -> u64 {
        self.fuel_yield_interval
            .unwrap_or(DEFAULT_FUEL_YIELD_INTERVAL)
    }

    #[must_use]
    pub fn mailbox_poll_interval(&self) -> Duration {
        self.mailbox_poll_interval_ms
            .map_or(DEFAULT_MAILBOX_POLL_INTERVAL, Duration::from_millis)
    }

    #[must_use]
    pub fn mailbox_batch_size(&self) -> usize {
        self.mailbox_batch_size
            .unwrap_or(DEFAULT_MAILBOX_BATCH_SIZE)
    }

    #[must_use]
    pub fn max_delivery_attempts(&self) -> u32 {
        self.max_delivery_attempts
            .unwrap_or(DEFAULT_MAX_DELIVERY_ATTEMPTS)
    }

    /// Both retry bounds.
    ///
    /// Unset, the temporary one is [`DEFAULT_MAX_TEMPORARY_ATTEMPTS`], or unlimited when the
    /// delivery bound is.
    #[must_use]
    pub fn attempt_limits(&self) -> AttemptLimits {
        AttemptLimits {
            delivery: self.max_delivery_attempts(),
            temporary: self.max_temporary_attempts.unwrap_or(
                if self.max_delivery_attempts() == 0 {
                    0
                } else {
                    DEFAULT_MAX_TEMPORARY_ATTEMPTS
                },
            ),
        }
    }

    #[must_use]
    pub fn event_buffer_size(&self) -> usize {
        self.event_buffer_size.unwrap_or(DEFAULT_EVENT_BUFFER_SIZE)
    }
}

/// `duration` in whole milliseconds, as the config file has it
fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).expect("a config duration's milliseconds fit a u64")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::json;

    use super::{Config, DEFAULT_EVENT_BUFFER_SIZE};
    use crate::CapabilityTag;

    /// A config file's `execution` section reads into its settings, durations in the file's units,
    /// and what it leaves out takes the default.
    #[test]
    fn a_config_file_section_reads_into_its_settings() -> serde_json::Result<()> {
        let section = serde_json::json!({
            "init_timeout_secs": 1.5,
            "mailbox_poll_interval_ms": 250,
            "mailbox_batch_size": 32,
            "tags": ["gpu"],
        });

        let config: Config = serde_json::from_value(section)?;

        assert_eq!(config.init_timeout(), Duration::from_millis(1500));
        assert_eq!(config.mailbox_poll_interval(), Duration::from_millis(250));
        assert_eq!(config.mailbox_batch_size(), 32);
        assert_eq!(config.capability_tags(), [CapabilityTag::new("gpu")]);
        assert_eq!(config.event_buffer_size(), DEFAULT_EVENT_BUFFER_SIZE);
        Ok(())
    }

    /// A config written out reads back the same: writing and reading use one format.
    #[test]
    fn a_config_reads_back_what_it_writes() -> serde_json::Result<()> {
        let mut config = Config::default();
        config
            .set_init_timeout(Duration::from_millis(1500))
            .set_mailbox_poll_interval(Duration::from_millis(250))
            .set_mailbox_batch_size(32)
            .set_event_buffer_size(64)
            .set_capability_tags(vec![CapabilityTag::new("gpu")])
            .set_name("exec".to_owned());

        let read: Config = serde_json::from_value(serde_json::to_value(&config)?)?;

        assert_eq!(read.init_timeout(), Duration::from_millis(1500));
        assert_eq!(read.mailbox_poll_interval(), Duration::from_millis(250));
        assert_eq!(read.mailbox_batch_size(), 32);
        assert_eq!(read.event_buffer_size(), 64);
        assert_eq!(read.capability_tags(), [CapabilityTag::new("gpu")]);
        assert_eq!(read.name(), Some("exec"));
        assert_eq!(read.runner_fuel(), config.runner_fuel());
        assert_eq!(read.fuel_yield_interval(), config.fuel_yield_interval());
        Ok(())
    }

    #[test]
    fn default_limits_are_bounded() {
        let config = Config::default();

        assert_eq!(config.runner_fuel(), 1_000_000_000);
        assert_eq!(config.cell_memory(), 16 * 1024 * 1024);
    }

    #[test]
    fn max_defaults_to_default() -> serde_json::Result<()> {
        let config: Config =
            serde_json::from_value(json!({"runner_fuel": 5, "cell_memory": 65536}))?;

        assert_eq!(config.runner_fuel_max(), 5);
        assert_eq!(config.cell_memory_max(), 65536);
        Ok(())
    }

    #[test]
    fn explicit_max_is_kept() -> serde_json::Result<()> {
        let config: Config = serde_json::from_value(json!({
            "runner_fuel": 5,
            "runner_fuel_max": 50,
            "cell_memory": 65536,
            "cell_memory_max": 131_072,
        }))?;

        assert_eq!(config.runner_fuel(), 5);
        assert_eq!(config.runner_fuel_max(), 50);
        assert_eq!(config.cell_memory(), 65536);
        assert_eq!(config.cell_memory_max(), 131_072);
        Ok(())
    }

    #[test]
    fn default_equal_to_max_is_accepted() -> serde_json::Result<()> {
        let config: Config = serde_json::from_value(json!({
            "runner_fuel": 5,
            "runner_fuel_max": 5,
            "cell_memory": 65536,
            "cell_memory_max": 65536,
        }))?;

        assert_eq!(config.runner_fuel(), 5);
        assert_eq!(config.cell_memory(), 65536);
        Ok(())
    }

    #[test]
    fn max_fuel_per_handler_is_an_alias() -> serde_json::Result<()> {
        let config: Config = serde_json::from_value(json!({"max_fuel_per_handler": 7}))?;

        assert_eq!(config.runner_fuel(), 7);
        Ok(())
    }

    #[test]
    fn default_above_max_is_rejected() {
        let cases = [
            (
                json!({"runner_fuel": 10, "runner_fuel_max": 5}),
                "execution.runner_fuel (10) exceeds execution.runner_fuel_max (5)",
            ),
            (
                json!({"cell_memory": 2048, "cell_memory_max": 1024}),
                "execution.cell_memory (2048) exceeds execution.cell_memory_max (1024)",
            ),
        ];

        for (value, expected) in cases {
            let err = serde_json::from_value::<Config>(value)
                .expect_err("default above max must be rejected");

            assert_eq!(err.to_string(), expected);
        }
    }

    #[test]
    fn max_delivery_attempts_defaults_to_three_and_zero_means_unlimited() -> serde_json::Result<()>
    {
        let default: Config = serde_json::from_value(json!({}))?;
        let unlimited: Config = serde_json::from_value(json!({ "max_delivery_attempts": 0 }))?;
        let five: Config = serde_json::from_value(json!({ "max_delivery_attempts": 5 }))?;

        assert_eq!(default.max_delivery_attempts(), 3);
        assert_eq!(unlimited.max_delivery_attempts(), 0);
        assert_eq!(five.max_delivery_attempts(), 5);
        Ok(())
    }

    #[test]
    fn temporary_attempts_default_and_follow_an_unlimited_delivery_bound() -> serde_json::Result<()>
    {
        assert_eq!(limits_of(json!({}))?, (3, 100));
        assert_eq!(limits_of(json!({ "max_temporary_attempts": 7 }))?, (3, 7));
        assert_eq!(limits_of(json!({ "max_delivery_attempts": 0 }))?, (0, 0));
        assert_eq!(
            limits_of(json!({ "max_delivery_attempts": 0, "max_temporary_attempts": 7 }))?,
            (0, 7)
        );

        Ok(())
    }

    /// The delivery and the temporary bound of the config `value`.
    fn limits_of(value: serde_json::Value) -> serde_json::Result<(u32, u32)> {
        let limits = serde_json::from_value::<Config>(value)?.attempt_limits();

        Ok((limits.delivery, limits.temporary))
    }
}
