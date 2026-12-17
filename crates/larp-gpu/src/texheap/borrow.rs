//! A compact texture class can borrow one interval in a nearly full XL
//! block after its regular allocation failed under pressure. The shim owns
//! all placement and lifetime decisions. These counters never gate work.

use super::{ALLOCATOR, BLOCK_COMPACT, HIGH_WATER};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

unsafe extern "C" {
    fn larp_d3d12ma_borrow_space(
        heaps: *mut c_void,
        active: *mut u64,
        holes: *mut u64,
        pinned: *mut u64,
    ) -> u32;
}

pub(super) fn enabled(block: u64, layout: u32) -> bool {
    cfg!(all(windows, feature = "replay", not(feature = "diagnostics")))
        && block == BLOCK_COMPACT
        // The launcher's high-water layout only activates on 128 MiB heaps.
        && matches!(layout, 0 | HIGH_WATER)
        && !crate::host::on_wine()
        && std::env::var("LARP_STREAM_BORROW").as_deref() == Ok("1")
}

static PROBES: AtomicU64 = AtomicU64::new(0);
static REJECTED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static RETRIES: AtomicU64 = AtomicU64::new(0);
static WALL_NS: AtomicU64 = AtomicU64::new(0);
static MAX_NS: AtomicU64 = AtomicU64::new(0);

pub(super) fn observe(how: u32, bytes: u64, success: bool, started: Instant) {
    // A retry permits growth. Another thread may just have freed a range.
    if how & 1 != 0 {
        RETRIES.fetch_add(1, Relaxed);
    }
    if how & 8 == 0 {
        return;
    }
    let nanos = started.elapsed().as_nanos() as u64;
    PROBES.fetch_add(1, Relaxed);
    if how & 16 != 0 {
        REJECTED.fetch_add(1, Relaxed);
    }
    if how & 32 != 0 {
        FAILED.fetch_add(1, Relaxed);
    }
    if how & 1 == 0 && success {
        HITS.fetch_add(1, Relaxed);
        BYTES.fetch_add(bytes, Relaxed);
    }
    WALL_NS.fetch_add(nanos, Relaxed);
    MAX_NS.fetch_max(nanos, Relaxed);
}

/// Cumulative counts at the usual card budget cadence. A busy occupancy
/// lock leaves the snapshot fields absent. Only live XL blocks count.
pub(crate) fn summary() {
    let Some(a) = ALLOCATOR
        .get()
        .and_then(Option::as_ref)
        .filter(|a| a.borrow)
    else {
        return;
    };
    let (mut active, mut holes, mut pinned) = (0, 0, 0);
    // SAFETY: this process retains the allocator and all outputs are live.
    let sampled =
        unsafe { larp_d3d12ma_borrow_space(a.raw, &mut active, &mut holes, &mut pinned) } != 0;
    tracing::info!(
        probes = PROBES.load(Relaxed),
        rejected_fit = REJECTED.load(Relaxed),
        publication_failures = FAILED.load(Relaxed),
        borrowed = HITS.load(Relaxed),
        borrowed_kib = BYTES.load(Relaxed) >> 10,
        growth_retries = RETRIES.load(Relaxed),
        probed_placement_us = WALL_NS.load(Relaxed) / 1000,
        longest_probed_placement_us = MAX_NS.load(Relaxed) / 1000,
        xl_nonempty_kib = sampled.then_some(active >> 10),
        xl_holes_kib = sampled.then_some(holes >> 10),
        xl_borrower_only_blocks_min = sampled.then_some(pinned),
        "compact texture placement"
    );
}

#[cfg(all(test, windows))]
#[test]
fn warp_borrows_only_near_full_xl_and_retries_publication() {
    use super::*;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::CreateDXGIFactory1;

    unsafe extern "C" {
        fn larp_d3d12ma_fail_growths(count: i32);
    }
    const MIB: u64 = 1 << 20;
    let _shim = TEST_SHIM.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: all pointers name live locals and COM objects. The shim owns
    // the isolated allocator for the test process. No GPU work is submitted.
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory4>().unwrap();
        let adapter = factory.EnumWarpAdapter::<IDXGIAdapter>().unwrap();
        let mut device: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).unwrap();
        let device = device.unwrap();
        let mut heaps = std::ptr::null_mut();
        larp_d3d12ma_create(
            device.as_raw(),
            adapter.as_raw(),
            BLOCK_COMPACT,
            BORROW | HIGH_WATER,
            &mut heaps,
        )
        .ok()
        .unwrap();
        let place = |mib: u32, grow: bool, target: bool| {
            let desc = D3D12_RESOURCE_DESC {
                Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
                Width: 1024,
                Height: mib * 256,
                DepthOrArraySize: 1,
                MipLevels: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Flags: if target {
                    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                } else {
                    D3D12_RESOURCE_FLAG_NONE
                },
                ..Default::default()
            };
            let (mut bytes, mut how, mut saved) = (0, 0, 0);
            let mut out = std::ptr::null_mut();
            larp_d3d12ma_texture(
                heaps,
                device.as_raw(),
                &desc,
                D3D12_RESOURCE_STATE_COMMON.0,
                i32::from(grow),
                &mut out,
                &mut bytes,
                &mut how,
                &mut saved,
            )
            .ok()
            .unwrap();
            assert!(!out.is_null());
            assert_eq!(bytes, u64::from(mib) * MIB);
            (ID3D12Resource::from_raw(out), how)
        };
        let xl = || {
            let (mut active, mut holes, mut pinned) = (0, 0, 0);
            assert_eq!(
                larp_d3d12ma_borrow_space(heaps, &mut active, &mut holes, &mut pinned),
                1
            );
            (active / MIB, holes / MIB, pinned)
        };
        let (owner, how) = place(26, true, false);
        assert_eq!(how, 0);
        assert_eq!(xl(), (32, 6, 0));
        let (medium, how) = place(1, false, false);
        assert_eq!(how, 8 | 16 | 1, "5 MiB left would still fit an XL texture");
        assert_eq!(xl(), (32, 6, 0));
        let (large, how) = place(2, false, false);
        assert_eq!(how, 8, "4 MiB left, no XL texture fits");
        assert_eq!(xl(), (32, 4, 0));
        let alias = large.clone();
        drop(large);
        assert_eq!(xl(), (32, 4, 0));
        let (rt, how) = place(2, false, true);
        assert_eq!(how, 1, "targets stay separate");
        larp_d3d12ma_fail_growths(1);
        let (retry, how) = place(2, false, false);
        assert_eq!(
            how,
            8 | 32 | 1,
            "return failed piece and retry the normal class"
        );
        assert_eq!(xl(), (32, 4, 0));
        let (regular, how) = place(2, false, false);
        assert_eq!(how, 0, "primary class wins when a gap exists");
        drop((medium, rt, regular, retry));
        drop(owner);
        assert_eq!(xl(), (32, 30, 1));
        drop(alias);
        assert_eq!(xl(), (0, 0, 0));
        let mut pairs = [0; 12];
        trace::larp_d3d12ma_trace_stats(heaps, pairs.as_mut_ptr())
            .ok()
            .unwrap();
        assert_eq!(pairs[11], 0, "all physical claims retired exactly once");
    }
}
