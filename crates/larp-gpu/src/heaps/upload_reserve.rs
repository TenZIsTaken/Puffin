//! Keep complete upload placements available in active heaps instead of
//! permanently pinning a separate empty heap for the refill reserve.
//!
//! Each free interval of n bytes holds floor(n / MOST) independent maximum
//! requests. Taking len <= MOST at its start destroys one such placement iff
//! len > n % MOST. Prefer requests that fit in the remainder. This changes
//! neither the upload size nor the lifetime of any outstanding placement.
//!
//! The only extra release is a sole, continuously empty 128 MiB heap. Three
//! maximum requests must have fitted elsewhere throughout the observation
//! period, leaving the normal reserve of two even after another maximum cut.
//! A subsequent growth attempt ends the experiment for the process. Refill
//! and emergency trimming always retain their original triggers.

use super::{Growth, HEAP, Heap, MOST, STEP, UPLOAD_IDLE_MS, UPLOAD_LIMIT};

const REQUIRED: u64 = 3;
// Bound the additional work under POOLS. On overflow use the ordinary
// placement without attempting to infer room from free_bytes or largest.
const MAX_HEAPS: usize = 32;
const MAX_RUNS: usize = 128;

pub(super) fn requested() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(all(
            windows,
            feature = "replay",
            not(feature = "diagnostics")
        )) && std::env::var("LARP_UPLOAD_RESERVE_PACK").as_deref() == Ok("1")
            && !crate::host::on_wine()
            && !larp_core::host::on_macos()
            && crate::perf_flags::heap_grow_one()
            && crate::perf_flags::upload_heap_retain()
    })
}

#[derive(Clone, Copy)]
struct Watch {
    slot: usize,
    empty_since: u64,
    start: u64,
}

#[derive(Default)]
pub(super) struct Policy {
    active: bool,
    prefilled: bool,
    watch: Option<Watch>,
    detached: Option<u64>,
    rebound: bool,
    demand: bool,
}

#[derive(Clone, Copy)]
struct Hole {
    slot: usize,
    at: u64,
    size: u64,
    free: u64,
}

impl Hole {
    fn cost(self, len: u64) -> (bool, u64, u64) {
        (self.size % MOST < len, self.free, self.size)
    }
}

// Consider only nonempty heaps. An empty heap is always the last resort,
// just as with the ordinary upload allocator on uniform-sized heaps.
fn inspect<T>(heaps: &[Option<Heap<T>>], len: u64) -> Option<(u64, Option<Hole>)> {
    if heaps.len() > MAX_HEAPS {
        return None;
    }
    let mut room = 0;
    let mut left = MAX_RUNS;
    let mut best: Option<Hole> = None;
    for (slot, h) in heaps.iter().enumerate() {
        let Some(h) = h else { continue };
        if h.size != HEAP {
            return None;
        }
        if h.empty() {
            continue;
        }
        left = left.checked_sub(h.free.len())?;
        for (&at, &size) in &h.free {
            room += size / MOST;
            if len > 0 && size >= len {
                let hole = Hole {
                    slot,
                    at,
                    size,
                    free: h.free_bytes,
                };
                if best.is_none_or(|b| hole.cost(len) < b.cost(len)) {
                    best = Some(hole);
                }
            }
        }
    }
    Some((room, best))
}

impl Policy {
    pub(super) const fn new() -> Self {
        Self {
            active: false,
            prefilled: false,
            watch: None,
            detached: None,
            rebound: false,
            demand: false,
        }
    }

    pub(super) fn active(&self) -> bool {
        self.active
    }

    // Called for attempts, including failures. The first rebound and the
    // first synchronous growth are distinct evidence if refill happened
    // first. No tracing or driver calls while POOLS is locked.
    pub(super) fn growing(&mut self, compatible: bool, speculative: bool) -> Option<u64> {
        self.watch = None;
        self.active = compatible && self.detached.is_none();
        if speculative {
            self.prefilled = false;
        }
        let detached = self.detached?;
        let report = !self.rebound || (!speculative && !self.demand);
        self.rebound = true;
        self.demand |= !speculative;
        report.then_some(detached)
    }

    pub(super) fn prefilled(&mut self) {
        // Require an actual successful background refill on this device.
        self.prefilled = true;
    }

    /// A free that leaves the heap active can only increase room: it
    /// inserts or coalesces free intervals. Once a heap becomes empty it
    /// no longer contributes, even if the return policy keeps it.
    pub(super) fn emptied(&mut self) {
        self.watch = None;
    }

    pub(super) fn take<T>(
        &mut self,
        heaps: &mut [Option<Heap<T>>],
        len: u64,
        normal: bool,
    ) -> Option<(usize, u64)> {
        if self.active
            && normal
            && len > 0
            && len <= MOST
            && len.is_multiple_of(STEP)
            && let Some((room, Some(hole))) = inspect(heaps, len)
            && let Some(h) = &mut heaps[hole.slot]
        {
            if room < REQUIRED + u64::from(hole.cost(len).0) {
                self.watch = None;
            }
            h.claim(hole.at, hole.size, len);
            return Some((hole.slot, hole.at));
        }
        // Includes taking the candidate itself or losing exact coverage.
        // Invalidate before it can be returned in the same millisecond.
        self.watch = None;
        super::reserve(heaps, len, false)
    }

    /// Returns the exact slot to detach under the same pool lock and the
    /// number of independent maximum placements left after its removal.
    pub(super) fn sweep<T>(
        &mut self,
        heaps: &[Option<Heap<T>>],
        growth: Growth,
        limit: usize,
        permit: bool,
        now: u64,
    ) -> Option<(usize, u64)> {
        let prior = self.watch.take();
        if !self.active
            || !self.prefilled
            || self.detached.is_some()
            || !permit
            || limit != UPLOAD_LIMIT
            || growth != Growth::Ready
        {
            return None;
        }
        let (room, _) = inspect(heaps, 0)?;
        if room < REQUIRED {
            return None;
        }
        let mut empty = heaps
            .iter()
            .enumerate()
            .filter_map(|(slot, h)| h.as_ref().filter(|h| h.empty()).map(|h| (slot, h)));
        let (slot, heap) = empty.next()?;
        let empty_since = heap.empty_since?;
        if empty.next().is_some()
            || empty_since > now
            || heap.largest != HEAP
            || heap.free.len() != 1
            || heap.free.get(&0) != Some(&HEAP)
        {
            return None;
        }
        let start = prior
            .filter(|p| p.slot == slot && p.empty_since == empty_since && p.start <= now)
            .map_or(now, |p| p.start);
        if now - start < UPLOAD_IDLE_MS {
            self.watch = Some(Watch {
                slot,
                empty_since,
                start,
            });
            return None;
        }
        self.detached = Some(now);
        Some((slot, room))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Arena = [Option<Heap<()>>; 4];
    const NOW: u64 = 12_000;

    fn policy() -> Policy {
        let mut p = Policy::new();
        assert_eq!(p.growing(true, true), None);
        p.prefilled();
        p
    }

    fn arena() -> Arena {
        // The middle heap is completely empty and has aged already.
        // Three independent maximum requests fit outside it.
        [
            Some(Heap::new((), HEAP, HEAP - MOST, None)),
            Some(Heap::new((), HEAP, 0, Some(0))),
            Some(Heap::new((), HEAP, HEAP - MOST - STEP, None)),
            Some(Heap::new((), HEAP, HEAP - MOST, None)),
        ]
    }

    fn sweep(p: &mut Policy, a: &Arena, now: u64) -> Option<(usize, u64)> {
        p.sweep(a, Growth::Ready, UPLOAD_LIMIT, true, now)
    }

    #[test]
    fn preserves_three_contiguous_slots_across_small_traffic_and_detaches_only_the_spare() {
        let mut p = policy();
        let mut a = arena();
        assert_eq!(sweep(&mut p, &a, NOW), None);
        let cut = p.take(&mut a, STEP, true).unwrap();
        assert_eq!(cut, (2, HEAP - MOST - STEP));
        assert_eq!(sweep(&mut p, &a, NOW + UPLOAD_IDLE_MS - 1), None);
        assert_eq!(sweep(&mut p, &a, NOW + UPLOAD_IDLE_MS), Some((1, 3)));
        let retired = a[1].take().unwrap();
        assert!(retired.empty());
        // The first and next two maximum requests really fit. All
        // original live bytes and the tiny allocation remain untouched.
        for index in [0, 2, 3] {
            assert_eq!(p.take(&mut a, MOST, true), Some((index, HEAP - MOST)));
        }
        assert_eq!(p.take(&mut a, STEP, true), None);
    }

    #[test]
    fn same_free_bytes_split_across_holes_never_count_as_a_complete_chunk() {
        let mut p = policy();
        let mut a = arena();
        let h = a[0].as_mut().unwrap();
        h.claim(HEAP - MOST, MOST, STEP);
        h.put(0, STEP);
        assert_eq!(h.free_bytes, MOST);
        assert_eq!(inspect(&a, 0).unwrap().0, 2);
        for t in [NOW, 3 * NOW] {
            assert_eq!(sweep(&mut p, &a, t), None);
        }
        // Coalescing two intervals creates real capacity. Start a fresh
        // observation even though the spare itself is old.
        a[0].as_mut().unwrap().put(HEAP - MOST, STEP);
        assert_eq!(sweep(&mut p, &a, 4 * NOW), None);
        assert_eq!(sweep(&mut p, &a, 5 * NOW), Some((1, 3)));
    }

    #[test]
    fn transient_low_water_or_same_slot_reuse_restarts_the_entire_watch() {
        for reuse in [false, true] {
            let mut p = policy();
            let mut a = arena();
            assert_eq!(sweep(&mut p, &a, NOW), None);
            // Simulate a burst and full return between two sweeps, even
            // keeping the same clock value for a re-emptied heap.
            for _ in 0..if reuse { 4 } else { 1 } {
                p.take(&mut a, MOST, true).unwrap();
            }
            assert!(p.watch.is_none());
            if reuse {
                assert!(!a[1].as_ref().unwrap().empty());
            }
            a = arena();
            assert_eq!(sweep(&mut p, &a, 2 * NOW), None);
            assert_eq!(sweep(&mut p, &a, 3 * NOW), Some((1, 3)));
        }

        let mut p = policy();
        let a = arena();
        assert_eq!(sweep(&mut p, &a, NOW), None);
        p.emptied(); // a second heap emptied and was reused between sweeps
        assert_eq!(sweep(&mut p, &a, 2 * NOW), None);
        assert_eq!(sweep(&mut p, &a, 3 * NOW), Some((1, 3)));
    }

    #[test]
    fn default_disabled_failed_and_pressure_placements_keep_ordinary_first_fit() {
        for mut p in [Policy::default(), policy()] {
            let normal = !p.active();
            assert_eq!(p.take(&mut arena(), STEP, normal), Some((0, HEAP - MOST)));
        }
        let mut p = policy();
        assert_eq!(p.growing(false, true), None);
        assert_eq!(p.take(&mut arena(), STEP, true), Some((0, HEAP - MOST)));
        let mut a = arena();
        let mut first = Heap::new((), HEAP, HEAP, None);
        for i in 0..=MAX_RUNS {
            first.put(2 * i as u64 * STEP, STEP);
        }
        a[0] = Some(first);
        assert!(inspect(&a, STEP).is_none());
        let expected = super::super::reserve(&mut a, STEP, false);
        assert_eq!(expected, Some((0, 0)));
        a[0].as_mut().unwrap().put(0, STEP);
        let mut p = policy();
        assert_eq!(p.take(&mut a, STEP, true), expected);
    }

    #[test]
    fn pressure_growth_and_missing_permit_preempt_optional_release() {
        let a = arena();
        for (growth, limit, permit) in [
            (Growth::Ready, 0, true),
            (Growth::Ready, 1, true),
            (Growth::Ready, UPLOAD_LIMIT, false),
            (Growth::Unsupported, UPLOAD_LIMIT, true),
            (Growth::RetryAfter(0), UPLOAD_LIMIT, true),
        ] {
            let mut p = policy();
            assert_eq!(sweep(&mut p, &a, NOW), None);
            assert_eq!(p.sweep(&a, growth, limit, permit, 2 * NOW), None);
            assert_eq!(sweep(&mut p, &a, 3 * NOW), None);
            assert_eq!(sweep(&mut p, &a, 4 * NOW), Some((1, 3)));
        }
        let mut p = policy();
        assert_eq!(p.growing(true, true), None);
        for t in [NOW, 3 * NOW] {
            assert_eq!(sweep(&mut p, &a, t), None); // unsuccessful prefill
        }
    }

    #[test]
    fn only_one_complete_and_known_empty_heap_is_admissible() {
        for shape in 0..6 {
            let mut p = policy();
            let mut a = arena();
            match shape {
                0 => a[1] = None,
                1 => a[1] = Some(Heap::new((), HEAP, STEP, None)),
                2 => a[1] = Some(Heap::new((), HEAP / 2, 0, Some(0))),
                3 => a[1] = Some(Heap::new((), HEAP, 0, None)),
                4 => a[1].as_mut().unwrap().free.clear(),
                _ => {
                    a[0] = Some(Heap::new((), HEAP, 0, Some(0)));
                    a[3] = Some(Heap::new((), HEAP, MOST, None));
                }
            }
            for t in [NOW, 2 * NOW] {
                assert_eq!(sweep(&mut p, &a, t), None);
            }
        }
    }

    #[test]
    fn growth_after_release_ends_packing_and_reports_first_rebound_and_demand_only() {
        for speculative in [false, true] {
            let mut p = policy();
            let a = arena();
            assert_eq!(sweep(&mut p, &a, NOW), None);
            assert_eq!(sweep(&mut p, &a, 2 * NOW), Some((1, 3)));
            assert_eq!(sweep(&mut p, &a, 3 * NOW), None);
            assert_eq!(p.growing(true, speculative), Some(2 * NOW));
            assert!(!p.active());
            assert_eq!(p.growing(true, true), None);
            assert_eq!(p.growing(true, false), speculative.then_some(2 * NOW));
            assert_eq!(p.growing(true, false), None);
            p.prefilled();
            assert_eq!(sweep(&mut p, &a, 4 * NOW), None);
            assert_eq!(sweep(&mut p, &a, 5 * NOW), None);
        }
    }

    #[test]
    fn interleaved_cuts_and_returns_match_an_independent_tile_bitmap() {
        let mut p = policy();
        let mut heaps: Arena = std::array::from_fn(|_| Some(Heap::new((), HEAP, 0, Some(0))));
        let mut used = vec![vec![false; (HEAP / STEP) as usize]; heaps.len()];
        let mut cuts: Vec<(usize, usize, usize)> = Vec::new();
        let mut seed = 13u32;
        let mut random = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as usize
        };
        for _ in 0..1024 {
            if !cuts.is_empty() && random() % 5 < 2 {
                let (slot, at, width) = cuts.swap_remove(random() % cuts.len());
                let h = heaps[slot].as_mut().unwrap();
                h.put(at as u64 * STEP, width as u64 * STEP);
                if h.empty() {
                    p.emptied();
                }
                used[slot][at..at + width].fill(false);
            } else {
                let width = 1 + random() % (MOST / STEP) as usize;
                if let Some((slot, offset)) = p.take(&mut heaps, width as u64 * STEP, true) {
                    assert_eq!(offset % STEP, 0);
                    let at = (offset / STEP) as usize;
                    let dst = &mut used[slot][at..at + width];
                    assert!(!dst.iter().any(|b| *b));
                    dst.fill(true);
                    cuts.push((slot, at, width));
                } else {
                    assert!(
                        used.iter()
                            .all(|bits| bits.split(|b| *b).all(|run| run.len() < width))
                    );
                }
            }
            let mut expected = 0;
            for (bits, slot) in used.iter().zip(&heaps) {
                let h = slot.as_ref().unwrap();
                let free = bits.split(|b| *b).map(|run| run.len() as u64 * STEP);
                assert_eq!(h.free_bytes, free.clone().sum::<u64>());
                assert_eq!(h.largest, free.clone().max().unwrap());
                if bits.iter().any(|b| *b) {
                    expected += free.map(|n| n / MOST).sum::<u64>();
                }
            }
            assert_eq!(inspect(&heaps, 0).unwrap().0, expected);
        }
    }
}
