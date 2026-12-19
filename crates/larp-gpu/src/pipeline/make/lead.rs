//! Timing a prediction only after it gets admitted hides almost every lost
//! opportunity on a small GPU. Timestamp the *offer* as well. Neither the
//! timeline nor the optional observations below control real work.
use super::{
    Arc, Duration, Instant, OnceLock, Pending, urgency,
    hints::{self, Outcome},
};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        super::lookahead::enabled() && std::env::var_os("LARP_PSO_LEAD").is_some_and(|v| v == "1")
    })
}

const STARTUP: u32 = 1 << 31;
const LIVE: u32 = STARTUP >> 1;
const STARTUP_MASK: u32 = LIVE >> 1;
const INDEX: u32 = STARTUP_MASK - 1;
const SIZE: usize = 64;
const LIMIT: usize = 4096;
const SOURCES: [&str; 4] = ["stream", "bind", "record", "history"];

#[derive(Default)]
pub(super) struct Track(AtomicU32);
static NEXT: AtomicU32 = AtomicU32::new(0);
static PAGES: [OnceLock<Box<[Timeline]>>; LIMIT / SIZE] = [const { OnceLock::new() }; LIMIT / SIZE];

#[derive(Default)]
struct Timeline {
    base_at: OnceLock<Instant>,
    denied_quad: OnceLock<(Instant, Outcome)>,
    signal: [OnceLock<(Instant, Outcome)>; SOURCES.len()],
    driver: OnceLock<Driver>,
}

pub(super) fn base_seen(p: &Pending, at: Instant) {
    if enabled()
        && let Some(t) = p.lead.timeline(true)
    {
        let _ = t.base_at.set(at);
    }
}

impl Track {
    fn timeline(&self, allocate: bool) -> Option<&'static Timeline> {
        let mut index = self.0.load(Relaxed) & INDEX;
        if index == 0 && allocate {
            // Allocation races may waste a ticket but cannot alias two
            // pipelines. Exhaustion affects diagnostics only.
            let ticket = NEXT
                .fetch_update(Relaxed, Relaxed, |n| (n < LIMIT as u32).then_some(n + 1))
                .ok()?
                + 1;
            index = match self
                .0
                .fetch_update(Relaxed, Relaxed, |v| (v & INDEX == 0).then_some(v | ticket))
            {
                Ok(_) => ticket,
                Err(v) => v & INDEX,
            };
        }
        let i = index.checked_sub(1)? as usize;
        let page = PAGES[i / SIZE].get_or_init(|| (0..SIZE).map(|_| Timeline::default()).collect());
        Some(&page[i % SIZE])
    }
}

pub(super) fn created(p: &Pending) {
    if enabled() && !p.computes() {
        p.lead.0.fetch_or(
            if super::recovering_preloads() {
                STARTUP
            } else {
                LIVE
            },
            Relaxed,
        );
    }
}

// Count the original startup cohort even if a worker later retries one
// of its refused jobs with no retention. Independent route masks are a
// separate cohort.
pub(super) fn startup_mask(p: &Pending) {
    p.lead.0.fetch_or(STARTUP_MASK, Relaxed);
}

static OFFERS: [[AtomicU64; Outcome::COUNT]; SOURCES.len()] =
    [const { [const { AtomicU64::new(0) }; Outcome::COUNT] }; SOURCES.len()];
static MISSING: AtomicU64 = AtomicU64::new(0);
static COLD: AtomicU64 = AtomicU64::new(0);
static MASKS: AtomicU64 = AtomicU64::new(0);
static MASKS_READY: AtomicU64 = AtomicU64::new(0);
static EARLY: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn quad_denied(base: &Pending, reason: Outcome) {
    if enabled() {
        OFFERS[2][reason as usize].fetch_add(1, Relaxed);
        if let Some(t) = base.lead.timeline(true) {
            let _ = t.denied_quad.set((Instant::now(), reason));
        } else {
            MISSING.fetch_add(1, Relaxed);
        }
    }
}

pub(super) fn offer(p: &Arc<Pending>, source: &'static str) {
    if !enabled() || p.computes() {
        hints::attempt(p, source);
        return;
    }
    let at = Instant::now();
    let outcome = hints::attempt(p, source);
    let Some(i) = SOURCES.iter().position(|s| *s == source) else {
        return;
    };
    OFFERS[i][outcome as usize].fetch_add(1, Relaxed);
    if !matches!(outcome, Outcome::Ready | Outcome::Requested) {
        if let Some(t) = p.lead.timeline(true) {
            let _ = t.signal[i].set((at, outcome));
        } else {
            MISSING.fetch_add(1, Relaxed);
        }
    }
}

fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

#[derive(Default, Clone, Copy)]
struct Driver {
    owner: &'static str,
    donated: bool,
    start: urgency::Sample,
    end: urgency::Sample,
    read_us: u64,
    load_us: u64,
    compile_us: u64,
    reads: u32,
    loads: u32,
    builds: u32,
}
thread_local! {
    static DRIVER: Cell<Option<Driver>> = const { Cell::new(None) };
}

// Driver retries, supplemental pipelines and cache refusals belong to the
// same synchronous host build. Restore the caller on unwind or release.
pub(super) struct Measure(Option<Driver>);
impl Drop for Measure {
    fn drop(&mut self) {
        DRIVER.set(self.0);
    }
}

#[cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]
pub(super) static HOLD: OnceLock<String> = OnceLock::new();
#[cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]
pub(super) static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]
pub(super) fn check_donation(p: &Pending, subset: usize, inherited: usize) {
    let d = p.lead.timeline(false).unwrap().driver.get().unwrap();
    assert_eq!((d.owner, d.donated), ("background", true));
    assert_eq!((d.start.mask, d.end.mask), (subset, inherited));
    assert!(d.builds > 0);
    eprintln!("owner={} donated={} before={:#x} after={:#x} uncached={}", d.owner,
        d.donated, d.start.mask, d.end.mask, d.builds);
}

pub(super) fn measure(p: &Pending) -> Option<Measure> {
    if !enabled() || p.computes() || !(p.requested_or_hinted() || p.preload_tier() == super::TIER_PRIME) {
        return None;
    }
    let start = urgency::sample();
    // Test-only rendezvous inside an owned build. Force a draw to join
    // before the first driver call, even on a driver with a warm cache.
    #[cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]
    if HOLD.get().is_some_and(|key| key == p.key()) {
        HELD.store(true, std::sync::atomic::Ordering::Release);
        let began = Instant::now();
        while !urgency::owner(p).1 && began.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    Some(Measure(DRIVER.replace(Some(Driver { start, ..Driver::default() }))))
}

impl Measure {
    pub(super) fn publish(self, p: &Pending) {
        if let Some(mut d) = DRIVER.get()
            && let Some(t) = p.lead.timeline(true)
        {
            (d.owner, d.donated) = urgency::owner(p);
            d.end = urgency::sample();
            let _ = t.driver.set(d);
        }
    }
}

pub(in crate::pipeline) enum Part {
    Read,
    Load,
    Compile,
}

pub(in crate::pipeline) fn time(part: Part, start: Instant) {
    if let Some(mut d) = DRIVER.get() {
        let elapsed = micros(start.elapsed());
        match part {
            Part::Read => {
                d.reads += 1;
                d.read_us += elapsed;
            }
            Part::Load => {
                d.loads += 1;
                d.load_us += elapsed;
            }
            Part::Compile => {
                d.builds += 1;
                d.compile_us += elapsed;
            }
        }
        DRIVER.set(Some(d));
    }
}

fn leads(t: Option<&Timeline>, arrival: Instant) -> [Option<(u64, Outcome)>; SOURCES.len()] {
    std::array::from_fn(|i| {
        let (at, outcome) = *t?.signal[i].get()?;
        Some((micros(arrival.checked_duration_since(at)?), outcome))
    })
}

/// `late`: no thread waited; `wait` is how long draws went without the
/// pipeline (`LARP_LATE_PIPELINES`).
pub(super) fn demand(p: &Pending, frame: u64, wait: Option<(Instant, Duration)>, late: bool) {
    super::route_history::used(p, wait.is_none());
    if !enabled() || p.computes() {
        return;
    }
    if p.base.is_some() && p.lead.0.load(Relaxed) & STARTUP_MASK != 0 {
        MASKS.fetch_add(1, Relaxed);
        MASKS_READY.fetch_add(u64::from(wait.is_none()), Relaxed);
    }
    let timeline = p.lead.timeline(false);
    let primed = p.preload_tier() == super::TIER_PRIME;
    if timeline.is_none() && wait.is_none() && p.hint.get().is_none() && !primed {
        return;
    }
    let (arrival, duration) = wait.unwrap_or_else(|| (Instant::now(), Duration::ZERO));
    let mut times = leads(timeline, arrival);
    // Failed mask admission intentionally creates no Pending. Recover
    // that earlier opportunity through the exact variant's base only.
    if let Some((at, reason)) = p
        .base
        .as_ref()
        .and_then(|b| b.lead.timeline(false))
        .and_then(|t| t.denied_quad.get())
        && let Some(d) = arrival.checked_duration_since(*at)
        && times[2].is_none_or(|(us, _)| us < micros(d))
    {
        times[2] = Some((micros(d), *reason));
    }
    let base_us = p
        .base
        .as_ref()
        .and_then(|b| b.lead.timeline(false))
        .and_then(|t| t.base_at.get())
        .and_then(|at| arrival.checked_duration_since(*at))
        .map(micros);
    let first = times.iter().flatten().map(|s| s.0).max();
    if wait.is_some() {
        COLD.fetch_add(1, Relaxed);
        if let Some(us) = first {
            for (count, threshold) in EARLY.iter().zip([0, 1_000, 10_000, 50_000]) {
                if us >= threshold {
                    count.fetch_add(1, Relaxed);
                }
            }
        }
    }
    if duration < Duration::from_millis(50) && !hints::trace() && !primed {
        return;
    }
    let flags = p.base.as_deref().unwrap_or(p).lead.0.load(Relaxed);
    let title = match flags & (STARTUP | LIVE) {
        STARTUP => "phase",
        LIVE => "live",
        0 => "unknown",
        _ => "phase_and_live",
    };
    let failed = p.hint.get().is_some_and(|h| h.failed.load(Relaxed));
    let hint = p.hint.get().filter(|_| !failed);
    let accepted = hint
        .and_then(|h| h.at)
        .and_then(|at| arrival.checked_duration_since(at));
    let driver = timeline.and_then(|t| t.driver.get()).copied();
    let d = driver.unwrap_or_default();
    let desc = |i: usize| times[i].map_or("none", |s| s.1.label());
    let us = |i: usize| times[i].map_or(0, |s| s.0);
    tracing::info!(
        frame, key=%p.key(), quad=p.base.is_some(), ready=wait.is_none(), late, title,
        source=hint.map_or("none",|h| h.source), failed, accepted_us=accepted.map_or(0,micros),
        stream=desc(0), stream_us=us(0), bind=desc(1), bind_us=us(1),
        record=desc(2), record_us=us(2), history=desc(3), history_us=us(3),
        base_seen=base_us.is_some(), base_us=base_us.unwrap_or(0),
        primed, warmed=p.warmed.load(Relaxed),
        wait_us=micros(duration), make_us=p.make_us.load(Relaxed),
        measured=driver.is_some(), reads=d.reads, loads=d.loads, builds=d.builds,
        read_us=d.read_us, load_us=d.load_us, compile_us=d.compile_us,
        owner=if driver.is_some() { d.owner } else { "unknown" }, donated=d.donated,
        cpu_start=d.start.cpu, cpu_end=d.end.cpu, group_start=d.start.group, group_end=d.end.group,
        mask_start=d.start.mask, mask_end=d.end.mask,
        "pipeline opportunity: first graphics demand"
    );
}

pub(in crate::pipeline) fn summary() {
    super::companions::summary();
    super::route_history::summary();
    if !enabled() {
        return;
    }
    hints::samples();
    urgency::summary();
    for (i, source) in SOURCES.iter().enumerate() {
        let stats: Vec<_> = Outcome::ALL
            .iter()
            .filter_map(|o| {
                let n = OFFERS[i][*o as usize].load(Relaxed);
                (n != 0).then(|| format!("{}={n}", o.label()))
            })
            .collect();
        if !stats.is_empty() {
            tracing::info!(source=*source, outcomes=%stats.join(" "), "pipeline opportunity: cumulative attempts");
        }
    }
    let [seen, ms1, ms10, ms50] = EARLY.each_ref().map(|c| c.load(Relaxed));
    tracing::info!(
        cold = COLD.load(Relaxed),
        seen,
        ms1,
        ms10,
        ms50,
        predicted_masks = MASKS.load(Relaxed),
        predicted_masks_ready = MASKS_READY.load(Relaxed),
        omitted_offers = MISSING.load(Relaxed),
        "pipeline opportunity: cumulative cold leads"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offers_count_before_demand_even_when_refused_and_ignore_late_retries() {
        let now = Instant::now();
        let t = Timeline::default();
        let _ = t.signal[1].set((now, Outcome::Vram));
        let _ = t.signal[1].set((now + Duration::from_millis(3), Outcome::Accepted));
        let _ = t.signal[2].set((now + Duration::from_millis(5), Outcome::AcceptedTight));
        let a = leads(Some(&t), now + Duration::from_millis(4));
        assert_eq!(a[1], Some((4000, Outcome::Vram)));
        assert_eq!(a[2], None);
        assert_eq!(leads(None, now), [None; SOURCES.len()]);
    }
    #[test]
    fn phase_flags_and_concurrent_timing_slot_are_independent() {
        let track = Track::default();
        track.0.store(STARTUP, Relaxed);
        assert!(track.timeline(false).is_none());
        let t = std::thread::scope(|s| {
            let a = s.spawn(|| track.timeline(true).unwrap());
            track.0.fetch_or(LIVE, Relaxed);
            let b = track.timeline(true).unwrap();
            assert!(std::ptr::eq(a.join().unwrap(), b));
            b
        });
        assert!(std::ptr::eq(t, track.timeline(false).unwrap()));
        assert_eq!(track.0.load(Relaxed) & !INDEX, STARTUP | LIVE);
    }
    #[test]
    fn nested_driver_attempts_and_retries_are_scoped() {
        let outer = Measure(DRIVER.replace(Some(Driver::default())));
        time(Part::Read, Instant::now());
        {
            let _inner = Measure(DRIVER.replace(Some(Driver::default())));
            time(Part::Compile, Instant::now());
            assert_eq!(DRIVER.get().unwrap().builds, 1);
        }
        time(Part::Load, Instant::now());
        time(Part::Compile, Instant::now());
        let d = DRIVER.get().unwrap();
        assert_eq!((d.reads, d.loads, d.builds), (1, 1, 1));
        drop(outer);
        assert!(DRIVER.get().is_none());
    }
}
