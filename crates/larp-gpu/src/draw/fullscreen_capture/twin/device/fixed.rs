//! Synthetic full-width SRV gather. Both tables stay live at once. Swapping
//! two live 2D views must change the trial, and rebinding must undo it.

use super::*;
use crate::descriptor::host::{HostHeap, grade_bundle::GradeBundle};
use std::sync::Arc;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G32B32A32_FLOAT,
};
use windows::core::Interface;

// Every resource has a unique, exactly representable vector at its
// requested location. The other raw words and array layer zero are zero.
pub(super) const SHADER: &str = r#"
cbuffer C:register(b0) { uint4 v; }
cbuffer R:register(b128,space1) { uint red; }
cbuffer G:register(b129,space1) { uint green; }
cbuffer B:register(b130,space1) { uint blue; }
cbuffer D:register(b131,space1) { uint packedShifts; }
ByteAddressBuffer a0:register(t0,space2);
ByteAddressBuffer a1:register(t1,space2);
ByteAddressBuffer a2:register(t2,space2);
Texture2D<float4> a3:register(t3,space2);
Texture2D<float4> a4:register(t4,space2);
Texture2D<float4> a5:register(t5,space2);
Texture2DArray<float4> a6:register(t6,space2);
Texture3D<float4> a7:register(t7,space2);
Texture2D<float4> a8:register(t8,space2);
Texture2D<float4> a9:register(t9,space2);
Texture1D<float4> a10:register(t10,space2);
Texture3D<float4> a11:register(t11,space2);
Texture2D<float4> a12:register(t12,space2);
Texture3D<float4> a13:register(t13,space2);
Texture2D<float4> a14:register(t14,space2);
Texture3D<float4> a15:register(t15,space2);
Texture3D<float4> a16:register(t16,space2);
Buffer<float4> a17:register(t17,space2);
Texture2D<float4> a18:register(t18,space2);
Texture1D<float4> a19:register(t19,space2);
Buffer<float4> a20:register(t20,space2);
Texture1D<float4> a21:register(t21,space2);
Texture2D<float4> a22:register(t22,space2);
bool same(float4 x, float lane) { return all(x == lane + float4(1,31,61,91)); }
float4 main():SV_Target0 {
    const int3 uv = int3(0,0,0);
    const int4 xyz = int4(0,0,0,0);
    const int2 u = int2(0,0);
    bool ok = (packedShifts >> 24) == 0
        && same(asfloat(a0.Load4(packedShifts & 255)), 0)
        && same(asfloat(a1.Load4((packedShifts >> 8) & 255)), 1)
        && same(asfloat(a2.Load4((packedShifts >> 16) & 255)), 2)
        && same(a3.Load(uv), 3) && same(a4.Load(uv), 4) && same(a5.Load(uv), 5)
        && same(a6.Load(int4(0,0,1,0)), 6) && same(a7.Load(xyz), 7)
        && same(a8.Load(uv), 8) && same(a9.Load(uv), 9) && same(a10.Load(u), 10)
        && same(a11.Load(xyz), 11) && same(a12.Load(uv), 12) && same(a13.Load(xyz), 13)
        && same(a14.Load(uv), 14) && same(a15.Load(xyz), 15) && same(a16.Load(xyz), 16)
        && same(a17.Load(0), 17) && same(a18.Load(uv), 18) && same(a19.Load(u), 19)
        && same(a20.Load(0), 20) && same(a21.Load(u), 21) && same(a22.Load(uv), 22);
    return float4(red,green,blue,ok ? v.w : 79u)/255;
}"#;

pub(super) struct Views {
    good: GradeBundle,
    swapped: GradeBundle,
    _sources: Sources,
}

struct Sources {
    heap: Arc<HostHeap>,
    first: u32,
    _upload: ID3D12Resource,
    textures: Vec<ID3D12Resource>,
}

impl Drop for Sources {
    fn drop(&mut self) {
        self.heap.release(self.first, 23);
    }
}

impl Views {
    pub(super) fn lease(&self, swapped: bool) -> &GradeBundle {
        if swapped { &self.swapped } else { &self.good }
    }

    pub(super) fn new(h: &host::Host, list: &ID3D12GraphicsCommandList) -> Self {
        let heap = Arc::new(HostHeap::new(false, 64).expect("synthetic view heap"));
        let first = heap.dynamic(23).expect("synthetic singles");
        // Deliberately noncontiguous in register order. Multiplication by
        // seven is a permutation modulo 23, so none of the slots aliases.
        let mut slots = std::array::from_fn(|i| first + (7 * i as u32 + 5) % 23);
        let (upload, map) = h.upload_buffer(crate::hostmem::Pool::Diagnostics, 23 * 1024).unwrap();
        assert!(!map.is_null());
        let mut sources = Sources { heap: heap.clone(), first, _upload: upload, textures: vec![] };
        // SAFETY: fully mapped private upload. Each 1 KiB slice can hold
        // two independent 512-byte-aligned texture footprints.
        unsafe { map.write_bytes(0, 23 * 1024) };
        for (i, &slot) in slots.iter().enumerate() {
            let bias = [4, 8, 12].get(i).copied().unwrap_or(0);
            let base = i * 1024;
            let offset = base + if i == 6 { 512 } else { bias as usize };
            let value = [1, 31, 61, 91].map(|n| (n + i) as f32);
            // SAFETY: each write is dword aligned and fits in this slice.
            unsafe { map.add(offset).cast::<[f32; 4]>().write(value) };
            let (resource, desc) = if matches!(i, 0..=2 | 17 | 20) {
                (&sources._upload, buffer_view(base as u64, i < 3))
            } else {
                let (texture, desc) = texture_view(h, list, &sources._upload, base as u64, i);
                sources.textures.push(texture);
                (sources.textures.last().unwrap(), desc)
            };
            // SAFETY: one fresh allocated single per resource. The
            // upload, textures and both descriptor heaps outlive execution.
            unsafe { heap.grade_test_srv(slot, resource, &desc, bias) };
        }
        let bound = heap.heap.as_raw() as usize;
        // SAFETY: the single heap is retained through the final fence.
        unsafe { list.SetDescriptorHeaps(&[Some(heap.heap.clone())]) };
        let publish = |words| {
            // SAFETY: the complete immutable CPU publications above are
            // the synthetic draw's exact source slots in either order.
            let lease = unsafe { GradeBundle::publish(heap.clone(), bound, words) }.unwrap();
            assert_eq!(lease.shifts(), [4, 8, 12]);
            assert!(lease.first().abs_diff(first) >= 23);
            lease
        };
        let good = publish(slots);
        slots.swap(3, 4);
        let swapped = publish(slots);
        assert!(good.first().abs_diff(swapped.first()) >= 23);
        Self { good, swapped, _sources: sources }
    }
}

fn buffer_view(offset: u64, raw: bool) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: if raw { DXGI_FORMAT_R32_TYPELESS } else { DXGI_FORMAT_R32G32B32A32_FLOAT },
        ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Buffer: D3D12_BUFFER_SRV {
                FirstElement: offset / if raw { 4 } else { 16 },
                NumElements: if raw { 16 } else { 1 },
                Flags: if raw { D3D12_BUFFER_SRV_FLAG_RAW } else { D3D12_BUFFER_SRV_FLAG_NONE },
                StructureByteStride: 0,
            },
        },
    }
}

fn texture_view(
    h: &host::Host,
    list: &ID3D12GraphicsCommandList,
    upload: &ID3D12Resource,
    offset: u64,
    lane: usize,
) -> (ID3D12Resource, D3D12_SHADER_RESOURCE_VIEW_DESC) {
    let layers = if lane == 6 { 2 } else { 1 };
    let (dimension, view, data) = match lane {
        10 | 19 | 21 => (
            D3D12_RESOURCE_DIMENSION_TEXTURE1D,
            D3D12_SRV_DIMENSION_TEXTURE1D,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture1D: D3D12_TEX1D_SRV { MipLevels: 1, ..Default::default() },
            },
        ),
        6 => (
            D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            D3D12_SRV_DIMENSION_TEXTURE2DARRAY,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2DArray: D3D12_TEX2D_ARRAY_SRV { MipLevels: 1, ArraySize: 2, ..Default::default() },
            },
        ),
        7 | 11 | 13 | 15 | 16 => (
            D3D12_RESOURCE_DIMENSION_TEXTURE3D,
            D3D12_SRV_DIMENSION_TEXTURE3D,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture3D: D3D12_TEX3D_SRV { MipLevels: 1, ..Default::default() },
            },
        ),
        3 | 4 | 5 | 8 | 9 | 12 | 14 | 18 | 22 => (
            D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            D3D12_SRV_DIMENSION_TEXTURE2D,
            D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() },
            },
        ),
        _ => panic!("unexpected texture lane {lane}"),
    };
    let format = DXGI_FORMAT_R32G32B32A32_FLOAT;
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: one 1x1 texel per subresource, one mip, depth one. Only
    // the 2D array uses the second 512-byte-aligned upload footprint.
    unsafe {
        h.device.CreateCommittedResource(
            &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
            D3D12_HEAP_FLAG_NONE,
            &D3D12_RESOURCE_DESC {
                Dimension: dimension,
                Width: 1, Height: 1, DepthOrArraySize: layers,
                MipLevels: 1, Format: format,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                ..Default::default()
            },
            D3D12_RESOURCE_STATE_COPY_DEST, None, &mut texture,
        ).unwrap();
        let texture = texture.unwrap();
        for i in 0..u32::from(layers) {
            // Both locations borrow COM pointers retained in Sources.
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: i },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(upload),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: offset + u64::from(i) * 512,
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: format, Width: 1, Height: 1, Depth: 1, RowPitch: 256,
                        },
                    },
                },
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        }
        list.ResourceBarrier(&[host::transition(
            &texture, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        )]);
        (texture, D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: format,
            ViewDimension: view,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: data,
        })
    }
}
