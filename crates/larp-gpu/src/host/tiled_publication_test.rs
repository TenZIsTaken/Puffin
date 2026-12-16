//! The real graphics prelude and fallback, without a title or a swap chain.
//! A dedicated process owns the host globals, queue counters and retirement.
use super::*;

const STRIPE: usize = 32 * 1024;
const SIZE: usize = 8 * STRIPE + 512;

#[test]
#[ignore = "isolated NVIDIA D3D12 process with LARP_HEAP_SCATTER=tiled"]
fn ninth_packet_flushes_graphics_before_copy_then_recycles() {
    assert!(scatter_mode() == ScatterMode::Tiled);
    let host = host().expect("hardware D3D12 device");
    let _lock = host.submitted.lock().unwrap();
    assert!(larp_shader::emit::host_nvidia());
    assert_eq!(submissions(), (0, 0));
    assert!(HEAP_SCATTER.get().is_none());
    let fed = host.owned_title_buffer(SIZE as u64, None).unwrap();
    let readback = host.read_back_buffer(Pool::ReadBack, SIZE as u64).unwrap();
    let patterns: Vec<Vec<u8>> = (0..4_u32)
        .map(|rank| {
            let mut x = 0x159a21d7 ^ rank;
            (0..SIZE)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 17;
                    x ^= x << 5;
                    x as u8
                })
                .collect()
        })
        .collect();
    let sources: Vec<_> = patterns
        .iter()
        .map(|p| {
            let (buffer, data) = host.upload_buffer(Pool::Upload, SIZE as u64).unwrap();
            // SAFETY: exclusively owned, mapped upload. Never rewritten.
            unsafe { std::ptr::copy_nonoverlapping(p.as_ptr(), data, SIZE) };
            buffer
        })
        .collect();
    let mut first_addresses = None;
    for epoch in 0..2 {
        let number = STARTED.fetch_add(1, Ordering::AcqRel) + 1;
        retire((sources.clone(), fed.clone(), readback.clone()));
        let mut expected = patterns[epoch].clone();
        let mut batch = PreludeSends::default();
        host.copy_send(
            number,
            &[CopyUp {
                class: CopyClass::Heap,
                to: &fed,
                from: &sources[epoch],
                offset: 0,
                at: 0,
                len: SIZE as u64,
            }],
        );
        let before = COPY_COUNTS[COPY_LIST_COUNT].load(Ordering::Relaxed);
        for i in 0..9 {
            // Force the last packet to overwrite part of stripe 0 after
            // the graphics batch. Sparse holes and both outer guards survive.
            let start = 256 + (i % 8) * STRIPE;
            let mut uploads = Vec::new();
            let mut write = |rank: usize, dst: usize, src: usize, size: usize| {
                expected[dst..dst + size].copy_from_slice(&patterns[rank][src..src + size]);
                uploads.push(CopyUp {
                    class: CopyClass::Heap,
                    to: &fed,
                    from: &sources[rank],
                    offset: src as u64,
                    at: dst as u64,
                    len: size as u64,
                });
            };
            let shift = epoch * 32 + i * 268;
            write((i + epoch) % 4, start + 8204, shift + 4, 16384 + 28);
            for j in 0..71 {
                write(
                    (j + epoch) % 4,
                    start + 84 * j,
                    shift + j * 96,
                    4 * (1 + j % 20),
                );
            }
            // A small later writer splits a long range into two.
            write((i + 1) % 4, start + 12344, shift + 404, 12);
            let mut copies = CopyBatch::new();
            host.publish_heap(number, &uploads, Some(&mut batch), &mut copies);
            copies.flush(host, number);
            if i < 8 {
                assert_eq!(batch.lists.len(), i + 1);
                assert!(batch.heap_scatter.is_some());
                assert!(!scatter_allows_pair(true));
            } else {
                assert!(batch.is_empty() && batch.heap_scatter.is_none());
                assert!(scatter_allows_pair(false));
            }
        }
        assert_eq!(
            COPY_COUNTS[COPY_LIST_COUNT].load(Ordering::Relaxed),
            before + 1
        );
        let scatter = HEAP_SCATTER.get().unwrap().as_ref().unwrap();
        assert_eq!(scatter.sent.load(Ordering::Relaxed), number);
        assert_eq!(scatter.waited.load(Ordering::Relaxed), number);
        {
            let slots = scatter.bufs.lock().unwrap();
            assert_eq!(slots.len(), 8);
            assert!(
                slots
                    .iter()
                    .all(|s| s.until == number && s.cap_bytes == 32768)
            );
            let addresses: Vec<_> = slots.iter().map(|s| s.gpu_va).collect();
            assert!(addresses.windows(2).all(|w| w[1] == w[0] + 32768));
            assert_eq!(
                &addresses,
                first_addresses.get_or_insert_with(|| addresses.clone())
            );
        }
        host.copy_send(
            number,
            &[CopyUp {
                class: CopyClass::Pieces,
                to: &readback,
                from: &fed,
                offset: 0,
                at: 0,
                len: SIZE as u64,
            }],
        );
        let fence = host.copy_sent.load(Ordering::Acquire) + 1;
        host.signal_copies();
        assert_eq!(host.copy_sent.load(Ordering::Acquire), fence);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            // SAFETY: live copy queue fence follows readback, COPY fallback,
            // graphics prelude and initialization in that order.
            let value = unsafe { host.copy_fence.GetCompletedValue() };
            assert_ne!(value, u64::MAX, "device removed");
            if value >= fence {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "queue timeout");
            std::thread::yield_now();
        }
        // SAFETY: both queues have completed. Compare the entire resource.
        let mismatch = unsafe {
            let mut ptr = std::ptr::null_mut();
            readback.Map(0, None, Some(&mut ptr)).unwrap();
            let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), SIZE);
            let diff = bytes
                .iter()
                .copied()
                .zip(expected.iter().copied())
                .enumerate()
                .find(|(_, (a, b))| a != b);
            readback.Unmap(0, None);
            diff
        };
        FINISHED.store(number, Ordering::Release);
        bury(number);
        assert_eq!(mismatch, None, "epoch {epoch}");
    }
}
