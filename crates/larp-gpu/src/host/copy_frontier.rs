//! Submission numbers whose copy-only staging reads have finished.
//!
//! Under the submission lock, record exactly once after the final copy
//! signal. Poll before a subsequent submission. Never substitute this
//! horizon for completion of graphics, scatter, destination or other work.
//! A mixed arena must also cover every non-copy reader with FINISHED.

const CAPACITY: usize = 64;

#[derive(Clone, Copy)]
struct Stamp {
    through: u64,
    fence: u64,
    // A missing publication cannot be certified by a later fence value.
    // Insist on full submission completion through the last such hole.
    full_only: u64,
}

impl Stamp {
    const EMPTY: Self = Self {
        through: 0,
        fence: 0,
        full_only: 0,
    };
}

pub(super) struct Tracker {
    pending: [Stamp; CAPACITY],
    head: usize,
    count: usize,
    last: Stamp,
    observed: u64,
    full: u64,
    covered: u64,
    disabled: bool,
}

impl Tracker {
    pub(super) const fn new() -> Self {
        Self {
            pending: [Stamp::EMPTY; CAPACITY],
            head: 0,
            count: 0,
            last: Stamp::EMPTY,
            observed: 0,
            full: 0,
            covered: 0,
            disabled: false,
        }
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.count = 0;
    }

    /// Some(value) certifies the final signal covering every eligible cut.
    /// The value may repeat, including zero, only when no unsignalled reads
    /// remain. None is an explicit hole. False means no early proof added.
    pub(super) fn record(&mut self, submission: u64, signal: Option<u64>) -> bool {
        if self.disabled {
            return false;
        }
        if submission == u64::MAX || submission <= self.last.through.max(self.full) {
            self.disable();
            return false;
        }
        if submission > self.last.through + 1 {
            self.last.full_only = submission - 1;
        }
        self.last.through = submission;
        let Some(value) = signal else {
            self.last.full_only = submission;
            return false;
        };
        if value == u64::MAX || value < self.last.fence.max(self.observed) {
            self.disable();
            return false;
        }
        self.last.fence = value;
        if self.count != 0 {
            let i = (self.head + self.count - 1) % CAPACITY;
            let tail = self.pending[i];
            // On overflow the newest receipt proves the old tail too.
            // Delaying its release is safe. Dropping the new obligation
            // or attaching its serial to an earlier fence would not be.
            if self.count == CAPACITY
                || (tail.fence == value && tail.full_only == self.last.full_only)
            {
                self.pending[i] = self.last;
                return true;
            }
        }
        self.pending[(self.head + self.count) % CAPACITY] = self.last;
        self.count += 1;
        true
    }

    /// Map one observed copy fence to a contiguous staging frontier. The
    /// removal sentinel or a decreasing fence permanently ends early reuse
    /// on this tracker. Full completion remains independently sufficient.
    pub(super) fn poll(&mut self, completed: u64, finished: u64) -> u64 {
        if finished == u64::MAX {
            self.disable();
            return self.covered;
        }
        self.full = self.full.max(finished);
        self.covered = self.covered.max(self.full);
        if self.disabled || completed == u64::MAX || completed < self.observed {
            self.disable();
            return self.covered;
        }
        self.observed = completed;
        while self.count != 0 {
            let next = self.pending[self.head];
            if next.through > self.full && (next.fence > completed || next.full_only > self.full) {
                break;
            }
            self.covered = self.covered.max(next.through);
            self.count -= 1;
            self.head = (self.head + 1) % CAPACITY;
        }
        self.covered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_signals_cover_neither_late_drain_nor_later_submissions() {
        let mut t = Tracker::new();
        assert!(t.record(1, Some(2)));
        assert!(t.record(2, Some(5)));
        assert!(t.record(3, Some(7)));
        assert_eq!(t.poll(1, 0), 0);
        assert_eq!(t.poll(4, 0), 1);
        assert_eq!(t.poll(5, 0), 2);
        assert_eq!(t.poll(6, 3), 3);
        assert_eq!(t.count, 0);
    }

    #[test]
    fn no_dma_ties_coalesce_across_idle_submissions() {
        let mut t = Tracker::new();
        for n in 1..=150 {
            assert!(t.record(n, Some(0)));
        }
        assert_eq!(t.count, 1);
        assert_eq!(t.poll(0, 0), 150);
        assert!(t.record(151, Some(5)));
        assert!(t.record(152, Some(5)));
        assert_eq!(t.poll(4, 1), 150);
        assert_eq!(t.poll(5, 2), 152);
        assert!(t.record(153, Some(5)));
        assert_eq!(t.poll(5, 2), 153);
    }

    #[test]
    fn holes_and_failed_publications_require_full_completion_even_on_ties() {
        let mut t = Tracker::new();
        assert!(t.record(1, Some(3)));
        assert!(t.record(3, Some(3)));
        assert!(!t.record(4, None));
        assert!(t.record(5, Some(3)));
        assert_eq!(t.poll(3, 0), 1);
        assert_eq!(t.poll(3, 1), 1);
        assert_eq!(t.poll(3, 2), 3);
        assert_eq!(t.poll(3, 4), 5);
        assert!(!t.record(6, None));
        assert!(!t.record(7, None));
        assert!(t.record(8, Some(7)));
        assert_eq!(t.poll(7, 6), 6);
        assert_eq!(t.poll(7, 7), 8);
    }

    #[test]
    fn attaching_midstream_does_not_claim_unrecorded_work() {
        let mut t = Tracker::new();
        assert!(t.record(42, Some(17)));
        assert_eq!(t.poll(17, 40), 40);
        assert_eq!(t.poll(17, 41), 42);
        assert_eq!(t.poll(22, 50), 50);
        assert!(t.record(51, Some(22)));
        assert_eq!(t.poll(22, 50), 51);
    }

    #[test]
    fn overflow_delays_the_tail_and_preserves_holes_after_wraparound() {
        let mut t = Tracker::new();
        let cap = CAPACITY as u64;
        for n in 1..=cap + 20 {
            assert!(t.record(n, Some(n + 9)));
        }
        assert_eq!(t.count, CAPACITY);
        assert_eq!(t.poll(cap + 28, 0), cap - 1);
        assert_eq!(t.poll(cap + 29, 0), cap + 20);
        // Wrap the head away from zero, then merge past a gap when full.
        assert!(t.record(cap + 21, Some(cap + 30)));
        assert_eq!(t.poll(cap + 30, 1), cap + 21);
        let base = cap + 21;
        for n in base + 1..=base + cap {
            assert!(t.record(n, Some(n + 9)));
        }
        let gap = base + cap + 1;
        assert!(t.record(gap + 1, Some(gap + 10)));
        assert_eq!(t.poll(gap + 10, 1), gap - 2);
        assert_eq!(t.poll(gap + 10, gap), gap + 1);
        assert_eq!(t.count, 0);
    }

    #[test]
    fn malformed_order_never_reopens_early_reuse() {
        for (n, signal) in [
            (0, Some(8)),
            (1, Some(8)),
            (2, None),
            (3, Some(6)),
            (3, Some(u64::MAX)),
            (u64::MAX, Some(8)),
        ] {
            let mut t = Tracker::new();
            assert!(t.record(1, Some(2)));
            assert!(t.record(2, Some(7)));
            assert_eq!(t.poll(2, 0), 1);
            assert!(!t.record(n, signal));
            assert!(!t.record(4, Some(9)));
            assert_eq!(t.poll(99, 0), 1);
            assert_eq!(t.poll(99, 4), 4);
        }
        let mut t = Tracker::new();
        assert_eq!(t.poll(10, 0), 0);
        assert!(!t.record(1, Some(9)));
        assert_eq!(t.poll(10, 0), 0);
    }

    #[test]
    fn removal_or_bad_observation_cannot_release_pending_work() {
        for (completed, finished) in [(u64::MAX, 0), (1, 0), (5, u64::MAX)] {
            let mut t = Tracker::new();
            assert!(t.record(1, Some(2)));
            assert_eq!(t.poll(2, 0), 1);
            assert!(t.record(2, Some(5)));
            assert_eq!(t.poll(completed, finished), 1);
            assert_eq!(t.poll(5, 0), 1);
            assert_eq!(t.poll(5, 2), 2);
            assert!(!t.record(3, Some(7)));
        }
    }

    #[test]
    fn differential_against_an_unbounded_serial_ledger() {
        // The oracle stores one independent obligation per submission.
        // Unpublished numbers have only a full-completion proof.
        let mut seed = 0x3895d331_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as u64
        };
        for lag in [10, 200] {
            let mut t = Tracker::new();
            let mut ledger = Vec::new();
            let mut signal: u64 = 0;
            let mut full = 0_u64;
            let mut done = 0_u64;
            let mut prev = 0_u64;
            for n in 1..=4096_u64 {
                signal += next() % 3;
                let stamp = match next() % 61 {
                    0 => None,
                    1 => {
                        assert!(!t.record(n, None));
                        None
                    }
                    _ => {
                        assert!(t.record(n, Some(signal)));
                        Some(signal)
                    }
                };
                ledger.push(stamp);
                full = full.max(n.saturating_sub(lag + next() % 8));
                done = done.max(signal.saturating_sub(next() % lag));
                let mut expected = full as usize;
                while expected < ledger.len() && ledger[expected].is_some_and(|v| v <= done) {
                    expected += 1;
                }
                let got = t.poll(done, full);
                assert!(prev.max(full) <= got && got <= expected as u64);
                if lag == 10 {
                    assert_eq!(got, expected as u64);
                }
                prev = got;
            }
            assert_eq!(t.poll(signal, 4096), 4096);
            assert_eq!(t.count, 0);
        }
    }
}
