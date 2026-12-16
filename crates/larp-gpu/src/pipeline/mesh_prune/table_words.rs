//! Gather a complete mesh b0 suffix from current CPU table mirrors.
//!
//! Call once, immediately after a successful ordinary stage_lists. The
//! table writes, descriptor staging, hazard checks and convergence into a
//! single bound t252 scratch view must have completed normally. Keep the
//! ordinary PSO selectable until publication succeeds. Never read back a
//! mapped upload, hold a descriptor, rescan title data or retry a bind.

// Keep these conservative limits in sync with table_projection in the
// shader crate and draw::LIST_MOST. A mismatch must fail closed.
const MAX_WORDS: usize = 6;
const LIST_MOST: usize = 1 << 14;
const MAX_TABLES: usize = 64;

/// One original Placed record, in the same order as the stage's made list.
/// Use Placed.len and Placed.slot. For a standing table the caller checks
/// the Built owner, heap, list, live serial and part, and supplies the
/// *Built* chunk, byte offset and words. A cached stage-specific copy with
/// no matching CPU mirror is ineligible. For a stage's own placed list,
/// use its final chunk and offset and the corresponding exact subslice of
/// TableScratch.words, after every twin, byte-view and shift adjustment.
#[derive(Clone, Copy)]
pub(crate) struct Mirror<'a> {
    pub(crate) slot: u8,
    pub(crate) len: usize,
    pub(crate) chunk: usize,
    pub(crate) offset: u64,
    pub(crate) words: &'a [u32],
}

/// The entries come from the validated sibling, in physical suffix order.
/// The first index is the unpadded base user count. The values span exactly
/// the widened, rounded mesh b0 parameter. Leave every word unchanged on any
/// refusal and never touch existing indexed SRV inputs or final padding.
pub(crate) fn publish<'a>(
    entries: &[(u8, u32)],
    first: usize,
    made: &[(u8, u32)],
    target: usize,
    mirrors: impl IntoIterator<Item = Mirror<'a>>,
    values: &mut [u32],
) -> bool {
    let cap = larp_shader::emit::stage_root_cap(larp_shader::HwStage::Ms) as usize;
    if target == 0
        || !(1..=MAX_WORDS).contains(&entries.len())
        || !(1..=MAX_TABLES).contains(&made.len())
        // At minimum the base has a table, USER_ZERO and one indexed SRV.
        || first < 3
        || first > cap
        || values.len() > cap
        || (first + entries.len()).next_multiple_of(4) != values.len()
    {
        return false;
    }
    gather::<MAX_WORDS>(entries, made, target, mirrors, &mut values[first..first + entries.len()])
}

/// Gather complete words after the lists converge. Each caller supplies
/// its own previously validated output layout. The root limit above must
/// not constrain a separate, privately allocated CBV.
pub(crate) fn gather<'a, const LIMIT: usize>(
    entries: &[(u8, u32)],
    made: &[(u8, u32)],
    target: usize,
    mirrors: impl IntoIterator<Item = Mirror<'a>>,
    values: &mut [u32],
) -> bool {
    if target == 0
        || !(1..=LIMIT).contains(&entries.len())
        || values.len() != entries.len()
        || !(1..=MAX_TABLES).contains(&made.len())
    {
        return false;
    }
    for (i, &key) in entries.iter().enumerate() {
        if key.1 >= LIST_MOST as u32 || entries[..i].contains(&key) {
            return false;
        }
    }

    let mut pending = [0u32; LIMIT];
    let mut resolved = 0;
    let mut mirrors = mirrors.into_iter();
    for (i, &(slot, encoded)) in made.iter().enumerate() {
        let Some(mirror) = mirrors.next() else {
            return false;
        };
        // The compiler proves exactly ((b0 >> 5) << 2) + 4*k. The
        // allocation belongs to this successful, whole-chunk raw view.
        // Lists inside one allocation can start only four bytes apart.
        if mirror.slot != slot
            || mirror.chunk != target
            || mirror.len != mirror.words.len()
            || !(1..=LIST_MOST).contains(&mirror.len)
            || mirror.offset >= 1 << 25
            || mirror.offset % 4 != 0
            || mirror.offset * 8 != u64::from(encoded)
        {
            return false;
        }
        let end = mirror.offset + 4 * mirror.len as u64;
        // Refuse duplicate slots and overlapping lists. An alias may be
        // legitimate but is not evidence of one authoritative CPU mirror.
        if made.iter().enumerate().any(|(j, &(other, start))| {
            let start = u64::from(start) >> 3;
            j != i && (other == slot || (mirror.offset <= start && start < end))
        }) {
            return false;
        }
        for (j, &(wanted, k)) in entries.iter().enumerate() {
            if wanted != slot {
                continue;
            }
            let Some(&word) = mirror.words.get(k as usize) else {
                return false;
            };
            // k < 2^14 and encoded < 2^28 bound all the DWORD arithmetic.
            let byte = ((encoded >> 5) << 2) + k * 4;
            if u64::from(byte) != mirror.offset + 4 * u64::from(k) || u64::from(byte) + 4 > end {
                return false;
            }
            // All 32 bits are data, even a null, inline or shifted word.
            pending[j] = word;
            resolved += 1;
        }
    }
    if mirrors.next().is_some() || resolved != entries.len() {
        return false;
    }
    values.copy_from_slice(&pending[..resolved]);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(slot: u8, offset: u64, words: &[u32]) -> Mirror<'_> {
        Mirror {
            slot,
            len: words.len(),
            chunk: 8,
            offset,
            words,
        }
    }

    fn refused(keys: &[(u8, u32)], made: &[(u8, u32)], views: &[Mirror<'_>]) {
        let mut values = [0xa599_1337; 12];
        let before = values;
        assert!(!publish(
            keys,
            4,
            made,
            8,
            views.iter().copied(),
            &mut values[..(4 + keys.len()).next_multiple_of(4)]
        ));
        assert_eq!(values, before);
    }

    #[test]
    fn uses_current_final_words_in_suffix_order_preserving_prefix_and_padding() {
        let own = [0x8000_1234, 0x3000_3210, 0xffff_ffff];
        let second = [0, 0x1800_0001, 0xcccc_aaaa];
        let keys = [(200, 1), (3, 2), (200, 0), (3, 0), (200, 2), (3, 1)];
        let made = [(3, 4 * 8), (200, 16 * 8)];
        let mut values = [0x5555_aaaa; 12];
        assert!(publish(
            &keys,
            5,
            &made,
            8,
            [placed(3, 4, &own), placed(200, 16, &second)],
            &mut values
        ));
        assert_eq!(&values[..5], &[0x5555_aaaa; 5]);
        assert_eq!(
            &values[5..11],
            &[second[1], own[2], second[0], own[0], second[2], own[1]]
        );
        assert_eq!(values[11], 0x5555_aaaa);
        let changed = [0x1234_5678, 0, u32::MAX];
        assert!(publish(
            &keys,
            5,
            &made,
            8,
            [placed(3, 4, &changed), placed(200, 16, &second)],
            &mut values
        ));
        assert_eq!(values[8], changed[0]);
        assert_eq!(values[10], 0);
    }

    #[test]
    fn stale_standing_location_wrong_chunk_and_missing_owner_leave_no_partial_suffix() {
        let keys = [(1, 0), (2, 0)];
        let made = [(1, 0), (2, 32)];
        let a = placed(1, 0, &[111]);
        let b = placed(2, 4, &[222]);
        refused(&keys, &made, &[a]);
        refused(&keys, &made, &[a, b, b]);
        refused(&keys, &made, &[b, a]);
        refused(&keys, &made, &[a, Mirror { offset: 8, ..b }]);
        refused(&keys, &made, &[a, Mirror { chunk: 7, ..b }]);
        refused(&keys, &made, &[a, Mirror { len: 2, ..b }]);
        refused(&keys, &made, &[a, Mirror { slot: 1, ..b }]);
        refused(&keys, &[(1, 0), (2, 33)], &[a, b]);
        refused(&keys, &[(1, 0), (1, 32)], &[a, Mirror { slot: 1, ..b }]);
    }

    #[test]
    fn rejects_lone_sentinel_duplicate_keys_aliases_and_empty_lists() {
        let a = placed(0, 0, &[0x8000_0000]);
        let b = placed(1, 0, &[0]);
        let keys = [(0, 0)];
        refused(&keys, &[], &[a]);
        refused(&keys, &[(0, 0)], &[]);
        refused(&keys, &[(0, 0)], &[placed(0, 0, &[])]);
        refused(&keys, &[(0, 0), (1, 0)], &[a, b]);
        refused(
            &keys,
            &[(1, 0), (0, 32)],
            &[placed(1, 0, &[1, 2]), placed(0, 4, &[3])],
        );
        refused(&[(0, 0), (0, 0)], &[(0, 0)], &[a]);
        refused(&[(0, 1)], &[(0, 0)], &[a]);
        refused(&[(0, 0), (1, 0)], &[(0, 0)], &[a]);
        refused(&[], &[(0, 0)], &[a]);
        refused(&[(0, 0); MAX_WORDS + 1], &[(0, 0)], &[a]);
    }

    #[test]
    fn checks_address_encoding_limits_and_last_access() {
        let mut list = vec![0; LIST_MOST];
        list[LIST_MOST - 1] = u32::MAX;
        let last = [(5, LIST_MOST as u32 - 1)];
        let offset = (1u64 << 25) - 4;
        let made = [(5, (offset * 8) as u32)];
        let v = placed(5, offset, &list);
        let mut values = [0; 4];
        assert!(publish(&last, 3, &made, 8, [v], &mut values));
        assert_eq!(values[3], u32::MAX);
        refused(&[(5, LIST_MOST as u32)], &made, &[v]);
        refused(
            &last,
            &[(5, 1 << 28)],
            &[Mirror {
                offset: 1 << 25,
                ..v
            }],
        );
        refused(&last, &[(5, 16)], &[Mirror { offset: 2, ..v }]);
        refused(
            &last,
            &[(5, 0)],
            &[Mirror {
                offset: u64::MAX,
                ..v
            }],
        );
        list.push(7);
        refused(&last, &made, &[placed(5, offset, &list)]);
    }

    #[test]
    fn checks_exact_rounded_width_and_nonzero_target() {
        let keys = [(4, 0)];
        let made = [(4, 0)];
        let table = placed(4, 0, &[42]);
        let mut values = [999; 32];
        for (first, width) in [
            (0, 4),
            (2, 4),
            (3, 3),
            (3, 8),
            (4, 4),
            (28, 32),
            (usize::MAX, 4),
        ] {
            assert!(!publish(
                &keys,
                first,
                &made,
                8,
                [table],
                &mut values[..width]
            ));
        }
        assert!(!publish(
            &keys,
            3,
            &made,
            0,
            [Mirror { chunk: 0, ..table }],
            &mut values[..4]
        ));
        assert_eq!(values, [999; 32]);
    }

    #[test]
    fn independent_raw_byte_oracle_for_every_misalignment_within_a_row() {
        let mut bytes = [0u8; 512];
        let mut state = 19u32;
        for b in &mut bytes {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (state >> 24) as u8;
        }
        let list: Vec<_> = bytes
            .chunks_exact(4)
            .map(|v| u32::from_le_bytes(v.try_into().unwrap()))
            .collect();
        for base in 0..=96usize {
            let encoded = (base * 32) as u32;
            let keys = [(42, 31), (42, 0), (42, 11), (42, 16)];
            let mut values = [0; 8];
            let m = placed(42, (base * 4) as u64, &list[base..base + 32]);
            assert!(publish(&keys, 4, &[(42, encoded)], 8, [m], &mut values));
            for (i, &(_, k)) in keys.iter().enumerate() {
                let at = (encoded as usize / 32 + k as usize) * 4;
                assert_eq!(values[4 + i].to_le_bytes().as_slice(), &bytes[at..at + 4]);
            }
        }
    }
}
