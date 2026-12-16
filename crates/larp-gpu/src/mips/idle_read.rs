//! LARP_IDLE_READ_TRIM tracks the recent overlap of pooled reads of each
//! size. The caller uses the existing pool lock. No addresses, allocations
//! or timestamps are retained here, and this policy never owns a block.

use super::POOL_CLASSES;

pub(super) const FLOOR: usize = 32 << 20;
pub(super) const IDLE: u64 = 30;
const TICKS: u64 = 10;
const WINDOWS: usize = 4;
const _: () = assert!(IDLE <= (WINDOWS as u64 - 1) * TICKS);

#[derive(Default)]
struct Class {
    active: usize,
    peaks: [usize; WINDOWS],
    trimmed: bool,
    protected: bool,
}

#[derive(Default)]
pub(super) struct Demand {
    classes: [Class; POOL_CLASSES],
    current: usize,
    bytes: u64,
}

impl Demand {
    pub(super) fn acquire(&mut self, class: usize, miss: bool) {
        let c = &mut self.classes[class];
        c.active += 1;
        c.peaks[self.current] = c.peaks[self.current].max(c.active);
        // Any later miss could have been avoided by keeping more idle
        // blocks. Stop voluntary reclamation for this class for the run.
        c.protected |= miss && c.trimmed;
    }

    pub(super) fn release(&mut self, class: usize) {
        // Account also for a block rejected by the idle capacity limit.
        self.classes[class].active -= 1;
    }

    pub(super) fn advance(&mut self, tick: u64) {
        if tick.is_multiple_of(TICKS) {
            self.current = (self.current + 1) % WINDOWS;
            for class in &mut self.classes {
                // Include every overlap that crosses a bucket boundary.
                class.peaks[self.current] = class.active;
            }
        }
    }

    pub(super) fn keep(&self, class: usize) -> usize {
        let c = &self.classes[class];
        if c.protected {
            return usize::MAX;
        }
        let peak = c.peaks.into_iter().max().unwrap();
        // Keep a full repeat of the largest recent concurrent batch and
        // a quarter extra, even with other reads still in flight. Keep
        // the newest block of a dormant class too.
        peak + peak.div_ceil(4).max(1)
    }

    pub(super) fn trimmed(&mut self, class: usize, bytes: usize) {
        self.classes[class].trimmed = true;
        self.bytes = self.bytes.saturating_add(bytes as u64);
    }

    pub(super) fn stats(&self) -> (u64, usize) {
        let protected = self.classes.iter().filter(|c| c.protected).count();
        (self.bytes, protected)
    }
}

#[cfg(test)]
mod tests;
