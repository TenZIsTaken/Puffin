//! Direct tests of private allocator and final-release behavior.
use super::*;
use std::sync::Mutex;
use windows::Win32::Graphics::{
    Direct3D::D3D_FEATURE_LEVEL_11_0,
    Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        D3D12_RESOURCE_STATE_COMMON, D3D12CreateDevice, ID3D12Device,
    },
    Dxgi::{
        Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC},
        CreateDXGIFactory1,
    },
};

const MIB: u64 = 1 << 20;
const TAG: u64 = 1 << 63;
type Event = (u32, u32, u64, u64);
static EVENTS: Mutex<(u32, Vec<Event>)> = Mutex::new((0, Vec::new()));

extern "C" fn observe(op: u32, id: u32, a: u64, b: u64) -> u32 {
    let mut events = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    events.1.push((op, id, a, b));
    if op == 1 {
        events.0 += 1;
        events.0
    } else {
        id
    }
}

struct Fixture {
    device: ID3D12Device,
    heaps: *mut c_void,
}
// SAFETY: one immutable shim and device. The only concurrent
// operations are thread-safe texture placement and final COM release.
unsafe impl Sync for Fixture {}

impl Fixture {
    fn new() -> Self {
        // SAFETY: live COM outputs. The isolated allocator lives to exit.
        unsafe {
            let factory = CreateDXGIFactory1::<IDXGIFactory4>().unwrap();
            let adapter = if let Some(id) = std::env::var_os("LARP_TEST_WATER_ADAPTER") {
                assert_eq!(id, "10de:2c05");
                let mut matches = Vec::new();
                for i in 0..32 {
                    let Ok(a) = factory.EnumAdapters(i) else { break };
                    let desc = a.GetDesc().unwrap();
                    if (desc.VendorId, desc.DeviceId) == (0x10de, 0x2c05) {
                        matches.push(a);
                    }
                }
                assert_eq!(matches.len(), 1);
                matches.pop().unwrap()
            } else {
                factory.EnumWarpAdapter::<IDXGIAdapter>().expect("WARP required")
            };
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).unwrap();
            let device = device.unwrap();
            let mut heaps = std::ptr::null_mut();
            larp_d3d12ma_create(
                device.as_raw(),
                adapter.as_raw(),
                BLOCK_STREAMING,
                HIGH_WATER,
                &mut heaps,
            )
            .ok()
            .unwrap();
            assert!(!heaps.is_null());
            trace::larp_d3d12ma_trace(heaps, observe);
            Self { device, heaps }
        }
    }

    fn place(&self, size: u64, allow_growth: bool, target: bool) -> ID3D12Resource {
        assert!((1..=32).contains(&size));
        let mut desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: 1024,
            Height: size as u32 * 256,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: DXGI_FORMAT_R8G8B8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            ..Default::default()
        };
        if target {
            desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        }
        let (mut bytes, mut how, mut saved) = (0, 0, 0);
        let mut out = std::ptr::null_mut();
        // SAFETY: a successful call transfers one owned COM reference.
        unsafe {
            larp_d3d12ma_texture(
                self.heaps,
                self.device.as_raw(),
                &desc,
                D3D12_RESOURCE_STATE_COMMON.0,
                i32::from(allow_growth),
                &mut out,
                &mut bytes,
                &mut how,
                &mut saved,
            )
            .ok()
            .expect("texture placement");
            assert!(!out.is_null());
            let r = ID3D12Resource::from_raw(out);
            assert_eq!((bytes, saved), (size * MIB, 0));
            if !allow_growth {
                assert_eq!(how, 1, "mandatory over-budget growth must be reported");
            }
            assert_eq!(r.GetDesc().Width, desc.Width);
            r
        }
    }

    fn location(&self, r: &ID3D12Resource) -> (u64, u64, u64) {
        let (mut page, mut used, mut capacity) = (0, 0, 0);
        // SAFETY: r, heaps and all local output pointers remain live.
        unsafe { larp_d3d12ma_where(self.heaps, r.as_raw(), &mut page, &mut used, &mut capacity) };
        (page, used, capacity)
    }

    fn census(&self, count: u64, cap: u64, live: u64) -> [u64; 12] {
        let mut pairs = [0; 12];
        let (mut total, mut occupied, mut blocks, mut held) = (0, 0, 0, 0);
        // SAFETY: sample only between mutations. No callbacks hold test
        // locks while snapshots acquire shim locks.
        unsafe {
            larp_d3d12ma_bytes(self.heaps, &mut total, &mut occupied);
            larp_d3d12ma_blocks(self.heaps, &mut blocks, &mut held);
            trace::larp_d3d12ma_trace_stats(self.heaps, pairs.as_mut_ptr())
                .ok()
                .unwrap();
        }
        assert_eq!(
            (blocks, total, held, occupied),
            (count, cap * MIB, cap * MIB, live * MIB)
        );
        assert_eq!(&pairs[..2], &[cap * MIB, live * MIB]);
        assert_eq!(pairs[2..10], [0; 8]);
        assert_eq!(&pairs[10..], &[total, occupied]);
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        {
            // SAFETY: this fixture holds the allocator throughout.
            let state = unsafe { survey::snapshot_raw(self.heaps) }.unwrap();
            assert_eq!(state.pages.len() as u64, blocks);
            assert_eq!(state.pages.iter().map(|p| u64::from(p.units) * survey::UNIT).sum::<u64>(), total);
            assert_eq!(state.pages.iter().map(|p| u64::from(p.used) * survey::UNIT).sum::<u64>(), occupied);
        }
        pairs
    }

    fn sparse(&self) -> (Vec<u64>, u64, u64) {
        unsafe extern "C" {
            fn larp_d3d12ma_sparse_occupancy(occupied: *mut u64, count: u64);
        }
        let (mut count, mut free) = (0, 0);
        let mut ids = [0; 64];
        let mut occupancy = [0; 64];
        // SAFETY: both arrays cover the full output limit. Occupancy
        // belongs to the immediately preceding scan on this thread.
        unsafe {
            larp_d3d12ma_sparse(self.heaps, 500, ids.as_mut_ptr(), 64, &mut count, &mut free);
            larp_d3d12ma_sparse_occupancy(occupancy.as_mut_ptr(), count);
        }
        (ids[..count as usize].to_vec(), free, occupancy.iter().sum())
    }

    fn relocate(&self, src: &ID3D12Resource) -> Option<ID3D12Resource> {
        let mut out = std::ptr::null_mut();
        let mut bytes = 0;
        // SAFETY: the source stays live. A successful call returns an
        // independent owned resource. No contents are accessed.
        unsafe {
            let result = larp_d3d12ma_relocate(
                self.heaps,
                self.device.as_raw(),
                src.as_raw(),
                D3D12_RESOURCE_STATE_COMMON.0,
                &mut out,
                &mut bytes,
            );
            if result.is_err() {
                assert!(out.is_null());
                return None;
            }
            assert!(!out.is_null());
            assert_eq!(bytes, 2 * MIB);
            Some(ID3D12Resource::from_raw(out))
        }
    }
}

#[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
#[test]
#[ignore = "isolated WARP, two private 64 MiB heaps, no command queue"]
fn cold_page_watch_requires_final_release_without_an_intervening_claim() {
    assert!(std::env::args_os().any(|a| a == "--exact"));
    assert!(std::env::var_os("LARP_TEST_WATER_ADAPTER").is_none());
    let f = Fixture::new();
    // SAFETY: one isolated allocator remains live throughout the test.
    let snapshot = || unsafe { survey::snapshot_raw(f.heaps).unwrap() };
    let counts = || unsafe { survey::outcomes_raw(f.heaps).unwrap() };
    let watch = |state: &survey::Census| {
        let p = state.pages.iter().find(|p| p.used > 0).unwrap();
        // SAFETY: state belongs to f and only metadata is compared.
        unsafe { survey::watch_raw(f.heaps, state, p) }
    };
    let full: Vec<_> = (0..4).map(|_| f.place(16, true, false)).collect();
    let last = f.place(16, true, false);
    f.census(2, 128, 80);
    assert!(!watch(&snapshot()), "no spare");
    drop(full);
    assert!(watch(&snapshot()));
    let live = f.place(16, true, false);
    assert_ne!(f.location(&live).0, f.location(&last).0);
    drop(last); // The old spare was consumed. This page must stay.
    const PAGE: u64 = 64 * MIB;
    assert_eq!(counts(), [1, PAGE, 0, 0, 1, PAGE, 0, 0]);
    let old = snapshot();
    drop(f.place(16, true, false));
    assert!(!watch(&old), "same sizes but a changed revision");
    assert!(watch(&snapshot()));
    let next = f.place(16, true, false);
    assert_eq!(f.location(&live).0, f.location(&next).0);
    drop(next);
    assert_eq!(counts(), [2, 2 * PAGE, 1, PAGE, 1, PAGE, 0, 0]);
    assert!(watch(&snapshot()));
    assert!(!watch(&snapshot()), "already pending");
    let lease = live.clone();
    drop(live);
    f.census(2, 128, 16);
    assert_eq!(counts(), [3, 3 * PAGE, 1, PAGE, 1, PAGE, 0, 0]);
    drop(lease);
    f.census(1, 64, 0);
    assert_eq!(counts(), [3, 3 * PAGE, 1, PAGE, 1, PAGE, 1, PAGE]);
}

#[test]
#[ignore = "isolated D3D12, real 1 GiB high-water crossing and private trace"]
fn high_water_tracks_reservations_until_the_last_com_reference() {
    assert!(std::env::args_os().any(|a| a == "--exact"));
    let path = std::path::PathBuf::from(std::env::var_os("LARP_TEST_WATER_TRACE").unwrap());
    assert!(path.is_absolute() && !path.exists());
    let f = Fixture::new();
    f.census(0, 0, 0);
    let ballast: Vec<_> = (0..64).map(|_| f.place(16, true, false)).collect();
    {
        let events = EVENTS.lock().unwrap();
        eprintln!("First placements {:?}", &events.1[..events.1.len().min(8)]);
    }
    f.census(16, 1024, 1024);
    for four in ballast.chunks_exact(4) {
        let (address, used, cap) = f.location(&four[0]);
        assert_ne!(address, 0);
        assert_eq!((used, cap), (64 * MIB, 64 * MIB));
        assert!(four.iter().all(|r| f.location(r).0 == address));
    }
    // Cross the actual production threshold and request room after
    // the no-growth probe. No threshold override or mock heap.
    let original = f.place(2, false, false);
    let first = f.location(&original).0;
    assert_ne!(first, 0);
    assert_eq!(f.location(&original), (first, 2 * MIB, 8 * MIB));
    let retained = original.clone();
    drop(original);
    let rest: Vec<_> = (0..3).map(|_| f.place(2, true, false)).collect();
    let tail = f.place(2, true, false);
    assert_eq!(f.location(&retained), (first, 8 * MIB, 8 * MIB));
    assert_ne!(f.location(&tail).0, first);
    f.census(18, 1040, 1034);
    assert_eq!(f.sparse(), (vec![], 0, 0));
    assert!(f.relocate(&tail).is_none(), "must not grow for relocation");
    f.census(18, 1040, 1034);
    drop(retained);
    f.census(18, 1040, 1032);
    assert_eq!(f.sparse(), (vec![f.location(&tail).0], 2 * MIB, 2 * MIB));
    let moved = f.relocate(&tail).expect("space in the fuller page");
    assert_eq!(f.location(&moved), (first, 8 * MIB, 8 * MIB));
    assert_ne!(f.location(&tail).0, first);
    f.census(18, 1040, 1034);
    assert_eq!(f.sparse(), (vec![], 0, 0));
    drop(tail);
    drop(moved);
    drop(rest);
    f.census(17, 1032, 1024);

    // Race first-fit and page growth while retaining every allocation.
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| (0..4).map(|_| f.place(2, true, false)).collect::<Vec<_>>()))
            .collect();
        let groups: Vec<_> = workers.into_iter().map(|w| w.join().unwrap()).collect();
        f.census(24, 1088, 1088);
        for group in groups {
            for texture in &group {
                assert_eq!(f.location(texture).2, 8 * MIB);
            }
            scope.spawn(move || drop(group));
        }
    });
    f.census(17, 1032, 1024);
    drop(ballast);
    f.census(1, 8, 0);
    // Reuse the spare even below the threshold. Unrelated targets and
    // dedicated requests remain on their own path.
    let last = f.place(8, true, false);
    f.census(1, 8, 8);
    let own = f.place(24, true, false);
    assert_eq!(f.location(&own), (0, 0, 0));
    let target = f.place(2, true, true);
    assert_ne!(f.location(&target).0, f.location(&last).0);
    drop((target, own, last));
    let mut pairs = [0; 12];
    // SAFETY: all placements have retired. Resources received no
    // GPU commands and the device is still alive.
    unsafe {
        trace::larp_d3d12ma_trace_stats(f.heaps, pairs.as_mut_ptr())
            .ok()
            .unwrap();
        f.device.GetDeviceRemovedReason().unwrap();
    }
    assert_eq!(pairs[0], 8 * MIB);
    assert!(pairs.iter().skip(1).step_by(2).all(|n| *n == 0));
    assert_eq!(pairs[10], pairs[..10].iter().step_by(2).sum::<u64>());

    let events = EVENTS.lock().unwrap();
    let taken = &events.1;
    let count = |kind| taken.iter().filter(|e| e.0 == kind).count();
    assert_eq!(count(10), 25);
    assert_eq!(count(11), 24);
    assert_eq!(count(3), count(6));
    assert_eq!(count(1), count(3) + count(7));
    assert_eq!(count(4), 0);
    assert_eq!(
        taken
            .iter()
            .filter(|e| e.0 == 2 && e.2 == (TAG | 17) && e.3 == 0)
            .count(),
        2,
        "reuses only the final-release hole"
    );
    trace::write_test_capture(&path, taken, pairs);
    println!(
        "{} high water births={} releases={} textures={} events={}",
        std::env::var("LARP_TEST_WATER_ADAPTER").unwrap_or_else(|_| "WARP".to_owned()),
        count(10),
        count(11),
        count(3),
        taken.len()
    );
}
