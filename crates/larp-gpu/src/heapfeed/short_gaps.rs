//! Optional sharded upload planner. Count eligible holes in 64-byte bands
//! before spending any of the ordinary gap budget. No title bytes are read
//! during planning. The normal pass still checks every boundary and span.

use super::{COALESCE_GAP, SmallEntry, gap_blocked};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(windows)
            && std::env::var_os("LARP_HEAP_SHORT_GAPS").is_some_and(|s| s == "1")
            && !crate::host::on_wine()
    })
}

/// Charge holes cheaper than the cutoff first, regardless of their address.
/// Only members of the last affordable band compete in address order.
pub(super) struct Budget {
    band: u64,
    left: u64,
}

impl Budget {
    pub(super) fn new<W: SmallEntry>(
        sorted: &[W],
        start: usize,
        mut barriers: &[(usize, usize)],
        width: u64,
        limit: u64,
    ) -> Option<Self> {
        let ordinary = limit * 3 / 4;
        if !(65..=COALESCE_GAP).contains(&width)
            || (sorted.len().saturating_sub(1) as u64).saturating_mul(width) <= ordinary
        {
            return None;
        }
        let mut cost = [0u64; (COALESCE_GAP / 64) as usize];
        let mut total = 0;
        let mut end = sorted.first()?.at();
        for w in sorted {
            let at = w.at();
            let gap = at.saturating_sub(end);
            if gap != 0
                && gap <= width
                && !gap_blocked(
                    start.saturating_add(end as usize),
                    start.saturating_add(at as usize),
                    &mut barriers,
                )
            {
                cost[((gap - 1) / 64) as usize] += gap;
                total += gap;
            }
            end = end.max(at + u64::from(w.len()));
        }
        if total <= ordinary {
            return None;
        }
        let mut left = limit;
        for (band, bytes) in cost.into_iter().enumerate() {
            if bytes > left {
                return Some(Self {
                    band: band as u64,
                    left,
                });
            }
            left -= bytes;
        }
        // All eligible gaps fit. Allow the unspent narrow-gap reserve to
        // cover other writes, still bounded by the exact original byte cap.
        Some(Self {
            band: cost.len() as u64,
            left: 0,
        })
    }

    #[inline]
    pub(super) fn accept(&mut self, gap: u64) -> bool {
        let band = (gap - 1) / 64;
        if band != self.band {
            return band < self.band;
        }
        if gap > self.left {
            return false;
        }
        self.left -= gap;
        true
    }
}

static SUM: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Diagnostic shadow plan for this exact snapshot stream. Never restage,
/// reread title bytes or change the selected blocks. It costs CPU time, so
/// only use in an explicitly instrumented run.
pub(super) fn record(
    writes: &[super::ShardedSmallWrite],
    start: usize,
    barriers: &[(usize, usize)],
    width: u64,
    blocks: usize,
    charged: u64,
) {
    use super::{MAX_BRIDGED_GAP_BYTES, MAX_SPAN_BYTES};
    if (writes.len() as u64).saturating_mul(width) <= MAX_BRIDGED_GAP_BYTES * 3 / 4 {
        return;
    }
    let mut reference = Vec::new();
    let bytes = super::coalesce_spans_into(
        &mut writes.to_vec(),
        start,
        barriers,
        width,
        MAX_SPAN_BYTES,
        MAX_BRIDGED_GAP_BYTES,
        &mut reference,
    );
    for (v, n) in SUM
        .iter()
        .zip([1, reference.len() as u64, blocks as u64, bytes, charged])
    {
        v.fetch_add(n, Ordering::Relaxed);
    }
}

pub(super) fn report() {
    let [batches, original, selected, original_bytes, selected_bytes] =
        SUM.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    if batches != 0 {
        tracing::info!(
            batches,
            original,
            selected,
            original_bytes,
            selected_bytes,
            "large sharded plans: blocks and bridged bytes (LARP_HEAP_SHORT_GAPS)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ShardedSmallWrite, coalesce_with_policy};

    fn word(at: u64, len: u16) -> ShardedSmallWrite {
        ShardedSmallWrite {
            at,
            len,
            ..Default::default()
        }
    }

    #[test]
    fn short_holes_win_across_the_whole_batch() {
        // One early 768-byte hole would exhaust the ordinary wide-gap
        // allowance. Nine later 100-byte holes fit in the same 1 KiB cap.
        let mut input = vec![word(0, 4)];
        input.extend((0..10).map(|i| word(772 + 104 * i, 4)));
        let mut out = Vec::new();
        let mut count = |priority| {
            let bytes =
                coalesce_with_policy(&mut input, 0, &[], 2048, 4096, 1024, &mut out, priority);
            (bytes, out.len())
        };
        assert_eq!(count(false), (768, 10));
        assert_eq!(count(true), (900, 2));
    }

    #[test]
    fn overlapping_runs_and_typed_owners_stay_protected() {
        let mut input = [
            word(906, 4),
            word(0, 10),
            word(4, 10),
            word(900, 4),
            word(200, 4),
        ];
        let mut out = Vec::new();
        // The short hole contains an excluded write. The remaining large
        // hole and the 2-byte hole both fit and receive no extra padding.
        let bytes = coalesce_with_policy(
            &mut input,
            100,
            &[(121, 127)],
            2048,
            4096,
            800,
            &mut out,
            true,
        );
        assert_eq!(bytes, 698);
        assert_eq!(out.len(), 2);
        assert!(out[0].has_overlap);
        assert_eq!((out[0].start, out[0].end), (0, 14));
        assert_eq!((out[1].start, out[1].end), (200, 910));
    }

    #[test]
    fn randomized_snapshot_coverage_and_byte_limits() {
        let mut seed = 712u64;
        let mut random = |n| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) % n
        };
        for _ in 0..300 {
            let mut writes = Vec::new();
            let mut expected = [false; 8192];
            let mut barriers = Vec::new();
            for _ in 0..(5 + random(100)) {
                let at = random(8100);
                let len = 1 + random(80);
                writes.push(word(at, len as u16));
                expected[at as usize..(at + len) as usize].fill(true);
            }
            for (i, &written) in expected.iter().enumerate() {
                if !written && random(300) == 0 {
                    barriers.push((i + 100, i + 101));
                }
            }
            let mut blocks = Vec::new();
            let budget = random(2048);
            let width = 65 + random(1984);
            let charged = coalesce_with_policy(
                &mut writes,
                100,
                &barriers,
                width,
                256,
                budget,
                &mut blocks,
                true,
            );
            let mut covered = [false; 8192];
            for b in blocks {
                assert!(b.start < b.end && b.end - b.start <= 256);
                let span = &mut covered[b.start as usize..b.end as usize];
                assert!(!span.contains(&true));
                span.fill(true);
            }
            for (a, _) in barriers {
                assert!(!covered[a - 100]);
            }
            assert!(
                expected
                    .iter()
                    .zip(covered)
                    .all(|(&required, present)| !required || present)
            );
            let extra = covered
                .iter()
                .zip(expected)
                .filter(|&(&p, e)| p && !e)
                .count();
            assert_eq!(charged, extra as u64);
            assert!(charged <= budget);
        }
    }
}
