//! The logical hang record and its transitions.

/// Which watchdog layer performed a reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetLayer {
    /// The staged main watchdog: stage 0 interrupted, stage 1 reset.
    Staged,
    /// The independent backstop: the staged path itself failed.
    Backstop,
}

/// State of the hang evidence (`uptime_ms`, `stale_mask`) in a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// The evidence fields carry nothing.
    None,
    /// Written by the stage-0 interrupt and not yet attributed to a reset.
    Fresh,
    /// Belongs to the most recent watchdog reset and is kept until that
    /// reset has been reported.
    Held,
}

/// What a node retains about its watchdog resets across a reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HangRecord {
    /// Watchdog resets since the retained storage last lost power.
    pub reset_count: u32,
    /// A report for `reset_count` has not been accepted yet.
    pub owed: bool,
    /// The layer that performed the most recent watchdog reset. Meaningful
    /// only once a reset has been counted.
    pub last_layer: ResetLayer,
    /// What `uptime_ms` and `stale_mask` currently describe.
    pub evidence: Evidence,
    /// Node uptime when the hang was recorded.
    pub uptime_ms: u64,
    /// Stale-required-task bitmask at the hang (`0` = the executor itself
    /// was wedged).
    pub stale_mask: u32,
}

/// The report a boot owes, built from the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootReport {
    /// Watchdog resets since the retained storage last lost power.
    pub reset_count: u32,
    /// The layer that performed the most recent reset.
    pub layer: ResetLayer,
    /// Uptime at the recorded hang, when evidence exists for that reset.
    pub uptime_ms: Option<u64>,
    /// Stale-task bitmask from that evidence (`0` without evidence).
    pub stale_mask: u32,
}

impl HangRecord {
    /// The record of a node whose retained storage holds nothing valid.
    pub const NEW: Self = Self {
        reset_count: 0,
        owed: false,
        last_layer: ResetLayer::Staged,
        evidence: Evidence::None,
        uptime_ms: 0,
        stale_mask: 0,
    };

    /// The record after a boot. `reset` names the watchdog layer when this
    /// boot follows a watchdog reset, and is `None` for every other boot.
    ///
    /// A watchdog reset replaces the reason and the evidence wholesale, so
    /// the record only ever describes the newest reset. Any other boot leaves
    /// an owed report in place.
    #[must_use]
    pub fn on_boot(self, reset: Option<ResetLayer>) -> Self {
        let Some(layer) = reset else {
            return match self.evidence {
                // An escalation interrupted between stage 0 and stage 1.
                Evidence::Fresh => self.without_evidence(),
                Evidence::None | Evidence::Held => self,
            };
        };

        let counted = Self {
            reset_count: self.reset_count.saturating_add(1),
            owed: true,
            last_layer: layer,
            ..self
        };
        // The backstop fires precisely when the stage-0 interrupt could not
        // run, so evidence only ever belongs to a staged reset.
        if self.evidence == Evidence::Fresh && layer == ResetLayer::Staged {
            Self {
                evidence: Evidence::Held,
                ..counted
            }
        } else {
            counted.without_evidence()
        }
    }

    /// The record after the stage-0 interrupt recorded a hang.
    #[must_use]
    pub fn on_stage0(self, uptime_ms: u64, stale_mask: u32) -> Self {
        Self {
            evidence: Evidence::Fresh,
            uptime_ms,
            stale_mask,
            ..self
        }
    }

    /// The record after a report covering `delivered_count` resets was
    /// accepted. A report older than the record leaves the debt in place.
    #[must_use]
    pub fn on_delivered(self, delivered_count: u32) -> Self {
        if !self.owed || delivered_count < self.reset_count {
            return self;
        }

        let settled = Self {
            owed: false,
            ..self
        };
        match self.evidence {
            Evidence::Held => settled.without_evidence(),
            Evidence::None | Evidence::Fresh => settled,
        }
    }

    /// The report this record owes, if any.
    #[must_use]
    pub fn owed_report(&self) -> Option<BootReport> {
        if !self.owed {
            return None;
        }

        let held = self.evidence == Evidence::Held;
        Some(BootReport {
            reset_count: self.reset_count,
            layer: self.last_layer,
            uptime_ms: held.then_some(self.uptime_ms),
            stale_mask: if held { self.stale_mask } else { 0 },
        })
    }

    /// Zero the count unless a report is owed. For fault-injection builds,
    /// where a run has to start from zero but must not lose a debt.
    #[must_use]
    pub fn forget_count_unless_owed(self) -> Self {
        if self.owed {
            self
        } else {
            Self {
                reset_count: 0,
                ..self
            }
        }
    }

    fn without_evidence(self) -> Self {
        Self {
            evidence: Evidence::None,
            uptime_ms: 0,
            stale_mask: 0,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPTIME_MS: u64 = 123_456;
    const STALE: u32 = 0b101;

    fn staged_reset_with_evidence() -> HangRecord {
        HangRecord::NEW
            .on_stage0(UPTIME_MS, STALE)
            .on_boot(Some(ResetLayer::Staged))
    }

    #[test]
    fn watchdog_boot_owes_a_report_with_held_evidence() {
        assert_eq!(
            staged_reset_with_evidence().owed_report(),
            Some(BootReport {
                reset_count: 1,
                layer: ResetLayer::Staged,
                uptime_ms: Some(UPTIME_MS),
                stale_mask: STALE,
            })
        );
    }

    #[test]
    fn the_debt_survives_a_non_watchdog_boot() {
        let owed = staged_reset_with_evidence();
        assert_eq!(
            owed.on_boot(None).on_boot(None).owed_report(),
            owed.owed_report()
        );
    }

    #[test]
    fn a_second_reset_replaces_reason_and_evidence() {
        let record = staged_reset_with_evidence().on_boot(Some(ResetLayer::Backstop));
        assert_eq!(
            record.owed_report(),
            Some(BootReport {
                reset_count: 2,
                layer: ResetLayer::Backstop,
                uptime_ms: None,
                stale_mask: 0,
            })
        );
    }

    #[test]
    fn delivery_clears_the_debt_and_the_evidence() {
        let record = staged_reset_with_evidence().on_delivered(1);
        assert_eq!(record.owed_report(), None);
        assert_eq!(record.evidence, Evidence::None);
        assert_eq!(record.reset_count, 1, "the count outlives the delivery");
        assert_eq!(record.on_boot(None).owed_report(), None);
    }

    #[test]
    fn delivery_of_an_older_count_keeps_the_debt() {
        let record = HangRecord::NEW
            .on_boot(Some(ResetLayer::Staged))
            .on_boot(Some(ResetLayer::Staged));
        assert_eq!(record.on_delivered(1), record);
    }

    #[test]
    fn delivery_with_nothing_owed_changes_nothing() {
        let record = HangRecord::NEW.on_stage0(UPTIME_MS, STALE);
        assert_eq!(record.on_delivered(0), record);
    }

    #[test]
    fn delivery_keeps_evidence_of_a_hang_that_started_since() {
        let later_uptime = UPTIME_MS * 2;
        let record = staged_reset_with_evidence()
            .on_stage0(later_uptime, STALE)
            .on_delivered(1);
        assert_eq!(record.owed_report(), None);
        assert_eq!(record.evidence, Evidence::Fresh);
        assert_eq!(
            record.on_boot(Some(ResetLayer::Staged)).owed_report(),
            Some(BootReport {
                reset_count: 2,
                layer: ResetLayer::Staged,
                uptime_ms: Some(later_uptime),
                stale_mask: STALE,
            })
        );
    }

    #[test]
    fn stage0_changes_only_the_evidence() {
        let owed = HangRecord::NEW.on_boot(Some(ResetLayer::Backstop));
        assert_eq!(
            owed.on_stage0(UPTIME_MS, STALE),
            HangRecord {
                evidence: Evidence::Fresh,
                uptime_ms: UPTIME_MS,
                stale_mask: STALE,
                ..owed
            }
        );
    }

    #[test]
    fn a_staged_reset_without_stage0_drops_the_previous_evidence() {
        let record = staged_reset_with_evidence().on_boot(Some(ResetLayer::Staged));
        assert_eq!(
            record.owed_report(),
            Some(BootReport {
                reset_count: 2,
                layer: ResetLayer::Staged,
                uptime_ms: None,
                stale_mask: 0,
            })
        );
    }

    #[test]
    fn an_interrupted_escalation_leaves_no_evidence() {
        let record = HangRecord::NEW.on_stage0(UPTIME_MS, STALE).on_boot(None);
        assert_eq!(record, HangRecord::NEW);
    }

    #[test]
    fn backstop_reset_ignores_fresh_evidence() {
        let record = HangRecord::NEW
            .on_stage0(UPTIME_MS, STALE)
            .on_boot(Some(ResetLayer::Backstop));
        assert_eq!(
            record.owed_report(),
            Some(BootReport {
                reset_count: 1,
                layer: ResetLayer::Backstop,
                uptime_ms: None,
                stale_mask: 0,
            })
        );
    }

    #[test]
    fn a_wedged_executor_is_reported_with_an_empty_stale_mask() {
        let record = HangRecord::NEW
            .on_stage0(UPTIME_MS, 0)
            .on_boot(Some(ResetLayer::Staged));
        let report = record.owed_report().expect("a report is owed");
        assert_eq!(report.uptime_ms, Some(UPTIME_MS));
        assert_eq!(report.stale_mask, 0);
    }

    #[test]
    fn the_count_saturates_instead_of_wrapping() {
        let record = HangRecord {
            reset_count: u32::MAX,
            ..HangRecord::NEW
        };
        assert_eq!(
            record.on_boot(Some(ResetLayer::Staged)).reset_count,
            u32::MAX
        );
    }

    #[test]
    fn selftest_forgets_the_count_only_when_nothing_is_owed() {
        let owed = HangRecord::NEW.on_boot(Some(ResetLayer::Staged));
        assert_eq!(owed.forget_count_unless_owed(), owed);
        assert_eq!(
            owed.on_delivered(1).forget_count_unless_owed().reset_count,
            0
        );
    }
}
