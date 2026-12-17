//! On the first successful use of an unseen depth pipeline, nominate its
//! exact mask companion for later disk warming. No object or credit is held
//! on the producer. A nomination is NOT a draw, a hint or a preload.
//! Workers consider it only after sampling headroom, with idle capacity.
use super::{Arc, Duration, Instant, Mutex, OnceLock, Pending, Queue, VecDeque, forecast, hints};
use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering::Relaxed},
};

const WINDOW: usize = 32;
const LIFETIME: Duration = Duration::from_secs(12);
const SPACING: Duration = Duration::from_millis(500);
pub(super) const MAX_CANDIDATES: u64 = 64;
// Soft time budget. Never interrupt an in-flight driver call.
pub(super) const WORK_US: u64 = 2_000_000;

static BACKLOG: Mutex<VecDeque<(Instant, Weak<Pending>)>> = Mutex::new(VecDeque::new());
static NOMINATED: AtomicU64 = AtomicU64::new(0);
static EXHAUSTED: AtomicU64 = AtomicU64::new(0);
static COVERED: AtomicU64 = AtomicU64::new(0);
static PASSED: AtomicU64 = AtomicU64::new(0);
static BUILT: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static MISSED: AtomicU64 = AtomicU64::new(0);
static EXPIRED: AtomicU64 = AtomicU64::new(0);
static TRIED: AtomicU64 = AtomicU64::new(0);
static ISSUED: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static AFTER_WARM: AtomicU64 = AtomicU64::new(0);
static COST: AtomicU64 = AtomicU64::new(0);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);

pub(super) fn enabled() -> bool {
    forecast::enabled() || masks_enabled()
}

fn masks_enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        hints::adaptive()
            && super::quad_variant_waits()
            && super::preload_no_depth_mode() == super::PreloadNoDepthMode::Auto
            && std::env::var_os("LARP_PSO_COMPANIONS").is_some_and(|v| v == "1")
    })
}

fn nominate(p: &Pending) -> bool {
    p.base.is_none()
        && !p.computes()
        && p.graphics
            .as_deref()
            .is_some_and(super::GraphicsState::is_depth_tested_geometry)
        && p.shaders.iter().any(|s| s.stage == "pixel")
        && !super::prior_draws().contains(p.key())
        && !super::prior_quads().contains(p.key())
        && !super::prior_draws().contains(&super::quad_key(p.key()))
}

pub(super) fn used(p: &Arc<Pending>) {
    if !enabled() && !super::lead::enabled() {
        return;
    }
    if p.preload_tier() == super::TIER_PRIME {
        USED.fetch_add(1, Relaxed);
        AFTER_WARM.fetch_add(u64::from(p.warmed.load(Relaxed)), Relaxed);
    }
    if super::recovering_preloads() || !nominate(p) {
        return;
    }
    let now = Instant::now();
    super::lead::base_seen(p, now);
    if !masks_enabled() {
        return;
    }
    NOMINATED.fetch_add(1, Relaxed);
    if spent(TRIED.load(Relaxed), COST.load(Relaxed)) {
        EXHAUSTED.fetch_add(1, Relaxed);
        return;
    }
    if let Ok(mut q) = BACKLOG.try_lock() {
        if q.len() == WINDOW {
            q.pop_front();
            MISSED.fetch_add(1, Relaxed);
        }
        q.push_back((now, Arc::downgrade(p)));
    } else {
        MISSED.fetch_add(1, Relaxed);
    }
}

fn spent(tried: u64, cost: u64) -> bool {
    tried >= MAX_CANDIDATES || cost >= WORK_US
}

fn due(now: Instant, last: Option<Instant>, grant: hints::Grant) -> bool {
    matches!(
        grant,
        hints::Grant::Full | hints::Grant::Recorded | hints::Grant::Tight
    ) && last.is_none_or(|at| now.saturating_duration_since(at) >= SPACING)
}

// Called only by the elected sampler, outside QUEUE. Resolve through the
// same interning table as real draws. Do not allocate on signal or rejection
// during pressure. The 64-attempt lifetime limit includes any lost races.
pub(super) fn next(now: Instant, grant: hints::Grant) -> Option<forecast::Candidate> {
    if !enabled()
        || super::waiting() != 0
        || super::recovering_preloads()
        || spent(TRIED.load(Relaxed), COST.load(Relaxed))
    {
        return None;
    }
    let mut last = LAST.try_lock().ok()?;
    if !due(now, *last, grant) {
        return None;
    }
    let job = forecast::next(now, COST.load(Relaxed), TRIED.load(Relaxed)).or_else(|| {
        if !masks_enabled() {
            return None;
        }
        companion(now).map(forecast::Candidate::companion)
    })?;
    *last = Some(now);
    TRIED.fetch_add(1, Relaxed);
    drop(last);
    job.trace(now);
    Some(job)
}

fn companion(now: Instant) -> Option<Arc<Pending>> {
    let base = {
        let mut q = BACKLOG.try_lock().ok()?;
        loop {
            let (born, p) = q.pop_front()?;
            if now.saturating_duration_since(born) < LIFETIME
                && let Some(p) = p.upgrade()
            {
                break p;
            }
            EXPIRED.fetch_add(1, Relaxed);
        }
    };
    let Ok(mut shared) = super::SHARED.try_lock() else {
        MISSED.fetch_add(1, Relaxed);
        return None;
    };
    let Some(table) = shared.as_mut() else {
        MISSED.fetch_add(1, Relaxed);
        return None;
    };
    let key = super::quad_key(base.key());
    if table.get(&key).is_some_and(|p| !available(p)) {
        COVERED.fetch_add(1, Relaxed);
        return None;
    }
    Some(super::intern(table, Pending::quad_of(&base)))
}

fn available(p: &Pending) -> bool {
    p.preload_tier() == super::TIER_NONE && unclaimed(p)
}

pub(super) fn unclaimed(p: &Pending) -> bool {
    p.queue_state.load(Relaxed) == super::NOT_QUEUED
        && !p.warmed.load(Relaxed)
        && !p.requested_or_hinted()
        && p.made.get().is_none()
}

// Recheck after taking QUEUE. Admission is weaker than a recording hint:
// no residency, a single job at idle, and no change to the requested lane.
// A real request promotes or joins this same Pending.
pub(super) fn admit(queue: &mut Queue, job: &forecast::Candidate, now: Instant) {
    let p = &job.p;
    if super::waiting() != 0
        || super::recovering_preloads()
        || p.preload_tier() != job.tier
        || !unclaimed(p)
        || !queue
            .hint_budget
            .as_mut()
            .is_some_and(|b| b.prime(now, crate::cardmem::pressure_level()))
    {
        return;
    }
    if p.preload_tier
        .compare_exchange(job.tier, super::TIER_PRIME, Relaxed, Relaxed)
        .is_err()
    {
        return;
    }
    ISSUED.fetch_add(1, Relaxed);
    job.admitted();
    super::enqueue(queue, p, super::QUEUED);
}

pub(super) struct Charge<'a>(Instant, &'a Pending);
impl Charge<'_> {
    pub(super) fn completed(&self, made: Option<bool>) {
        // Successful host creation can still fail to write a disk blob.
        // Only the later demand's driver receipt establishes a cache hit.
        match made {
            None => &PASSED,
            Some(true) => &BUILT,
            Some(false) => &FAILED,
        }
        .fetch_add(1, Relaxed);
        if super::lead::enabled() {
            let result = match made {
                None => "passed",
                Some(true) => "built",
                Some(false) => "failed",
            };
            tracing::info!(key=%self.1.key(), result,
                elapsed_us=self.0.elapsed().as_micros() as u64,
                "pipeline forecast: disk work completed");
        }
    }
}
impl Drop for Charge<'_> {
    fn drop(&mut self) {
        COST.fetch_add(
            self.0.elapsed().as_micros().min(u64::MAX as u128) as u64,
            Relaxed,
        );
    }
}

pub(super) fn running(p: &Pending) -> Option<Charge<'_>> {
    (p.preload_tier() == super::TIER_PRIME && !p.requested_or_hinted())
        .then(|| Charge(Instant::now(), p))
}

pub(super) fn summary() {
    forecast::summary();
    if enabled() {
        tracing::info!(
            nominated = NOMINATED.load(Relaxed),
            exhausted = EXHAUSTED.load(Relaxed),
            covered = COVERED.load(Relaxed),
            missed = MISSED.load(Relaxed),
            expired = EXPIRED.load(Relaxed),
            tried = TRIED.load(Relaxed),
            issued = ISSUED.load(Relaxed),
            passed = PASSED.load(Relaxed),
            built = BUILT.load(Relaxed),
            failed = FAILED.load(Relaxed),
            used = USED.load(Relaxed),
            after_warm = AFTER_WARM.load(Relaxed),
            charged_us = COST.load(Relaxed),
            "pipeline companions: cumulative disk preparation"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn denied_samples_cannot_start_warmups_and_work_is_capped() {
        let now = Instant::now();
        assert!(!due(now, None, hints::Grant::Denied(hints::Outcome::Vram)));
        assert!(!due(now, Some(now), hints::Grant::Full));
        assert!(due(now + SPACING, Some(now), hints::Grant::Tight));
        assert!(!spent(MAX_CANDIDATES - 1, WORK_US - 1));
        assert!(spent(MAX_CANDIDATES, 0));
        assert!(spent(1, WORK_US));
    }
    #[test]
    fn warming_companion_can_be_promoted_or_released_without_retention() {
        let base = Arc::new(Pending::new(Vec::new(), None));
        let p = Arc::new(Pending::quad_of(&base));
        let mut queue = Queue::new();
        assert!(available(&p));
        p.preload_tier.store(super::super::TIER_PRIME, Relaxed);
        assert!(!p.should_preload_keep());
        assert_eq!(queue.push(&p, super::super::QUEUED), Some(true));
        assert_eq!(queue.push(&p, super::super::REQUESTED), Some(false));
        p.asked.store(1, Relaxed);
        assert!(!p.release_unasked_locked(&queue, true));
        assert!(Arc::ptr_eq(queue.requested.front().unwrap(), &p));
        let other = Pending::quad_of(&base);
        assert!(other.release_unasked_locked(&queue, true));
        assert!(!available(&other));
        assert!(other.made.get().is_none());
    }

    #[test]
    fn failed_prediction_leaves_a_strict_retry_but_never_loses_a_request() {
        let base = Arc::new(Pending::new(Vec::new(), None));
        for tier in [super::super::TIER_PRIME, super::super::TIER_PREDICTED] {
            let p = Arc::new(Pending::quad_of(&base));
            p.preload_tier.store(tier, Relaxed);
            p.queue_state.store(super::super::MAKING, Relaxed);
            assert!(p.abandon_failed_prediction());
            assert_eq!(p.queue_state.load(Relaxed), super::super::NOT_QUEUED);
            assert!(p.made.get().is_none());
            p.asked.store(2, Relaxed);
            let mut queue = Queue::new();
            assert_eq!(queue.push(&p, super::super::REQUESTED), Some(true));
            assert!(!p.abandon_failed_prediction());
            assert_eq!(p.queue_state.load(Relaxed), super::super::REQUESTED);
        }
    }
}
