//! Packing of the record into two `LP_AON` scratch words (ESP32-C61).
//!
//! Two words cannot hold the record as it is, so the fields that do not fit
//! are narrowed: uptime to whole seconds, the reset count to 8 bits, the
//! stale mask to [`AON_STALE_BITS`] bits.
//!
//! ```text
//! payload:  uptime_s (24) | fresh (1) | stale mask (7)
//! control:  tag (13) | owed (1) | backstop (1) | held (1) | count (8) | checksum (8)
//! ```

use crate::{Evidence, HangRecord, ResetLayer};

/// Largest reset count the control word holds; beyond it the count is
/// recorded saturated.
pub const AON_COUNT_MAX: u32 = 0xFF;
/// Largest uptime, in seconds, the payload word holds (~194 days); a hang
/// beyond it is recorded saturated.
pub const AON_UPTIME_MAX_S: u32 = 0x00FF_FFFF;
/// Width of the stale-task bitmask in the payload word.
pub const AON_STALE_BITS: u32 = 7;

const STALE_MASK: u32 = (1 << AON_STALE_BITS) - 1;
const PAYLOAD_FRESH: u32 = 1 << AON_STALE_BITS;
const UPTIME_SHIFT: u32 = AON_STALE_BITS + 1;

const CHECKSUM_MASK: u32 = 0xFF;
const COUNT_SHIFT: u32 = 8;
const FLAGS_SHIFT: u32 = 16;
const FLAG_HELD: u32 = 1 << 0;
const FLAG_BACKSTOP: u32 = 1 << 1;
const FLAG_OWED: u32 = 1 << 2;
const FLAGS_MASK: u32 = FLAG_HELD | FLAG_BACKSTOP | FLAG_OWED;
const TAG_SHIFT: u32 = 19;
/// Marks a written pair, so registers that lost power read as "no record".
/// The layout this one replaces kept `0x5744` in the upper 16 bits, which
/// puts `0x0AE8` where this tag sits: the two cannot be confused.
const TAG: u32 = 0x1A5B;

const _: () = assert!(UPTIME_SHIFT + 24 == u32::BITS);
const _: () = assert!(AON_UPTIME_MAX_S == u32::MAX >> UPTIME_SHIFT);
const _: () = assert!(TAG << TAG_SHIFT >> TAG_SHIFT == TAG);

fn checksum(payload: u32, count: u32, flags: u32) -> u32 {
    let folded = payload ^ (payload >> 8) ^ (payload >> 16) ^ (payload >> 24) ^ count ^ flags;

    folded & CHECKSUM_MASK
}

/// Pack `record` into `(payload, control)`.
///
/// Write the payload word first and the control word last: the checksum
/// covers the payload, so a reset landing between the two writes leaves a
/// pair that reads back as "no record".
#[must_use]
pub fn pack(record: &HangRecord) -> (u32, u32) {
    let uptime_s = u32::try_from(record.uptime_ms / 1000)
        .unwrap_or(AON_UPTIME_MAX_S)
        .min(AON_UPTIME_MAX_S);
    let fresh = if record.evidence == Evidence::Fresh {
        PAYLOAD_FRESH
    } else {
        0
    };
    let payload = (uptime_s << UPTIME_SHIFT) | fresh | (record.stale_mask & STALE_MASK);

    let mut flags = 0;
    if record.evidence == Evidence::Held {
        flags |= FLAG_HELD;
    }
    if record.last_layer == ResetLayer::Backstop {
        flags |= FLAG_BACKSTOP;
    }
    if record.owed {
        flags |= FLAG_OWED;
    }
    let count = record.reset_count.min(AON_COUNT_MAX);
    let control = (TAG << TAG_SHIFT)
        | (flags << FLAGS_SHIFT)
        | (count << COUNT_SHIFT)
        | checksum(payload, count, flags);

    (payload, control)
}

/// Unpack a register pair. `None` when it holds no valid record: registers
/// that lost power, a pair from another layout, or a torn write.
#[must_use]
pub fn unpack(payload: u32, control: u32) -> Option<HangRecord> {
    let flags = (control >> FLAGS_SHIFT) & FLAGS_MASK;
    let count = (control >> COUNT_SHIFT) & AON_COUNT_MAX;
    if control >> TAG_SHIFT != TAG || control & CHECKSUM_MASK != checksum(payload, count, flags) {
        return None;
    }

    let evidence = match (payload & PAYLOAD_FRESH != 0, flags & FLAG_HELD != 0) {
        (false, false) => Evidence::None,
        (true, false) => Evidence::Fresh,
        (false, true) => Evidence::Held,
        (true, true) => return None,
    };

    Some(HangRecord {
        reset_count: count,
        owed: flags & FLAG_OWED != 0,
        last_layer: if flags & FLAG_BACKSTOP != 0 {
            ResetLayer::Backstop
        } else {
            ResetLayer::Staged
        },
        evidence,
        uptime_ms: u64::from(payload >> UPTIME_SHIFT) * 1000,
        stale_mask: payload & STALE_MASK,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPTIME_S: u32 = 0x0012_3456;
    const UPTIME_MS: u64 = UPTIME_S as u64 * 1000;
    const STALE: u32 = 0b101_0101;
    const COUNT: u32 = 7;
    /// Tag the format this one replaces kept in the upper half of the control word.
    const PREVIOUS_TAG: u32 = 0x5744;

    fn every_state() -> impl Iterator<Item = HangRecord> {
        [false, true].into_iter().flat_map(|owed| {
            [ResetLayer::Staged, ResetLayer::Backstop]
                .into_iter()
                .flat_map(move |last_layer| {
                    [Evidence::None, Evidence::Fresh, Evidence::Held]
                        .into_iter()
                        .map(move |evidence| HangRecord {
                            reset_count: COUNT,
                            owed,
                            last_layer,
                            evidence,
                            uptime_ms: UPTIME_MS,
                            stale_mask: STALE,
                        })
                })
        })
    }

    /// The control word the previous format wrote for `payload` and `count`.
    fn previous_control(payload: u32, count: u32) -> u32 {
        let folded = payload ^ (payload >> 8) ^ (payload >> 16) ^ (payload >> 24) ^ count;
        (PREVIOUS_TAG << 16) | (count << 8) | (folded & 0xFF)
    }

    #[test]
    fn aon_round_trips_every_state() {
        for record in every_state() {
            let (payload, control) = pack(&record);
            assert_eq!(unpack(payload, control), Some(record));
        }
    }

    #[test]
    fn aon_rejects_a_zeroed_pair() {
        assert_eq!(unpack(0, 0), None);
    }

    #[test]
    fn aon_rejects_the_previous_format() {
        let (payload, _) = pack(&HangRecord {
            uptime_ms: UPTIME_MS,
            stale_mask: STALE,
            evidence: Evidence::Fresh,
            ..HangRecord::NEW
        });
        for payload in [0, payload] {
            for count in 0..=AON_COUNT_MAX {
                assert_eq!(
                    unpack(payload, previous_control(payload, count)),
                    None,
                    "payload {payload:#x}, count {count}"
                );
            }
        }
    }

    #[test]
    fn aon_rejects_a_torn_pair() {
        let old = HangRecord {
            reset_count: COUNT,
            ..HangRecord::NEW
        };
        let new = old.on_stage0(UPTIME_MS, STALE);
        let (_, old_control) = pack(&old);
        let (new_payload, _) = pack(&new);
        assert_eq!(unpack(new_payload, old_control), None);
    }

    #[test]
    fn aon_rejects_a_flipped_bit_in_either_word() {
        for record in every_state() {
            let (payload, control) = pack(&record);
            for bit in 0..u32::BITS {
                assert_eq!(unpack(payload ^ (1 << bit), control), None);
                assert_eq!(unpack(payload, control ^ (1 << bit)), None);
            }
        }
    }

    #[test]
    fn aon_rejects_fresh_and_held_evidence_together() {
        let (payload, _) = pack(&HangRecord::NEW.on_stage0(UPTIME_MS, STALE));
        let flags = FLAG_HELD;
        let control = (TAG << TAG_SHIFT) | (flags << FLAGS_SHIFT) | checksum(payload, 0, flags);
        assert_eq!(unpack(payload, control), None);
    }

    #[test]
    fn aon_narrows_uptime_and_count() {
        let (payload, control) = pack(&HangRecord {
            reset_count: u32::MAX,
            uptime_ms: u64::MAX,
            evidence: Evidence::Fresh,
            ..HangRecord::NEW
        });
        let record = unpack(payload, control).expect("a valid pair");
        assert_eq!(record.reset_count, AON_COUNT_MAX);
        assert_eq!(record.uptime_ms, u64::from(AON_UPTIME_MAX_S) * 1000);
    }

    #[test]
    fn aon_keeps_only_the_stale_bits_that_fit() {
        let (payload, control) = pack(&HangRecord {
            stale_mask: u32::MAX,
            evidence: Evidence::Fresh,
            ..HangRecord::NEW
        });
        let record = unpack(payload, control).expect("a valid pair");
        assert_eq!(record.stale_mask, (1 << AON_STALE_BITS) - 1);
        assert_eq!(record.evidence, Evidence::Fresh);
    }

    #[test]
    fn aon_saturated_count_can_still_be_delivered() {
        let (payload, control) = pack(&HangRecord {
            reset_count: AON_COUNT_MAX + 5,
            owed: true,
            ..HangRecord::NEW
        });
        let record = unpack(payload, control).expect("a valid pair");
        assert_eq!(record.on_delivered(record.reset_count).owed_report(), None);
    }
}
