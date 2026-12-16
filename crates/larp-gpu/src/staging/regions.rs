//! Shared upload backing for independent staging owners. A local region
//! handles ordinary 16-byte cuts with no shared lock. Only refills and
//! trimming require exclusive access to the store. Releasing a region
//! publishes its last consuming submission directly to the backing.
//!
//! The store owns all backings until an explicit trim after completion.
//! It must live for the device lifetime. Use a fresh, distinct buffer of
//! ARENA bytes for each supply. All completion values are the global
//! contiguous finished horizon, never a queue-local value or frame count.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const ARENA: u64 = 16 << 20;
pub(crate) const MAX_CUT: u64 = 4 << 20;
const UNIT: u64 = 256 << 10;
const UNITS: usize = (ARENA / UNIT) as usize;
const MIN_REGION: u64 = 1 << 20;
const HELD: u64 = u64::MAX;
const MAX_ARENAS: usize = 32;
const IDLE_MS: u64 = 5_000;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Need {
    /// Obtain a backing outside the store and staging locks, then supply it.
    Grow,
    /// Unsupported request or exhausted shared budget. Use ordinary staging.
    Fallback,
}

struct Backing<B> {
    buffer: B,
    // HELD while the region belongs to a producer. Once returned, each
    // unit carries the greatest submission that consumed any of its cuts.
    through: [AtomicU64; UNITS],
}

struct Entry<B> {
    page: Arc<Backing<B>>,
    idle_since: Option<u64>,
}

pub(crate) struct Store<B> {
    entries: Vec<Entry<B>>,
}

pub(crate) struct Region<B> {
    page: Arc<Backing<B>>,
    first: usize,
    count: usize,
    used: u64,
    waiting: u32,
    acquired_after: u64,
    sent: u64,
}

fn units(len: u64) -> usize {
    len.max(MIN_REGION).div_ceil(UNIT) as usize
}

impl<B> Store<B> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    pub(crate) fn request(&mut self, len: u64, finished: u64) -> Result<Region<B>, Need> {
        if !(1..=MAX_CUT).contains(&len) || finished == HELD {
            return Err(Need::Fallback);
        }
        let count = units(len);
        // Prefer the tightest free span. A concurrently released unit
        // might be missed until the next request. A unit already observed
        // free cannot be acquired by another owner under this &mut Store.
        let mut best = None;
        'pages: for (index, entry) in self.entries.iter().enumerate() {
            let mut run = 0;
            for i in 0..=UNITS {
                if i < UNITS && entry.page.through[i].load(Ordering::Acquire) <= finished {
                    run += 1;
                    continue;
                }
                if run >= count && best.is_none_or(|(size, _, _)| run < size) {
                    best = Some((run, index, i - run));
                    if run == count {
                        break 'pages;
                    }
                }
                run = 0;
            }
        }
        let Some((_, index, first)) = best else {
            return Err(if self.entries.len() < MAX_ARENAS {
                Need::Grow
            } else {
                Need::Fallback
            });
        };
        Ok(self.take(index, first, count, finished))
    }

    /// A competing producer can supply a suitable backing while the
    /// caller makes one. Give any surplus back for release outside locks.
    pub(crate) fn supply(
        &mut self,
        len: u64,
        finished: u64,
        buffer: B,
    ) -> Result<(Region<B>, Option<B>), B> {
        match self.request(len, finished) {
            Ok(region) => Ok((region, Some(buffer))),
            Err(Need::Fallback) => Err(buffer),
            Err(Need::Grow) => {
                let index = self.entries.len();
                let page = Arc::new(Backing {
                    buffer,
                    through: [const { AtomicU64::new(0) }; UNITS],
                });
                self.entries.push(Entry {
                    page,
                    idle_since: None,
                });
                Ok((self.take(index, 0, units(len), finished), None))
            }
        }
    }

    fn take(&mut self, index: usize, first: usize, count: usize, finished: u64) -> Region<B> {
        let entry = &mut self.entries[index];
        entry.idle_since = None;
        for unit in &entry.page.through[first..first + count] {
            unit.store(HELD, Ordering::Relaxed);
        }
        Region {
            page: entry.page.clone(),
            first,
            count,
            used: 0,
            waiting: 0,
            acquired_after: finished,
            sent: 0,
        }
    }

    /// Experimental extension, evaluated separately in the CPU model.
    /// Preserve a partial tail when its immediate neighbors are free.
    /// Never move an earlier cut. Full regions still retire normally.
    #[cfg(test)]
    pub(crate) fn extend(&mut self, region: &mut Region<B>, len: u64, finished: u64) -> bool {
        if !(1..=MAX_CUT).contains(&len)
            || region.room() == 0
            || region.room() >= len
            || finished == HELD
        {
            return false;
        }
        let count = units(region.used + len);
        if region.first + count > UNITS
            || !self
                .entries
                .iter()
                .any(|entry| Arc::ptr_eq(&entry.page, &region.page))
        {
            return false;
        }
        let added = &region.page.through[region.first + region.count..region.first + count];
        if added.iter().any(|v| v.load(Ordering::Acquire) > finished) {
            return false;
        }
        for unit in added {
            unit.store(HELD, Ordering::Relaxed);
        }
        region.count = count;
        region.acquired_after = region.acquired_after.max(finished);
        true
    }

    /// Backing count and units that are held by a producer or still in
    /// flight. Releases can proceed during this read, so it is a gauge.
    pub(crate) fn occupancy(&self, finished: u64) -> (usize, u64) {
        let busy = self
            .entries
            .iter()
            .flat_map(|entry| &entry.page.through)
            .filter(|value| value.load(Ordering::Acquire) > finished)
            .count();
        (self.entries.len(), busy as u64 * UNIT)
    }

    /// Caller releases the returned buffers outside its lock. Keep one
    /// completed spare across owners for at most five seconds.
    pub(crate) fn trim(&mut self, finished: u64, now_ms: u64) -> Vec<B> {
        let mut released = Vec::new();
        if finished == HELD {
            return released;
        }
        let mut spare = false;
        for index in (0..self.entries.len()).rev() {
            let entry = &mut self.entries[index];
            if entry
                .page
                .through
                .iter()
                .any(|v| v.load(Ordering::Acquire) > finished)
            {
                continue;
            }
            let since = *entry.idle_since.get_or_insert(now_ms);
            if !spare && now_ms.saturating_sub(since) < IDLE_MS {
                spare = true;
                continue;
            }
            // The last region may still be dropping after publishing its
            // units. Never let that thread become the final buffer owner.
            let entry = self.entries.swap_remove(index);
            match Arc::try_unwrap(entry.page) {
                Ok(page) => released.push(page.buffer),
                Err(page) => self.entries.push(Entry {
                    page,
                    idle_since: Some(since),
                }),
            }
        }
        released
    }
}

impl<B> Region<B> {
    pub(crate) fn buffer(&self) -> &B {
        &self.page.buffer
    }

    pub(crate) fn room(&self) -> u64 {
        self.count as u64 * UNIT - self.used
    }

    /// Return an absolute offset within the complete backing. Report
    /// room relative to this region even if an adjacent unit looks idle.
    pub(crate) fn cut(&mut self, len: u64) -> Option<u64> {
        if !(1..=MAX_CUT).contains(&len) {
            return None;
        }
        let aligned = len.next_multiple_of(16);
        if aligned > self.room() {
            return None;
        }
        let at = self.first as u64 * UNIT + self.used;
        self.waiting = self.waiting.checked_add(1)?;
        self.used += aligned;
        Some(at)
    }

    /// Count real reservations, including each constituent of merged
    /// entries. A packed reservation counts once. A rejected handoff is
    /// an integration error and must never authorize reuse.
    pub(crate) fn taken(&mut self, submission: u64, cuts: u32) -> bool {
        if cuts == 0
            || cuts > self.waiting
            || submission <= self.acquired_after
            || submission == HELD
        {
            return false;
        }
        self.waiting -= cuts;
        self.sent = self.sent.max(submission);
        true
    }

    pub(crate) fn pending(&self) -> bool {
        self.waiting != 0
    }

    pub(crate) fn completed(&self, finished: u64) -> bool {
        !self.pending() && self.sent <= finished
    }
}

impl<B> Drop for Region<B> {
    fn drop(&mut self) {
        // A missing handoff can mean a producer is still writing. Fail
        // closed by permanently charging these units to the bounded store.
        if self.pending() {
            return;
        }
        for unit in &self.page.through[self.first..self.first + self.count] {
            unit.store(self.sent, Ordering::Release);
        }
    }
}

#[cfg(test)]
#[path = "regions/tests.rs"]
mod tests;
