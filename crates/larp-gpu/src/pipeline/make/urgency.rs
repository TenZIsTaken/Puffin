//! Affinity follows dependency ownership. Only the worker itself binds to
//! background processors. A waiter can undo that restriction on the live
//! owner, even inside a synchronous driver call. It cannot move the work,
//! change a title thread, or give a worker a process-wide mask it never had.

use super::{Ordering::Relaxed, PIPELINE_WORKER_SLOTS, Pending, unpack_owner};
use crate::list::WorkerSlot;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessorNumber, GetCurrentThread, GetThreadGroupAffinity, SetThreadAffinityMask,
};

static REQUESTED: AtomicU64 = AtomicU64::new(0);
static DONATED: AtomicU64 = AtomicU64::new(0);
static BOUND: AtomicU64 = AtomicU64::new(0);
static FAILURES: AtomicU64 = AtomicU64::new(0);

pub(super) struct Slot {
    pub(super) priority: WorkerSlot,
    background: usize,
    // Zero means unrestricted by Puffin. Mutation is serialized by
    // WorkerSlot's control lock during an epoch. Between epochs only
    // the owning thread can write it, after draining donations.
    previous: AtomicUsize,
    requested: AtomicBool,
    donated: AtomicBool,
}

impl Slot {
    pub(super) fn new() -> Self {
        let mask = crate::host::pipeline_background_mask();
        let managed = mask != 0
            && cfg!(all(
                windows,
                feature = "replay",
                not(feature = "diagnostics")
            ))
            && !larp_core::host::on_wine()
            && std::env::var_os("LARP_PSO_URGENCY").is_some_and(|v| v == "1");
        Self::with_mask(if managed { mask } else { 0 })
    }

    fn with_mask(background: usize) -> Self {
        Self {
            priority: WorkerSlot::new(),
            background,
            previous: AtomicUsize::new(0),
            requested: AtomicBool::new(false),
            donated: AtomicBool::new(false),
        }
    }

    pub(super) fn begin(&self, requested: bool) -> u64 {
        self.requested.store(requested, Relaxed);
        self.donated.store(false, Relaxed);
        self.priority.begin_recording()
    }

    pub(super) fn sync(&self, bulk: bool, current: &mut Option<bool>, requested: bool) {
        super::sync_priority(bulk, current, self.background == 0);
        if self.background != 0 {
            self.place(bulk, requested);
        }
    }

    pub(super) fn place(&self, bulk: bool, requested: bool) {
        if self.background == 0 {
            return;
        }
        if bulk || requested {
            // SAFETY: pseudo-handle only used synchronously by its own thread.
            if self.release(unsafe { GetCurrentThread() } as usize) && !bulk {
                REQUESTED.fetch_add(1, Relaxed);
            }
        } else if self.previous.load(Relaxed) == 0 {
            // SAFETY: validated HLE subset. Save the exact prior restriction,
            // including any caller-specific mask narrower than the process.
            let old = unsafe { SetThreadAffinityMask(GetCurrentThread(), self.background) };
            if old == 0 {
                FAILURES.fetch_add(1, Relaxed);
                return;
            }
            self.previous.store(old, Relaxed);
            BOUND.fetch_add(1, Relaxed);
        }
    }

    fn release(&self, handle: usize) -> bool {
        let previous = self.previous.load(Relaxed);
        if previous == 0 {
            return false;
        }
        // SAFETY: caller owns the pseudo-handle or holds the slot's live
        // registration under its epoch lock. No handles escape the callback.
        if handle == 0 || unsafe { SetThreadAffinityMask(handle as _, previous) } == 0 {
            FAILURES.fetch_add(1, Relaxed);
            return false;
        }
        self.previous.store(0, Relaxed);
        true
    }

    pub(super) fn donate(&self, handle: usize) -> bool {
        if !self.release(handle) {
            return false;
        }
        self.donated.store(true, Relaxed);
        DONATED.fetch_add(1, Relaxed);
        true
    }
}

pub(super) fn summary() {
    let background = crate::host::pipeline_background_mask();
    if background == 0 {
        return;
    }
    let enabled = PIPELINE_WORKER_SLOTS
        .get()
        .and_then(|s| s.first())
        .is_some_and(|s| s.background != 0);
    tracing::info!(
        enabled,
        background,
        bound = BOUND.load(Relaxed),
        requested = REQUESTED.load(Relaxed),
        donated = DONATED.load(Relaxed),
        failures = FAILURES.load(Relaxed),
        "pipeline placement: cumulative mask changes"
    );
}

#[derive(Clone, Copy, Default)]
pub(super) struct Sample {
    pub(super) mask: usize,
    pub(super) cpu: u32,
    pub(super) group: u16,
}

pub(super) fn sample() -> Sample {
    let mut affinity = Default::default();
    // SAFETY: sample only this thread. A zero mask denotes a failed query.
    unsafe {
        let valid = GetThreadGroupAffinity(GetCurrentThread(), &mut affinity) != 0;
        Sample {
            mask: if valid { affinity.Mask } else { 0 },
            cpu: GetCurrentProcessorNumber(),
            group: affinity.Group,
        }
    }
}

// Called by the making thread before publication, while it still owns the job.
pub(super) fn owner(p: &Pending) -> (&'static str, bool) {
    let Some((index, _)) = unpack_owner(p.owner.load(std::sync::atomic::Ordering::Acquire)) else {
        return ("caller", false);
    };
    let Some(slot) = PIPELINE_WORKER_SLOTS.get().and_then(|s| s.get(index)) else {
        return ("unknown", false);
    };
    let kind = if slot.requested.load(Relaxed) {
        "requested"
    } else {
        "background"
    };
    (kind, slot.donated.load(Relaxed))
}

#[cfg(all(windows, test))]
mod tests {
    use super::super::{PipelineOwnerGuard, donate_priority};
    use super::*;
    use std::sync::Arc;
    use std::thread;

    // The artificial partition is local to a disposable thread. Also narrow
    // the initial mask where possible to catch "restore all process CPUs".
    #[test]
    fn live_owner_recovers_exact_eligibility_only_for_demand() {
        thread::spawn(|| {
            let allowed = sample().mask;
            if allowed.count_ones() < 2 {
                return;
            }
            let background = allowed & allowed.wrapping_neg();
            let others = allowed ^ background;
            let inherited = background | (others & others.wrapping_neg());
            // SAFETY: valid subset for this test worker.
            assert_ne!(unsafe { SetThreadAffinityMask(GetCurrentThread(), inherited) }, 0);
            let slots = [Slot::with_mask(background)];
            let slot = &slots[0];
            let _registration = slot.priority.register_current_thread();
            let mut mode = None;
            slot.sync(false, &mut mode, false);
            assert_eq!(sample().mask, background);
            assert!(!slot.release(0));
            assert_eq!(slot.previous.load(Relaxed), inherited);
            let p = Arc::new(Pending::new(Vec::new(), None));
            let donate = || thread::scope(|scope| {
                scope.spawn(|| donate_priority(&p, &slots, 1)).join().unwrap();
            });
            for requested in [true, false] {
                for before_prepare in [false, true] {
                    let mut job = PipelineOwnerGuard::begin(p.clone(), slot, 0, requested, false, &mut mode);
                    if before_prepare {
                        donate();
                    }
                    job.prepare();
                    assert_eq!(sample().mask, if requested || before_prepare { inherited } else { background });
                    donate();
                    assert_eq!(sample().mask, inherited);
                    assert_eq!(slot.donated.load(Relaxed), before_prepare || !requested);
                    let stale = job.token;
                    drop(job);
                    assert_eq!(sample().mask, background);

                    // A late waiter still holding an earlier token must not
                    // change either affinity or priority of the next job.
                    let other = Arc::new(Pending::new(Vec::new(), None));
                    let mut next = PipelineOwnerGuard::begin(other, slot, 0, false, false, &mut mode);
                    next.prepare();
                    p.owner.store(stale, Relaxed);
                    donate();
                    p.owner.store(0, Relaxed);
                    assert!(!slot.priority.is_boosted());
                    assert_eq!(sample().mask, background);
                    drop(next);
                }
            }
            let mut bulk = PipelineOwnerGuard::begin(p, slot, 0, false, true, &mut mode);
            bulk.prepare();
            assert_eq!(sample().mask, inherited);
            drop(bulk);
            assert_eq!(sample().mask, inherited);
            slot.sync(false, &mut mode, false);
            assert_eq!(sample().mask, background);
            eprintln!("Windows PSO worker inherited={inherited:#x} background={background:#x} allowed={allowed:#x}");
        }).join().unwrap();
    }
}
