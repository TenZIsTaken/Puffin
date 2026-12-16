//! Reuse the final bind-only descriptor copy across live recordings.
//!
//! Always resolve every source in order first. A physical generation is
//! only an equality witness. Each consumer has its own Live protection,
//! named bits, transitions, deferred steps and GPU-side ownership. Neither
//! the directory nor the published copy can establish resource readiness.
//!
//! Each destination is an exact standalone allocation. No part of a
//! mutable singles batch is ever shared. Weak entries disappear at the
//! last consumer and races or hash collisions may cost a miss only.

use super::{BUNDLE_HIT, BUNDLE_MADE, BUNDLE_VIEWS, State, inc_promoted_more};
use crate::descriptor::{Heap, host::HostHeap, stage};
use crate::host::HostList;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const MAX: usize = 64;
const MAX_RUNS_PER_RECORDING: usize = 128;
const CELLS: usize = 2048;
const SLOTS: u32 = 2048; // 1/64 of the ordinary singles pool.

// Attempts, source declines, directory conflicts, pressure declines,
// new runs, hits, descriptor copies avoided, publication races.
static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

fn count(index: usize, n: u64) {
    if crate::cardzones::draws_by_pipeline() {
        COUNTS[index].fetch_add(n, Relaxed);
    }
}

pub(super) fn report() {
    let [
        attempts,
        declined,
        busy,
        pressure,
        published,
        hits,
        saved_views,
        races,
    ] = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    tracing::info!(
        attempts,
        declined,
        busy,
        pressure,
        published,
        hits,
        saved_views,
        races,
        live_slots = BUDGET.live.load(Relaxed),
        peak_slots = BUDGET.peak.load(Relaxed),
        "shared promoted SRV bundles (LARP_SHARED_SRV_BUNDLES)"
    );
}

// Charge all live destinations, including those whose weak entry could
// not be installed. A charge returns only after allocator release.
struct Budget {
    live: AtomicU32,
    peak: AtomicU32,
}

static BUDGET: Budget = Budget::new();

struct Charge<'a>(&'a Budget, u32);

impl Budget {
    const fn new() -> Self {
        Self {
            live: AtomicU32::new(0),
            peak: AtomicU32::new(0),
        }
    }

    fn claim(&self, n: u32) -> Option<Charge<'_>> {
        let old = self
            .live
            .fetch_update(Relaxed, Relaxed, |x| {
                x.checked_add(n).filter(|&sum| n != 0 && sum <= SLOTS)
            })
            .ok()?;
        self.peak.fetch_max(old + n, Relaxed);
        Some(Charge(self, n))
    }
}

impl Drop for Charge<'_> {
    fn drop(&mut self) {
        self.0.live.fetch_sub(self.1, Relaxed);
    }
}

struct Run {
    heap: Arc<HostHeap>,
    stamps: Vec<u64>,
    first: u32,
    _charge: Charge<'static>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.heap.release(self.first, self.stamps.len() as u32);
    }
}

// One nonblocking lookup, no device, allocator or recording operations
// under a directory lock. In particular, compare/drop a strong reference
// only after unlocking. A concurrent first publisher can win the entry
// without affecting the already completed private publication.
struct Cell<T>(Mutex<Weak<T>>);

impl<T> Cell<T> {
    const fn new() -> Self {
        Self(Mutex::new(Weak::new()))
    }

    fn get(&self) -> Option<Option<Arc<T>>> {
        let entry = self.0.try_lock().ok()?;
        Some(entry.upgrade())
    }

    fn offer(&self, run: &Arc<T>) -> bool {
        let Ok(mut entry) = self.0.try_lock() else {
            return false;
        };
        if entry.strong_count() != 0 {
            return false;
        }
        *entry = Arc::downgrade(run);
        true
    }
}

static DIRECTORY: [Cell<Run>; CELLS] = [const { Cell::new() }; CELLS];

fn cell(stamps: &[u64]) -> usize {
    // A hash selects a single candidate. Never used as identity.
    let hash = stamps.iter().fold(0u64, |h, &word| {
        (h ^ word)
            .rotate_left(17)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
    });
    (hash >> 32) as usize % CELLS
}

fn matches<T>(owner: &T, heap: &T, stored: &[u64], current: &[u64]) -> bool {
    std::ptr::eq(owner, heap) && stored == current
}

// A title list can split at waits. Its State accompanies the final part,
// while an earlier part may still be queued if a tail is abandoned. Attach
// one ticket per physical list, including cuts that only hit the local
// bundle cache. When State ends, move the destination and the original
// staged source lifetime into that ticket. The last HostList reset/disposal
// releases both. No claim or new Live is acquired during retirement.
struct Chain<R, L> {
    runs: Vec<Arc<R>>,
    ticket: Arc<OnceLock<(Vec<Arc<R>>, L)>>,
    last: Option<u64>,
}

impl<R, L> Chain<R, L> {
    fn new() -> Self {
        Self {
            runs: Vec::new(),
            ticket: Arc::default(),
            last: None,
        }
    }

    fn attach(&mut self, id: u64, hold: impl FnOnce(Arc<OnceLock<(Vec<Arc<R>>, L)>>)) {
        if self.last != Some(id) {
            hold(self.ticket.clone());
            self.last = Some(id);
        }
    }

    fn finish(self, live: L) {
        // Single writer, consumed exactly once. There are no readers.
        let _ = self.ticket.set((self.runs, live));
    }
}

#[derive(Default)]
pub(super) struct Recording(Option<Box<Chain<Run, stage::Live>>>);

impl Recording {
    pub(super) fn active(&self) -> bool {
        self.0.as_ref().is_some_and(|c| !c.runs.is_empty())
    }

    pub(super) fn continue_on(&mut self, list: &HostList) {
        if let Some(chain) = &mut self.0
            && !chain.runs.is_empty()
        {
            chain.attach(list.id(), |ticket| list.hold(Box::new(ticket)));
        }
    }

    pub(super) fn finish(&mut self, live: &mut stage::Live) {
        if let Some(chain) = self.0.take()
            && !chain.runs.is_empty()
        {
            chain.finish(std::mem::take(live));
        }
    }

    fn prepare(&mut self) -> Option<&mut Chain<Run, stage::Live>> {
        let chain = self.0.get_or_insert_with(|| Box::new(Chain::new()));
        if chain.runs.len() >= MAX_RUNS_PER_RECORDING {
            return None;
        }
        chain.runs.try_reserve(1).ok()?;
        Some(chain)
    }
}

fn collect<'a>(
    slots: &[u32],
    scratch: &'a mut [u64; MAX],
    mut stamp: impl FnMut(u32) -> Option<u64>,
) -> Option<&'a [u64]> {
    if !(4..=MAX).contains(&slots.len()) {
        return None;
    }
    for (&index, dst) in slots.iter().zip(scratch.iter_mut()) {
        *dst = stamp(index)?;
    }
    Some(&scratch[..slots.len()])
}

fn sources<'a>(
    state: &State,
    list: &HostList,
    heap: &Heap,
    host: &HostHeap,
    slots: &[u32],
    scratch: &'a mut [u64; MAX],
) -> Option<&'a [u64]> {
    let serial = state.live.serial();
    if serial == 0
        || state.seen.live != serial
        || state.seen.list != list.id()
        || state.heaps[0] != std::ptr::from_ref(heap) as usize
        || state.host_heaps != state.heaps
        || !(4..=MAX).contains(&slots.len())
        || !host.shareable_srvs(state.record_view_heap, slots)
    {
        return None;
    }
    collect(slots, scratch, |index| {
        let n = stage::numbered(index)?;
        if !state.seen.named.test(n) {
            return None;
        }
        stage::shared_srv::stamp(index, n, &state.live)
    })
}

fn make(heap: &Heap, host: &HostHeap, slots: &[u32], stamps: &[u64]) -> Option<Arc<Run>> {
    let owner = heap.published_owner()?;
    if !std::ptr::eq(owner.as_ref(), host) {
        return None;
    }
    let n = slots.len() as u32;
    let mut copied = Vec::new();
    copied.try_reserve_exact(slots.len()).ok()?;
    copied.extend_from_slice(stamps);
    let charge = BUDGET.claim(n)?;
    let first = host.try_shared_run(n)?;
    let run = Arc::new(Run {
        heap: owner,
        first,
        stamps: copied,
        _charge: charge,
    });
    // Exact, freshly allocated, bind-only destination. Sources were
    // resolved by this list under Live, and all metadata is available.
    host.publish_bundle(first, slots);
    Some(run)
}

pub(super) fn bind(
    state: &mut State,
    (list, heap): (&HostList, &Heap),
    host: &HostHeap,
    slots: &[u32],
) -> Option<u32> {
    count(0, 1);
    let mut scratch = [0; MAX];
    let Some(stamps) = sources(state, list, heap, host, slots, &mut scratch) else {
        count(1, 1);
        return None;
    };
    let cell = &DIRECTORY[cell(stamps)];
    let Some(candidate) = cell.get() else {
        count(2, 1);
        return None;
    };
    let Some(chain) = state.shared.prepare() else {
        count(3, 1);
        return None;
    };
    let run = if let Some(run) = candidate {
        if !matches(run.heap.as_ref(), host, &run.stamps, stamps) {
            count(2, 1);
            return None;
        }
        count(5, 1);
        count(6, slots.len() as u64);
        inc_promoted_more(BUNDLE_HIT, 1);
        run
    } else {
        let Some(run) = make(heap, host, slots, stamps) else {
            count(3, 1);
            return None;
        };
        if !cell.offer(&run) {
            count(7, 1);
        }
        count(4, 1);
        inc_promoted_more(BUNDLE_MADE, 1);
        inc_promoted_more(BUNDLE_VIEWS, slots.len() as u64);
        run
    };
    let first = run.first;
    chain.runs.push(run);
    state.shared.continue_on(list);
    Some(first)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod device;
