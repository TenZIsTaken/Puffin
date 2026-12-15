//! CPU-only comparison, image ownership and accounting for the replay probe.
//! No GPU handles, guest addresses or host memory accesses occur here.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Weak};

pub(super) const LIMIT: usize = 32 << 20;
pub(super) const SLOTS: usize = 256;
pub(super) const QUANTUM: usize = 4096;
const COMMAND_PENALTY: usize = 4096;
const COPIES: usize = 8;

/// The three projections use a single covering copy, up to eight copies with
/// a 4 KiB equivalent penalty, or all disjoint dirty runs respectively.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Plan {
    pub dirty: usize,
    islands: usize,
    start: usize,
    end: usize,
    holes: [(usize, usize); COPIES - 1],
    used: usize,
}

impl Plan {
    pub fn compare(before: &[u8], after: &[u8]) -> Option<Self> {
        // A recycled first upload can have a zeroed suffix. A later close
        // covers only the payload, so the prior version can be longer.
        if after.is_empty() || before.len() < after.len() {
            return None;
        }
        let mut plan = Self::default();
        for (index, bytes) in after.chunks(QUANTUM).enumerate() {
            let start = index * QUANTUM;
            let end = start + bytes.len();
            if &before[start..end] == bytes {
                continue;
            }
            if plan.end == 0 {
                plan.start = start;
                plan.islands = 1;
            } else if start != plan.end {
                plan.islands += 1;
                plan.gap(plan.end, start);
            }
            plan.dirty += bytes.len();
            plan.end = end;
        }
        plan.holes[..plan.used].sort_unstable();
        Some(plan)
    }

    // Omitting one interior clean gap costs one additional command. Keep the
    // seven largest profitable gaps, preferring the earlier gap on a tie.
    fn gap(&mut self, a: usize, b: usize) {
        let len = b - a;
        if len <= COMMAND_PENALTY {
            return;
        }
        let pos = self.holes[..self.used].partition_point(|&(x, y)| y - x >= len);
        if pos == self.holes.len() {
            return;
        }
        self.used = (self.used + 1).min(self.holes.len());
        self.holes.copy_within(pos..self.used - 1, pos + 1);
        self.holes[pos] = (a, b);
    }

    pub fn spans(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let mut from = self.start;
        self.holes[..self.used]
            .iter()
            .copied()
            .chain((self.start < self.end).then_some((self.end, self.end)))
            .map(move |(end, next)| (std::mem::replace(&mut from, next), end))
    }

    /// [single bytes, single copies, bounded bytes, bounded copies, dirty
    /// quantum bytes, unbounded copies]. No CPU or GPU timing inference.
    pub fn totals(&self) -> [u64; 6] {
        let (bytes, count) = self
            .spans()
            .fold((0, 0), |(bytes, n), (a, b)| (bytes + b - a, n + 1));
        [
            (self.end - self.start) as u64,
            u64::from(self.end != 0),
            bytes as u64,
            count,
            self.dirty as u64,
            self.islands as u64,
        ]
    }
}

/// A complete aligned 64 KiB title page can receive a writable by-address
/// directory entry (memory::Memory::map). Its writes are deliberately *not*
/// declared via Shadow::gpu_writes. Report these comparisons separately.
pub(super) fn directory_possible(start: u64, len: u64) -> bool {
    const PAGE: u64 = 1 << 16;
    let Some(end) = start.checked_add(len) else {
        return true;
    };
    start
        .checked_next_multiple_of(PAGE)
        .and_then(|first| first.checked_add(PAGE))
        .is_none_or(|page_end| page_end <= end)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reject {
    Shape,
    Class,
    Registry,
    Busy,
    Fault,
    Incomplete,
    Budget,
    Allocation,
}

/// Validate a full group at publication. The real sends remain untouched.
#[derive(Default)]
pub(super) struct Coverage {
    pub events: usize,
    pub bytes: u64,
    pub longest: u64,
    pub fault: bool,
    pub first: bool,
    pub open: bool,
}

impl Coverage {
    pub fn record(&mut self, len: u64, first: bool, open: bool, fault: bool) {
        self.events += 1;
        self.bytes += len;
        self.longest = self.longest.max(len);
        self.fault |= fault;
        self.first |= first;
        self.open |= open;
    }

    pub fn check(&self, observed: &Self, size: usize) -> Result<(), Reject> {
        if self.fault {
            Err(Reject::Fault)
        } else if self.events == 0
            || self.events != observed.events
            || self.bytes != observed.bytes
            || self.longest != observed.longest
            || self.longest != size as u64
        {
            Err(Reject::Incomplete)
        } else {
            Ok(())
        }
    }
}

/// All reservations are made with the store locked. Drops may be concurrent
/// and can only release room. A detached drain stays charged to this budget.
#[derive(Default)]
struct Budget {
    bytes: AtomicUsize,
    slots: AtomicUsize,
}

pub(super) struct Image<T> {
    key: Weak<T>,
    pub data: Vec<u8>,
    budget: Arc<Budget>,
}

impl<T> Image<T> {
    pub fn matches(&self, key: &Arc<T>) -> bool {
        // A Weak pins the allocation identity only, never the resource.
        std::ptr::eq(self.key.as_ptr(), Arc::as_ptr(key))
    }
}

impl<T> Drop for Image<T> {
    fn drop(&mut self) {
        let data = std::mem::take(&mut self.data);
        let capacity = data.capacity();
        drop(data);
        self.budget.bytes.fetch_sub(capacity, Relaxed);
        self.budget.slots.fetch_sub(1, Relaxed);
    }
}

pub(super) struct Store<T> {
    budget: Arc<Budget>,
    limit: usize,
    slots: usize,
    high: usize,
    high_slots: usize,
    evictions: u64,
    prior: VecDeque<Image<T>>,
}

impl<T> Store<T> {
    pub fn new(limit: usize, slots: usize) -> Self {
        Self {
            budget: Arc::default(),
            limit,
            slots,
            high: 0,
            high_slots: 0,
            evictions: 0,
            prior: VecDeque::new(),
        }
    }

    /// Cache payload and slot occupancy, process-lifetime peaks and evictions.
    pub fn usage(&self) -> [u64; 5] {
        [
            self.budget.bytes.load(Relaxed) as u64,
            self.budget.slots.load(Relaxed) as u64,
            self.high as u64,
            self.high_slots as u64,
            self.evictions,
        ]
    }

    pub fn take(&mut self, key: &Arc<T>) -> Option<Image<T>> {
        let i = self.prior.iter().position(|p| p.matches(key))?;
        self.prior.remove(i)
    }

    pub fn discard(&mut self, image: &Image<T>) {
        self.prior.retain(|p| !p.key.ptr_eq(&image.key));
    }

    pub fn retain(&mut self, image: Image<T>) {
        self.prior.push_back(image);
    }

    pub fn admit(&mut self, key: &Arc<T>, size: usize) -> Result<Image<T>, Reject> {
        // Two versions need to fit for a comparison. Avoid flushing the
        // entire cache for a single oversized or invalid request.
        if size == 0 || size > self.limit / 2 || self.slots < 2 {
            return Err(Reject::Budget);
        }
        while self.budget.bytes.load(Relaxed) > self.limit - size
            || self.budget.slots.load(Relaxed) >= self.slots
        {
            let Some(i) = self.prior.iter().position(|p| !p.matches(key)) else {
                return Err(Reject::Budget);
            };
            self.prior.remove(i);
            self.evictions += 1;
        }
        let mut data = Vec::new();
        data.try_reserve_exact(size)
            .map_err(|_| Reject::Allocation)?;
        if data.capacity() > self.limit - self.budget.bytes.load(Relaxed) {
            return Err(Reject::Budget);
        }
        data.resize(size, 0);
        let high = self.budget.bytes.fetch_add(data.capacity(), Relaxed) + data.capacity();
        let slots = self.budget.slots.fetch_add(1, Relaxed) + 1;
        self.high = self.high.max(high);
        self.high_slots = self.high_slots.max(slots);
        Ok(Image {
            key: Arc::downgrade(key),
            data,
            budget: self.budget.clone(),
        })
    }
}

#[cfg(test)]
#[path = "plan_tests.rs"]
mod tests;
