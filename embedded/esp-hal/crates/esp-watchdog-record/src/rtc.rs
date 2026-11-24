//! Word image of the record for `rtc_fast` persistent RAM (ESP32-C5, ESP32-C6).

use crate::{Evidence, HangRecord, ResetLayer};

/// Number of words in the image.
pub const RTC_WORDS: usize = 7;
/// The image of storage that holds no record. Decodes to `None`.
pub const RTC_EMPTY: [u32; RTC_WORDS] = [0; RTC_WORDS];

/// Identifies this layout; bumped on a layout change so an image written by
/// older firmware is discarded rather than misread. "WDG2".
const MAGIC: u32 = 0x5744_4732;

const WORD_MAGIC: usize = 0;
const WORD_COUNT: usize = 1;
const WORD_FLAGS: usize = 2;
const WORD_UPTIME_LO: usize = 3;
const WORD_UPTIME_HI: usize = 4;
const WORD_STALE: usize = 5;
const WORD_CHECKSUM: usize = 6;

const FLAG_OWED: u32 = 1 << 0;
const FLAG_BACKSTOP: u32 = 1 << 1;
const EVIDENCE_SHIFT: u32 = 2;
const EVIDENCE_MASK: u32 = 0b11;
const EVIDENCE_NONE: u32 = 0;
const EVIDENCE_FRESH: u32 = 1;
const EVIDENCE_HELD: u32 = 2;
const FLAGS_DEFINED: u32 = FLAG_OWED | FLAG_BACKSTOP | (EVIDENCE_MASK << EVIDENCE_SHIFT);

fn checksum(image: &[u32; RTC_WORDS]) -> u32 {
    image[..WORD_CHECKSUM]
        .iter()
        .fold(0u32, |sum, word| sum.wrapping_add(*word))
}

/// Encode `record` into its retained image.
#[must_use]
#[expect(
    clippy::cast_possible_truncation,
    reason = "the u64 uptime is deliberately split into its two halves"
)]
pub fn encode(record: &HangRecord) -> [u32; RTC_WORDS] {
    let evidence = match record.evidence {
        Evidence::None => EVIDENCE_NONE,
        Evidence::Fresh => EVIDENCE_FRESH,
        Evidence::Held => EVIDENCE_HELD,
    };
    let mut flags = evidence << EVIDENCE_SHIFT;
    if record.owed {
        flags |= FLAG_OWED;
    }
    if record.last_layer == ResetLayer::Backstop {
        flags |= FLAG_BACKSTOP;
    }

    let mut image = RTC_EMPTY;
    image[WORD_MAGIC] = MAGIC;
    image[WORD_COUNT] = record.reset_count;
    image[WORD_FLAGS] = flags;
    image[WORD_UPTIME_LO] = record.uptime_ms as u32;
    image[WORD_UPTIME_HI] = (record.uptime_ms >> 32) as u32;
    image[WORD_STALE] = record.stale_mask;
    image[WORD_CHECKSUM] = checksum(&image);
    image
}

/// Decode a retained image. `None` when it holds no valid record: storage
/// that lost power, an image from another layout, or a torn write.
#[must_use]
pub fn decode(image: &[u32; RTC_WORDS]) -> Option<HangRecord> {
    if image[WORD_MAGIC] != MAGIC || image[WORD_CHECKSUM] != checksum(image) {
        return None;
    }

    let flags = image[WORD_FLAGS];
    if flags & !FLAGS_DEFINED != 0 {
        return None;
    }
    let evidence = match (flags >> EVIDENCE_SHIFT) & EVIDENCE_MASK {
        EVIDENCE_NONE => Evidence::None,
        EVIDENCE_FRESH => Evidence::Fresh,
        EVIDENCE_HELD => Evidence::Held,
        _ => return None,
    };

    Some(HangRecord {
        reset_count: image[WORD_COUNT],
        owed: flags & FLAG_OWED != 0,
        last_layer: if flags & FLAG_BACKSTOP != 0 {
            ResetLayer::Backstop
        } else {
            ResetLayer::Staged
        },
        evidence,
        uptime_ms: u64::from(image[WORD_UPTIME_LO]) | (u64::from(image[WORD_UPTIME_HI]) << 32),
        stale_mask: image[WORD_STALE],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPTIME_MS: u64 = 0x0000_0012_3456_789A;
    const STALE: u32 = 0b101;
    const COUNT: u32 = 7;
    /// Magic of the format this one replaces.
    const PREVIOUS_MAGIC: u32 = 0x5744_4731;
    const DATA_WORDS: usize = RTC_WORDS - 1;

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

    fn sealed(mut image: [u32; RTC_WORDS]) -> [u32; RTC_WORDS] {
        image[DATA_WORDS] = image[..DATA_WORDS]
            .iter()
            .fold(0u32, |sum, word| sum.wrapping_add(*word));
        image
    }

    #[test]
    fn rtc_round_trips_every_state() {
        for record in every_state() {
            assert_eq!(decode(&encode(&record)), Some(record));
        }
    }

    #[test]
    fn rtc_rejects_a_zeroed_image() {
        assert_eq!(decode(&RTC_EMPTY), None);
    }

    #[test]
    fn rtc_rejects_the_previous_format() {
        let mut image = encode(&HangRecord::NEW);
        image[0] = PREVIOUS_MAGIC;
        assert_eq!(decode(&sealed(image)), None);
    }

    #[test]
    fn rtc_rejects_a_torn_image() {
        for record in every_state() {
            for word in 0..DATA_WORDS {
                let mut image = encode(&record);
                image[word] ^= 1;
                assert_eq!(decode(&image), None, "word {word} of {record:?}");
            }
        }
    }

    #[test]
    fn rtc_rejects_flags_it_does_not_define() {
        const FLAGS_WORD: usize = 2;
        const EVIDENCE_SHIFT: u32 = 2;
        const FIRST_UNDEFINED_BIT: u32 = 4;

        let mut undefined_evidence = encode(&HangRecord::NEW);
        undefined_evidence[FLAGS_WORD] |= 0b11 << EVIDENCE_SHIFT;
        assert_eq!(decode(&sealed(undefined_evidence)), None);

        let mut undefined_bit = encode(&HangRecord::NEW);
        undefined_bit[FLAGS_WORD] |= 1 << FIRST_UNDEFINED_BIT;
        assert_eq!(decode(&sealed(undefined_bit)), None);
    }
}
