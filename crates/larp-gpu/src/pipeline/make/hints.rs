//! Opportunistic PSO requests. Leave first-use accounting, waiting,
//! claiming and the no-worker fallback to replay (`ready`).

use super::{Arc, Instant, Mutex, OnceLock, Ordering, Pending, QUEUE, Queue, REQUESTED, WORKER_POOL};

// An abandoned recording or a zero-count indirect command might never
// reach ready(). Bound additional retention across all hint sources.
// Reclaim credits only at admission, keeping the hot draw path unchanged.
const UNCONFIRMED_LIMIT: usize = 64;

fn room(queue: &mut Queue) -> bool {
    if queue.unconfirmed.len() >= UNCONFIRMED_LIMIT {
        queue
            .unconfirmed
            .retain(|w| w.upgrade().is_some_and(|p| p.asked.load(Ordering::Relaxed) == u64::MAX));
    }
    queue.unconfirmed.len() < UNCONFIRMED_LIMIT
}

pub(super) struct Hint {
    source: &'static str,
    prior: u8,
    at: Option<Instant>,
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
/// One caller can promote a preload or keep a warm-up in progress. Queue
/// accounting and wake-ups are identical to a first demand request.
#[inline]
pub(in crate::pipeline) fn hint(p: &Arc<Pending>, source: &'static str) -> bool {
    if p.made.get().is_some() || p.requested_or_hinted() {
        return false;
    }
    if p.shaders.is_empty() || super::super::skipped_shader(&p.shaders).is_some() {
        return false;
    }
    admit(p, source, &WORKER_POOL, &QUEUE, super::enqueue)
}

fn admit(
    p: &Arc<Pending>,
    source: &'static str,
    pool: &OnceLock<bool>,
    queue: &Mutex<Queue>,
    enqueue: impl FnOnce(&mut Queue, &Arc<Pending>, u8),
) -> bool {
    if pool.get() != Some(&true) {
        return false;
    }
    let tracing = trace();
    let Ok(mut queue) = queue.try_lock() else { return false };
    if p.made.get().is_some() || p.requested_or_hinted() || !room(&mut queue) {
        return false;
    }
    // This lock also guards release_if_unasked. Even an already running
    // warm-up must observe our intent to keep its result before releasing.
    let hint = Hint {
        source,
        prior: p.queue_state.load(Ordering::Relaxed),
        at: tracing.then(Instant::now),
    };
    if p.hint.set(Box::new(hint)).is_err() {
        return false;
    }
    queue.unconfirmed.push(Arc::downgrade(p));
    enqueue(&mut queue, p, REQUESTED);
    true
}

/// Exactly one line per hinted first use or unhinted first miss. A miss
/// includes inline compilation when replay claims work still in the queue.
/// Producer time can overlap lead and wait, and is zero if still pending.
pub(super) fn report(p: &Pending, frame: u64, started: Instant, ready: bool) {
    let wait_us = if ready { 0 } else { started.elapsed().as_micros() as u64 };
    let hint = p.hint.get();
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
