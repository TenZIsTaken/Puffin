use super::{BONUS, CHUNK, MIN, Pending, Plain, UNKNOWN, costly};
use super::super::{
    CLOSE, Commands, Front, GRAPHICS_CONSTANTS, ReadyQueue, Recording, TABLE, UPLOAD,
    held, promote_pending, state_bind, take_ready, upload_tests,
};
use crate::object::{Object, This};
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use std::sync::{Arc, Mutex};

const DISPATCH: u64 = Plain::DISPATCH as u64;
const DRAW: u64 = Plain::DRAW as u64;
const INDIRECT: u64 = Plain::EXECUTE_INDIRECT as u64;

// No worker pool or device. The fixture owns the reservation. Force both
// policies in the same process without changing the global options.
fn capture(active: bool) -> (Front, Arc<Recording>) {
    let mut recording = Recording::new(0);
    recording.work = Pending::new(active);
    let recording = Arc::new(recording);
    held(&recording.inner).scheduled = true;
    let mut f = Front::default();
    f.recording = Some(recording.clone());
    f.work = recording.work.meter();
    (f, recording)
}

#[test]
fn exactly_seven_whole_commands_and_no_template_setters() {
    let expected = [
        DRAW, Plain::DRAW_INDEXED as u64, DISPATCH, Plain::DISPATCH_X as u64,
        Plain::DISPATCH_MESH as u64, Plain::DISPATCH_MESH_X as u64, INDIRECT,
    ];
    for op in 0..=u16::MAX as u64 {
        assert_eq!(costly(op), expected.contains(&op));
        assert!(!costly(op) || !state_bind(op));
    }
}

#[test]
fn ordinary_threshold_and_strict_weighted_boundaries() {
    assert_eq!((CHUNK, MIN, BONUS), (384, 192, 32));
    for active in [false, true] {
        let (mut f, r) = capture(active);
        for _ in 0..47 {
            f.put(DISPATCH, &[1, 1, 1]);
        }
        assert_eq!(r.remaining_work(), 0);
        f.put(DISPATCH, &[1, 1, 1]);
        assert_eq!(r.handed.load(Acquire), u64::from(active));
        for _ in 0..48 {
            f.put(DISPATCH, &[1, 1, 1]);
        }
        assert_eq!(r.handed.load(Acquire), if active { 2 } else { 1 });
        assert_eq!(r.handed_words.load(Acquire), 384);
        assert_eq!(r.remaining_work(), if active { 384 + 96 * 32 } else { 384 });
        f.close();
        assert_eq!(r.remaining_work(), if active { 385 + 96 * 32 } else { 385 });
        assert_eq!(held(&r.inner).chunks.last().unwrap(), &[CLOSE]);
    }

    let p = Pending::new(true);
    for n in 1..=6 {
        for len in 190..384 {
            let mut m = p.meter();
            for _ in 1..n {
                m.note(DISPATCH);
            }
            assert_eq!(m.early(DRAW, len), len >= 192 && len + 32 * n >= 384);
            assert!(!m.early(TABLE, len));
        }
    }
}

#[test]
fn same_stream_across_cuts_external_flush_and_inline_data() {
    let mut sequences = Vec::new();
    for active in [false, true] {
        let (mut f, r) = capture(active);
        // Some data looks like another command, including pointer-carrying
        // UPLOAD. None of these words may change either tally or lease.
        let data = [DRAW, UPLOAD, CLOSE, INDIRECT, 17, 23, DISPATCH, 42];
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_ne_bytes()).collect();
        let mut expected = 0;
        let mut flushes = Vec::new();
        let mut seed = 20261216_u32;
        for i in 0..2048 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let tag = seed >> 28;
            match tag {
                0 => f.put_with(GRAPHICS_CONSTANTS, &[1, 16], &[&bytes]),
                1..=6 => f.put(TABLE, &[0, i, 0]),
                7..=11 => f.put(DRAW, &[3, 1, i, 0]),
                _ => f.put(INDIRECT, &[0, i, 0, 0, 0, 0]),
            }
            expected += u64::from(tag >= 7);
            if i % 127 == 1 {
                f.hand_over_for(true);
                let total = r.handed_words.load(Acquire);
                assert_eq!(r.remaining_work(), total + if active { expected * 32 } else { 0 });
                flushes.push(total);
            }
        }
        f.close();
        let inner = held(&r.inner);
        let words: Vec<u64> = inner.chunks.iter().flatten().copied().collect();
        let mut boundary = 0;
        for chunk in &inner.chunks {
            let mut len = 0;
            let mut draws = 0;
            for (op, args) in Commands(chunk) {
                len += 1 + args.len();
                let heavy = op == DRAW || op == INDIRECT;
                draws += usize::from(heavy);
                let cut = len >= 384 || (active && heavy && len >= 192 && len + 32 * draws >= 384);
                if cut {
                    assert_eq!(len, chunk.len());
                }
            }
            boundary += len as u64;
            assert_eq!(len, chunk.len());
            if !flushes.contains(&boundary) && chunk.last() != Some(&CLOSE) && len < 384 {
                assert!(active && len >= 192 && len + 32 * draws >= 384);
                let last = Commands(chunk).last().unwrap().0;
                assert!(last == DRAW || last == INDIRECT);
            }
        }
        assert_eq!(Commands(&words).count(), 2049);
        assert_eq!(r.handed_words.load(Acquire), words.len() as u64);
        assert_eq!(r.remaining_work(), words.len() as u64 + if active { expected * 32 } else { 0 });
        sequences.push((words, flushes));
    }
    assert_eq!(sequences[0], sequences[1]);
}

#[test]
fn current_weights_promote_required_work_and_keep_fifo_escape() {
    fn job(draws: usize, tables: usize) -> Arc<Recording> {
        let (mut f, r) = capture(true);
        for _ in 0..draws {
            f.put(DISPATCH, &[1, 1, 1]);
        }
        for _ in 0..tables {
            f.put(TABLE, &[0, 0, 0]);
        }
        f.close();
        f.submitted = true;
        r
    }
    let old = job(0, 96);
    let high = job(48, 0);
    let other = job(48, 0);
    let mut ready = ReadyQueue::new();
    ready.queue.extend([old.clone(), high.clone(), other.clone()]);
    assert!(Arc::ptr_eq(&take_ready(&mut ready, false, true).unwrap(), &high));
    assert!(Arc::ptr_eq(&take_ready(&mut ready, false, true).unwrap(), &old));
    ready.queue.push_back(old.clone());
    old.required.store(true, Release);
    assert!(Arc::ptr_eq(&take_ready(&mut ready, true, true).unwrap(), &old));

    let slots = [old, high, other];
    let mut pending = slots.clone();
    let q = Mutex::new(ReadyQueue::new());
    held(&q).queue.extend(slots.iter().cloned());
    let (first, _, n) = promote_pending(&mut pending, &q, true);
    assert_eq!(n, 2);
    assert!(Arc::ptr_eq(&first.unwrap(), &slots[1]));
    assert!(Arc::ptr_eq(&held(&q).queue[0], &slots[2]));
    assert!(Arc::ptr_eq(&held(&q).queue[1], &slots[0]));
}

#[test]
fn real_replay_retires_normal_and_abandoned_chunks_without_counting_payload() {
    for abandoned in [false, true] {
        let (mut f, r) = capture(true);
        for _ in 0..24 {
            f.put(Plain::GRAPHICS_CONSTANT as u64, &[0, DRAW, 0]);
            f.put(DRAW, &[3, 1, 0, 0]);
            f.put(Plain::DRAW_INDEXED as u64, &[3, 1, 0, 0, 0]);
            f.put(DISPATCH, &[1, 1, 1]);
            f.put(Plain::DISPATCH_X as u64, &[1, 1, 1, 0]);
            f.put(Plain::DISPATCH_MESH as u64, &[1, 1, 1]);
            f.put(Plain::DISPATCH_MESH_X as u64, &[1, 0, 0, 0]);
            // Null signature explicitly declines before reading an address.
            f.put(INDIRECT, &[0, 1, 0, 0, 0, 0]);
        }
        f.close();
        if abandoned {
            f.leave();
        }
        let count = r.handed.load(Acquire);
        assert!(count >= 4);
        assert_eq!(r.remaining_work(), 24 * (40 + 7 * 32) + 1);
        let ptr = Box::into_raw(upload_tests::closed_list());
        held(&r.inner).back = ptr as usize;
        r.back_ptr.store(ptr as usize, Release);
        // This fixture has no host. The real wrappers see an absent host
        // or the abandonment skip consumes their exact commands.
        let next = r.run(false);
        held(&r.inner).back = 0;
        r.back_ptr.store(0, Release);
        // SAFETY: no global queue or other owner can reach this CPU fixture.
        unsafe { drop(Box::from_raw(ptr)) };
        assert!(next.is_none() && r.done());
        assert_eq!(r.translated_words.load(Acquire), 24 * 40 + 1);
        assert_eq!(r.translated.load(Acquire), count);
        assert_eq!(r.work.0.as_ref().unwrap().load(Relaxed), 0);
        assert_eq!(r.remaining_work(), 0);
    }
}

#[test]
fn published_chunk_keeps_pins_across_an_unpublished_tail_and_reset() {
    extern "system" fn keep(_: This) -> u32 { 1 }
    let table = [std::ptr::null(), keep as *const (), keep as *const ()];
    let interface = table.as_ptr();
    let ptr = std::ptr::addr_of!(interface).cast::<Object>();
    let (mut f, r) = capture(true);
    f.retain(ptr);
    for _ in 0..48 {
        f.put(DISPATCH, &[1, 1, 1]);
    }
    assert_eq!(held(&r.inner).refs, [ptr as usize]);
    f.retain(ptr);
    f.put(DRAW, &[3, 1, 7, 0]);
    assert!(f.refs.is_empty());
    f.begin(0, std::ptr::null());
    assert!(r.abandoned.load(Acquire));
    assert_eq!(held(&r.inner).refs, [ptr as usize]);
    let new = f.recording.as_ref().unwrap().clone();
    held(&new.inner).scheduled = true;
    f.retain(ptr);
    f.close();
    assert_eq!(held(&new.inner).refs, [ptr as usize]);
    assert_eq!(new.remaining_work(), 3); // RESET + CLOSE, no old draw charge
}

#[test]
fn handoff_keeps_the_charge_for_later_work_only() {
    for active in [false, true] {
        let p = Pending::new(active);
        let mut producer = p.meter();
        let mut worker = p.meter();
        producer.note(INDIRECT);
        p.publish(&mut producer);
        worker.note(INDIRECT);
        // Another chunk arrives while the translator still owns the first.
        producer.note(DRAW);
        producer.note(DISPATCH);
        p.publish(&mut producer);
        let bonus = if active { 32 } else { 0 };
        assert_eq!(p.estimate(16), 16 + 3 * bonus);
        p.retire(&mut worker);
        assert_eq!(p.estimate(9), 9 + 2 * bonus);
        // A different worker takes over at the chunk boundary.
        let mut next = p.meter();
        next.note(DRAW);
        next.note(DISPATCH);
        p.retire(&mut next);
        assert_eq!(p.estimate(1), 1);
        assert_eq!(p.0.as_ref().map(|v| v.load(Relaxed)), active.then_some(0));
    }
}

#[test]
fn broken_estimate_does_not_wrap_or_affect_progress() {
    let p = Pending::new(true);
    let mut meter = p.meter();
    meter.note(DRAW);
    p.retire(&mut meter);
    assert_eq!(p.estimate(70), 70);
    meter.note(DRAW);
    p.publish(&mut meter);
    assert_eq!(p.estimate(70), 70);
    let p = Pending::new(true);
    p.0.as_ref().unwrap().store(UNKNOWN - 1, Relaxed);
    let mut meter = p.meter();
    meter.note(DRAW);
    meter.note(DRAW);
    p.publish(&mut meter);
    assert_eq!(p.estimate(70), 70);
}
