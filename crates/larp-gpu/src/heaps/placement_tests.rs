//! Exercise the actual free maps. One simulated unit = 64 KiB.
use super::*;

#[test]
fn card_preserves_the_only_large_run_across_heaps() {
    // The fuller heap has the one large gap. The other has more free
    // bytes but they are split by a live allocation.
    let mut split = Heap::new((), 64, 64, None);
    split.put(0, 12);
    split.put(52, 12);
    let mut heaps = [Some(Heap::new((), 64, 44, None)), Some(split)];
    assert_eq!(reserve(&mut heaps, 12, true), Some((1, 0)));
    assert_eq!(reserve(&mut heaps, 20, true), Some((0, 44)));
    assert_eq!(space(&heaps), CardSpace { heaps: 2, capacity: 128, free: 12, largest: 12, ..Default::default() });
}

#[test]
fn tiny_buffers_cluster_without_opening_the_spare() {
    let mut heaps = [
        Some(Heap::new((), 128, 115, None)),
        Some(Heap::new((), 128, 0, Some(12))),
        Some(Heap::new((), 128, 15, None)),
    ];
    assert_eq!(reserve(&mut heaps, 2, true), Some((0, 115)));
    assert_eq!(reserve(&mut heaps, 1, true), Some((2, 15)));
    assert_eq!(reserve(&mut heaps, 1, true), Some((0, 117)));
    assert_eq!(heaps[1].as_ref().unwrap().empty_since, Some(12));
}

#[test]
fn tight_hole_keeps_room_for_the_next_large_buffer() {
    let mut h = Heap::new((), 64, 64, None);
    h.put(0, 32);
    h.put(48, 8);
    let mut heaps = [None, Some(h), Some(Heap::new((), 64, 0, Some(123)))];
    assert_eq!(reserve(&mut heaps, 8, true), Some((1, 48)));
    assert_eq!(reserve(&mut heaps, 32, true), Some((1, 0)));
    assert_eq!(space(&heaps), CardSpace { heaps: 2, capacity: 128, free: 64, empty: 64, largest: 64, ..Default::default() });
    assert_eq!(reserve(&mut heaps, 64, true), Some((2, 0)));
    assert_eq!(heaps[2].as_ref().unwrap().empty_since, None);
    assert_eq!(space(&heaps), CardSpace { heaps: 2, capacity: 128, ..Default::default() });
}

#[test]
fn first_pc_heaps_fit_every_eligible_cut_and_burst_independently() {
    for (normal, compact) in [(SMALL_CARD_HEAP, false), (SMALL_CARD_HEAP, true), (HEAP, true)] {
        check_first_pc_heaps(normal, compact);
    }
}

fn check_first_pc_heaps(normal: u64, compact: bool) {
    let started = AtomicUsize::new(0);
    for kind in [Kind::ReadBack, Kind::Shared] {
        assert_eq!(first_pc_size(kind, normal, STEP, &started, compact, || true), FIRST_PC_HEAP);
        assert_eq!(first_pc_size(kind, normal, STEP, &started, compact, || panic!()), normal);
        for len in (STEP..=MOST).step_by(STEP as usize) {
            let initial = AtomicUsize::new(0);
            let size = first_pc_size(kind, normal, len, &initial, compact, || true);
            assert!(size >= len && size.is_multiple_of(STEP));
            let expected = if len <= FIRST_PC_HEAP {
                FIRST_PC_HEAP
            } else if len <= 2 * FIRST_PC_HEAP {
                2 * FIRST_PC_HEAP
            } else {
                MOST
            };
            assert_eq!(size, expected);
        }
    }
}

#[test]
fn concurrent_pc_growth_claims_one_small_heap_per_pool() {
    for (normal, compact) in [(SMALL_CARD_HEAP, false), (HEAP, true)] {
        let started = AtomicUsize::new(0);
        for kind in [Kind::Shared, Kind::ReadBack] {
            std::thread::scope(|scope| {
                let jobs: Vec<_> = (0..4)
                    .map(|_| scope.spawn(|| first_pc_size(kind, normal, STEP, &started, compact, || true)))
                    .collect();
                let mut sizes: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
                sizes.sort_unstable();
                assert_eq!(sizes, [FIRST_PC_HEAP, normal, normal, normal]);
            });
        }
    }
}

#[test]
fn first_pc_heap_leaves_other_devices_and_pools_unchanged() {
    for kind in [Kind::Card, Kind::Upload, Kind::CardObjects, Kind::CardTilesFixed] {
        for normal in [SMALL_CARD_HEAP, HEAP] {
            assert_eq!(first_pc_size(kind, normal, STEP, &AtomicUsize::new(0), true, || panic!()), normal);
        }
    }
    for kind in [Kind::Shared, Kind::ReadBack] {
        let started = AtomicUsize::new(0);
        for len in [0, MOST + STEP] {
            assert_eq!(first_pc_size(kind, SMALL_CARD_HEAP, len, &started, true, || panic!()), SMALL_CARD_HEAP);
        }
        assert_eq!(started.load(Ordering::Relaxed), 0);
        for normal in [SMALL_CARD_HEAP, HEAP] {
            assert_eq!(first_pc_size(kind, normal, STEP, &AtomicUsize::new(0), true, || false), normal);
        }
        let unified = unified_heap_size(kind).unwrap();
        assert_eq!(first_pc_size(kind, unified, STEP, &started, true, || panic!()), unified);
        for normal in [heap_size_for(0), heap_size_for(SMALL_CARD), unified_heap_size(kind).unwrap()] {
            let initial = AtomicUsize::new(0);
            assert_eq!(first_pc_size(kind, normal, STEP, &initial, false, || panic!()), normal);
            // If the adapter became known after initial growth, never
            // introduce a tiny heap in the middle of the working set.
            assert_eq!(first_pc_size(kind, SMALL_CARD_HEAP, STEP, &initial, false, || panic!()), SMALL_CARD_HEAP);
        }
    }
}

#[test]
fn pc_spare_keeps_the_burst_heap_and_reuses_its_full_range() {
    for kind in [Kind::ReadBack, Kind::Shared] {
        for initial in [FIRST_PC_HEAP, 2 * FIRST_PC_HEAP, MOST] {
            for (returned, old) in [(initial, SMALL_CARD_HEAP), (SMALL_CARD_HEAP, initial)] {
                let mut heaps = [
                    Some(Heap::new((), old, 0, None)),
                    Some(Heap::new((), returned, returned, None)),
                ];
                heaps[1].as_mut().unwrap().put(0, returned);
                let retire = if replace_spare(kind, returned, old) { 0 } else { 1 };
                heaps[retire] = None;
                assert_eq!(space(&heaps).empty, SMALL_CARD_HEAP);
                let kept = 1 - retire;
                assert_eq!(reserve(&mut heaps, MOST, false), Some((kept, 0)));
                assert_eq!(reserve(&mut heaps, MOST, false), Some((kept, MOST)));
                assert!(reserve(&mut heaps, STEP, false).is_none());
            }
        }
    }
}

#[test]
fn cold_upload_spare_keeps_the_refill_reserve_and_skips_failed_growth() {
    let spare = |size, since| Some(Heap::new((), size, 0, since));
    let now = 20 + UPLOAD_IDLE_MS;
    let mut heaps = [spare(HEAP, Some(21)), None, spare(HEAP, Some(20))];
    assert_eq!(cold_upload_spare(&heaps, Growth::Ready, now - 1), None);
    assert_eq!(cold_upload_spare(&heaps, Growth::Ready, now), Some(2));
    for growth in [Growth::RetryAfter(0), Growth::Unsupported] {
        assert_eq!(cold_upload_spare(&heaps, growth, now), None);
    }
    heaps.swap(0, 2);
    assert_eq!(cold_upload_spare(&heaps, Growth::Ready, now), Some(0));
    heaps[1] = spare(HEAP, Some(0));
    assert_eq!(cold_upload_spare(&heaps, Growth::Ready, now), None);
    heaps[1] = None;
    for warm in [None, spare(MOST, Some(21)), spare(HEAP, None)] {
        heaps[2] = warm;
        assert_eq!(cold_upload_spare(&heaps, Growth::Ready, now), None);
    }
    heaps[2] = spare(2 * MOST, Some(21));
    let old = cold_upload_spare(&heaps, Growth::Ready, now).unwrap();
    heaps[old] = None;
    assert_eq!(reserve(&mut heaps, MOST, false), Some((2, 0)));
    assert_eq!(reserve(&mut heaps, MOST, false), Some((2, MOST)));
}

#[test]
fn upload_reuse_on_either_side_of_a_sweep_keeps_the_live_cut() {
    let now = 100 + UPLOAD_IDLE_MS;
    for allocate_first in [true, false] {
        let mut heaps = [
            Some(Heap::new((), HEAP, 0, Some(50))),
            Some(Heap::new((), HEAP, 0, Some(100))),
        ];
        // The pool lock serializes these two operations in either order.
        let mut cut = None;
        for allocate in [allocate_first, !allocate_first] {
            if allocate {
                cut = reserve(&mut heaps, MOST, false);
            } else if let Some(i) = cold_upload_spare(&heaps, Growth::Ready, now) {
                heaps[i] = None;
            }
        }
        let (slot, offset) = cut.unwrap();
        let h = heaps[slot].as_mut().unwrap();
        assert_eq!(h.empty_since, None);
        assert_eq!(h.free_bytes, HEAP - MOST);
        h.put(offset, MOST);
        h.empty_since = Some(now);
        // A continuously idle neighbor can go, never the reused heap.
        assert_ne!(cold_upload_spare(&heaps, Growth::Ready, now), Some(slot));
    }
}

// Fill exactly the small initial heap with two adjacent resources, cross
// its boundary, then retire and reuse the retained spare. Check every byte
// after GPU transfer in both policies, including a one-byte-short request.
#[test]
#[ignore = "fresh native Windows D3D12 process, discrete GPU >=10 GiB"]
fn pc_heap_d3d12_roundtrip() -> windows::core::Result<()> {
    let device = &crate::host::offline_host().expect("hardware device").device;
    assert!(native_discrete(device));
    assert_eq!(heap_size_of(Kind::ReadBack), HEAP);
    assert_eq!(heap_size_of(Kind::Shared), HEAP);
    let compact = compact_pc_heaps();
    // SAFETY: each mapped range fits the declared buffer. Both resources
    // and the recording allocator remain live until the copy fence passes.
    unsafe {
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: kind, ..Default::default()
        })?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        for pass in 1..=2 {
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList = device.CreateCommandList(0, kind, &allocator, None)?;
            let mut pairs = Vec::new();
            let mut used = 0;
            for (i, len) in [STEP - 1, FIRST_PC_HEAP - STEP, STEP].into_iter().enumerate() {
                let source = buffer(
                    device, Kind::Shared, crate::hostmem::Pool::Bind, len,
                    D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                ).expect("shared placement");
                let dest = buffer(
                    device, Kind::ReadBack, crate::hostmem::Pool::ReadBack, len,
                    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE,
                ).expect("readback placement");
                let mut data = std::ptr::null_mut();
                source.Map(0, None, Some(&mut data))?;
                assert!(!data.is_null());
                let value = (pass * 32 + i as u64) as u8;
                data.cast::<u8>().write_bytes(value, len as usize);
                source.Unmap(0, None);
                list.CopyBufferRegion(&dest, 0, &source, 0, len);
                pairs.push((source, dest, value, len as usize));
                used += len.next_multiple_of(STEP);
                let [_, readback, shared] = pc_space().unwrap();
                assert_eq!(readback, shared);
                let capacity = if compact && pass == 1 {
                    FIRST_PC_HEAP + if used > FIRST_PC_HEAP { HEAP } else { 0 }
                } else {
                    HEAP
                };
                assert_eq!(readback.capacity, capacity);
                assert_eq!(readback.free, capacity - used);
                eprintln!("compact={compact} pass={pass} readback_and_shared_each={readback:?}");
            }
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            queue.Signal(&fence, pass)?;
            fence.SetEventOnCompletion(pass, Default::default())?;
            assert_eq!(fence.GetCompletedValue(), pass);
            for (_, dest, value, len) in pairs {
                let mut data = std::ptr::null_mut();
                dest.Map(0, None, Some(&mut data))?;
                assert!(!data.is_null());
                let result = std::slice::from_raw_parts(data.cast::<u8>(), len);
                assert!(result.iter().all(|&byte| byte == value));
                dest.Unmap(0, Some(&D3D12_RANGE::default()));
            }
        }
    }
    let [_, readback, shared] = pc_space().unwrap();
    assert_eq!(readback, shared);
    assert_eq!((readback.heaps, readback.empty, readback.grows), (1, HEAP, 1 + u64::from(compact)));
    Ok(())
}

fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn arbitrary_frees_and_reservations_match_an_independent_tile_model() {
    for card in [false, true] {
        let mut seed = 871;
        let mut heaps = [Some(Heap::new((), 128, 0, None)), None, Some(Heap::new((), 128, 0, None))];
        let mut live = Vec::<(usize, u64, u64)>::new();
        let mut used = [[false; 128]; 3];
        for _ in 0..10_000 {
            if !live.is_empty() && next(&mut seed) % 10 < 4 {
                let (i, at, len) = live.swap_remove(next(&mut seed) as usize % live.len());
                heaps[i].as_mut().unwrap().put(at, len);
                used[i][at as usize..(at + len) as usize].fill(false);
            } else {
                let len = 1 + next(&mut seed) % 48;
                let mut expected = None;
                for i in [0, 2] {
                    let free = used[i].iter().filter(|&&taken| !taken).count();
                    let largest = if card && !(len == 1 && (113..128).contains(&free)) {
                        used[i].split(|&taken| taken).map(|s| s.len()).max().unwrap().min(32)
                    } else {
                        0
                    };
                    let mut run = 0;
                    for (end, occupied) in used[i].iter().copied().chain([true]).enumerate() {
                        if !occupied {
                            run += 1;
                            continue;
                        }
                        if run >= len as usize {
                            let key = (largest, free, i, if card { run } else { 0 }, (end - run) as u64);
                            expected = Some(expected.map_or(key, |best| key.min(best)));
                        }
                        run = 0;
                    }
                }
                let chosen = reserve(&mut heaps, len, card);
                assert_eq!(chosen, expected.map(|(_, _, i, _, at)| (i, at)));
                if let Some((i, at)) = chosen {
                    live.push((i, at, len));
                    used[i][at as usize..(at + len) as usize].fill(true);
                }
            }
            for i in [0, 2] {
                let h = heaps[i].as_ref().unwrap();
                let spans = used[i].split(|&taken| taken).map(|s| s.len() as u64).filter(|&n| n > 0);
                assert_eq!(h.free_bytes, spans.clone().sum::<u64>());
                assert_eq!(h.largest, spans.clone().max().unwrap_or(0));
                assert!(h.free.values().copied().eq(spans));
            }
        }
    }
}

// Previous policy: first fit within the fullest suitable heap.
fn old(heaps: &mut [Option<Heap<()>>], len: u64) -> Option<(usize, u64)> {
    let (_, i, at, n) = heaps.iter().enumerate().filter_map(|(i, h)| {
        let h = h.as_ref()?;
        let (&at, &n) = h.free.iter().find(|&(_, &n)| n >= len)?;
        Some((h.free_bytes, i, at, n))
    }).min_by_key(|&(free, ..)| free)?;
    let h = heaps[i].as_mut().unwrap();
    h.free.remove(&at);
    if n > len {
        h.free.insert(at + len, n - len);
    }
    h.free_bytes -= len;
    h.empty_since = None;
    Some((i, at))
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Stats {
    placements: usize,
    grows: usize,
    peak_heaps: usize,
    free_tiles: u64,
}

fn replay<const OLD: bool>(seed: u64, size: u64, frames: usize, card: bool) -> Stats {
    trace::<OLD>(seed, size, frames, card, |_| {})
}

#[derive(Clone, Copy)]
enum Event {
    Grow(usize),
    Release(usize),
    Place(usize, u64, u64),
    DropBuffer(usize, u64),
    EndFrame,
}

fn trace<const OLD: bool>(
    mut seed: u64, size: u64, frames: usize, card: bool, mut emit: impl FnMut(Event),
) -> Stats {
    let mut stats = Stats::default();
    let mut heaps: Vec<Option<Heap<()>>> = Vec::new();
    let mut retire = vec![Vec::<(usize, u64, u64)>::new(); 256];
    for frame in 0..frames {
        for (i, at, len) in retire[frame % 256].drain(..) {
            emit(Event::DropBuffer(i, at));
            let h = heaps[i].as_mut().unwrap();
            h.put(at, len);
            if h.empty() && heaps.iter().enumerate().any(|(j, h)| j != i && h.as_ref().is_some_and(Heap::empty)) {
                heaps[i] = None;
                emit(Event::Release(i));
            }
        }
        // Stream 4 MiB geometry tiles alongside transient command storage,
        // small persistent allocations and occasional 8-32 MiB scratch.
        for request in 0..48 {
            let r = next(&mut seed);
            let (len, age) = match request {
                0..=1 => (64, 30 + r % 150),
                2..=4 => (1 + r % 8, 30 + (r >> 16) % 220),
                5 => (128 << (r % 3), 1 + (r >> 16) % 3),
                _ => (1 + r % 32, 1 + (r >> 16) % 5),
            };
            let piece = if OLD { old(&mut heaps, len) } else { reserve(&mut heaps, len, card) };
            let (i, at) = piece.unwrap_or_else(|| {
                let i = heaps.iter().position(Option::is_none).unwrap_or(heaps.len());
                if i == heaps.len() {
                    heaps.push(None);
                }
                heaps[i] = Some(Heap::new((), size, len, None));
                emit(Event::Grow(i));
                stats.grows += 1;
                (i, 0)
            });
            retire[(frame + age as usize) % 256].push((i, at, len));
            emit(Event::Place(i, at, len));
            stats.placements += 1;
        }
        let snapshot = space(&heaps);
        stats.peak_heaps = stats.peak_heaps.max(snapshot.heaps);
        stats.free_tiles += snapshot.free;
        emit(Event::EndFrame);
    }
    stats
}

// Replay both policies' recorded placements on the same hardware device.
// No commands are submitted. Drop every resource before reusing its range.
// Time host-side driver and object-lifetime work separately from planning.
#[test]
#[ignore = "fresh D3D12 process with 2 GiB spare VRAM, run alone with --nocapture"]
fn mixed_lifetime_d3d12_trace() {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    const TILES: u64 = 1024;
    const FRAMES: usize = 600;
    let device = &crate::host::offline_host().expect("hardware device").device;
    let run = |events: &[Event]| {
        let mut heaps: HashMap<usize, ID3D12Heap> = HashMap::new();
        let mut buffers: HashMap<(usize, u64), ID3D12Resource> = HashMap::new();
        let mut durations = Vec::with_capacity(FRAMES);
        let mut growth = Duration::ZERO;
        let mut frame = Instant::now();
        for &event in events {
            match event {
                Event::Grow(i) => {
                    let desc = D3D12_HEAP_DESC {
                        SizeInBytes: TILES * STEP,
                        Properties: D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
                        Alignment: 0,
                    };
                    let mut heap = None;
                    let start = Instant::now();
                    // SAFETY: valid plain buffer heap descriptor and output.
                    unsafe { device.CreateHeap(&desc, &mut heap) }.unwrap();
                    growth += start.elapsed();
                    assert!(heaps.insert(i, heap.unwrap()).is_none());
                }
                Event::Place(i, at, len) => {
                    let desc = D3D12_RESOURCE_DESC {
                        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                        Width: len * STEP, Height: 1, DepthOrArraySize: 1, MipLevels: 1,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                        ..Default::default()
                    };
                    let mut resource = None;
                    // SAFETY: trace allocates disjoint aligned ranges, no GPU work.
                    unsafe {
                        device.CreatePlacedResource(&heaps[&i], at * STEP, &desc, D3D12_RESOURCE_STATE_COMMON, None, &mut resource)
                    }.unwrap();
                    assert!(buffers.insert((i, at), resource.unwrap()).is_none());
                }
                Event::DropBuffer(i, at) => drop(buffers.remove(&(i, at)).unwrap()),
                Event::Release(i) => {
                    assert!(!buffers.keys().any(|&(heap, _)| heap == i));
                    drop(heaps.remove(&i).unwrap());
                }
                Event::EndFrame => {
                    durations.push(frame.elapsed());
                    frame = Instant::now();
                }
            }
        }
        assert_eq!(durations.len(), FRAMES);
        durations.sort_unstable();
        (durations.iter().sum::<Duration>(), durations[FRAMES * 95 / 100 - 1], growth)
    };
    for seed in 1..=6 {
        let mut before = Vec::new();
        let mut after = Vec::new();
        let a = trace::<true>(seed, TILES, FRAMES, true, |op| before.push(op));
        let b = trace::<false>(seed, TILES, FRAMES, true, |op| after.push(op));
        assert_eq!(a.placements, b.placements);
        for old in [seed % 2 == 1, seed % 2 == 0] {
            let (events, stats) = if old { (&before, &a) } else { (&after, &b) };
            let (wall, p95, grow) = run(events);
            eprintln!("seed={seed} old={old} grows={} peak={} free_mib={:.2} wall_us={} p95_us={} grow_us={}",
                stats.grows, stats.peak_heaps, stats.free_tiles as f64 / (FRAMES as f64 * 16.0),
                wall.as_micros(), p95.as_micros(), grow.as_micros());
        }
    }
}

#[test]
fn pc_placement_retains_the_old_growth_and_reuse_pattern() {
    for size in [512, 1024, 2048] {
        assert_eq!(replay::<true>(871, size, 180, false), replay::<false>(871, size, 180, false));
    }
}

#[test]
#[ignore = "synthetic CPU benchmark, run in release with --ignored --nocapture"]
fn mixed_lifetime_placement_benchmark() {
    use std::time::Instant;
    for size in [512, 1024, 2048] {
        for old in [true, false] {
            let start = Instant::now();
            let mut stats = Stats::default();
            for seed in 1..=10 {
                let run = if old { replay::<true>(seed, size, 1200, true) } else { replay::<false>(seed, size, 1200, true) };
                stats.placements += run.placements;
                stats.free_tiles += run.free_tiles;
                stats.grows += run.grows;
                stats.peak_heaps = stats.peak_heaps.max(run.peak_heaps);
            }
            let duration = start.elapsed();
            eprintln!("{} MiB heaps old={old}: {stats:?}, mean free {:.1} MiB, {duration:?}",
                size / 16, stats.free_tiles as f64 / (12000.0 * 16.0));
        }
    }
}
