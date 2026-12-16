//! List-side observation for the prefix readiness study. A completed
//! translation alone says nothing about legal cuts, submit preparation,
//! dependencies, driver issue or GPU execution. This module only times the
//! existing drain. No worker consults the measurements to choose work.

use super::{Recording, This};
use std::sync::atomic::Ordering::Acquire;

/// The existing unsent meter is active on the card timing path. Its raw
/// queue calibration ticks are a different domain from these CPU times.
#[inline]
pub(crate) fn prefix_times_enabled() -> bool {
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var_os("LARP_PREFIX_TIMES").is_some_and(|s| s == "1")
                && crate::cardzones::times()
                && !crate::host::on_wine()
        })
    }
    #[cfg(not(all(windows, feature = "replay", not(feature = "diagnostics"))))]
    {
        false
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ThinReadyKind {
    /// The translator sampled its own completion, just after publishing
    /// done. Worker and Inline describe who processed the final chunk.
    Worker,
    Inline,
    /// No translation required. Eligible for this study from drain entry.
    Direct,
    /// The submitter observed done before the translator's sample arrived.
    /// This bounds readiness from above, potentially by the entire drain.
    UpperBound,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ThinReady {
    /// Ordinal in the input array and the unmodified, resolved output.
    pub(crate) index: usize,
    /// Raw host::now_us, possibly earlier than the call for a closed list.
    pub(crate) at_us: u64,
    pub(crate) kind: ThinReadyKind,
}

// Each front reset creates a new Recording with its own empty stamp. One
// atomic keeps time and origin indivisible even if done is observed first.
// The field is empty outside replay probes and CPU test fixtures.
#[derive(Default)]
pub(super) struct Stamp {
    #[cfg(any(test, all(windows, feature = "replay", not(feature = "diagnostics"))))]
    raw: std::sync::atomic::AtomicU64,
}

const WORKER: u64 = 1 << 63;
const INVALID: u64 = u64::MAX;

impl Stamp {
    // Keep both the clock query and its publication outside the recording
    // lock. This store follows the ordinary release of done, so a submitter
    // can observe completion even while this thread is descheduled.
    #[inline]
    pub(super) fn published(&self, worker: bool, terminal: bool) {
        if prefix_times_enabled() {
            self.publish_at(worker, terminal, crate::host::now_us());
        }
    }

    fn publish_at(&self, worker: bool, terminal: bool, at_us: u64) {
        #[cfg(any(test, all(windows, feature = "replay", not(feature = "diagnostics"))))]
        {
            // Reserve 0 for a pending publication and MAX for an invalid
            // observation. Even at host epoch zero a real stamp is distinct.
            let value = if terminal && at_us < WORKER - 2 && self.raw.load(Acquire) == 0 {
                (at_us + 1) | if worker { WORKER } else { 0 }
            } else {
                INVALID
            };
            self.raw.store(value, std::sync::atomic::Ordering::Release);
        }
        #[cfg(not(any(test, all(windows, feature = "replay", not(feature = "diagnostics")))))]
        let _ = (worker, terminal, at_us);
    }

    fn read(&self, observed_us: impl FnOnce() -> u64) -> Option<(ThinReadyKind, u64)> {
        #[cfg(any(test, all(windows, feature = "replay", not(feature = "diagnostics"))))]
        let value = self.raw.load(Acquire);
        #[cfg(not(any(test, all(windows, feature = "replay", not(feature = "diagnostics")))))]
        let value = INVALID;
        match value {
            0 => Some((ThinReadyKind::UpperBound, observed_us())),
            INVALID => None,
            _ => {
                let kind = if value & WORKER == 0 {
                    ThinReadyKind::Inline
                } else {
                    ThinReadyKind::Worker
                };
                Some((kind, (value & !WORKER).checked_sub(1)?))
            }
        }
    }
}

const LIMIT: usize = 256;

/// Only the submitter owns this object. Never retain title or host handles,
/// Arc references, thread identifiers, byte streams or input data.
pub(super) struct Batch {
    start: u64,
    count: usize,
    rows: Vec<ThinReady>,
}

impl Batch {
    fn new(count: usize, start: u64) -> Option<Self> {
        if !(1..=LIMIT).contains(&count) {
            return None;
        }
        let mut rows = Vec::new();
        rows.try_reserve_exact(count).ok()?;
        Some(Self { start, count, rows })
    }

    pub(super) fn invalidate(&mut self) {
        self.count = 0;
    }

    fn append(&mut self, index: usize, kind: ThinReadyKind, at_us: u64) {
        if index != self.rows.len() || index >= self.count {
            self.invalidate();
            return;
        }
        self.rows.push(ThinReady { index, at_us, kind });
    }

    pub(super) fn direct(&mut self, index: usize, original: Option<This>, resolved: This) {
        if original == Some(resolved) && !resolved.is_null() {
            self.append(index, ThinReadyKind::Direct, self.start);
        } else {
            self.invalidate();
        }
    }

    pub(super) fn translated(
        &mut self,
        index: usize,
        original: Option<This>,
        r: &Recording,
        back: This,
    ) {
        // Only compare the front's existing recording identity. A missing
        // earlier front could otherwise shift a different recording here.
        if let Some(input) = original
            && super::is_front(input)
            && super::locked_front(input)
                .recording
                .as_deref()
                .is_some_and(|current| std::ptr::eq(current, r))
            && !back.is_null()
            && r.done()
            && !r.abandoned.load(Acquire)
            && r.back_ptr.load(Acquire) == back as usize
            && r.handed.load(Acquire) == r.translated.load(Acquire)
            && r.handed_words.load(Acquire) == r.translated_words.load(Acquire)
            && let Some((kind, at_us)) = r.prefix.read(crate::host::now_us)
        {
            self.append(index, kind, at_us);
        } else {
            self.invalidate();
        }
    }

    fn finish(self, input: &[This], output: &[This]) -> Option<Vec<ThinReady>> {
        // Use only pointer equality. The small bounded scan runs after the
        // drain and avoids a second allocation. No missing or duplicate slot
        // may slide a readiness time onto its neighbour.
        let distinct = |lists: &[This]| {
            lists
                .iter()
                .enumerate()
                .all(|(i, p)| !p.is_null() && !lists[..i].contains(p))
        };
        (self.count > 0
            && input.len() == self.count
            && output.len() == self.count
            && self.rows.len() == self.count
            && distinct(input)
            && distinct(output))
        .then_some(self.rows)
    }
}

/// Instrumented variant of thin_submitted. A rejected or unavailable
/// observation always returns the original drain's output with no sample.
pub(crate) fn submitted_timed(lists: &[This]) -> (Vec<This>, Option<Vec<ThinReady>>) {
    if !prefix_times_enabled() {
        return (super::submitted(lists), None);
    }
    timed(lists, crate::host::now_us())
}

fn timed(lists: &[This], start: u64) -> (Vec<This>, Option<Vec<ThinReady>>) {
    let Some(mut batch) = Batch::new(lists.len(), start) else {
        return (super::submitted(lists), None);
    };
    let out = super::submitted_impl::<true>(lists, Some(&mut batch));
    let rows = batch.finish(lists, &out);
    (out, rows)
}

#[cfg(test)]
mod tests {
    use super::super::upload_tests::closed_list;
    use super::*;
    use crate::list::{List, Object, THIN_FUNCTIONS};
    use ThinReadyKind::*;
    use std::sync::Arc;
    use std::sync::atomic::Ordering::Release;

    fn finished(back: This, worker: bool, time: u64) -> Box<List> {
        let mut list = closed_list();
        let r = Arc::new(Recording::new(0));
        // The fixture owns the back. Never enter its recycling pool.
        r.back_ptr.store(back as usize, Release);
        r.done.store(true, Release);
        r.prefix.publish_at(worker, true, time);
        list.object = Object::new(&THIN_FUNCTIONS);
        list.thin.get_mut().unwrap().recording = Some(r);
        list
    }

    #[test]
    fn original_ordinals_survive_reverse_completion_and_preclosed_lists() {
        let direct = closed_list();
        let direct_ptr: This = (&raw const *direct).cast();
        let a = closed_list();
        let b = closed_list();
        let a_ptr: This = (&raw const *a).cast();
        let b_ptr: This = (&raw const *b).cast();
        let mut second = finished(b_ptr, true, 0);
        let mut first = finished(a_ptr, false, 120);
        let front_a: This = (&raw mut *first).cast_const().cast();
        let front_b: This = (&raw mut *second).cast_const().cast();
        let input = [front_a, direct_ptr, front_b];
        let (out, rows) = timed(&input, 100);
        assert_eq!(out, [a_ptr, direct_ptr, b_ptr]);
        assert_eq!(
            rows.unwrap(),
            [
                ThinReady {
                    index: 0,
                    at_us: 120,
                    kind: Inline
                },
                ThinReady {
                    index: 1,
                    at_us: 100,
                    kind: Direct
                },
                ThinReady {
                    index: 2,
                    at_us: 0,
                    kind: Worker
                },
            ]
        );
        // Reusing the same front is outside this study. Execution remains
        // unchanged even if there is no observation for the second call.
        assert_eq!(timed(&input, 200), (out, None));
    }

    #[test]
    fn missing_aliased_and_null_outputs_invalidate_the_whole_observation() {
        let back = closed_list();
        let ptr: This = (&raw const *back).cast();
        let mut missing = finished(std::ptr::null(), true, 5);
        let mut a = finished(ptr, true, 6);
        let mut b = finished(ptr, true, 7);
        let missing: This = (&raw mut *missing).cast_const().cast();
        let a_ptr: This = (&raw mut *a).cast_const().cast();
        let b_ptr: This = (&raw mut *b).cast_const().cast();
        assert_eq!(timed(&[a_ptr, b_ptr], 0), (vec![ptr, ptr], None));
        assert_eq!(timed(&[missing, ptr], 0), (vec![ptr], None));
        assert_eq!(timed(&[ptr, ptr], 0), (vec![ptr, ptr], None));
        assert_eq!(
            timed(&[std::ptr::null()], 0),
            (vec![std::ptr::null()], None)
        );
    }

    #[test]
    fn late_publisher_never_delays_the_observer() {
        let stamp = Stamp::default();
        let gate = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let owner = scope.spawn(|| {
                gate.wait();
                stamp.publish_at(true, true, 22);
            });
            let before = stamp.read(|| 11);
            gate.wait();
            owner.join().unwrap();
            assert_eq!(before, Some((UpperBound, 11)));
            assert_eq!(stamp.read(|| 33), Some((Worker, 22)));
        });
        stamp.publish_at(true, true, 44);
        assert_eq!(stamp.read(|| 55), None);
        for (terminal, at_us) in [(false, 2), (true, u64::MAX), (true, WORKER)] {
            let stamp = Stamp::default();
            stamp.publish_at(false, terminal, at_us);
            assert_eq!(stamp.read(|| 99), None);
        }
    }

    #[test]
    fn stale_reordered_or_partial_slots_cannot_supply_another_list() {
        let back = closed_list();
        let ptr: This = (&raw const *back).cast();
        let mut a = finished(ptr, true, 6);
        let mut b = finished(ptr, true, 7);
        let a_ptr: This = (&raw mut *a).cast_const().cast();
        let b_ptr: This = (&raw mut *b).cast_const().cast();
        let r = a.thin.get_mut().unwrap().recording.as_ref().unwrap().clone();
        let check = |input, output| {
            let mut batch = Batch::new(1, 1).unwrap();
            batch.translated(0, Some(input), &r, output);
            batch.finish(&[input], &[output])
        };
        assert!(check(a_ptr, ptr).is_some());
        assert!(check(b_ptr, ptr).is_none());
        assert!(check(a_ptr, b_ptr).is_none());
        r.handed.store(1, Release);
        assert!(check(a_ptr, ptr).is_none());
        r.translated.store(1, Release);
        r.handed_words.store(4, Release);
        assert!(check(a_ptr, ptr).is_none());
        r.translated_words.store(4, Release);
        assert!(check(a_ptr, ptr).is_some());
        r.abandoned.store(true, Release);
        assert!(check(a_ptr, ptr).is_none());
    }

    #[test]
    fn capacity_and_ordinal_failures_have_no_partial_result() {
        assert!(Batch::new(0, 0).is_none());
        assert!(Batch::new(LIMIT, 0).is_some());
        assert!(Batch::new(LIMIT + 1, 0).is_none());
        assert!(Batch::new(usize::MAX, 0).is_none());
        let direct = closed_list();
        let ptr: This = (&raw const *direct).cast();
        let mut batch = Batch::new(1, 0).unwrap();
        batch.direct(1, Some(ptr), ptr);
        assert!(batch.finish(&[ptr], &[ptr]).is_none());
        let many = vec![ptr; LIMIT + 1];
        assert_eq!(timed(&many, 0), (many, None));
    }
}
