use super::super::{CLOSE, Commands, Front, Plain, TABLE, promote_pending, steal_next, take_ready};
use super::*;
use std::sync::atomic::Ordering::Release;

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
mod device;

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
#[test]
#[ignore = "isolated D3D12, LARP_DEFER_LISTS=1 LARP_THIN_PACKED=1 LARP_THIN_WORK=weighted"]
fn hardware_matched_deferred_replay() {
    device::replay();
}

const LAPTOP: Pool = Pool {
    steady: 2,
    background: 4,
    maximum: 5,
};

#[test]
fn helpers_need_spare_cores_and_respect_affinity_and_overrides() {
    assert_eq!(LAPTOP.selected(None), Some(LAPTOP));
    assert!(Pool::new(16, 8, 0, false, None).selected(None).is_none());
    assert_eq!(Pool::new(8, 4, 4, false, None), LAPTOP);
    assert_eq!(Pool::new(8, 4, 4, false, Some(0)), LAPTOP);
    assert_eq!((LAPTOP.boosts(false), LAPTOP.boosts(true)), (2, 3));
    for (logical, physical, spare, fast, explicit, expected) in [
        (8, 4, 4, true, None, 2),
        (8, 4, 0, false, None, 2),
        (8, 4, 4, false, Some(1), 1),
        (8, 4, 4, false, Some(6), 6),
        (8, 4, 4, false, Some(44), 32),
        (12, 0, 8, false, None, 6),
        (16, 8, 8, false, None, 8),
    ] {
        let p = Pool::new(logical, physical, spare, fast, explicit);
        assert_eq!(
            p.selected(explicit).is_some(),
            explicit.is_some_and(|n| n != 0)
        );
        assert_eq!(
            [p.steady, p.background, p.maximum, p.boosts(false)],
            [expected; 4]
        );
    }
}

fn job(kind: u32, words: u64, required: bool) -> Arc<Recording> {
    let r = Arc::new(Recording::new(kind));
    r.handed_words.store(words, Release);
    r.required.store(required, Release);
    r
}

#[test]
fn last_submitter_reawakens_helpers_for_closed_background_work() {
    let q = Mutex::new(ReadyQueue::new());
    let active = AtomicUsize::new(2);
    let count = AtomicUsize::new(2);
    let resume = Resume(AtomicBool::new(false));
    {
        let mut ready = super::super::held(&q);
        ready.queue.extend((0..3).map(|_| job(0, 900, false)));
        assert!(take(&mut ready, LAPTOP, 2, true).is_none());
        assert!(resume.park(&count));
        ready.idle = 3;
    }
    assert_eq!(resume.finish(&count, &q, &active, LAPTOP), Wake::Only(0));
    assert_eq!(resume.finish(&count, &q, &active, LAPTOP), Wake::Only(2));
    let mut ready = super::super::held(&q);
    // If the final decrement won the race with registration, the worker
    // retries under the lock instead of waiting for a nonexistent notify.
    assert!(!resume.park(&count));
    assert!(take(&mut ready, LAPTOP, 2, false).is_some());
    assert!(take(&mut ready, LAPTOP, 3, false).is_some());
    assert!(take(&mut ready, LAPTOP, 4, false).is_none());
}

#[test]
fn storage_delays_only_suppress_speculative_helpers() {
    let bus = super::super::stream();
    assert!(!delayed(&bus, || panic!("no clock for idle storage")));
    for (urgent, threshold) in [(true, 15), (false, 40)] {
        bus.publish(16, 100, urgent);
        assert!(!delayed(&bus, || 99 + threshold));
        assert!(delayed(&bus, || 100 + threshold));
    }
    bus.publish(0, 0, false);
    bus.detiles.store(23, Release);
    assert!(!storage_capped(Some(LAPTOP), 2));
    bus.detiles.store(24, Release);
    assert!(storage_capped(Some(LAPTOP), 2));
    assert!(storage_capped(Some(LAPTOP), 3));
    assert!(!storage_capped(Some(LAPTOP), 1));
    assert!(!storage_capped(None, 2));
    assert!(!storage_capped(Some(Pool::new(8, 4, 4, false, Some(2))), 2));
    let mut q = ReadyQueue::new();
    let required = job(0, 12, true);
    q.queue.extend([job(0, 900, false), required.clone()]);
    assert!(Arc::ptr_eq(
        &take(&mut q, LAPTOP, 4, true).unwrap(),
        &required
    ));
    bus.detiles.store(0, Release);
    assert!(!storage_capped(Some(LAPTOP), 2));
    assert!(take(&mut q, LAPTOP, 2, false).is_some());
}

#[test]
fn reserve_runs_only_required_lists_and_never_steals_an_active_owner() {
    let mut q = ReadyQueue::new();
    let small = job(0, 191, false);
    q.queue.push_back(small.clone());
    assert!(take(&mut q, LAPTOP, 2, false).is_none());
    small.handed_words.store(192, Release);
    assert!(take(&mut q, LAPTOP, 3, false).is_none());
    assert!(Arc::ptr_eq(
        &take(&mut q, LAPTOP, 2, false).unwrap(),
        &small
    ));
    let large = job(0, 384, false);
    q.queue.push_back(large.clone());
    assert!(take(&mut q, LAPTOP, 4, false).is_none());
    assert!(take(&mut q, LAPTOP, 3, true).is_none());
    let first = job(0, 15, true);
    let signal = job(2, 1, true);
    q.queue.extend([first.clone(), signal.clone()]);
    assert!(Arc::ptr_eq(
        &take(&mut q, LAPTOP, 4, true).unwrap(),
        &signal
    ));
    assert!(Arc::ptr_eq(&take(&mut q, LAPTOP, 4, true).unwrap(), &first));
    assert!(Arc::ptr_eq(
        &take(&mut q, LAPTOP, 3, false).unwrap(),
        &large
    ));
    large.reserve(0);
    assert!(large.start_reserved(0, 1));
    assert!(!large.steal_reserved());
}

#[test]
fn caller_claims_only_its_own_required_slots_without_reordering_ready() {
    let active = job(0, 8000, true);
    active.reserve(0);
    assert!(active.start_reserved(0, 1));
    let other = job(1, 9000, true);
    let early = job(0, 64, true);
    let late = job(0, 700, true);
    let unrelated = job(2, 12, false);
    let mut pending = [active, early.clone(), late.clone(), late.clone()];
    let mut q = ReadyQueue::new();
    q.idle = 6;
    q.queue.extend([
        other.clone(),
        early.clone(),
        unrelated.clone(),
        late.clone(),
    ]);
    let lock = Mutex::new(q);
    let mut cursor = 0;
    let (first, wake, _) = claim_first(&mut pending, &lock, &mut cursor);
    assert!(Arc::ptr_eq(&first.unwrap(), &late));
    assert_eq!(wake, Wake::Only(2));
    let mut q = super::super::held(&lock);
    assert!(Arc::ptr_eq(&q.queue[0], &other));
    assert!(Arc::ptr_eq(&q.queue[1], &early));
    assert!(Arc::ptr_eq(&q.queue[2], &unrelated));
    assert!(Arc::ptr_eq(
        &steal_next(&pending, &mut cursor, &mut q.queue).unwrap(),
        &early
    ));
    assert!(steal_next(&pending, &mut cursor, &mut q.queue).is_none());
    assert_eq!(q.queue.len(), 2);
}

/// Matched-stream scheduling model. Use the real producer, weighted cuts,
/// queue selection and submission claims. One tick retires a whole chunk
/// per lane. There are no CPU, driver, RAM, lock or clock costs in this
/// model. It verifies scheduling decisions and work conservation only.
fn stream(i: usize, draws: usize) -> Arc<Recording> {
    let mut r = Recording::new(0);
    r.work = work::Pending::new(true);
    let r = Arc::new(r);
    super::super::held(&r.inner).scheduled = true;
    let mut f = Front::default();
    // Match begin's allocation. Retired chunks share the real word pool
    // with other tests, including the short first chunk of a sparse job.
    f.words = super::super::take_word_buf();
    f.recording = Some(r.clone());
    f.work = r.work.meter();
    for j in 0..draws {
        let operand = (i as u64) << 32 | j as u64;
        for k in 0..(j % 5 + 1) {
            f.put(TABLE, &[(k as u64) << 32, operand, 0]);
        }
        f.put(Plain::DRAW as u64, &[3, 1, j as u64, i as u64]);
    }
    f.close();
    f.submitted = true;
    r
}

#[derive(Debug)]
struct Result {
    total: usize,
    inline: usize,
    drain: usize,
    before: usize,
    peak: usize,
    digest: blake3::Hash,
}

fn replay(draws: &[usize], submit: usize, workers: usize, pool: Option<Pool>) -> Result {
    use super::super::held;
    let jobs: Vec<_> = draws
        .iter()
        .enumerate()
        .map(|(i, &n)| stream(i, n))
        .collect();
    let lock = Mutex::new(ReadyQueue::new());
    held(&lock).queue.extend(jobs.iter().cloned());
    let mut lanes = vec![None; workers + 1];
    let (mut tick, mut total, mut inline, mut before, mut peak) = (0, 0, 0, 0, 0);
    let mut pending = Vec::new();
    let mut cursor = 0;
    while jobs.iter().any(|j| !j.done()) {
        let submitting = tick >= submit;
        if tick == submit {
            for j in &jobs {
                if !j.done() {
                    j.required.store(true, Release);
                    pending.push(j.clone());
                }
            }
            lanes[workers] = if pool.is_some() {
                claim_first(&mut pending, &lock, &mut cursor).0
            } else {
                promote_pending(&mut pending, &lock, true).0
            };
        }
        let mut active = lanes[..workers].iter().flatten().count();
        for lane in &mut lanes[..workers] {
            if lane.is_none() {
                let mut q = held(&lock);
                *lane = if let Some(pool) = pool {
                    take(&mut q, pool, active, submitting)
                } else {
                    take_ready(&mut q, submitting, true)
                };
                active += usize::from(lane.is_some());
            }
        }
        if !submitting {
            peak = peak.max(active);
        } else if lanes[workers].is_none() {
            lanes[workers] = steal_next(&pending, &mut cursor, &mut held(&lock).queue);
        }
        assert!(lanes.iter().any(Option::is_some), "lost all runnable jobs");
        for (i, lane) in lanes.iter_mut().enumerate() {
            let Some(r) = lane else { continue };
            let mut inner = held(&r.inner);
            let chunk = inner.next_chunk().unwrap();
            let mut meter = r.work.meter();
            for (op, _) in Commands(&chunk) {
                meter.note(op);
            }
            let closed = Commands(&chunk).last().unwrap().0 == CLOSE;
            inner.advance_by(&r.translated_words, chunk.len() as u64);
            inner.advance(&r.translated);
            r.work.retire(&mut meter);
            inner.finish_chunk(chunk);
            total += 1;
            inline += usize::from(i == workers);
            before += usize::from(!submitting);
            if closed {
                assert!(!inner.has_pending());
                assert_eq!(r.remaining_work(), 0);
                r.done.store(true, Release);
                drop(inner);
                *lane = None;
            }
        }
        tick += 1;
    }
    let mut digest = blake3::Hasher::new();
    for job in jobs {
        let inner = held(&job.inner);
        assert_eq!(inner.finished, inner.chunks.len());
        for chunk in &inner.chunks {
            digest.update(&(chunk.len() as u64).to_le_bytes());
            for word in chunk {
                digest.update(&word.to_le_bytes());
            }
        }
    }
    Result {
        total,
        inline,
        drain: tick.saturating_sub(submit),
        before,
        peak,
        digest: digest.finalize(),
    }
}

#[test]
fn matched_streams_compare_submission_takeover_and_conserve_exact_work() {
    let dense: Vec<_> = (0..48).map(|i| 50 + (i * 293 + 123) % 300).collect();
    let sparse = vec![1, 1];
    let serial = vec![912];
    for (name, draws, submit) in [
        ("dense", &dense, 192),
        ("no_lead", &dense, 0),
        ("short", &sparse, 1),
        ("serial", &serial, 16),
    ] {
        let base = replay(draws, submit, 2, None);
        let six = replay(draws, submit, 6, None);
        let test = replay(draws, submit, LAPTOP.maximum, Some(LAPTOP));
        eprintln!("{name} fixed2={base:?} fixed6={six:?} elastic={test:?}");
        for arm in [&six, &test] {
            assert_eq!(arm.total, base.total);
            assert_eq!(arm.digest, base.digest);
        }
        assert!(test.peak <= LAPTOP.background);
        if name == "dense" {
            assert_eq!(test.peak, 4);
            assert!(test.before > base.before);
            assert!(test.inline < base.inline);
            assert!(test.drain < base.drain);
        }
        if matches!(name, "short" | "serial") {
            assert_eq!(test.drain, base.drain);
            assert_eq!(test.inline, base.inline);
        }
    }
}
