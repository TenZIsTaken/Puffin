//! Revisit exact early signals that could not buy residency. Only the
//! elected idle sampler can turn these weak references into work. A failed
//! or expired sample never advances the backlog. No hints, holds, driver
//! calls, disk probes or DXGI queries run on a live title creation thread.
use super::{Arc, Duration, Instant, Mutex, OnceLock, Pending, VecDeque};
use std::sync::{
    Weak,
    atomic::{AtomicU64, Ordering::Relaxed},
};

const STREAM_WINDOW: usize = 32;
const STREAM_AGE: Duration = Duration::from_secs(30);
const STARTUP_WINDOW: usize = 96;
// A cheap disk passover still consumes an attempt. Reserve both time
// and attempts for later streams. Never interrupt a running driver call.
const MASK_WORK_US: u64 = super::companions::WORK_US / 4;
const MASK_TRIES: u64 = super::companions::MAX_CANDIDATES / 4;

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        super::hints::adaptive()
            && super::lazy_pipelines()
            && super::preload_no_depth_mode() == super::PreloadNoDepthMode::Auto
            && std::env::var_os("LARP_PSO_STREAM_PRIME").is_some_and(|v| v == "1")
    })
}

pub(super) fn base_tier(tier: u8) -> bool {
    matches!(
        tier,
        super::TIER_NONE | super::TIER_NO_DEPTH_SHADOW | super::TIER_NO_DEPTH_OTHER
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Stream,
    Route,
    Mask,
}

type Job = (Instant, Weak<Pending>);
#[derive(Default)]
struct Backlog {
    stream: VecDeque<Job>,
    route: VecDeque<Job>,
    mask: VecDeque<Job>,
}

pub(super) struct Candidate {
    pub p: Arc<Pending>,
    pub tier: u8,
    origin: Option<(Source, Instant)>,
}

impl Candidate {
    pub fn companion(p: Arc<Pending>) -> Self {
        Self {
            p,
            tier: super::TIER_NONE,
            origin: None,
        }
    }

    pub fn trace(&self, now: Instant) {
        if super::lead::enabled()
            && let Some((source, at)) = self.origin
        {
            tracing::info!(key=%self.p.key(), ?source, age_ms=now.saturating_duration_since(at).as_millis() as u64,
                "pipeline forecast: disk candidate");
        }
    }

    pub fn admitted(&self) {
        if let Some((source, _)) = self.origin {
            ISSUED[source as usize].fetch_add(1, Relaxed);
        }
    }
}

impl Backlog {
    fn push(&mut self, p: &Arc<Pending>, source: Source, now: Instant) {
        let (q, limit) = match source {
            Source::Stream => (&mut self.stream, STREAM_WINDOW),
            Source::Route => (&mut self.route, STARTUP_WINDOW),
            Source::Mask => (&mut self.mask, STARTUP_WINDOW),
        };
        if q.len() == limit {
            q.pop_front();
            DROPPED.fetch_add(1, Relaxed);
        }
        q.push_back((now, Arc::downgrade(p)));
    }

    fn next(&mut self, now: Instant, cost: u64, tried: u64) -> Option<Candidate> {
        for (q, source) in [
            (&mut self.stream, Source::Stream),
            (&mut self.route, Source::Route),
            (&mut self.mask, Source::Mask),
        ] {
            if source == Source::Mask && (cost >= MASK_WORK_US || tried >= MASK_TRIES) {
                break;
            }
            while let Some((at, weak)) = q.pop_front() {
                if source == Source::Stream && now.saturating_duration_since(at) >= STREAM_AGE {
                    EXPIRED.fetch_add(1, Relaxed);
                    continue;
                }
                if let Some(p) = weak.upgrade() {
                    let tier = p.preload_tier();
                    let eligible = match source {
                        Source::Stream => base_tier(tier),
                        Source::Route => tier == super::TIER_ROUTE,
                        Source::Mask => tier == super::TIER_PREDICTED,
                    };
                    if eligible && super::companions::unclaimed(&p) {
                        return Some(Candidate {
                            p,
                            tier,
                            origin: Some((source, at)),
                        });
                    }
                }
                COVERED.fetch_add(1, Relaxed);
            }
        }
        None
    }
}

static BACKLOG: std::sync::LazyLock<Mutex<Backlog>> = std::sync::LazyLock::new(Default::default);
static NOMINATED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static ISSUED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static EXPIRED: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static COVERED: AtomicU64 = AtomicU64::new(0);

fn nominate(p: &Arc<Pending>, source: Source) {
    NOMINATED[source as usize].fetch_add(1, Relaxed);
    if let Ok(mut q) = BACKLOG.try_lock() {
        q.push(p, source, Instant::now());
    } else {
        DROPPED.fetch_add(1, Relaxed);
    }
}

pub(super) fn stream(p: &Arc<Pending>) {
    if enabled()
        && base_tier(p.preload_tier())
        && p.graphics.is_some()
        && !p.shaders.is_empty()
        && !p.warmed.load(Relaxed)
        && super::super::skipped_shader(&p.shaders).is_none()
    {
        nominate(p, Source::Stream);
    }
}

pub(super) fn route(p: &Arc<Pending>) {
    nominate(p, Source::Route);
}

pub(super) fn mask(p: &Arc<Pending>) {
    if enabled() && super::quad_variant_waits() {
        nominate(p, Source::Mask);
    }
}

pub(super) fn next(now: Instant, cost: u64, tried: u64) -> Option<Candidate> {
    if !enabled() {
        return None;
    }
    BACKLOG.try_lock().ok()?.next(now, cost, tried)
}

pub(super) fn summary() {
    if enabled() {
        let [streams, routes, masks] = NOMINATED.each_ref().map(|v| v.load(Relaxed));
        let [stream_disk, route_disk, mask_disk] = ISSUED.each_ref().map(|v| v.load(Relaxed));
        tracing::info!(
            streams,
            routes,
            masks,
            stream_disk,
            route_disk,
            mask_disk,
            covered = COVERED.load(Relaxed),
            expired = EXPIRED.load(Relaxed),
            dropped = DROPPED.load(Relaxed),
            "pipeline forecast: cumulative second chances"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TIER_DRAWN, TIER_NONE, TIER_PREDICTED, TIER_PRIME, TIER_ROUTE};
    use super::*;
    fn job(tier: u8) -> Arc<Pending> {
        let p = Arc::new(Pending::new(vec![], None));
        p.preload_tier.store(tier, Relaxed);
        p
    }

    #[test]
    fn live_creation_precedes_route_and_mask_despite_later_nomination() {
        let mut q = Backlog::default();
        let now = Instant::now();
        let mask = job(TIER_PREDICTED);
        let route = job(TIER_ROUTE);
        let live = job(TIER_NONE);
        q.push(&mask, Source::Mask, now);
        q.push(&route, Source::Route, now);
        q.push(&live, Source::Stream, now);
        for want in [&live, &route, &mask] {
            let p = q.next(now, 0, 0).unwrap().p;
            assert!(Arc::ptr_eq(&p, want));
            assert!(!p.requested_or_hinted());
            assert_eq!(p.queue_state.load(Relaxed), super::super::NOT_QUEUED);
        }
        assert!(q.next(now, 0, 0).is_none());
    }

    #[test]
    fn mask_cannot_consume_reserved_work_and_expired_or_demanded_keys_are_skipped() {
        let now = Instant::now();
        let mut q = Backlog::default();
        let mask = job(TIER_PREDICTED);
        q.push(&mask, Source::Mask, now);
        let loading = now + STREAM_AGE;
        assert!(q.next(loading, MASK_WORK_US, 0).is_none());
        assert!(q.next(loading, 0, MASK_TRIES).is_none());
        let old = job(TIER_NONE);
        q.push(&old, Source::Stream, now);
        let asked = job(TIER_NONE);
        q.push(&asked, Source::Stream, loading);
        asked.asked.store(12, Relaxed);
        let drawn = job(TIER_DRAWN);
        q.push(&drawn, Source::Stream, loading);
        let live = job(TIER_NONE);
        q.push(&live, Source::Stream, loading);
        let candidate = q.next(loading, MASK_WORK_US, MASK_TRIES).unwrap();
        assert!(Arc::ptr_eq(&candidate.p, &live));
        assert!(q.next(loading, MASK_WORK_US, MASK_TRIES).is_none());
        live.preload_tier.store(TIER_PRIME, Relaxed);
        assert!(!live.should_preload_keep());
        assert!(live.abandon_failed_prediction());
        assert!(live.made.get().is_none());
    }
}
