use super::super::{
    CLOSE, Front, Recording, UPLOAD, Upload, held, plans::Log, terminal, translate,
    upload_tests::closed_list,
};
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering::Acquire},
};

fn front(packed: bool, weighted: bool) -> (Front, Arc<Recording>) {
    let mut r = Recording::new(0);
    r.work = work::Pending::new(weighted);
    let r = Arc::new(r);
    // Keep ownership here. Do not schedule a worker, create a device or
    // change the process-global choices for the other tests.
    held(&r.inner).scheduled = true;
    let mut f = Front::default();
    f.recording = Some(r.clone());
    f.packed = packed;
    f.work = r.work.meter();
    (f, r)
}

/// Reference decoding is shared with the setter plan differential. It
/// decodes *only* ordinary words by hand and observes typed State calls.
fn replay(words: &[u64], mut calls: u64, abandon: u64) -> (Log, Vec<u64>, u64, u64) {
    let mut rest = Commands(words);
    let mut log = Log::default();
    let mut polls = Vec::new();
    let mut meter = work::Meter::default();
    let mut skip = false;
    while let Some((op, args)) = rest.next() {
        calls += 1;
        if calls % 64 == 0 {
            polls.push(calls);
            skip = calls >= abandon;
        }
        if is_setter(op) {
            if skip {
                meter.saved(saving(op));
            } else {
                let start = words.len() - rest.0.len() - args.len() - 1;
                meter.saved(run(&mut log, &words[start..], &mut rest, &mut calls));
            }
        } else if !skip || op == CLOSE {
            log.original(op, args);
        }
    }
    (log, polls, calls, meter.finish_words(words.len()))
}

fn mixed(f: &mut Front) {
    let mut seed = 20261216_u64;
    for i in 0..4096 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let slot = [0, 1, 127, 255, 256, u32::MAX as u64][(seed >> 32) as usize % 6];
        let compute = seed & 1;
        let meta = slot << 32 | compute;
        let offset = seed >> 32;
        match seed >> 60 {
            0 => f.put(TABLE, &[meta, seed, 0]),
            1 => f.put(TABLE, &[meta | 2, seed, 0]), // Some(0) differs from None
            2 => f.put(TABLE, &[meta | 2, seed, !seed]),
            3 => f.put(ROOT_VIEW, &[meta, seed, 0]),
            4 => f.put(ROOT_VIEW, &[meta, seed, !seed]),
            5 => f.put(Plain::GRAPHICS_VIEW as u64, &[slot, !seed]),
            6 => f.put(Plain::COMPUTE_VIEW as u64, &[slot, seed]),
            7 => f.put(
                Plain::GRAPHICS_CONSTANT as u64,
                &[slot, u32::MAX as u64, offset],
            ),
            8 => f.put(
                Plain::COMPUTE_CONSTANT as u64,
                &[slot, offset, u32::MAX as u64],
            ),
            9..=11 => {
                let bytes: Vec<_> = [UPLOAD | (1 << 16), CLOSE, seed, !seed]
                    .into_iter()
                    .flat_map(u64::to_le_bytes)
                    .collect();
                let op = if compute == 1 {
                    COMPUTE_CONSTANTS
                } else {
                    GRAPHICS_CONSTANTS
                };
                let n = (seed >> 12) % 9;
                f.put_with(op, &[slot | offset << 32, n], &[&bytes[..4 * n as usize]]);
            }
            12 => f.put(Plain::DRAW as u64, &[3, 1, seed as u32 as u64, 0]),
            13 => f.put(Plain::QUAD_MASK as u64, &[seed]),
            14 => f.put(Plain::EXECUTE_INDIRECT as u64, &[0, 0, 0, seed, 0, !seed]),
            _ => f.put(Plain::DISPATCH as u64, &[2, 1, 1]),
        }
        if i % 193 == 15 {
            f.hand_over_for(true);
        }
    }
    f.close();
}

#[test]
fn mixed_stream_has_identical_calls_ownership_cuts_and_logical_weights() {
    for weighted in [false, true] {
        let (mut ordinary, a) = front(false, weighted);
        let (mut compact, b) = front(true, weighted);
        mixed(&mut ordinary);
        mixed(&mut compact);
        assert_eq!(a.handed.load(Acquire), b.handed.load(Acquire));
        assert_eq!(a.handed_words.load(Acquire), b.handed_words.load(Acquire));
        assert_eq!(a.remaining_work(), b.remaining_work());
        let left = held(&a.inner);
        let right = held(&b.inner);
        assert_eq!(left.chunks.len(), right.chunks.len());
        let mut bytes = (0, 0);
        for (i, (raw, packed)) in left.chunks.iter().zip(&right.chunks).enumerate() {
            bytes.0 += raw.len() * 8;
            bytes.1 += packed.len() * 8;
            assert_eq!(Commands(raw).count(), Commands(packed).count());
            for abandon in [64, u64::MAX] {
                let start = (i % 64) as u64;
                assert_eq!(replay(raw, start, abandon), replay(packed, start, abandon));
            }
        }
        // Independently tallied for the fixed seed, including the 256
        // and u32::MAX slots that must fall back, and the closing word.
        assert_eq!(bytes, (138_664, 116_816));
    }
}

#[test]
fn typed_spans_preserve_each_poll_and_direct_terminal_boundary() {
    for n in 1..=93 {
        let (mut a, _) = front(false, true);
        let (mut b, _) = front(true, true);
        for i in 0..n {
            // A different mode and slot each time, identical stride.
            let args = &[(i << 32) | (i & 1), UPLOAD | (1 << 16), 0];
            a.put(TABLE, args);
            b.put(TABLE, args);
        }
        assert_eq!(a.words.len(), n as usize * 4);
        assert_eq!(b.words.len(), n as usize * 2);
        // Do not use the weighted cut here, so the draw stays in this chunk.
        for f in [&mut a, &mut b] {
            f.words
                .extend_from_slice(&[Plain::DRAW as u64 | 4 << 16, 7, 3, 1, 0]);
        }
        for start in [0, 1, 61, 62, 63] {
            for abandon in [64, 128, u64::MAX] {
                assert_eq!(
                    replay(&a.words, start, abandon),
                    replay(&b.words, start, abandon)
                );
            }
        }
        let mut stream = Commands(&b.words);
        let mut calls = 0;
        let mut fused = false;
        while let Some((op, args)) = stream.next() {
            calls += 1;
            if is_setter(op) {
                let start = b.words.len() - stream.0.len() - args.len() - 1;
                let _saved = run(
                    &mut Log::default(),
                    &b.words[start..],
                    &mut stream,
                    &mut calls,
                );
                if let Some(draw) =
                    terminal::take(&mut stream, &mut calls, &mut work::Meter::default())
                {
                    assert_eq!(draw, terminal::Command::Draw(7, 3, 1, 0));
                    fused = true;
                }
            } else {
                assert_eq!(op, Plain::DRAW as u64);
            }
        }
        assert_eq!(calls, n + 1);
        assert_eq!(fused, (n + 1) % 64 != 0);
    }
}

#[test]
fn hostless_abandoned_and_unpublished_uploads_are_released_once() {
    for abandoned in [None, Some(false), Some(true)] {
        let owners = Arc::new(());
        let (mut f, _) = front(true, true);
        f.put(TABLE, &[0, UPLOAD | 1 << 16, 0]);
        let upload = Box::new(Upload {
            block: vec![9; 16],
            place: 0,
            size: 16,
            _lifetime: Some(owners.clone()),
        });
        f.put(UPLOAD, &[Box::into_raw(upload) as u64]);
        f.put(ROOT_VIEW, &[1, CLOSE, UPLOAD | 1 << 16]);
        assert_eq!(Arc::strong_count(&owners), 2);
        if let Some(skip) = abandoned {
            let words = std::mem::take(&mut f.words);
            let mut back = closed_list();
            let this = (&raw mut *back).cast_const().cast();
            let mut meter = work::Meter::default();
            assert_eq!(
                translate(this, &words, &AtomicBool::new(skip), &mut meter),
                (3, false)
            );
            assert_eq!(meter.finish_words(words.len()), 10);
            assert_eq!(Arc::strong_count(&owners), 1);
        }
        drop(f);
        assert_eq!(Arc::strong_count(&owners), 1);
    }
}

#[test]
#[ignore = "fresh D3D12 process with LARP_DEFER_LISTS=1 LARP_THIN_PACKED=1, run alone"]
fn hardware_packed_setters_match_ordinary_back_state() {
    use crate::list::{Made, boxed, host_list, locked_recording, thin};
    use crate::object::This;
    use std::ptr::null;

    assert!(thin::on() && thin::deferring() && enabled());
    // Exercise both transports on the same device, workers and scheduling
    // policy. The expected State receives direct Rust calls. The synthetic
    // handles are data only. Never bind, execute or dereference them.
    let mut lists: Vec<_> = (0..16).map(|_| boxed(0, null(), Made::Front)).collect();
    let mut inputs = Vec::new();
    let mut expected = Vec::new();
    for (index, list) in lists.iter_mut().enumerate() {
        let packed = index % 2 == 1;
        let seed = (index / 2) as u32;
        let f = list.thin.get_mut().unwrap();
        f.begin(0, null());
        assert!(f.packed, "packed path must actually be active");
        if !packed {
            f.packed = false;
        }
        let rec = f.recording.clone().unwrap();
        let ptr: This = (&raw mut **list).cast_const().cast();
        let mut state = Box::<crate::draw::State>::default();
        thin::graphics_view(ptr, 0, u64::MAX);
        state.set_view(false, 0, u64::MAX, 0);
        // RESET takes two words. Verify the physical width before the
        // first handoff so this test cannot pass on two ordinary streams.
        assert_eq!(thin::front(ptr).words.len(), if packed { 4 } else { 5 });
        let mut prefix = null();
        let mut stencil = 0;
        for i in 0..(240 + seed) {
            let tag = i + seed * 1024;
            let address = 0xface_0000_0000_0000 | u64::from(tag) << 8;
            let layout = (!address).rotate_left(13);
            let values = [tag, !tag, 0, u32::MAX, tag.rotate_left(7)];
            thin::graphics_constants(ptr, 1, 5, values.as_ptr(), 2);
            state.set_constants(false, 1, &values, 2);
            thin::graphics_constant(ptr, 1, i, 3);
            state.set_constants(false, 1, &[i], 3);
            thin::compute_constant(ptr, 0, tag, i % 16);
            state.set_constants(true, 0, &[tag], i % 16);
            thin::compute_view(ptr, 1, address);
            state.set_view(true, 1, address, 0);
            // Already-sampled root size and table layout, as supplied by
            // the recording thread. Include redundant bare table binds.
            let size = if i % 2 == 0 { 0 } else { !address };
            thin::front(ptr).put(ROOT_VIEW, &[2 << 32, address, size]);
            state.set_view(false, 2, address, size);
            thin::front(ptr).put(TABLE, &[2 << 32 | 3, address, layout]);
            state.set_table_noted(true, 2, address, Some(layout));
            thin::compute_table(ptr, 2, address);
            state.set_table_noted(true, 2, address, None);
            stencil = tag % 256;
            thin::stencil_ref(ptr, stencil);
            if i == 73 {
                prefix = thin::for_external(ptr);
                assert!(!prefix.is_null() && host_list(prefix).is_some());
                assert_eq!(
                    rec.translated_words.load(Acquire),
                    rec.handed_words.load(Acquire)
                );
                assert!(!rec.done());
                locked_recording(prefix)
                    .state
                    .assert_recorded_arguments(&state, stencil);
            }
        }
        inputs.push(ptr);
        expected.push((rec, prefix, state, stencil));
    }
    let back = thin::submitted(&inputs);
    assert_eq!(back.len(), expected.len());
    let mut control = None;
    for (i, (ptr, (rec, prefix, state, stencil))) in back.into_iter().zip(expected).enumerate() {
        assert_eq!(ptr, prefix);
        assert!(rec.done() && host_list(ptr).is_some());
        let work = (rec.handed.load(Acquire), rec.handed_words.load(Acquire));
        assert_eq!(
            work,
            (
                rec.translated.load(Acquire),
                rec.translated_words.load(Acquire)
            )
        );
        assert_eq!(rec.remaining_work(), 0);
        if i % 2 == 0 {
            control = Some(work);
        } else {
            assert_eq!(Some(work), control);
        }
        locked_recording(ptr)
            .state
            .assert_recorded_arguments(&state, stencil);
    }
}
