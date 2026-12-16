//! Offscreen, CPU-side scheduling comparison on genuine deferred lists.
//! The injected topology affects the policy only. No affinity changes,
//! GPU execution, draw calls or shader compilation. Run each configuration
//! in its own process. Keep explicit overrides absent for the elastic arm.

use super::super::{Admissions, READY, WINDOW};
use crate::draw::State;
use crate::list::{Made, boxed, host_list, locked_recording, thin};
use crate::object::This;
use std::ptr::null;
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::mpsc::sync_channel;
use std::time::Instant;

const PRODUCERS: usize = 4;
const PER_THREAD: usize = 8;
const COUNT: usize = PRODUCERS * PER_THREAD;
const WARM: usize = 5;
const SAMPLES: usize = 24;

fn iterations(index: usize) -> usize {
    96 + index * 67 % 353
}

// No submitted list is executed. The high-bit addresses and table layouts
// are opaque setter arguments and must never be read as GPU inputs.
fn fill(ptr: This, index: usize) {
    thin::front(ptr).begin(0, null());
    for step in 0..iterations(index) {
        let tag = ((index << 16) + step) as u32;
        let address = 0xface_0000_0000_0000 | u64::from(tag) << 8;
        let values = [tag, !tag, 0, u32::MAX, tag.rotate_left(7)];
        thin::graphics_constants(ptr, 1, 5, values.as_ptr(), 2);
        thin::graphics_constant(ptr, 1, step as u32, 3);
        thin::compute_constant(ptr, 0, tag, step as u32 % 16);
        thin::compute_view(ptr, 1, address);
        let size = if step % 2 == 0 { 0 } else { !address };
        thin::front(ptr).put(thin::ROOT_VIEW, &[2 << 32, address, size]);
        thin::front(ptr).put(
            thin::TABLE,
            &[2 << 32 | 3, address, (!address).rotate_left(13)],
        );
        thin::compute_table(ptr, 2, address);
        thin::stencil_ref(ptr, tag % 256);
    }
}

// Independent final-state construction. The last write to a scalar slot
// wins, except that a repeated bare bind keeps its original noted layout.
fn expected(index: usize) -> (Box<State>, u32) {
    let mut state = Box::<State>::default();
    let last = (iterations(index) - 1) as u32;
    let tag = (index as u32) << 16 | last;
    let address = 0xface_0000_0000_0000 | u64::from(tag) << 8;
    state.set_constants(
        false,
        1,
        &[0, 0, tag, last, 0, u32::MAX, tag.rotate_left(7)],
        0,
    );
    let values: [u32; 16] = std::array::from_fn(|i| tag - (last.wrapping_sub(i as u32) & 15));
    state.set_constants(true, 0, &values, 0);
    state.set_view(true, 1, address, 0);
    state.set_view(false, 2, address, if last % 2 == 0 { 0 } else { !address });
    state.set_table_noted(true, 2, address, Some((!address).rotate_left(13)));
    (state, tag % 256)
}

pub(super) fn replay() {
    assert!(thin::TOPOLOGY.set((4, 4)).is_ok(), "fresh process required");
    crate::host::set_frame_threads(8);
    assert!(thin::on() && thin::deferring() && thin::packed::enabled() && thin::work::enabled());
    let pool = super::super::pool();
    if std::env::var_os("LARP_THIN_BALANCE").is_some_and(|v| v == "1") {
        assert!(pool.is_some());
        if std::env::var_os("LARP_THIN_THREADS").is_none() {
            assert_eq!(pool, Some(super::LAPTOP));
        }
    } else {
        assert!(pool.is_none());
    }
    let reference: Vec<_> = (0..COUNT).map(expected).collect();
    let commands = (0..COUNT).map(|i| 2 + 8 * iterations(i)).sum::<usize>();
    let words = (0..COUNT).map(|i| 3 + 31 * iterations(i)).sum::<usize>();
    eprintln!(
        "matched-deferred lists={COUNT} producers={PRODUCERS} commands={commands} words={words} threads={} pool={pool:?}",
        thin::threads()
    );

    std::thread::scope(|scope| {
        let mut ports = Vec::new();
        for producer in 0..PRODUCERS {
            let (go, begin) = sync_channel::<()>(1);
            let (publish, receive) = sync_channel::<[usize; PER_THREAD]>(1);
            ports.push((go, receive));
            scope.spawn(move || {
                let mut lists: Vec<_> = (0..PER_THREAD)
                    .map(|_| boxed(0, null(), Made::Front))
                    .collect();
                while begin.recv().is_ok() {
                    // One writer per front. Keep every Box alive and untouched
                    // while the controller submits and verifies the batch.
                    let mut handles = [0usize; PER_THREAD];
                    for (i, list) in lists.iter_mut().enumerate() {
                        let ptr: This = (&raw mut **list).cast_const().cast();
                        fill(ptr, producer * PER_THREAD + i);
                        handles[i] = ptr as usize;
                    }
                    if publish.send(handles).is_err() {
                        break;
                    }
                }
            });
        }
        let mut rows = Vec::with_capacity(SAMPLES);
        for round in 0..WARM + SAMPLES {
            let mut input = [null(); COUNT];
            if round == WARM {
                thin::held(&READY).admissions = Admissions::EMPTY;
            }
            for n in &WINDOW {
                n.store(0, Relaxed);
            }
            let start = Instant::now();
            for (go, _) in &ports {
                go.send(()).unwrap();
            }
            for (chunk, (_, receive)) in input.chunks_mut(PER_THREAD).zip(&ports) {
                for (ptr, id) in chunk.iter_mut().zip(receive.recv().unwrap()) {
                    *ptr = id as This;
                }
            }
            let at_submit = Instant::now();
            let output = thin::submitted(&input);
            let finished = Instant::now();
            let elapsed = finished.duration_since(start).as_nanos();
            let drain = finished.duration_since(at_submit).as_nanos();
            let [
                _,
                pending,
                inline_lists,
                reclaimed,
                _,
                inline_us,
                sleep_us,
                _,
            ] = WINDOW.each_ref().map(|n| n.load(Relaxed));
            assert_eq!(output.len(), COUNT);
            let mut chunks = 0;
            for (i, &back) in output.iter().enumerate() {
                let r = thin::locked_front(input[i]).recording.clone().unwrap();
                assert!(r.done() && !back.is_null() && host_list(back).is_some());
                assert_eq!(back, r.back());
                assert_eq!(r.remaining_work(), 0);
                let size = (3 + 31 * iterations(i)) as u64;
                assert_eq!(r.handed_words.load(Acquire), size);
                assert_eq!(r.translated_words.load(Acquire), size);
                assert_eq!(r.translated.load(Acquire), r.handed.load(Acquire));
                chunks += r.handed.load(Acquire);
                let (state, stencil) = &reference[i];
                locked_recording(back)
                    .state
                    .assert_recorded_arguments(state, *stencil);
            }
            if round >= WARM {
                rows.push((
                    elapsed,
                    drain,
                    pending,
                    inline_lists,
                    reclaimed,
                    inline_us,
                    sleep_us,
                    chunks,
                ));
            }
        }
        // Drop the channels only after the last verification, allowing
        // each producer to release its own list wrappers.
        drop(ports);
        let admissions = thin::held(&READY).admissions;
        eprintln!("matched-deferred worker admissions {admissions:?}");
        for (i, (elapsed, drain, pending, inline_lists, reclaimed, inline_us, sleep_us, chunks)) in
            rows.iter().enumerate()
        {
            eprintln!(
                "matched-deferred sample={i} elapsed_ns={elapsed} drain_ns={drain} pending={pending} inline_lists={inline_lists} reclaimed={reclaimed} inline_us={inline_us} sleep_us={sleep_us} chunks={chunks}"
            );
        }
    });
}
