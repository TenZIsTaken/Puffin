//! Exercise the actual lease allocator, HUD blend draw and HostList holds.
//! No swap chain. Distinct, already-readable SRVs make even an incorrectly
//! reused slot point at valid data. The independent color oracle catches it.

use super::*;
use crate::host::{self, Host, HostList};
use crate::planes::{Mode, Pass, draw_bound, pass};
use std::collections::HashSet;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R8G8B8A8_UNORM as FORMAT, DXGI_SAMPLE_DESC};

const W: u32 = 4;
const H: u32 = 2;
const STRIDE: usize = 512;
const PITCH: usize = 256;
const N: usize = 196;

fn pixel(index: usize) -> [u8; 4] {
    assert!(index < N);
    [index as u8, (index * 31 + 7) as u8, (index * 109 + 17) as u8, 255]
}

fn texture(device: &ID3D12Device) -> ID3D12Resource {
    let mut result: Option<ID3D12Resource> = None;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(W),
        Height: H,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: FORMAT,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    // SAFETY: a single sample, one mip and an ordinary typed RTV.
    unsafe {
        device.CreateCommittedResource(
            &heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_RENDER_TARGET,
            None, &mut result,
        ).unwrap();
    }
    result.unwrap()
}

fn execute(h: &Host, lists: &[&HostList]) {
    let (started, finished) = host::submissions();
    assert_eq!(started, finished);
    h.execute(lists);
    // SAFETY: the synchronous host path has waited for this queue's fence.
    unsafe { h.device.GetDeviceRemovedReason().unwrap() };
    assert_eq!(host::submissions(), (started + 1, started + 1));
}

fn seed(h: &Host) -> Vec<ID3D12Resource> {
    let list = h.new_list().unwrap();
    list.note_gpu_work();
    let mut sources = Vec::with_capacity(N);
    for i in 0..N {
        let source = texture(&h.device);
        let color = pixel(i).map(|v| f32::from(v) / 255.);
        let rtv = h.rtv(0, Some(&source), None);
        // SAFETY: every source stays alive until the final submission.
        unsafe {
            list.list.ClearRenderTargetView(rtv, &color, None);
            list.list.ResourceBarrier(&[host::transition(
                &source, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            )]);
        }
        sources.push(source);
    }
    list.close();
    execute(h, &[&list]);
    sources
}

struct Batch {
    indices: std::ops::Range<usize>,
    gpu: Vec<(usize, u64)>,
    readback: ID3D12Resource,
}

impl Batch {
    fn check(&self) {
        let mut ptr = std::ptr::null_mut();
        let mut first = None;
        // SAFETY: called only after execute has fenced the whole list.
        // Read tight pixels only, never the undefined row padding.
        unsafe {
            self.readback.Map(0, Some(&D3D12_RANGE {
                Begin: 0, End: self.indices.len() * STRIDE,
            }), Some(&mut ptr)).unwrap();
            assert!(!ptr.is_null());
            for (slot, i) in self.indices.clone().enumerate() {
                for y in 0..H as usize {
                    for x in 0..W as usize {
                        let at = slot * STRIDE + y * PITCH + x * 4;
                        let actual = ptr.cast::<u8>().add(at).cast::<[u8; 4]>().read_unaligned();
                        if actual != pixel(i) && first.is_none() {
                            first = Some((i, x, y, actual, pixel(i)));
                        }
                    }
                }
            }
            self.readback.Unmap(0, Some(&D3D12_RANGE::default()));
        }
        assert_eq!(first, None, "first wrong plane, pixel, observed RGBA and expected RGBA");
    }
}

fn record(
    h: &Host,
    list: &HostList,
    pass: &Pass,
    pipeline: &ID3D12PipelineState,
    sources: &[ID3D12Resource],
    target: &ID3D12Resource,
    indices: std::ops::Range<usize>,
    expected_spill: u32,
) -> Batch {
    let readback = h.read_back_buffer(
        crate::hostmem::Pool::Diagnostics, (indices.len() * STRIDE) as u64,
    ).unwrap();
    let rt = D3D12_RESOURCE_STATE_RENDER_TARGET;
    let src = D3D12_RESOURCE_STATE_COPY_SOURCE;
    let mut views = Views::default();
    let mut gpu = Vec::new();
    let cmd = &list.list;
    list.note_gpu_work();
    // SAFETY: the private target starts each recording in RTV state.
    unsafe { cmd.ClearRenderTargetView(h.rtv(0, Some(target), None), &[0.; 4], None) };
    for (slot, i) in indices.clone().enumerate() {
        let binding = views.reserve(&h.device).expect("acquire real HUD descriptor");
        assert_ne!(binding.0.as_raw(), pass.views.as_raw(), "ordinary heap reused");
        gpu.push((binding.0.as_raw() as usize, binding.2.ptr));
        draw_bound(pass, pipeline, h, cmd, target, [W, H], &sources[i], FORMAT, true, binding);
        // SAFETY: all resources survive the fence. A typed 4x2 RGBA8
        // footprint has two 256-byte rows at a 512-byte-aligned offset.
        // The destination is a private readback buffer in COPY_DEST.
        unsafe {
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&readback),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: (slot * STRIDE) as u64,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: FORMAT, Width: W, Height: H, Depth: 1, RowPitch: PITCH as u32,
                        },
                    },
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(target),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            cmd.ResourceBarrier(&[host::transition(target, rt, src)]);
            cmd.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            cmd.ResourceBarrier(&[host::transition(target, src, rt)]);
        }
    }
    assert_eq!(views.extra, expected_spill);
    assert_eq!(views.spill.len(), expected_spill.div_ceil(VIEWS) as usize);
    list.hold(Box::new(views));
    list.close();
    Batch { indices, gpu, readback }
}

fn disjoint(a: &Batch, b: &Batch) {
    let keys: HashSet<_> = a.gpu.iter().chain(&b.gpu).copied().collect();
    assert_eq!(keys.len(), a.indices.len() + b.indices.len());
}

#[test]
#[ignore = "standalone, LARP_PRESENT_SOURCES=1, native Windows offline D3D12, no presentation"]
fn queued_hud_leases_survive_wrap_and_recycle() {
    assert!(std::env::args_os().any(|s| s == "--exact"), "run this test alone");
    assert!(std::env::var_os("LARP_PRESENT_SOURCES").is_some_and(|s| s == "1"));
    assert!(!host::hardware_host_attempted() && PAGE.get().is_none());
    assert_eq!(OCCUPIED.load(Ordering::Acquire), 0);
    let h = host::offline_host().expect("isolated offline D3D12 device");
    assert!(!crate::hdr::hdr_active(), "requires SDR oracle");
    let pass = pass(&h.device).unwrap();
    let pipeline = pass.pipeline(&h.device, FORMAT, Mode::Blend).unwrap();
    let sources = seed(h);
    let target = texture(&h.device);

    // Both recordings are closed before either is submitted. The 65th
    // descriptor would already overwrite A[0] in a modulo-64 heap.
    let a = h.new_list().unwrap();
    let first = record(h, &a, pass, &pipeline, &sources, &target, 0..33, 0);
    let b = h.new_list().unwrap();
    let pending = record(h, &b, pass, &pipeline, &sources, &target, 33..131, 67);
    disjoint(&first, &pending);
    assert_eq!(OCCUPIED.load(Ordering::Acquire), u64::MAX);
    execute(h, &[&a]);
    first.check();
    assert_eq!(OCCUPIED.load(Ordering::Acquire), u64::MAX, "claims released before reset");

    // Only retired A is recycled. Its new recording runs ahead of B, so
    // B must still see its original 98 distinct inputs after all writes.
    a.reset();
    let low = (1u64 << 33) - 1;
    assert_eq!(OCCUPIED.load(Ordering::Acquire), !low);
    let replacement = record(h, &a, pass, &pipeline, &sources, &target, 131..N, 32);
    assert_eq!(&replacement.gpu[..33], first.gpu.as_slice());
    disjoint(&replacement, &pending);
    execute(h, &[&a, &b]);
    replacement.check();
    pending.check();
    b.reset();
    assert_eq!(OCCUPIED.load(Ordering::Acquire), low);
    b.close();
    a.reset();
    assert_eq!(OCCUPIED.load(Ordering::Acquire), 0);
    a.close();
    println!("HUD leases exact draws={N} max_live=163 rgba_bytes={} recycled=33 spill=67,32", N * 32);
}
