//! Windows replay admission while streaming pressure is slow to unwind.
//! A real draw never calls this policy. Start at most one extra job from
//! a tight sample and keep the existing worker reservation for requests.

use super::{Duration, Grant, OnceLock};
use crate::cardmem::Figures;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

// Worker zero polls every 50 ms while idle. Allow for scheduler jitter
// without spending a quarter-second-old sample during streaming.
pub(super) const MAX_AGE: Duration = Duration::from_millis(64);
pub(super) const SOFT_PRESSURE: u32 = 2;
pub(super) const TIGHT_LIMIT: usize = 4;
const MIN_RAM: u64 = super::super::CRITICAL_BYTES + (512 << 20);
const MIN_COMMIT: u64 = super::super::COMMIT_LOW_BYTES;

pub(in crate::pipeline::make) fn adaptive() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        super::super::lookahead::enabled()
            && std::env::var_os("LARP_PSO_ADAPTIVE").is_some_and(|v| v == "1")
    })
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::pipeline::make) enum Outcome {
    Accepted,
    AcceptedTight,
    Ready,
    Requested,
    Duplicate,
    Unsupported,
    NoPool,
    Busy,
    Startup,
    NoWorker,
    Stale,
    Pressure,
    Commit,
    Ram,
    Vram,
    Unavailable,
    Forecast,
    Limit,
    Quota,
    Demand,
    Quad,
}

impl Outcome {
    pub(in crate::pipeline::make) const COUNT: usize = Self::Quad as usize + 1;
    pub(in crate::pipeline::make) const ALL: [Self; Self::COUNT] = [
        Self::Accepted,
        Self::AcceptedTight,
        Self::Ready,
        Self::Requested,
        Self::Duplicate,
        Self::Unsupported,
        Self::NoPool,
        Self::Busy,
        Self::Startup,
        Self::NoWorker,
        Self::Stale,
        Self::Pressure,
        Self::Commit,
        Self::Ram,
        Self::Vram,
        Self::Unavailable,
        Self::Forecast,
        Self::Limit,
        Self::Quota,
        Self::Demand,
        Self::Quad,
    ];

    pub(in crate::pipeline::make) fn accepted(self) -> bool {
        matches!(self, Self::Accepted | Self::AcceptedTight)
    }

    pub(in crate::pipeline::make) fn label(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::AcceptedTight => "accepted_tight",
            Self::Ready => "ready",
            Self::Requested => "requested",
            Self::Duplicate => "duplicate",
            Self::Unsupported => "unsupported",
            Self::NoPool => "no_pool",
            Self::Busy => "busy",
            Self::Startup => "startup",
            Self::NoWorker => "no_worker",
            Self::Stale => "stale",
            Self::Pressure => "pressure",
            Self::Commit => "commit",
            Self::Ram => "ram",
            Self::Vram => "vram",
            Self::Unavailable => "unavailable",
            Self::Forecast => "forecast",
            Self::Limit => "limit",
            Self::Quota => "quota",
            Self::Demand => "demand",
            Self::Quad => "quad",
        }
    }
}

// Independent gates overlap. A single rejection reason cannot show
// whether clearing one bottleneck alone would have allowed any work.
static SAMPLES: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];

fn gates(
    memory: Option<(u64, u64)>,
    card: Option<Figures>,
    pressure: u32,
    grant: Grant,
) -> [bool; 10] {
    let valid = card.filter(|f| f.system != 0 && f.budget != 0 && f.budget <= f.system);
    [
        true,
        memory.is_none() || valid.is_none(),
        memory.is_some_and(|(commit, _)| commit < MIN_COMMIT),
        memory.is_some_and(|(_, ram)| ram < MIN_RAM),
        valid.is_some_and(|f| f.target() == 0 || f.used > f.target()),
        valid.is_some_and(|f| f.used >= f.budget),
        pressure != 0,
        pressure > SOFT_PRESSURE,
        grant == Grant::Tight,
        grant == Grant::Tight && pressure != 0,
    ]
}

pub(in crate::pipeline::make) fn samples() {
    let [
        total,
        missing,
        commit,
        ram,
        margin,
        budget,
        pressure,
        severe,
        tight,
        tight_pressure,
    ] = SAMPLES.each_ref().map(|s| s.load(Relaxed));
    tracing::info!(
        total,
        missing,
        commit,
        ram,
        margin,
        budget,
        pressure,
        severe,
        tight,
        tight_pressure,
        "pipeline opportunity: cumulative worker samples"
    );
}

/// Called without QUEUE, exclusively by the sampling worker. Query the
/// current DXGI budget without resetting the streamer's placement counters.
pub(in crate::pipeline::make) fn sample() -> Grant {
    let memory = super::super::avail_memory_headroom();
    let card = crate::cardmem::fresh_figures();
    let pressure = crate::cardmem::pressure_level();
    #[cfg(test)]
    if std::env::var_os("LARP_TEST_PSO_TIGHT").is_some_and(|v| v == "1") {
        // Only constrain a real sample further. Never make a failed guard
        // pass, even in the offscreen device test.
        return classify(
            memory.map(|(c, r)| (c, r.min(MIN_RAM))),
            card,
            pressure.max(1),
            adaptive(),
        );
    }
    let grant = classify(memory, card, pressure, adaptive());
    if super::super::lead::enabled() {
        for (counter, hit) in SAMPLES.iter().zip(gates(memory, card, pressure, grant)) {
            if hit {
                counter.fetch_add(1, Relaxed);
            }
        }
    }
    grant
}

#[test]
fn report_simultaneous_limits_separately_from_budget_exhaustion() {
    let f = Figures {
        system: 6 << 30,
        budget: 6 << 30,
        used: (6 << 30) - (8 << 20),
    };
    assert_eq!(
        gates(Some((0, 0)), Some(f), 3, Grant::Denied(Outcome::Commit)),
        [
            true, false, true, true, true, false, true, true, false, false
        ]
    );
    let card = Some(Figures {
        used: f.target(),
        ..f
    });
    let memory = Some((MIN_COMMIT, MIN_RAM));
    assert_eq!(
        gates(memory, card, 1, classify(memory, card, 1, true)),
        [
            true, false, false, false, false, false, true, false, true, true
        ]
    );
}

fn classify(
    memory: Option<(u64, u64)>,
    card: Option<Figures>,
    pressure: u32,
    enabled: bool,
) -> Grant {
    if !enabled {
        return Grant::for_sample(memory, card, pressure);
    }
    let (Some((commit, ram)), Some(f)) = (memory, card) else {
        return Grant::Denied(Outcome::Unavailable);
    };
    if f.system == 0 || f.budget == 0 || f.budget > f.system {
        return Grant::Denied(Outcome::Unavailable);
    }
    if commit < MIN_COMMIT {
        return Grant::Denied(Outcome::Commit);
    }
    if ram < MIN_RAM {
        return Grant::Denied(Outcome::Ram);
    }
    // Retain the streamer's full margin, including any lower launch cap.
    // A soft pressure signal can persist hundreds of frames after recovery.
    if f.target() == 0 || f.used > f.target() {
        return Grant::Denied(Outcome::Vram);
    }
    if pressure > SOFT_PRESSURE {
        return Grant::Denied(Outcome::Pressure);
    }
    match Grant::for_sample(memory, card, pressure) {
        Grant::Closed => Grant::Tight,
        regular => regular,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::make::{
        Arc, HINTED, Instant, MAKING, NOT_QUEUED, Ordering, Pending, QUEUED, Queue, REQUESTED,
        hints::{Budget, Hint, MIN_INTERVAL, TIGHT_QUAD_TICKETS, allowance, quad_ticket},
    };

    fn queue(slots: usize, at: Instant, grant: Grant) -> Queue {
        let mut queue = Queue::new();
        Budget::install_mode(&mut queue, slots, true);
        let b = queue.hint_budget.as_mut().unwrap();
        if b.begin_sample() {
            b.finish_sample(at, grant);
        }
        queue
    }

    fn pending() -> Arc<Pending> {
        Arc::new(Pending::new(Vec::new(), None))
    }

    #[test]
    fn tight_requires_independent_commit_ram_and_dxgi_margin_even_at_zero_pressure() {
        let mut card = Figures {
            system: 6 << 30,
            budget: 5 << 30,
            used: 0,
        };
        card.used = card.target();
        let memory = Some((MIN_COMMIT, MIN_RAM));
        assert_eq!(classify(memory, Some(card), 1, false), Grant::Closed);
        for pressure in 0..=SOFT_PRESSURE {
            let check = |memory, card| classify(memory, card, pressure, true);
            assert_eq!(check(memory, Some(card)), Grant::Tight);
            assert_eq!(check(None, Some(card)), Grant::Denied(Outcome::Unavailable));
            assert_eq!(check(memory, None), Grant::Denied(Outcome::Unavailable));
            for invalid in [Figures { system: 0, ..card }, Figures { budget: 0, ..card }] {
                assert_eq!(
                    check(memory, Some(invalid)),
                    Grant::Denied(Outcome::Unavailable)
                );
            }
            assert_eq!(
                check(Some((MIN_COMMIT - 1, 8 << 30)), Some(card)),
                Grant::Denied(Outcome::Commit)
            );
            assert_eq!(
                check(Some((8 << 30, MIN_RAM - 1)), Some(card)),
                Grant::Denied(Outcome::Ram)
            );
            for used in [
                card.target() + 1,
                card.budget - (8 << 20),
                card.budget,
                card.budget + 1,
            ] {
                assert_eq!(
                    check(memory, Some(Figures { used, ..card })),
                    Grant::Denied(Outcome::Vram)
                );
            }
        }
        card.used = 0;
        let high = Some((8 << 30, 8 << 30));
        assert_eq!(classify(high, Some(card), 0, true), Grant::Full);
        assert_eq!(classify(high, Some(card), 1, true), Grant::Tight);
        for pressure in 3..=4 {
            assert_eq!(
                classify(high, Some(card), pressure, true),
                Grant::Denied(Outcome::Pressure)
            );
        }
    }

    #[test]
    fn tight_expiry_sampling_and_escalation_are_fail_closed() {
        let at = Instant::now();
        let mut q = queue(2, at, Grant::Tight);
        let b = q.hint_budget.as_mut().unwrap();
        assert_eq!(b.idle_refresh(at), Some(MIN_INTERVAL));
        for source in ["history", "stream", "related", "unknown"] {
            assert_eq!(b.check(source, at, 2, || panic!()), Err(Outcome::Forecast));
        }
        assert_eq!(
            b.check("record", at, 3, || panic!()),
            Err(Outcome::Pressure)
        );
        assert_eq!(b.check("record", at, 2, || panic!()), Ok(Grant::Tight));
        b.consume(at, || panic!());
        assert_eq!(b.check("record", at, 2, || panic!()), Err(Outcome::Quota));
        assert_eq!(b.idle_refresh(at + MIN_INTERVAL), Some(Duration::ZERO));
        assert!(b.begin_sample());
        b.finish_sample(at, Grant::Full);
        assert_eq!(
            b.check("record", at, 1, || panic!()),
            Err(Outcome::Pressure)
        );
        let mut wakes = 0;
        for _ in 0..2 {
            assert_eq!(
                b.check("record", at + MAX_AGE, 0, || wakes += 1),
                Err(Outcome::Stale)
            );
        }
        assert_eq!(wakes, 1);
        assert!(b.begin_sample());
        b.finish_sample(at, Grant::Denied(Outcome::Vram));
        assert_eq!(b.check("record", at, 1, || panic!()), Err(Outcome::Vram));
    }

    #[test]
    fn tight_one_start_no_queue_behind_demand_and_no_prediction_on_last_worker() {
        let now = Instant::now();
        let mut q = queue(1, now, Grant::Tight);
        let offer = |q: &mut Queue, state, waiting| allowance(q, "record", state, now, 1, waiting);
        assert_eq!(offer(&mut q, NOT_QUEUED, 0), Err(Outcome::NoWorker));
        let draw = pending();
        assert_eq!(q.push(&draw, REQUESTED), Some(true));
        assert!(Arc::ptr_eq(&q.pop_requested(0).unwrap(), &draw));
        let mut q = queue(2, now, Grant::Tight);
        assert_eq!(q.hint_budget.as_ref().unwrap().ordinary_cap(2), 1);
        assert_eq!(offer(&mut q, NOT_QUEUED, 0), Ok(true));
        assert_eq!(offer(&mut q, NOT_QUEUED, 1), Err(Outcome::Demand));
        for state in [QUEUED, MAKING] {
            assert_eq!(offer(&mut q, state, 1), Ok(true));
            assert_eq!(offer(&mut q, state, 2), Err(Outcome::Demand));
        }
        let urgent = pending();
        assert_eq!(q.push(&urgent, REQUESTED), Some(true));
        assert_eq!(offer(&mut q, NOT_QUEUED, 0), Err(Outcome::Demand));
        assert!(Arc::ptr_eq(&q.pop_requested(1).unwrap(), &urgent));
        assert_eq!(offer(&mut q, NOT_QUEUED, 0), Ok(true));
    }

    #[test]
    fn tight_unconfirmed_cap_survives_refresh_and_real_demand_returns_credit() {
        let now = Instant::now();
        let mut q = queue(2, now, Grant::Tight);
        let offer = |q: &mut Queue, source| allowance(q, source, NOT_QUEUED, now, 1, 0);
        let mut retained = Vec::new();
        for i in 0..TIGHT_LIMIT {
            let source = if i == 0 { "bind" } else { "record" };
            if i != 0 {
                assert_eq!(offer(&mut q, "bind"), Err(Outcome::Limit));
            }
            assert_eq!(offer(&mut q, source), Ok(true));
            let p = pending();
            let hint = Hint {
                failed: Default::default(),
                source,
                prior: NOT_QUEUED,
                tight: true,
                at: Some(now),
            };
            assert!(p.hint.set(Box::new(hint)).is_ok());
            q.unconfirmed.push(Arc::downgrade(&p));
            assert_eq!(q.push(&p, HINTED), Some(true));
            assert!(Arc::ptr_eq(&q.pop_any(0).unwrap().0, &p));
            retained.push(p);
            let b = q.hint_budget.as_mut().unwrap();
            b.consume(now, || panic!());
            b.invalidate();
            assert!(b.begin_sample());
            b.finish_sample(now, Grant::Tight);
        }
        assert_eq!(offer(&mut q, "record"), Err(Outcome::Limit));
        retained[0].asked.store(0, Ordering::Relaxed);
        assert_eq!(offer(&mut q, "bind"), Ok(true));
        assert_eq!(q.unconfirmed.len(), TIGHT_LIMIT - 1);
        retained[1]
            .hint
            .get()
            .unwrap()
            .failed
            .store(true, Ordering::Relaxed);
        assert_eq!(offer(&mut q, "record"), Ok(true));
        assert_eq!(q.unconfirmed.len(), TIGHT_LIMIT - 2);
    }

    #[test]
    fn tight_quad_tickets_bound_failed_interning_without_blocking_existing_variants() {
        let now = Instant::now();
        let mut q = queue(2, now, Grant::Tight);
        assert_eq!(quad_ticket(&mut q, now, 3, 0), Err(Outcome::Pressure));
        assert_eq!(quad_ticket(&mut q, now, 1, 1), Err(Outcome::Demand));
        for _ in 0..TIGHT_QUAD_TICKETS {
            assert_eq!(quad_ticket(&mut q, now, 1, 0), Ok(()));
            q.end_phase(false);
            let b = q.hint_budget.as_mut().unwrap();
            assert!(b.begin_sample());
            b.finish_sample(now, Grant::Tight);
        }
        assert_eq!(quad_ticket(&mut q, now, 1, 0), Err(Outcome::Quad));
        assert_eq!(allowance(&mut q, "record", NOT_QUEUED, now, 1, 0), Ok(true));
    }
}
