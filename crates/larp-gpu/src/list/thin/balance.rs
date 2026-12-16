//! Windows command translation. Keep the regular worker budget for light
//! traffic. On a hybrid CPU, lend the queue a few additional translators
//! for independent work behind the producers, with the last one reserved
//! for submissions. Never split ownership of a back list or spin a caller.

use super::{Arc, AtomicU64, Mutex, READY, ReadyQueue, Recording, WORK, Wake, work};
use std::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Acquire, Relaxed, SeqCst},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Pool {
    pub(super) steady: usize,
    pub(super) background: usize,
    pub(super) maximum: usize,
}

impl Pool {
    #[cfg(any(test, all(windows, feature = "replay", not(feature = "diagnostics"))))]
    fn new(
        logical: usize,
        physical: usize,
        spare: usize,
        fast: bool,
        explicit: Option<usize>,
    ) -> Self {
        let steady = super::threads_for(logical, physical, explicit);
        // Placement publishes the spare mask only if both domains are
        // usable. The frame-thread count can exclude all of those cores.
        // Leave at least one processor out of the extra-worker budget.
        // This is a limit on concurrency, not a change of thread affinity.
        // Keep explicit overrides, affinity restrictions and the established
        // eight-worker automatic ceiling intact.
        let extra = if explicit.is_some_and(|n| n != 0) || fast || physical == 0 || spare < 4 {
            0
        } else {
            spare
                .saturating_sub(1)
                .min(3)
                .min(8usize.saturating_sub(steady))
        };
        Self {
            steady,
            background: steady + extra.saturating_sub(1),
            maximum: steady + extra,
        }
    }

    #[cfg(any(test, all(windows, feature = "replay", not(feature = "diagnostics"))))]
    fn selected(self, explicit: Option<usize>) -> Option<Self> {
        // Fixed-size replay did not establish a benefit from changing
        // queue arbitration alone. Keep automatic, ineligible machines
        // on their old path. Allow a fixed-count experimental control.
        (self.maximum > self.steady || explicit.is_some_and(|n| n != 0)).then_some(self)
    }

    pub(super) fn boosts(self, blocked: bool) -> usize {
        if self.maximum == self.steady {
            self.maximum
        } else {
            // Helpers run at normal priority unless the submitter is
            // actually sleeping on one. Leave room for that donation.
            self.steady + usize::from(blocked)
        }
    }

    /// Count only queued jobs. A hundred pending chunks on an active
    /// list cannot legally run in parallel with the owner of that list.
    #[inline]
    fn admits(
        self,
        active: usize,
        submitting: bool,
        mut backlog: impl Iterator<Item = u64>,
    ) -> bool {
        if active < self.steady {
            return true;
        }
        if submitting || active >= self.background {
            return false;
        }
        let threshold = if active == self.steady {
            work::MIN
        } else {
            super::CHUNK
        };
        let mut need = threshold as u64;
        backlog.by_ref().take(8).any(|w| {
            need = need.saturating_sub(w);
            need == 0
        })
    }
}

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
static POOL: super::OnceLock<Option<Pool>> = super::OnceLock::new();

// Called only when the worker count is first needed. A frame callback
// before placement and deferred mode selection must not freeze topology.
pub(super) fn configure() -> Option<Pool> {
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    {
        *POOL.get_or_init(|| {
            if !std::env::var_os("LARP_THIN_BALANCE").is_some_and(|v| v == "1")
                || crate::host::on_wine()
                || super::AUTO.get().copied().unwrap_or(false)
                || !super::early_priority()
                || !super::largest_first()
            {
                return None;
            }
            let explicit = std::env::var("LARP_THIN_THREADS")
                .ok()
                .and_then(|s| s.trim().parse().ok());
            let (physical, spare) = super::TOPOLOGY.get().copied().unwrap_or_default();
            Pool::new(
                crate::host::effective_frame_threads(),
                physical,
                spare,
                super::fast_cores_enabled(),
                explicit,
            )
            .selected(explicit)
        })
    }
    #[cfg(not(all(windows, feature = "replay", not(feature = "diagnostics"))))]
    None
}

#[inline]
pub(super) fn pool() -> Option<Pool> {
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    {
        POOL.get().copied().flatten()
    }
    #[cfg(not(all(windows, feature = "replay", not(feature = "diagnostics"))))]
    None
}

#[inline]
pub(super) fn elastic() -> bool {
    pool().is_some_and(|p| p.background > p.steady)
}

/// The reserve will immediately go back to sleep if every ordinary seat
/// is taken. Finishing workers themselves return through READY before
/// sleeping. Required work gets a separate wake regardless of this limit.
#[inline]
pub(super) fn wake_background() -> bool {
    pool()
        .is_none_or(|p| p.maximum == p.steady || super::ACTIVE_WORKERS.load(Acquire) < p.background)
}

/// Read the raw storage backlog only for extra admissions. The ordinary
/// pressure policy intentionally stays off on CPUs with a spare mask.
/// A busy stream without an actual delay is not a reason to shed work.
fn delayed(bus: &super::StreamPressure, now: impl FnOnce() -> u64) -> bool {
    if bus.detiles.load(Acquire) >= 24 {
        return true;
    }
    let reads = bus.reads.load(Acquire);
    reads & 31 != 0 && now().saturating_sub(reads >> 6) >= if reads & 32 != 0 { 15 } else { 40 }
}

#[inline]
pub(super) fn storage_capped(pool: Option<Pool>, active: usize) -> bool {
    pool.is_some_and(|p| active >= p.steady && active < p.background)
        && delayed(&super::stream(), || {
            super::stream_ms(std::time::Instant::now())
        })
}

/// A helper can be waiting solely because another batch is submitting.
/// When the final submitter leaves, previously closed background lists
/// might never receive another producer signal. The worker registers
/// while holding READY, then rechecks the count. Sequential consistency
/// rules out both sides missing the other's publication. Only a pending
/// wake needs to take READY, after which the worker must be parked or
/// already running. A stale registration costs at most one queue check.
pub(super) struct Resume(AtomicBool);
pub(super) static RESUME: Resume = Resume(AtomicBool::new(false));

impl Resume {
    pub(super) fn park(&self, submitting: &AtomicUsize) -> bool {
        self.0.store(true, SeqCst);
        submitting.load(SeqCst) != 0
    }

    pub(super) fn finish(
        &self,
        submitting: &AtomicUsize,
        queue: &Mutex<ReadyQueue>,
        active: &AtomicUsize,
        pool: Pool,
    ) -> Wake {
        if submitting.fetch_sub(1, SeqCst) != 1 || !self.0.swap(false, SeqCst) {
            return Wake::Only(0);
        }
        let q = super::held(queue);
        let available = pool.background.saturating_sub(active.load(Acquire));
        Wake::for_jobs(q.queue.len().min(available), q.idle)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Admissions {
    peak_active: usize,
    peak_queue: usize,
    extra_background: usize,
    extra_required: usize,
}

impl Admissions {
    pub(super) const EMPTY: Self = Self {
        peak_active: 0,
        peak_queue: 0,
        extra_background: 0,
        extra_required: 0,
    };

    /// Already under READY. No new atomic updates, allocation or clocks.
    #[inline]
    pub(super) fn observe(&mut self, active: usize, depth: usize, p: Pool, r: &Recording) {
        self.peak_active = self.peak_active.max(active);
        self.peak_queue = self.peak_queue.max(depth);
        if active > p.steady {
            if r.required.load(Acquire) {
                self.extra_required += 1;
            } else {
                self.extra_background += 1;
            }
        }
    }
}

/// Called under READY. Let required lists through even with no background
/// capacity. Use the existing priority order and oldest-list escape.
pub(super) fn take(
    ready: &mut ReadyQueue,
    pool: Pool,
    active: usize,
    submitting: bool,
) -> Option<Arc<Recording>> {
    if ready.queue.is_empty() {
        return None;
    }
    if submitting && let Some(r) = super::take_required(&mut ready.queue, true) {
        return Some(r);
    }
    if pool.admits(
        active,
        submitting,
        ready.queue.iter().map(|r| r.remaining_work()),
    ) {
        super::take_ready(ready, false, true)
    } else {
        None
    }
}

/// One new chunk can make a previously short queued list eligible for a
/// helper. Publication is already complete. Never wait for the queue lock.
pub(super) fn grew(r: &Recording) {
    if r.handed
        .load(Relaxed)
        .saturating_sub(r.translated.load(Relaxed))
        == 2
        && wake_background()
        && let Ok(q) = READY.try_lock()
        && q.idle != 0
        && !q.queue.is_empty()
    {
        drop(q);
        WORK.notify_one();
    }
}

fn waiting(ready: &ReadyQueue, limit: usize) -> Wake {
    let n = ready
        .queue
        .iter()
        .filter(|r| r.required.load(Acquire))
        .take(limit.min(ready.idle))
        .count();
    Wake::for_jobs(n, ready.idle)
}

/// Pre-marking can release the demand-only worker before the submitter
/// serially acquires and closes the remaining fronts. Existing queued lists
/// do not otherwise signal workers again when their last chunk arrives.
pub(super) fn wake_required() {
    if let Ok(q) = READY.try_lock()
        && q.idle != 0
    {
        let wake = waiting(&q, usize::MAX);
        drop(q);
        wake.notify();
    }
}

/// Every incomplete list in this batch has required=true. A worker
/// therefore already selects the highest-priority queued job on every
/// acquisition. Claim just the first runnable job here and leave all
/// others in place. Do not remove and reinsert the entire batch under
/// READY. Keep the cursor across subsequent steals. Unrelated work and
/// duplicate submission slots cannot be claimed by this caller.
pub(super) fn claim_first(
    pending: &mut [Arc<Recording>],
    queue: &Mutex<ReadyQueue>,
    cursor: &mut usize,
) -> (Option<Arc<Recording>>, Wake, usize) {
    if pending.len() > 1 {
        pending.sort_by_cached_key(|r| std::cmp::Reverse(super::work_key(r, true)));
    }
    let mut q = super::held(queue);
    let first = super::steal_next(pending, cursor, &mut q.queue);
    // This is only a bound on potential steals, never a completion count.
    let remaining = (pending.len() - *cursor).min(q.queue.len());
    let wake = waiting(&q, remaining);
    (first, wake, remaining)
}

// One update per *incomplete submission*, never per recorded command.
// These are overlapping per-caller times, not exclusive frame durations.
static WINDOW: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

pub(super) fn record(
    pending: usize,
    inline: usize,
    steals: usize,
    total_us: u64,
    inline_us: u64,
    sleep_us: u64,
) {
    let values = [
        1,
        pending as u64,
        inline as u64,
        steals as u64,
        total_us,
        inline_us,
        sleep_us,
    ];
    for (counter, n) in WINDOW.iter().zip(values) {
        if n != 0 {
            counter.fetch_add(n, Relaxed);
        }
    }
    WINDOW[7].fetch_max(total_us, Relaxed);
}

pub(super) fn frame() {
    if pool().is_none() {
        return;
    }
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    let frames = FRAMES.fetch_add(1, Relaxed) + 1;
    if frames >= 240
        && let Ok(mut ready) = READY.try_lock()
    {
        let frames = FRAMES.swap(0, Relaxed);
        let admissions = std::mem::replace(&mut ready.admissions, Admissions::EMPTY);
        drop(ready);
        let [
            batches,
            pending,
            inline_lists,
            reclaimed,
            total_us,
            inline_us,
            sleep_us,
            max_us,
        ] = WINDOW.each_ref().map(|n| n.swap(0, Relaxed));
        tracing::info!(
            batches,
            pending,
            inline_lists,
            reclaimed,
            total_us,
            inline_us,
            sleep_us,
            max_us,
            frames,
            peak_active = admissions.peak_active,
            peak_queued = admissions.peak_queue,
            extra_background = admissions.extra_background,
            extra_required = admissions.extra_required,
            "deferred lists: incomplete submissions and worker admissions (LARP_THIN_BALANCE)"
        );
    }
}

#[cfg(test)]
mod tests;
