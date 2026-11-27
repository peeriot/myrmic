//! Lifetime of a retained outlet command.
//!
//! An outlet holds the last command written to it. If the writer stops — the
//! cell is undeployed, replaced, terminated or faulted — the command stays in
//! the slot and the equipment holds its position indefinitely. This tracks how
//! long it has been since a write arrived and tells the applying loop when to
//! withdraw.
//!
//! The decision lives here rather than in the generated sink task so that it is
//! one tested unit shared by every outlet, independent of who wrote the backing
//! driver.

use crate::Timestamp;

/// What the applying loop should do this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutletAction<T> {
    /// A command arrived since the last tick, or the retained one has not
    /// reached the device yet: apply it.
    Apply(T),
    /// No write has arrived within the inactivity period. Discard the retained
    /// command *and* revert the device — discarding alone leaves the equipment
    /// energized, because the applying path finds no command and does nothing.
    Withdraw,
    /// Nothing to do.
    Idle,
}

/// Tracks whether an outlet's retained command is still being refreshed.
///
/// A write carrying the same value as the retained command still counts as a
/// write: the slot stamps every write unconditionally, so the timestamp advances
/// and a writer holds its position by refreshing it.
pub struct OutletLifetime {
    inactivity_ms: u64,
    last_seen: Option<Timestamp>,
    pending: bool,
    withdrawn: bool,
}

impl OutletLifetime {
    /// `inactivity_ms` is the period the backing device declares it can be left
    /// without a refresh.
    ///
    /// Zero withdraws on the first tick that brings no new write. That is
    /// deliberate: a missing or mistyped declaration should be loudly wrong
    /// rather than silently disable withdrawal.
    pub const fn new(inactivity_ms: u64) -> Self {
        Self {
            inactivity_ms,
            last_seen: None,
            pending: false,
            withdrawn: false,
        }
    }

    /// Decide what to do with `slot` at `now` (same monotonic millisecond clock
    /// the writer stamps with).
    ///
    /// Withdraws at most once per retained command: after withdrawing, later
    /// ticks are [`OutletAction::Idle`] until a fresh write re-arms it. An
    /// apply that did not reach the device and a failed revert are reported
    /// back ([`Self::apply_pending`], [`Self::revert_failed`]) so the next
    /// tick retries instead of treating the command as handled. The deadline
    /// keeps running meanwhile: a command still pending when it expires is
    /// withdrawn, never applied late.
    pub fn poll<T>(&mut self, slot: Option<(Timestamp, T)>, now: u64) -> OutletAction<T> {
        let Some((slot_ts, cmd)) = slot else {
            return OutletAction::Idle;
        };

        if self.last_seen != Some(slot_ts) {
            self.last_seen = Some(slot_ts);
            self.pending = false;
            self.withdrawn = false;
            return OutletAction::Apply(cmd);
        }

        if self.withdrawn {
            return OutletAction::Idle;
        }

        if now.saturating_sub(slot_ts.0) >= self.inactivity_ms {
            self.pending = false;
            self.withdrawn = true;
            return OutletAction::Withdraw;
        }

        if self.pending {
            // Offered once more; the caller reports back if it is held again.
            self.pending = false;
            return OutletAction::Apply(cmd);
        }

        OutletAction::Idle
    }

    /// Report that the apply returned by [`Self::poll`] did not reach the
    /// device, because it failed or because the driver held it back, so the
    /// same command is offered again on the next tick instead of being treated
    /// as handled. Neither a transient bus error nor a protective interval may
    /// swallow a command.
    pub fn apply_pending(&mut self) {
        self.pending = true;
    }

    /// Report that the revert of a withdrawal failed, so the withdrawal is
    /// retried on the next tick. A withdrawal that did not reach the hardware
    /// leaves the equipment energized — the state the whole mechanism exists
    /// to end — so it must not count as done.
    pub fn revert_failed(&mut self) {
        self.withdrawn = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Declared inactivity period used across these tests, matching the value
    /// the requirement's verification scenarios use.
    const PERIOD_MS: u64 = 5_000;
    const APPLY_TICK_MS: u64 = 100;

    #[expect(
        clippy::unnecessary_wraps,
        reason = "the Option is the slot shape `poll` takes; the wrap is the point"
    )]
    fn slot(ts: u64, val: u8) -> Option<(Timestamp, u8)> {
        Some((Timestamp(ts), val))
    }

    /// A cleared slot, typed so `poll` can infer its payload.
    const EMPTY: Option<(Timestamp, u8)> = None;

    #[test]
    fn a_written_command_is_applied_once() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        assert_eq!(life.poll(slot(0, 7), APPLY_TICK_MS), OutletAction::Idle);
    }

    #[test]
    fn silence_past_the_period_withdraws_exactly_once() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));

        // Every tick up to the deadline leaves the command in place.
        let mut now = APPLY_TICK_MS;
        while now < PERIOD_MS {
            assert_eq!(
                life.poll(slot(0, 7), now),
                OutletAction::Idle,
                "at {now} ms"
            );
            now += APPLY_TICK_MS;
        }

        assert_eq!(life.poll(slot(0, 7), PERIOD_MS), OutletAction::Withdraw);
        // The slot is cleared by the caller, but even if it were not, the
        // withdrawal must not repeat.
        assert_eq!(
            life.poll(slot(0, 7), PERIOD_MS + APPLY_TICK_MS),
            OutletAction::Idle
        );
    }

    #[test]
    fn refreshing_the_same_value_holds_the_position() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        let refresh_every = 1_000;
        let run_for = 60_000;

        let mut now = 0;
        while now <= run_for {
            // The writer refreshes with an identical value; the slot stamps every
            // write, so the timestamp advances with it.
            assert_eq!(life.poll(slot(now, 7), now), OutletAction::Apply(7));
            for tick in 1..(refresh_every / APPLY_TICK_MS) {
                let t = now + tick * APPLY_TICK_MS;
                assert_eq!(life.poll(slot(now, 7), t), OutletAction::Idle, "at {t} ms");
            }
            now += refresh_every;
        }
    }

    #[test]
    fn a_fresh_write_re_arms_after_a_withdrawal() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        assert_eq!(life.poll(slot(0, 7), PERIOD_MS), OutletAction::Withdraw);
        assert_eq!(
            life.poll(EMPTY, PERIOD_MS + APPLY_TICK_MS),
            OutletAction::Idle
        );

        // Re-writing the value the outlet just withdrew must apply again, so the
        // driver's own change memo is what decides whether the hardware moves.
        let t = PERIOD_MS + 2 * APPLY_TICK_MS;
        assert_eq!(life.poll(slot(t, 7), t), OutletAction::Apply(7));
        assert_eq!(life.poll(slot(t, 7), t + PERIOD_MS), OutletAction::Withdraw);
    }

    #[test]
    fn an_empty_slot_is_idle() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(EMPTY, 0), OutletAction::Idle);
        assert_eq!(life.poll(EMPTY, PERIOD_MS * 10), OutletAction::Idle);
    }

    #[test]
    fn a_failed_apply_is_retried_on_the_next_tick() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        life.apply_pending();
        assert_eq!(
            life.poll(slot(0, 7), APPLY_TICK_MS),
            OutletAction::Apply(7),
            "the unapplied command must be offered again"
        );
        assert_eq!(
            life.poll(slot(0, 7), 2 * APPLY_TICK_MS),
            OutletAction::Idle,
            "a successful apply ends the retries"
        );
    }

    #[test]
    fn a_held_command_is_offered_every_tick_until_it_applies() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        let held_ticks = 5;

        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        for tick in 1..=held_ticks {
            life.apply_pending();
            assert_eq!(
                life.poll(slot(0, 7), tick * APPLY_TICK_MS),
                OutletAction::Apply(7),
                "tick {tick}"
            );
        }
        assert_eq!(
            life.poll(slot(0, 7), (held_ticks + 1) * APPLY_TICK_MS),
            OutletAction::Idle,
            "the apply that went through ends the retries"
        );
    }

    #[test]
    fn a_command_still_pending_at_the_deadline_is_withdrawn_not_applied() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));

        let mut now = APPLY_TICK_MS;
        while now < PERIOD_MS {
            life.apply_pending();
            assert_eq!(life.poll(slot(0, 7), now), OutletAction::Apply(7));
            now += APPLY_TICK_MS;
        }

        life.apply_pending();
        assert_eq!(life.poll(slot(0, 7), PERIOD_MS), OutletAction::Withdraw);
        assert_eq!(
            life.poll(slot(0, 7), PERIOD_MS + APPLY_TICK_MS),
            OutletAction::Idle,
            "a withdrawn command is not offered again"
        );
    }

    #[test]
    fn a_new_write_replaces_a_pending_command() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        life.apply_pending();

        let t = APPLY_TICK_MS;
        assert_eq!(life.poll(slot(t, 9), t), OutletAction::Apply(9));
        assert_eq!(
            life.poll(slot(t, 9), t + APPLY_TICK_MS),
            OutletAction::Idle,
            "the replacement applied, so nothing is pending"
        );
    }

    #[test]
    fn a_failed_revert_is_retried_on_the_next_tick() {
        let mut life = OutletLifetime::new(PERIOD_MS);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        assert_eq!(life.poll(slot(0, 7), PERIOD_MS), OutletAction::Withdraw);
        // The revert did not reach the hardware: the slot is kept and the
        // withdrawal must fire again.
        life.revert_failed();
        assert_eq!(
            life.poll(slot(0, 7), PERIOD_MS + APPLY_TICK_MS),
            OutletAction::Withdraw
        );
        assert_eq!(
            life.poll(slot(0, 7), PERIOD_MS + 2 * APPLY_TICK_MS),
            OutletAction::Idle,
            "a successful revert ends the retries"
        );
    }

    #[test]
    fn a_zero_period_withdraws_rather_than_never_withdrawing() {
        // A missing or mistyped declaration must be loudly wrong, not silently
        // disable a security control.
        let mut life = OutletLifetime::new(0);
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Apply(7));
        assert_eq!(life.poll(slot(0, 7), 0), OutletAction::Withdraw);
    }
}
