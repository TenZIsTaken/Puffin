//! Opportunistic PSO requests. Leave first-use accounting, waiting,
//! claiming and the no-worker fallback to replay (`ready`).

use super::{Arc, Duration, HINTED, Instant, Mutex, OnceLock, Ordering, Pending, QUEUE, Queue, REQUESTED, WORKER_POOL, Work};

mod adaptive;
pub(super) use adaptive::{Outcome, adaptive, sample, samples};

// An abandoned recording or a zero-count indirect command might never
// reach ready(). Bound additional retention across all hint sources.
// Reclaim credits only at admission, keeping the hot draw path unchanged.
const UNCONFIRMED_LIMIT: usize = 64;
const FORECAST_LIMIT: usize = 16;
const PER_SAMPLE: usize = 16;
const RECORDED_ONLY: usize = 4;
const RECORDED_MARGIN: u64 = 128 << 20;
const MIN_INTERVAL: Duration = Duration::from_millis(50);
const MAX_AGE: Duration = Duration::from_millis(250);
const TIGHT_QUAD_TICKETS: u8 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Grant {
    Closed,
    Denied(Outcome),
    Tight,
    Recorded,
    Full,
}

impl Grant {
    fn credits(self) -> usize {
        match self {
            Self::Closed | Self::Denied(_) => 0,
            Self::Tight => 1,
            Self::Recorded => RECORDED_ONLY,
            Self::Full => PER_SAMPLE,
        }
    }

    pub(super) fn for_sample(
        memory: Option<(u64, u64)>,
        card: Option<crate::cardmem::Figures>,
        pressure: u32,
    ) -> Self {
        if pressure != 0 {
            return Self::Closed;
        }
        if super::prediction_room(memory, card) {
            return Self::Full;
        }
        // A recorded draw can be imminent even on a smaller laptop. Leave
        // the card's own budget margin intact plus a further 128 MiB, and
        // never trade commit or physical memory below 2 GiB for speculation.
        if memory.is_some_and(|(commit, ram)| commit.min(ram) >= super::COMMIT_LOW_BYTES)
            && card.is_some_and(|f| f.target().saturating_sub(f.used) >= RECORDED_MARGIN)
        {
            Self::Recorded
        } else {
            Self::Closed
        }
    }
}

/// A worker publishes a short-lived, bounded allowance. Neither frame
/// recording nor a title creation callback ever queries DXGI or free RAM.
/// Already admitted work always drains, even during memory pressure or a
/// phase transition: WAITING must never depend on a future memory sample.
pub(super) struct Budget {
    slots: usize,
    adaptive: bool,
    tight_quads_left: u8,
    sample: Option<Instant>,
    grant: Grant,
    remaining: usize,
    refresh: bool,
    sampling: bool,
}

impl Budget {
    pub(super) fn install(queue: &mut Queue, slots: usize) {
        Self::install_mode(queue, slots, adaptive());
    }

    fn install_mode(queue: &mut Queue, slots: usize, adaptive: bool) {
        let provisioned = slots > 1
            && queue.hinted.try_reserve_exact(UNCONFIRMED_LIMIT).is_ok()
            && queue.unconfirmed.try_reserve_exact(UNCONFIRMED_LIMIT).is_ok();
        queue.hint_budget = Some(Self {
            slots: if provisioned { slots } else { 0 },
            adaptive,
            tight_quads_left: TIGHT_QUAD_TICKETS,
            sample: None,
            grant: Grant::Closed,
            remaining: 0,
            refresh: provisioned,
            sampling: false,
        });
    }

    pub(super) fn ordinary_cap(&self, cap: usize) -> usize {
        if self.slots > 1 { cap.min(self.slots - 1) } else { cap }
    }

    pub(super) fn invalidate(&mut self) {
        self.sample = None;
        self.remaining = 0;
        self.refresh = self.slots > 1;
    }

    pub(super) fn needs_sample(&self) -> bool {
        self.refresh && !self.sampling
    }

    fn max_age(&self) -> Duration {
        if self.adaptive { adaptive::MAX_AGE } else { MAX_AGE }
    }

    // A quiet interval is often followed by the first draw in a new area.
    // Refresh ahead of expiry on one idle worker, otherwise the first hint
    // after every such interval would only wake a sampler and be lost.
    pub(super) fn idle_refresh(&mut self, now: Instant) -> Option<Duration> {
        if self.slots <= 1 {
            return None;
        }
        if self.sampling {
            return Some(if self.adaptive { MIN_INTERVAL } else { MAX_AGE });
        }
        let at = self.sample?;
        let interval = if self.adaptive || (self.remaining == 0 && self.grant.credits() != 0) {
            MIN_INTERVAL
        } else {
            MAX_AGE - MIN_INTERVAL
        };
        let delay = interval.saturating_sub(now.saturating_duration_since(at));
        if delay.is_zero() {
            self.invalidate();
        }
        Some(delay)
    }

    pub(super) fn begin_sample(&mut self) -> bool {
        if !self.needs_sample() {
            return false;
        }
        self.refresh = false;
        self.sampling = true;
        true
    }

    pub(super) fn finish_sample(&mut self, at: Instant, grant: Grant) {
        self.sampling = false;
        if !self.refresh {
            self.sample = Some(at);
            self.grant = grant;
            self.remaining = grant.credits();
        }
    }

    fn check(&mut self, source: &str, now: Instant, pressure: u32, wake: impl FnOnce()) -> Result<Grant, Outcome> {
        if self.slots <= 1 {
            return Err(Outcome::NoWorker);
        }
        let Some(at) = self.sample else { return Err(Outcome::Stale) };
        let age = now.saturating_duration_since(at);
        let depleted = self.grant.credits() != 0 && self.remaining == 0;
        if age >= self.max_age() || (depleted && age >= MIN_INTERVAL) {
            self.invalidate();
            wake();
            return Err(Outcome::Stale);
        }
        if pressure != 0 && (!self.adaptive || pressure > adaptive::SOFT_PRESSURE) {
            return Err(Outcome::Pressure);
        }
        if let Grant::Denied(why) = self.grant {
            return Err(why);
        }
        if self.grant == Grant::Closed {
            return Err(Outcome::Unavailable);
        }
        // If pressure rose after a healthy sample, never use the old
        // larger quota. The next worker sample will set the new tier.
        if pressure != 0 && self.grant != Grant::Tight {
            return Err(Outcome::Pressure);
        }
        if self.remaining == 0 {
            return Err(Outcome::Quota);
        }
        match (self.grant, source) {
            (Grant::Recorded, "bind") if self.adaptive => Ok(Grant::Tight),
            (Grant::Tight, "bind") | (_, "record") | (Grant::Full, _) => Ok(self.grant),
            _ => Err(Outcome::Forecast),
        }
    }

    fn consume(&mut self, now: Instant, wake: impl FnOnce()) {
        self.remaining -= 1;
        if self.remaining == 0 && self.sample.is_some_and(|at| now.saturating_duration_since(at) >= MIN_INTERVAL) {
            self.invalidate();
            wake();
        }
    }

    // A disk warmup pays the same fresh memory credit as an imminent
    // recording. Only the idle worker may spend one, with no retention.
    pub(super) fn prime(&mut self, now: Instant, pressure: u32) -> bool {
        if !self.adaptive || self.check("record", now, pressure, refresh).is_err() {
            return false;
        }
        self.consume(now, refresh);
        true
    }

    #[cfg(test)]
    fn take(&mut self, source: &str, now: Instant, mut wake: impl FnMut()) -> bool {
        if self.check(source, now, 0, &mut wake).is_err() {
            return false;
        }
        self.consume(now, wake);
        true
    }
}

fn forecast(source: &str) -> bool {
    matches!(source, "stream" | "history" | "related" | "bind")
}

pub(super) fn can_predict_quad() -> Result<(), Outcome> {
    if super::recovering_preloads() {
        return Err(Outcome::Startup);
    }
    let Ok(mut queue) = QUEUE.try_lock() else { return Err(Outcome::Busy) };
    quad_ticket(&mut queue, Instant::now(), crate::cardmem::pressure_level(), super::waiting())
}

// A new quad can outlive a failed admission because interning it is a
// separate try-lock operation. Bound even races and failed attempts over
// the lifetime of the pool. The real request still checks every guard.
fn quad_ticket(queue: &mut Queue, now: Instant, pressure: u32, waiting: u64) -> Result<(), Outcome> {
    let tight = allowance(queue, "record", super::NOT_QUEUED, now, pressure, waiting)?;
    if tight {
        let budget = queue.hint_budget.as_mut().unwrap();
        if budget.tight_quads_left == 0 {
            return Err(Outcome::Quad);
        }
        budget.tight_quads_left -= 1;
    }
    Ok(())
}

fn allowance(
    queue: &mut Queue,
    source: &'static str,
    state: u8,
    now: Instant,
    pressure: u32,
    waiting: u64,
) -> Result<bool, Outcome> {
    let budget = queue.hint_budget.as_mut().ok_or(Outcome::NoWorker)?;
    let tight = budget.check(source, now, pressure, refresh)? == Grant::Tight;
    if budget.adaptive && !queue.requested.is_empty() {
        return Err(Outcome::Demand);
    }
    // WAITING includes work in the driver and inline claims. Under
    // pressure only admit an idle start or retain this same warm-up.
    // Enqueues share this lock. Real requests never take this path.
    if tight && !alone(state, waiting) {
        return Err(Outcome::Demand);
    }
    if !room(queue, source, tight) {
        return Err(Outcome::Limit);
    }
    Ok(tight)
}

fn room(queue: &mut Queue, source: &'static str, tight: bool) -> bool {
    // A live bind on a tight grant has its own one-item cap. Existing
    // lower-confidence forecasts must not consume that opportunity.
    let limited = !tight && queue.hint_budget.is_some() && forecast(source);
    let mut forecasts = 0;
    let mut retained_tight = 0;
    let mut bound = false;
    let threshold = if limited { FORECAST_LIMIT } else { UNCONFIRMED_LIMIT };
    if tight || queue.unconfirmed.len() >= threshold {
        queue.unconfirmed.retain(|w| {
            let Some(p) = w.upgrade() else { return false };
            if p.asked.load(Ordering::Relaxed) != u64::MAX {
                return false;
            }
            if let Some(h) = p.hint.get() {
                if h.failed.load(Ordering::Relaxed) {
                    return false;
                }
                forecasts += usize::from(limited && forecast(h.source));
                retained_tight += usize::from(h.tight);
                bound |= h.source == "bind";
            }
            true
        });
    }
    forecasts < FORECAST_LIMIT
        && queue.unconfirmed.len() < UNCONFIRMED_LIMIT
        && (!tight || (retained_tight < adaptive::TIGHT_LIMIT && (source != "bind" || !bound)))
}

pub(super) struct Hint {
    pub(super) failed: std::sync::atomic::AtomicBool,
    pub(super) source: &'static str,
    tight: bool,
    prior: u8,
    pub(super) at: Option<Instant>,
}

#[cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]
pub(super) fn test_admit(p: &Arc<Pending>, queue: &Mutex<Queue>) -> bool {
    admit(p, "record", &OnceLock::from(true), queue, |queue, p, priority| {
        let _ = queue.push(p, priority);
    })
}

pub(super) fn trace() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_PSO_HINT_TRACE").is_some_and(|v| v == "1"))
}

/// Never start the pool or compile synchronously on the recording thread.
/// One caller can promote a preload or keep a warm-up in progress. Queue accounting is shared with real demand.
#[inline]
pub(in crate::pipeline) fn hint(p: &Arc<Pending>, source: &'static str) -> bool {
    attempt(p, source).accepted()
}

#[inline]
fn existing(p: &Pending) -> Option<Outcome> {
    if let Some(result) = p.made.get() {
        Some(if result.is_some() { Outcome::Ready } else { Outcome::Unsupported })
    } else if p.asked.load(Ordering::Relaxed) != u64::MAX {
        Some(Outcome::Requested)
    } else if p.hint.get().is_some() {
        Some(Outcome::Duplicate)
    } else {
        None
    }
}

#[inline]
pub(super) fn attempt(p: &Arc<Pending>, source: &'static str) -> Outcome {
    if let Some(reason) = existing(p) {
        return reason;
    }
    if p.shaders.is_empty() || super::super::skipped_shader(&p.shaders).is_some() {
        return Outcome::Unsupported;
    }
    request(p, source, &WORKER_POOL, &QUEUE, super::enqueue)
}

#[cfg(test)]
fn admit(
    p: &Arc<Pending>,
    source: &'static str,
    pool: &OnceLock<bool>,
    queue: &Mutex<Queue>,
    enqueue: impl FnOnce(&mut Queue, &Arc<Pending>, u8),
) -> bool {
    request(p, source, pool, queue, enqueue).accepted()
}

fn refresh() {
    Work::Any.signal().notify_one();
}

fn request(
    p: &Arc<Pending>,
    source: &'static str,
    pool: &OnceLock<bool>,
    queue: &Mutex<Queue>,
    enqueue: impl FnOnce(&mut Queue, &Arc<Pending>, u8),
) -> Outcome {
    if pool.get() != Some(&true) {
        return Outcome::NoPool;
    }
    let tracing = trace() || adaptive() || super::lead::enabled();
    let Ok(mut queue) = queue.try_lock() else { return Outcome::Busy };
    if let Some(reason) = existing(p) {
        return reason;
    }
    let now = (tracing || queue.hint_budget.is_some()).then(Instant::now);
    let state = p.queue_state.load(Ordering::Relaxed);
    let tight = if queue.hint_budget.is_some() {
        if super::recovering_preloads() {
            return Outcome::Startup;
        }
        match allowance(&mut queue, source, state, now.unwrap(), crate::cardmem::pressure_level(), super::waiting()) {
            Ok(tight) => tight,
            Err(reason) => return reason,
        }
    } else if room(&mut queue, source, false) {
        false
    } else {
        return Outcome::Limit;
    };
    // This lock also guards release_if_unasked. Even an already running
    // warm-up must observe our intent to keep its result before releasing.
    let hint = Hint {
        failed: Default::default(),
        source,
        tight,
        prior: state,
        at: if tracing { now } else { None },
    };
    if p.hint.set(Box::new(hint)).is_err() {
        return Outcome::Duplicate;
    }
    let priority = if let Some(budget) = &mut queue.hint_budget {
        budget.consume(now.unwrap(), refresh);
        HINTED
    } else {
        REQUESTED
    };
    queue.unconfirmed.push(Arc::downgrade(p));
    enqueue(&mut queue, p, priority);
    if tight { Outcome::AcceptedTight } else { Outcome::Accepted }
}

fn alone(state: u8, waiting: u64) -> bool {
    match state {
        super::NOT_QUEUED => waiting == 0,
        super::QUEUED | super::MAKING => waiting == 1,
        _ => false,
    }
}

/// Exactly one line per hinted first use or unhinted first miss. A miss
/// includes inline compilation when replay claims work still in the queue.
/// Producer time can overlap lead and wait, and is zero if still pending.
pub(super) fn report(p: &Pending, frame: u64, started: Instant, ready: bool) {
    let wait_us = if ready { 0 } else { started.elapsed().as_micros() as u64 };
    let hint = p.hint.get().filter(|h| !h.failed.load(Ordering::Relaxed));
    let lead_us = hint
        .and_then(|h| h.at)
        .map_or(0, |at| started.saturating_duration_since(at).as_micros() as u64);
    let prior = match hint.map(|h| h.prior) {
        Some(super::NOT_QUEUED) => "idle",
        Some(super::QUEUED) => "queued",
        Some(super::MAKING) => "making",
        Some(_) => "requested",
        None => "none",
    };
    tracing::info!(
        frame, key = %p.key(), quad = p.base.is_some(), compute = p.computes(),
        source = hint.map_or("none", |h| h.source), prior, ready, lead_us, wait_us,
        make_us = p.make_us.load(Ordering::Relaxed),
        available = matches!(p.made.get(), Some(Some(_))),
        "pipeline: first use timing"
    );
}

#[cfg(test)]
mod tests {
    use super::super::{MAKING, QUEUED};
    use super::*;

    fn pending() -> Arc<Pending> {
        Arc::new(Pending::new(Vec::new(), None))
    }

    fn sampled(slots: usize) -> Queue {
        let mut q = Queue::new();
        Budget::install_mode(&mut q, slots, false);
        let budget = q.hint_budget.as_mut().unwrap();
        if budget.begin_sample() {
            budget.finish_sample(Instant::now(), Grant::Full);
        }
        q
    }

    #[test]
    fn idle_sampling_refreshes_before_the_next_area_without_waking_a_single_worker() {
        let mut q = sampled(2);
        let budget = q.hint_budget.as_mut().unwrap();
        let at = budget.sample.unwrap();
        let delay = budget.idle_refresh(at).unwrap();
        assert!(delay >= MIN_INTERVAL && delay < MAX_AGE);
        assert_eq!(budget.idle_refresh(at + delay), Some(Duration::ZERO));
        assert!(budget.begin_sample());
        budget.finish_sample(at + delay, Grant::Full);
        assert!(budget.take("record", at + MAX_AGE, || panic!("first hint was lost")));
        assert_eq!(sampled(1).hint_budget.as_mut().unwrap().idle_refresh(at), None);
    }

    #[test]
    fn background_prefers_demand_then_hints_then_bulk_without_duplicate_claims() {
        let (bulk, hinted, requested, promoted) = (pending(), pending(), pending(), pending());
        let mut q = sampled(3);
        assert_eq!(q.push(&bulk, QUEUED), Some(true));
        assert_eq!(q.push(&hinted, QUEUED), Some(true));
        assert_eq!(q.push(&hinted, HINTED), Some(false));
        assert_eq!(q.push(&requested, REQUESTED), Some(true));
        assert_eq!(q.push(&promoted, HINTED), Some(true));
        assert_eq!(q.push(&promoted, REQUESTED), Some(false));
        assert_eq!(q.hinted.len(), 1);
        assert_eq!(q.push(&promoted, HINTED), None);
        let (first, urgent) = q.pop_any(0).unwrap();
        assert!(urgent && Arc::ptr_eq(&first, &requested));
        assert!(Arc::ptr_eq(&q.pop_requested(2).unwrap(), &promoted));
        assert!(q.pop_requested(2).is_none());
        let (second, urgent) = q.pop_any(0).unwrap();
        assert!(!urgent && Arc::ptr_eq(&second, &hinted));
        assert!(Arc::ptr_eq(&q.pop(0).unwrap(), &bulk));
        assert!(q.pop(0).is_none());
        assert!(!q.has_jobs());
    }

    #[test]
    fn background_admission_fails_closed_but_real_demand_never_needs_a_sample() {
        let p = pending();
        let one = Mutex::new(sampled(1));
        let pool = OnceLock::from(true);
        assert!(!admit(&p, "record", &pool, &one, |_, _, _| panic!("reserved worker")));
        assert!(p.hint.get().is_none());
        assert_eq!(one.lock().unwrap().push(&p, REQUESTED), Some(true));
        let mut q = sampled(3);
        let budget = q.hint_budget.as_mut().unwrap();
        let now = Instant::now();
        budget.invalidate();
        assert!(budget.begin_sample());
        assert!(!budget.begin_sample());
        assert!(!budget.take("record", now, || panic!("sampling twice")));
        budget.finish_sample(now, Grant::Closed);
        assert!(!budget.take("record", now, || panic!("negative sample still fresh")));
        let expiry = now + MAX_AGE;
        let mut wakes = 0;
        assert!(!budget.take("record", expiry, || wakes += 1));
        assert_eq!(wakes, 1);
        assert!(budget.begin_sample());
        // A sample started before a phase change cannot reopen admission.
        budget.invalidate();
        budget.finish_sample(expiry, Grant::Full);
        assert!(budget.begin_sample());
        budget.finish_sample(expiry, Grant::Full);
        for _ in 0..PER_SAMPLE {
            assert!(budget.take("history", expiry, || wakes += 1));
        }
        assert_eq!(wakes, 1);
        assert!(!budget.take("record", expiry + MIN_INTERVAL, || wakes += 1));
        assert!(!budget.take("record", expiry + MIN_INTERVAL, || panic!("repeat wake")));
        assert_eq!(wakes, 2);
        assert!(budget.begin_sample());
        assert!(!budget.take("record", expiry, || panic!("no credit while sampling")));
        let urgent = pending();
        assert_eq!(q.push(&urgent, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&q.pop_requested(2).unwrap(), &urgent));
    }

    #[test]
    fn background_memory_tiers_require_both_ram_limits_and_card_margin() {
        let mut card = crate::cardmem::Figures { budget: 8 << 30, system: 8 << 30, used: 0 };
        let low = 2 << 30;
        let high = 4 << 30;
        let full = Some((high, high));
        let small = Some((low, low));
        card.used = card.target() - card.reserve();
        assert_eq!(Grant::for_sample(full, Some(card), 0), Grant::Full);
        assert_eq!(Grant::for_sample(small, Some(card), 0), Grant::Recorded);
        assert_eq!(Grant::for_sample(full, Some(card), 1), Grant::Closed);
        assert_eq!(Grant::for_sample(full, None, 0), Grant::Closed);
        assert_eq!(Grant::for_sample(None, Some(card), 0), Grant::Closed);
        for m in [(high, low - 1), (low - 1, high)] {
            assert_eq!(Grant::for_sample(Some(m), Some(card), 0), Grant::Closed);
        }
        card.used += 1;
        assert_eq!(Grant::for_sample(full, Some(card), 0), Grant::Recorded);
        card.used = card.target() - RECORDED_MARGIN;
        assert_eq!(Grant::for_sample(small, Some(card), 0), Grant::Recorded);
        card.used += 1;
        assert_eq!(Grant::for_sample(full, Some(card), 0), Grant::Closed);
        card.budget = 0;
        card.used = 0;
        assert_eq!(Grant::for_sample(full, Some(card), 0), Grant::Closed);
    }

    #[test]
    fn background_tight_memory_only_allows_four_fresh_recordings_per_sample() {
        let mut queue = sampled(3);
        let budget = queue.hint_budget.as_mut().unwrap();
        let now = Instant::now();
        budget.invalidate();
        assert!(budget.begin_sample());
        budget.finish_sample(now, Grant::Recorded);
        for source in ["stream", "history", "unknown"] {
            assert!(!budget.take(source, now, || panic!("unnecessary resample")));
        }
        for _ in 0..4 {
            assert!(budget.take("record", now, || panic!("resampled too soon")));
        }
        assert!(!budget.take("record", now, || panic!("resampled too soon")));
        assert!(!budget.take("record", now + MIN_INTERVAL, || {}));
        assert!(budget.begin_sample());
        budget.finish_sample(now + MIN_INTERVAL, Grant::Recorded);
        assert!(!budget.take("record", now + MIN_INTERVAL + MAX_AGE, || {}));
        assert!(budget.begin_sample());
    }

    #[test]
    fn background_reserves_only_steady_slots_and_bulk_drains_accepted_hints() {
        for slots in 2..=8 {
            let mut q = sampled(slots);
            let ordinary = q.hint_budget.as_ref().unwrap().ordinary_cap(slots);
            assert_eq!(ordinary, slots - 1);
            assert!(matches!(Work::for_worker(0, ordinary, slots, false), Work::Any));
            let reserved = Work::for_worker(ordinary, ordinary, slots, false);
            assert!(matches!(reserved, Work::Requested));
            assert!(!Work::wake_targets(HINTED).contains(&reserved));
            assert!(Work::wake_targets(REQUESTED).contains(&reserved));
            assert!(matches!(Work::for_worker(ordinary, ordinary, slots, true), Work::Any));
            let p = pending();
            assert_eq!(q.push(&p, HINTED), Some(true));
            q.end_phase(false);
            assert!(q.has_jobs());
            assert!(Arc::ptr_eq(&q.pop(0).unwrap(), &p));
            assert!(!q.has_jobs());
        }
    }

    #[test]
    fn background_stream_and_history_share_a_limit_and_preserve_record_slots() {
        let pool = OnceLock::from(true);
        let queue = Mutex::new(sampled(3));
        let request = |p: &Arc<Pending>, source| {
            admit(p, source, &pool, &queue, |q, p, priority| {
                assert_eq!(priority, HINTED);
                assert_eq!(q.push(p, priority), Some(true));
            })
        };
        let mut expected = Vec::new();
        for i in 0..FORECAST_LIMIT {
            let p = pending();
            assert!(request(&p, if i % 2 == 0 { "stream" } else { "history" }));
            expected.push(p);
        }
        let refresh = || {
            let mut lock = queue.lock().unwrap();
            let budget = lock.hint_budget.as_mut().unwrap();
            budget.invalidate();
            assert!(budget.begin_sample());
            budget.finish_sample(Instant::now(), Grant::Full);
        };
        refresh();
        let extra = pending();
        assert!(!request(&extra, "history"));
        assert!(!request(&extra, "stream"));
        assert!(extra.hint.get().is_none());
        assert!(request(&extra, "record"));
        assert!(!request(&extra, "stream"));
        expected[0].asked.store(1, Ordering::Relaxed);
        let mut q = queue.lock().unwrap();
        assert_eq!(q.push(&expected[0], REQUESTED), Some(false));
        assert!(Arc::ptr_eq(&q.pop_requested(2).unwrap(), &expected[0]));
        drop(q);
        assert!(request(&pending(), "stream"));
        assert_eq!(queue.lock().unwrap().unconfirmed.len(), FORECAST_LIMIT + 1);
    }

    #[test]
    fn background_stolen_hint_cannot_be_claimed_again_by_worker() {
        let p = pending();
        let mut q = sampled(3);
        assert_eq!(q.push(&p, HINTED), Some(true));
        assert!(super::super::claim(&p));
        assert!(!super::super::claim(&p));
        assert!(q.pop_any(0).is_none());
        assert_eq!(q.push(&p, REQUESTED), None);
        assert_eq!(p.queue_state.load(Ordering::Relaxed), MAKING);
    }

    #[test]
    fn pso_hint_unconfirmed_budget_never_blocks_real_demand() {
        let pool = OnceLock::from(true);
        let queue = Mutex::new(Queue::new());
        let batch: Vec<_> = (0..UNCONFIRMED_LIMIT).map(|_| pending()).collect();
        let request = |p: &Arc<Pending>| {
            admit(p, "record", &pool, &queue, |q, p, priority| {
                assert_eq!(q.push(p, priority), Some(true));
            })
        };
        for p in &batch {
            assert!(request(p));
        }
        let extra = pending();
        assert!(!request(&extra));
        assert!(extra.hint.get().is_none());
        assert_eq!(queue.lock().unwrap().push(&extra, REQUESTED), Some(true));
        batch[0].asked.store(1, Ordering::Relaxed);
        assert!(request(&pending()));
        assert_eq!(queue.lock().unwrap().unconfirmed.len(), UNCONFIRMED_LIMIT);
    }

    #[test]
    fn pso_hint_skips_busy_or_unavailable_workers_and_terminal_results() {
        let p = pending();
        let queue = Mutex::new(Queue::new());
        let attempt = |pool: &OnceLock<bool>| admit(&p, "record", pool, &queue, |_, _, _| panic!("enqueued"));
        assert!(!attempt(&OnceLock::new()));
        assert!(!attempt(&OnceLock::from(false)));
        let pool = OnceLock::from(true);
        let lock = queue.lock().unwrap();
        assert!(!attempt(&pool));
        drop(lock);
        assert!(p.made.set(None).is_ok());
        assert!(!attempt(&pool));
        assert!(p.hint.get().is_none());
        assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
    }

    #[test]
    fn pso_hint_promotes_once_without_recording_draw_or_duplicate_work() {
        let pool = OnceLock::from(true);
        for preload in [false, true] {
            let p = pending();
            let queue = Mutex::new(Queue::new());
            if preload {
                assert_eq!(queue.lock().unwrap().push(&p, QUEUED), Some(true));
            }
            assert!(admit(&p, "create", &pool, &queue, |q, p, priority| {
                assert_eq!(priority, REQUESTED);
                assert_eq!(q.push(p, priority), Some(!preload));
            }));
            assert!(!admit(&p, "record", &pool, &queue, |_, _, _| panic!("duplicate")));
            assert_eq!(p.hint.get().unwrap().source, "create");
            assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
            let mut queue = queue.lock().unwrap();
            assert_eq!(queue.push(&p, REQUESTED), None);
            assert!(Arc::ptr_eq(&queue.pop_requested(0).unwrap(), &p));
            assert!(queue.pop(0).is_none());
            assert!(!p.release_if_unasked());
        }
    }

    #[test]
    fn pso_hint_retains_a_warming_result_or_revives_released_work() {
        for released in [true, false] {
            let p = pending();
            p.queue_state.store(MAKING, Ordering::Relaxed);
            if released {
                assert!(p.release_if_unasked());
            }
            let queue = Mutex::new(Queue::new());
            assert!(admit(&p, "record", &OnceLock::from(true), &queue, |q, p, priority| {
                assert_eq!(q.push(p, priority), released.then_some(true));
            }));
            assert!(!p.release_if_unasked());
            assert_eq!(p.asked.load(Ordering::Relaxed), u64::MAX);
            assert_eq!(
                p.queue_state.load(Ordering::Relaxed),
                if released { REQUESTED } else { MAKING }
            );
        }
    }
}
