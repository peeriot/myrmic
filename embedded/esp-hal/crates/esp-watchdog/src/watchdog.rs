//! On-die watchdog wiring - the enforcement layer of the hardware watchdog.
//!
//! Two independent layers, both fed by the watchdog feeder
//! ([`crate::liveness`]):
//!
//! - **MWDT on TIMG1** - the task-liveness watchdog, staged: stage 0
//!   fires an interrupt (minimal handler; the RTC hang record arrives with
//!   #1013), stage 1 performs `ResetSystem` — the only action that yields the
//!   clean power-on-equivalent state the feature requires. TIMG0 is owned by
//!   the esp-rtos tick, TIMG1 is free.
//! - **RWDT** (RTC power domain) - the independent last-resort backstop
//!   with a longer single-stage `ResetSystem` timeout; it catches the case
//!   where the MWDT path itself is compromised (clock/timer-group fault).
//!
//! MWDT stage timeouts are sequential: stage 1 starts counting when stage 0
//! expires, so the reset lands `STAGE0 + STAGE1` after the last feed.
//!
//! All timeouts are platform-defined (no operator configuration surface) and
//! provisional until #1014 characterizes worst-case stalls under radio load.
//! They compose with the liveness allowances: a stalled required task first
//! exhausts its allowance (feed withheld), then the MWDT window elapses.

use core::cell::RefCell;

use cell_protocol::WatchdogResetReason;
use critical_section::Mutex;
use esp_hal::interrupt::InterruptConfigurable;
use esp_hal::peripherals::TIMG1;
use esp_hal::rtc_cntl::{Rwdt, RwdtStage, RwdtStageAction, SocResetReason};
use esp_hal::system::Cpu;
use esp_hal::time::Duration;
use esp_hal::timer::timg::{MwdtStage, MwdtStageAction, Wdt};
use esp_watchdog_record::{BootReport, HangRecord, ResetLayer};

use self::record_storage::{read_record, write_record};

/// MWDT stage 0 → interrupt (hang record): 30 s after the last feed, i.e. six
/// missed 5 s feeder rounds.
const MWDT_STAGE0_TIMEOUT: Duration = Duration::from_secs(30);
/// MWDT stage 1 → `ResetSystem`: a further 15 s after stage 0 fired, leaving
/// the stage-0 handler ample time to persist the hang record (#1013).
const MWDT_STAGE1_TIMEOUT: Duration = Duration::from_secs(15);
/// RWDT backstop → `ResetSystem`: outlives the whole MWDT escalation
/// (30 s + 15 s) so it only ever acts when the MWDT path failed.
const RWDT_TIMEOUT: Duration = Duration::from_secs(60);
/// Unlock key for the TIMG WDT configuration registers; `0` re-arms the
/// write protection.
const MWDT_WKEY: u32 = 0x50D8_3AA1;

/// Armed watchdog handles, populated once by [`arm`]. The critical-section
/// mutex covers the two access contexts: the feeder task ([`feed`]) and —
/// for the MWDT — nothing else at runtime (the stage-0 ISR touches only the
/// interrupt-clear register, not the driver).
static RWDT: Mutex<RefCell<Option<Rwdt>>> = Mutex::new(RefCell::new(None));
static MWDT: Mutex<RefCell<Option<Wdt<TIMG1<'static>>>>> = Mutex::new(RefCell::new(None));

/// The boot-time watchdog findings, pending until the db-client has reported
/// them to the swarm (snapshot via [`peek_boot_report`], dropped via
/// [`clear_boot_report`]).
#[derive(Clone, Copy)]
pub struct BootWatchdogReport {
    /// Watchdog resets since the node last lost power.
    pub reset_count: u32,
    /// Which watchdog layer performed the reset.
    pub reason: WatchdogResetReason,
    /// Uptime at the recorded hang, when stage-0 evidence exists.
    pub uptime_ms: Option<u64>,
    /// Stale-required-task bitmask from the hang evidence (`0` otherwise).
    pub stale_mask: u32,
}

/// The report this boot owes the swarm, held until the swarm has accepted it.
///
/// Plain RAM, and only a cache of the retained [`HangRecord`]: [`report_boot`]
/// rebuilds it on every boot for as long as the record says a report is owed,
/// so the debt survives a reboot that did not follow a watchdog reset. The
/// finished report itself is never retained, which is why an undelivered one
/// cannot outlive the condition it describes — the slot only ever holds the
/// record's newest state.
static PENDING_REPORT: Mutex<RefCell<Option<BootWatchdogReport>>> = Mutex::new(RefCell::new(None));

/// Snapshot the pending boot report, if the node still owes the swarm one.
///
/// Non-consuming: the report stays pending so a delivery that fails can be
/// retried. Only [`clear_boot_report`] drops it.
pub fn peek_boot_report() -> Option<BootWatchdogReport> {
    critical_section::with(|cs| *PENDING_REPORT.borrow_ref(cs))
}

/// Settle the debt now that the swarm has accepted `delivered`: drop the
/// pending report and clear the owed state in the retained record.
///
/// A debt covering more resets than the delivered report is kept: only state
/// that actually reached the swarm is discarded.
pub fn clear_boot_report(delivered: &BootWatchdogReport) {
    // One critical section around the record's read-modify-write: the stage-0
    // interrupt writes the same record, and its evidence must not be lost to
    // a write-back of the copy read before it fired.
    critical_section::with(|cs| {
        let mut pending = PENDING_REPORT.borrow_ref_mut(cs);
        if pending.is_some_and(|p| p.reset_count <= delivered.reset_count) {
            *pending = None;
        }

        if let Some(record) = read_record() {
            let settled = record.on_delivered(delivered.reset_count);
            if settled != record {
                write_record(settled);
            }
        }
    });
}

/// Inspect the hardware reset reason and the retained hang record, and queue
/// the swarm report the node owes (recovery must be observable, reset
/// loops must be countable). A boot that follows a watchdog reset counts it
/// and logs it; any boot finds a report an earlier boot could not deliver and
/// queues it again. The queued report stays pending until the db-client
/// confirms the swarm accepted it. Call once at startup, before [`arm`].
pub fn report_boot() {
    let layer = match esp_hal::rtc_cntl::reset_reason(Cpu::ProCpu) {
        // Our staged MWDT lives on TIMG1.
        Some(SocResetReason::CoreMwdt1 | SocResetReason::Cpu0Mwdt1) => Some(ResetLayer::Staged),
        Some(
            SocResetReason::CoreRtcWdt | SocResetReason::Cpu0RtcWdt | SocResetReason::SysRtcWdt,
        ) => Some(ResetLayer::Backstop),
        _ => None,
    };

    // No valid record means the first boot since the always-on domain lost
    // power (or a layout change): start a fresh one. This is also what resets
    // the counter, giving it "since last power-on" semantics.
    let record = read_record().unwrap_or(HangRecord::NEW).on_boot(layer);

    // wdt-selftest builds only: clear the retained counter on a boot that did
    // not follow a watchdog reset (a reflash, a USB reset), so a HIL run starts
    // from zero. The counter deliberately saturates (u8 on the C61) and the
    // always-on domain survives a reflash, so on a board that is never
    // power-cycled the count would otherwise stay pinned and the accumulation
    // test could never observe an increment. A count a report is still owed
    // for is kept: clearing it would report a reset count of zero.
    #[cfg(feature = "wdt-selftest")]
    let record = if layer.is_none() {
        record.forget_count_unless_owed()
    } else {
        record
    };

    // Report what the storage holds, not what was computed: a store that
    // narrows the record (the C61 saturates the count) then reports the same
    // numbers on this boot as on any later one that finds the debt unpaid.
    write_record(record);
    let record = read_record().unwrap_or(record);

    if let Some(report) = record.owed_report() {
        if layer.is_some() {
            log_recovery(&report);
        } else {
            log::warn!(
                "[watchdog] reset report #{} still owed from before this reboot",
                report.reset_count,
            );
        }

        critical_section::with(|cs| {
            PENDING_REPORT
                .borrow_ref_mut(cs)
                .replace(BootWatchdogReport {
                    reset_count: report.reset_count,
                    reason: match report.layer {
                        ResetLayer::Staged => WatchdogResetReason::MwdtStaged,
                        ResetLayer::Backstop => WatchdogResetReason::RwdtBackstop,
                    },
                    uptime_ms: report.uptime_ms,
                    stale_mask: report.stale_mask,
                });
        });
    }
}

/// Log the watchdog reset this boot recovered from.
fn log_recovery(report: &BootReport) {
    match (report.layer, report.uptime_ms) {
        (ResetLayer::Staged, Some(uptime)) if report.stale_mask != 0 => {
            let stale: alloc::vec::Vec<&str> =
                crate::liveness::names_of(report.stale_mask).collect();
            log::warn!(
                "[watchdog] recovered from watchdog reset #{} — hang at uptime {} ms, stale tasks {:?}",
                report.reset_count,
                uptime,
                stale,
            );
        }
        (ResetLayer::Staged, Some(uptime)) => {
            log::warn!(
                "[watchdog] recovered from watchdog reset #{} — hang at uptime {} ms, executor wedged",
                report.reset_count,
                uptime,
            );
        }
        (ResetLayer::Staged, None) => {
            log::warn!(
                "[watchdog] recovered from watchdog reset #{} — no hang record (stage-0 evidence missing)",
                report.reset_count,
            );
        }
        (ResetLayer::Backstop, _) => {
            log::warn!(
                "[watchdog] recovered from RWDT BACKSTOP reset #{} — the staged MWDT path failed",
                report.reset_count,
            );
        }
    }
}

/// Configure and enable both watchdogs. Call once at startup, before the
/// watchdog feeder is spawned; from then on only a healthy feeder
/// keeps the device from resetting.
pub fn arm(mut rwdt: Rwdt, mut mwdt: Wdt<TIMG1<'static>>) {
    // Ordering is load-bearing (verified on hardware): `enable()` RESETS the
    // stage configuration to its built-in defaults (stage 0 ResetSystem,
    // stages 1-3 Off), so the stages must be configured AFTER enabling, not
    // before. None of the `wdtconfig` writes reach the watchdog state machine
    // until [`mwdt_latch_config`] pulses the update bit, which is why that
    // call closes the block.
    // Also: the two stage timeouts share one clock prescaler (`set_timeout`
    // recomputes it per call, last call wins) — keep both timeouts in the
    // same prescaler range (≤ ~107 s at 40 MHz APB) or stage 0 gets silently
    // rescaled.

    // MWDT: staged escalation (C1) — interrupt, then full system reset.
    mwdt.set_interrupt_handler(mwdt_stage0);
    mwdt.enable();
    mwdt.feed();
    mwdt.set_stage_action(MwdtStage::Stage0, MwdtStageAction::Interrupt);
    mwdt.set_stage_action(MwdtStage::Stage1, MwdtStageAction::ResetSystem);
    mwdt.set_timeout(MwdtStage::Stage0, MWDT_STAGE0_TIMEOUT);
    mwdt.set_timeout(MwdtStage::Stage1, MWDT_STAGE1_TIMEOUT);
    mwdt_latch_config();
    // esp-hal wraps no peripheral-side enable for the WDT interrupt line —
    // set it directly.
    TIMG1::regs().int_ena().modify(|_, w| w.wdt().set_bit());
    mwdt.feed();

    // RWDT: single-stage backstop (B1). `enable()`'s stomped default is
    // already stage 0 = ResetSystem; the explicit call documents intent.
    rwdt.enable();
    rwdt.set_stage_action(RwdtStage::Stage0, RwdtStageAction::ResetSystem);
    rwdt.set_timeout(RwdtStage::Stage0, RWDT_TIMEOUT);
    rwdt.feed();

    critical_section::with(|cs| {
        RWDT.borrow_ref_mut(cs).replace(rwdt);
        MWDT.borrow_ref_mut(cs).replace(mwdt);
    });

    log::info!(
        "[watchdog] armed: MWDT stage0 interrupt {} s + stage1 reset {} s; RWDT backstop {} s",
        MWDT_STAGE0_TIMEOUT.as_secs(),
        MWDT_STAGE1_TIMEOUT.as_secs(),
        RWDT_TIMEOUT.as_secs(),
    );
}

/// Feed both watchdogs. Passed to the watchdog feeder as its feed hook —
/// invoked only while every required task proves progress.
pub fn feed() {
    critical_section::with(|cs| {
        if let Some(mwdt) = MWDT.borrow_ref_mut(cs).as_mut() {
            mwdt.feed();
        }
        if let Some(rwdt) = RWDT.borrow_ref_mut(cs).as_mut() {
            rwdt.feed();
        }
    });
}

/// Latch the staged MWDT configuration into the watchdog's own clock domain.
///
/// Writes to `wdtconfig0..5` are held in shadow registers until `WDT_CONF_UPDATE_EN` is pulsed;
/// only then do the stage actions and stage timeouts reach the watchdog state machine. esp-hal
/// pulses the bit from `set_timeout`, but behind a hard-coded chip list that covers the C2, C3 and
/// C6 only.
///
/// Pulsing here covers every supported chip. The bit is a one-shot trigger, so the extra pulse is a
/// no-op where esp-hal already issued one.
fn mwdt_latch_config() {
    let regs = TIMG1::regs();

    // SAFETY: `bits` on the key field is the documented unlock/lock sequence
    // for the WDT configuration registers; the register holds nothing else.
    unsafe {
        regs.wdtwprotect().write(|w| w.wdt_wkey().bits(MWDT_WKEY));
        regs.wdtconfig0()
            .modify(|_, w| w.wdt_conf_update_en().set_bit());
        regs.wdtwprotect().write(|w| w.wdt_wkey().bits(0));
    }
}

/// MWDT stage-0 interrupt: the runtime is presumed wedged, the hardware reset
/// (stage 1) is already scheduled and fires regardless of what happens here.
/// Keep this minimal and self-contained: persist the hang evidence
/// into retained memory first, then everything else.
#[esp_hal::handler]
fn mwdt_stage0() {
    // Only the evidence changes here; the reset counter and the owed state
    // stay with `report_boot` and `clear_boot_report`.
    let uptime_ms = embassy_time::Instant::now().as_millis();
    write_record(
        read_record()
            .unwrap_or(HangRecord::NEW)
            .on_stage0(uptime_ms, crate::liveness::stale_mask()),
    );

    // Clear the peripheral interrupt flag so the handler doesn't retrigger
    // during the stage-1 window.
    TIMG1::regs()
        .int_clr()
        .write(|w| w.wdt().clear_bit_by_one());
    // The uptime doubles as a stage-timing check: a stage 0 that fires far earlier than
    // `MWDT_STAGE0_TIMEOUT` means the timeouts never latched.
    log::error!(
        "[watchdog] liveness lost — stage-0 fired at uptime {uptime_ms} ms, system reset in stage 1",
    );
}

/// Retained storage for the [`HangRecord`].
///
/// The record has to outlive `ResetSystem` but not a power cycle, so it lives in the always-on
/// power domain. What that domain offers as storage is chip-specific, and this module is the only
/// place that difference is expressed:
///
/// - Chips with `rtc_fast` RAM (ESP32-C5, ESP32-C6) keep the record's word image in a persistent
///   static.
/// - The ESP32-C61 has no `rtc_fast` RAM, so the record is packed into two `LP_AON` scratch
///   registers instead, which narrows the fields that do not fit.
///
/// Either backend reads back as "no record" after a power cycle, a layout change or a torn write.
///
/// The record has three writers. [`crate::watchdog::report_boot`] runs in `main` before
/// [`crate::watchdog::arm`] enables the watchdog, so it cannot overlap the other two. The stage-0
/// interrupt can fire at any time after `arm`, which is why [`crate::watchdog::clear_boot_report`],
/// called from a task, does its read-modify-write inside a critical section.
#[cfg(feature = "hang-record")]
mod record_storage {
    #[cfg(feature = "esp32c61")]
    use esp_hal::peripherals::LP_AON;
    use esp_watchdog_record::HangRecord;
    #[cfg(feature = "esp32c61")]
    use esp_watchdog_record::aon;
    #[cfg(any(feature = "esp32c5", feature = "esp32c6"))]
    use esp_watchdog_record::rtc;

    #[cfg(not(any(feature = "esp32c5", feature = "esp32c6", feature = "esp32c61")))]
    compile_error!("`hang-record` needs a retained-storage backend for this chip");

    /// Highest `liveness::Task` discriminant used by `liveness::REQUIRED` - the only tasks whose
    /// bit ever reaches the stale mask. Must stay below the width the packed payload gives the
    /// mask, or a required task's stale bit is dropped.
    #[cfg(feature = "esp32c61")]
    const fn max_required_discriminant() -> usize {
        let mut max = 0;
        let mut i = 0;
        while i < crate::liveness::REQUIRED.len() {
            let discriminant = crate::liveness::REQUIRED[i].0 as usize;
            if discriminant > max {
                max = discriminant;
            }
            i += 1;
        }

        max
    }

    #[cfg(feature = "esp32c61")]
    static_assertions::const_assert!(max_required_discriminant() < aon::AON_STALE_BITS as usize);

    /// The record's word image as it sits in `rtc_fast` persistent RAM.
    #[cfg(any(feature = "esp32c5", feature = "esp32c6"))]
    #[repr(transparent)]
    #[derive(Clone, Copy)]
    struct Retained([u32; rtc::RTC_WORDS]);

    // SAFETY: a transparent array of plain integers — every bit pattern is a valid value, and
    //         `rtc::decode` rejects semantic garbage.
    #[cfg(any(feature = "esp32c5", feature = "esp32c6"))]
    unsafe impl esp_hal::Persistable for Retained {}

    #[cfg(any(feature = "esp32c5", feature = "esp32c6"))]
    #[esp_hal::ram(unstable(rtc_fast, persistent))]
    static mut HANG_RECORD: Retained = Retained(rtc::RTC_EMPTY);

    /// Read the record out of `rtc_fast` persistent RAM.
    #[cfg(any(feature = "esp32c5", feature = "esp32c6"))]
    pub(super) fn read_record() -> Option<HangRecord> {
        // SAFETY: see the module docs — the writers cannot overlap, so there is no concurrent
        //         aliasing of the static.
        let image = unsafe { (&raw const HANG_RECORD).read_volatile() };

        rtc::decode(&image.0)
    }

    #[cfg(any(feature = "esp32c5", feature = "esp32c6"))]
    pub(super) fn write_record(record: HangRecord) {
        let image = Retained(rtc::encode(&record));
        // SAFETY: see `read_record` — the writers cannot overlap, so there is no concurrent
        //         aliasing of the static.
        unsafe { (&raw mut HANG_RECORD).write_volatile(image) }
    }

    /// Read the record out of the `LP_AON` scratch registers.
    ///
    /// Those registers sit in the same always-on domain as the `rtc_fast` RAM the other chips use,
    /// so they survive `ResetSystem` the same way. `store8`/`store9` are the two registers
    /// ESP-IDF's own scratch-register map leaves unassigned.
    #[cfg(feature = "esp32c61")]
    pub(super) fn read_record() -> Option<HangRecord> {
        let payload = LP_AON::regs().store8().read().lp_aon_store8().bits();
        let control = LP_AON::regs().store9().read().lp_aon_store9().bits();

        aon::unpack(payload, control)
    }

    #[cfg(feature = "esp32c61")]
    pub(super) fn write_record(record: HangRecord) {
        let (payload, control) = aon::pack(&record);

        // Payload first, control word last: the checksum covers the payload, so a reset landing
        // between the two writes leaves a mismatching pair that reads back as "no record" instead
        // of as stale evidence.
        // SAFETY: `bits` writes the full scratch register, which has no reserved fields and no
        //         invalid values.
        unsafe {
            LP_AON::regs()
                .store8()
                .write(|w| w.lp_aon_store8().bits(payload));
            LP_AON::regs()
                .store9()
                .write(|w| w.lp_aon_store9().bits(control));
        }
    }
}

/// Storage stub for builds without `hang-record`: the watchdog still detects hangs and resets, but
/// nothing about them survives the reset.
#[cfg(not(feature = "hang-record"))]
mod record_storage {
    use esp_watchdog_record::HangRecord;

    /// Always reads back as "no record", so [`super::report_boot`] starts a fresh one every boot
    /// and never finds hang evidence.
    pub(super) fn read_record() -> Option<HangRecord> {
        None
    }

    pub(super) fn write_record(record: HangRecord) {
        let _ = record;
    }
}
