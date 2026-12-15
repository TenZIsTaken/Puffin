//! Reuse a transient list's editable entries in place after proving that
//! the previous layout still describes them. The normal carry eligibility,
//! snapshot, dirty mask and per-entry record checks still apply in draw.rs.

use super::super::{CLASS_SHIFT, Described, INDEX, Layout, N, add, decode, with_layout};
use std::sync::OnceLock;

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        if std::env::var("LARP_REPLAY_TABLE_REUSE").as_deref() != Ok("1") {
            return false;
        }
        if std::env::var_os("LARP_TABLE_REPLAY_CAPTURE").is_some() {
            tracing::warn!("disabling transient layout reuse for table capture");
            return false;
        }
        tracing::info!("experimental transient layout reuse enabled");
        true
    })
}

/// The count and whether the prior list's entries are still in place.
/// A persistent table or a missing layout takes the ordinary path.
pub(crate) fn prepare(
    described: Described,
    eligible_count: Option<u32>,
    entries: &mut Vec<u32>,
    before: &mut Vec<u32>,
) -> Option<(u32, bool)> {
    if !matches!(described, Described::Transient(_)) || !enabled() {
        return None;
    }
    with_layout(described, |header, words| {
        let (keep, hit) = rebuild(header, words, eligible_count, entries, before);
        add(if hit { N::ReuseHit } else { N::ReuseMiss }, 1);
        (u32::from(header.count), keep)
    })
}

fn rebuild(
    header: Layout,
    words: &[[u8; 4]],
    eligible_count: Option<u32>,
    entries: &mut Vec<u32>,
    before: &mut Vec<u32>,
) -> (bool, bool) {
    // The two class boundaries and word count determine all classes.
    // The slot count is checked separately against the prior build. The
    // marker bit is outside the fields of an ordinary walked entry.
    let [srv, uav, _] = header.runs();
    let tag = srv as u32 | (uav as u32) << 16 | 1 << 25;
    let eligible = eligible_count == Some(u32::from(header.count));
    if eligible && before.first() == Some(&tag) {
        let raw = &before[1..];
        // SAFETY: a word is exactly four initialized bytes. Byte arrays
        // require only byte alignment. The immutable borrow ends here.
        let previous =
            unsafe { std::slice::from_raw_parts(raw.as_ptr().cast::<[u8; 4]>(), raw.len()) };
        if previous == words {
            return (true, true);
        }
    }

    // On a miss compare semantic shapes too. Bits outside the index can
    // change without changing the slot list, including for duplicates and
    // out-of-range indices. Preserve the existing carry decision exactly.
    before.clear();
    before.reserve(words.len() + 1);
    decode(header, words, before);
    const SHAPE: u32 = INDEX | 3 << CLASS_SHIFT;
    let keep = eligible
        && entries.len() == before.len()
        && entries
            .iter()
            .zip(&*before)
            .all(|(e, old)| (e ^ old) & SHAPE == 0);
    if !keep {
        std::mem::swap(entries, before);
    }
    // The old contents of before are no longer needed. No title references
    // escape the read and no separate cache or lock is required.
    before.clear();
    before.reserve(words.len() + 1);
    before.push(tag);
    before.extend(words.iter().copied().map(u32::from_ne_bytes));
    (keep, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_hit_keeps_bookkeeping_and_changed_inputs_preserve_carry_rules() {
        let mut header = Layout {
            count: 5,
            sizes: [0, 2, 0, 1, 1],
        };
        let mut words = [0u32, 0, 3, 8].map(|i| (i << 16).to_le_bytes());
        let mut entries = Vec::new();
        let mut before = Vec::new();
        let mut step = |h, w: &[[u8; 4]], prior, old: &[u32]| {
            entries.clear();
            entries.extend_from_slice(old);
            let flags = rebuild(h, w, prior, &mut entries, &mut before);
            (flags, entries.clone())
        };
        let initial = [0, 0, 0x10003];
        let flagged = initial.map(|e| e | 0x7400_0000);
        assert_eq!(
            step(header, &words, None, &[]),
            ((false, false), initial.to_vec())
        );
        assert_eq!(
            step(header, &words, Some(5), &flagged),
            ((true, true), flagged.to_vec())
        );
        // Bits the decoder ignores require a comparison on the miss but
        // must not lose carry eligibility. The new raw input becomes the key.
        words[1][0] = 6;
        assert_eq!(
            step(header, &words, Some(5), &flagged),
            ((true, false), flagged.to_vec())
        );
        assert_eq!(
            step(header, &words, Some(5), &flagged),
            ((true, true), flagged.to_vec())
        );
        // The prior list stopped standing, although all words still match.
        assert_eq!(
            step(header, &words, None, &flagged),
            ((false, false), initial.to_vec())
        );
        header.sizes = [0, 1, 0, 2, 1];
        assert_eq!(
            step(header, &words, Some(5), &flagged),
            ((false, false), vec![0, 0x10000, 0x10003])
        );
        header.count = 9;
        assert_eq!(
            step(header, &words, Some(5), &initial),
            ((false, false), vec![0, 0x10000, 0x10003, 0x20008])
        );
    }

    #[test]
    fn repeated_rebuild_matches_fresh_decode_and_previous_shape() {
        const SHAPE: u32 = INDEX | 3 << CLASS_SHIFT;
        let mut entries = Vec::new();
        let mut before = Vec::new();
        let mut expected = Vec::new();
        let mut count = 0;
        for i in 0..4096usize {
            let seed = i / 4;
            let n = (seed % 70) as u8;
            let header = Layout {
                count: (seed % 66) as u16,
                sizes: [0, n / 3, 0, n / 4, n - n / 3 - n / 4],
            };
            let words: Vec<_> = (0..n)
                .map(|j| {
                    let slot = (u32::from(j) * 13 + seed as u32) % 60;
                    let noise = u32::from(i % 4 >= 2);
                    ((slot << 16) | noise).to_le_bytes()
                })
                .collect();
            let eligible = (!i.is_multiple_of(13)).then_some(count);
            let old = entries.clone();
            expected.clear();
            count = decode(header, &words, &mut expected);
            let can_keep = eligible == Some(count)
                && old.iter().map(|v| v & SHAPE).eq(expected.iter().copied());
            let (kept, hit) = rebuild(header, &words, eligible, &mut entries, &mut before);
            assert_eq!(kept, can_keep);
            assert!(!hit || kept);
            assert_eq!(&entries, if can_keep { &old } else { &expected });
            for (j, value) in entries.iter_mut().enumerate() {
                *value = (*value & SHAPE) | (((i + j) as u32 & 31) << 26);
            }
        }
    }
}
