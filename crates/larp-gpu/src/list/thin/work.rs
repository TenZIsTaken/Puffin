//! An optional estimate for scheduling translation. Never used for progress,
//! readiness, submission order or ownership. A short Draw can cost more than
//! a long inline data blob. Give it the weight of 32 additional words. This
//! is a hypothesis about CPU work, independent of the GPU's eventual count.

use super::{CHUNK, Plain};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub(super) const MIN: usize = CHUNK / 2;
pub(super) const BONUS: usize = 32;

#[inline]
pub(super) fn enabled() -> bool {
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| {
            std::env::var_os("LARP_THIN_WORK").is_some_and(|s| s == "weighted")
                && super::largest_first()
                && !super::AUTO.get().copied().unwrap_or(false)
                && !crate::host::on_wine()
        })
    }
    #[cfg(not(all(windows, feature = "replay", not(feature = "diagnostics"))))]
    {
        false
    }
}

/// No argument reads. A masked, empty or indirect command costs one unit
/// too. No lookup of the pipeline, index, signature or address is needed.
#[inline(always)]
pub(super) const fn costly(op: u64) -> bool {
    op == Plain::DRAW as u64
        || op == Plain::DRAW_INDEXED as u64
        || op == Plain::DISPATCH as u64
        || op == Plain::DISPATCH_X as u64
        || op == Plain::DISPATCH_MESH as u64
        || op == Plain::DISPATCH_MESH_X as u64
        || op == Plain::EXECUTE_INDIRECT as u64
}

/// One title-thread tally in Front, a separate tally on the translator's
/// stack. Commands in this class are always plain, never state_bind runs.
/// Even 384 / 4 of the shortest such calls fit in a byte.
#[derive(Default)]
pub(super) struct Meter {
    costly: Option<u8>,
    // Local only. The logical width of the chunk cannot reach CHUNK
    // without flushing, except for its single last (possibly wide) op.
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    saved: u16,
}

impl Meter {
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    #[inline(always)]
    pub(super) fn saved(&mut self, words: u16) {
        self.saved += words;
    }

    #[inline(always)]
    pub(super) fn words(&self, physical: usize) -> usize {
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        let physical = physical + usize::from(self.saved);
        physical
    }

    #[inline]
    pub(super) fn finish_words(&mut self, physical: usize) -> u64 {
        let words = self.words(physical);
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        {
            self.saved = 0;
        }
        words as u64
    }

    #[inline(always)]
    pub(super) fn note(&mut self, op: u64) -> u8 {
        if costly(op) && let Some(n) = &mut self.costly {
            *n = n.saturating_add(1);
            return *n;
        }
        0
    }

    /// Only split after a complete costly command. Other boundaries, in
    /// particular the unconditional word limit, external calls and CLOSE,
    /// still hand over all the words and all the current pins.
    #[inline(always)]
    pub(super) fn early(&mut self, op: u64, words: usize) -> bool {
        let n = self.note(op);
        n != 0 && words >= MIN && words.saturating_add(usize::from(n) * BONUS) >= CHUNK
    }
}

/// One optional per-recording aggregate. Pending counts include the chunk
/// on the worker until it is complete. No lock, global cache line, per-op
/// shared update, per-chunk allocation or second walk of the stream.
/// The producer and consumer already serialize the updates under inner.
/// A concurrent scheduler can sample mixed vintages of words and counts,
/// just as it can sample handed and translated at different instants.
pub(super) struct Pending(Option<AtomicU32>);

const UNKNOWN: u32 = u32::MAX;

impl Pending {
    #[inline]
    pub(super) fn new(active: bool) -> Self {
        Self(active.then(|| AtomicU32::new(0)))
    }

    #[inline]
    pub(super) fn meter(&self) -> Meter {
        Meter {
            costly: self.0.as_ref().map(|_| 0),
            #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
            saved: 0,
        }
    }

    #[inline]
    pub(super) fn estimate(&self, words: u64) -> u64 {
        match &self.0 {
            Some(value) => match value.load(Relaxed) {
                UNKNOWN => words,
                n => words.saturating_add(u64::from(n) * BONUS as u64),
            },
            None => words,
        }
    }

    #[inline]
    pub(super) fn publish(&self, meter: &mut Meter) {
        self.update(meter, u32::checked_add);
    }

    #[inline]
    pub(super) fn retire(&self, meter: &mut Meter) {
        self.update(meter, u32::checked_sub);
    }

    #[inline]
    fn update(&self, meter: &mut Meter, apply: fn(u32, u32) -> Option<u32>) {
        if let (Some(value), Some(n)) = (&self.0, &mut meter.costly)
            && *n != 0
        {
            let delta = u32::from(std::mem::take(n));
            let last = value.load(Relaxed);
            if last != UNKNOWN {
                // An unrepresentable count disables the extra weight until
                // reset. Never wrap, corrupt the real counts or block a job.
                value.store(apply(last, delta).unwrap_or(UNKNOWN), Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests;
