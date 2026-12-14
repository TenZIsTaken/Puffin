//! Synthetic D3DMetal checks. The placed-buffer test is adapted from
//! mathiash98/vodka-macos f1fa732 (GPL-3.0).

use super::*;
use std::time::{Duration, Instant};

#[test]
#[ignore = "requires D3DMetal on Apple silicon with DXR enabled"]
fn translated_device_capabilities() {
    assert!(larp_core::host::on_macos());
    // The production selector already requires FL 12.0, SM 6.6, Device10,
    // CommandList7 and enhanced barriers. Query the remaining features here.
    let host = offline_host().expect("D3D12");
    assert!(!larp_shader::emit::host_nvidia());
    assert!(!larp_shader::emit::host_is_amd());
    assert_eq!(host.adapter_memory(), 0, "no separate VRAM pool");
    let mut binding = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
    let mut wave = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
    let mut ray = D3D12_FEATURE_DATA_D3D12_OPTIONS5::default();
    let mut mesh = D3D12_FEATURE_DATA_D3D12_OPTIONS7::default();
    for (feature, ptr, size) in [
        (D3D12_FEATURE_D3D12_OPTIONS, (&raw mut binding).cast(), size_of_val(&binding)),
        (D3D12_FEATURE_D3D12_OPTIONS1, (&raw mut wave).cast(), size_of_val(&wave)),
        (D3D12_FEATURE_D3D12_OPTIONS5, (&raw mut ray).cast(), size_of_val(&ray)),
        (D3D12_FEATURE_D3D12_OPTIONS7, (&raw mut mesh).cast(), size_of_val(&mesh)),
    ] {
        // SAFETY: each feature has a live matching output and byte count.
        unsafe { host.device.CheckFeatureSupport(feature, ptr, size as u32) }.unwrap();
    }
    eprintln!(
        "D3DMetal binding tier {}, wave lanes {}–{}, mesh tier {}, DXR tier {}",
        binding.ResourceBindingTier.0,
        wave.WaveLaneCountMin,
        wave.WaveLaneCountMax,
        mesh.MeshShaderTier.0,
        ray.RaytracingTier.0,
    );
    assert_eq!(binding.ResourceBindingTier, D3D12_RESOURCE_BINDING_TIER_3);
    assert!(wave.WaveOps.as_bool() && (wave.WaveLaneCountMin..=wave.WaveLaneCountMax).contains(&32));
    assert!(mesh.MeshShaderTier.0 >= D3D12_MESH_SHADER_TIER_1.0);
    assert!(ray.RaytracingTier.0 >= D3D12_RAYTRACING_TIER_1_1.0);
}

fn read_result(host: &Host, list: &HostList, result: &ID3D12Resource, len: usize) -> Vec<u8> {
    list.note_gpu_work();
    list.close();
    // SAFETY: the callers retain each resource and its mapping until
    // completion. The readback range is the size of the result buffer.
    unsafe {
        let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        host.run_own(&list.list, &fence, 1).unwrap();
        let start = Instant::now();
        while fence.GetCompletedValue() == 0 {
            assert!(start.elapsed() < Duration::from_secs(15), "D3DMetal copy timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(fence.GetCompletedValue(), 1, "device removed during copy");
        let mut ptr = std::ptr::null_mut();
        result.Map(0, None, Some(&mut ptr)).unwrap();
        assert!(!ptr.is_null());
        let bytes = std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec();
        result.Unmap(0, Some(&D3D12_RANGE::default()));
        bytes
    }
}

#[test]
#[ignore = "requires D3DMetal on Apple silicon"]
fn clears_all_indirect_budget_words() {
    assert!(larp_core::host::on_macos());
    let host = host().expect("D3D12");
    let list = host.new_list().unwrap();
    let card = list.make_card_budget().unwrap();
    let (seed, ptr) = host.upload_buffer(Pool::Bind, BUDGET_BYTES).unwrap();
    assert!(!ptr.is_null());
    let result = host.read_back_buffer(Pool::ReadBack, 2 * BUDGET_BYTES).unwrap();
    // SAFETY: seed is mapped and idle. Record a nonzero reference before
    // exercising the production reset, which expects the COMMON state.
    unsafe {
        ptr.write_bytes(0x5a, BUDGET_BYTES as usize);
        let barrier = |from, to| list.list.ResourceBarrier(&[transition(&card, from, to)]);
        barrier(D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST);
        list.list.CopyBufferRegion(&card, 0, &seed, 0, BUDGET_BYTES);
        barrier(D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list.list.CopyBufferRegion(&result, 0, &card, 0, BUDGET_BYTES);
        barrier(D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        list.zero_card_budget(&card);
        barrier(D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        list.list.CopyBufferRegion(&result, BUDGET_BYTES, &card, 0, BUDGET_BYTES);
    }
    let data = read_result(host, &list, &result, 2 * BUDGET_BYTES as usize);
    let (before, after) = data.split_at(BUDGET_BYTES as usize);
    assert!(before.iter().all(|&v| v == 0x5a), "could not seed counters");
    assert!(after.iter().all(|&v| v == 0), "stale counters after reset");
}

#[test]
#[ignore = "requires D3DMetal on Apple silicon"]
fn shared_upload_round_trip() {
    assert!(larp_core::host::on_macos());
    let host = host().expect("D3D12");
    let list = host.new_list().unwrap();
    const STRIPE: u64 = 65536;
    let (_owner, heap, map) = host.uav_buffer_in_mapped_heap(Pool::FedHeap, 2 * STRIPE, 0).unwrap();
    let view = host.uav_buffer_from(&heap, STRIPE, STRIPE).unwrap();
    let (object, bytes) = host.shared_buffer(Pool::Copies, STRIPE).unwrap();
    assert!(!bytes.is_null());
    let result = host.read_back_buffer(Pool::ReadBack, 2 * STRIPE).unwrap();
    let pattern: Vec<_> = (0..STRIPE).map(|i| (i ^ (i >> 8)) as u8).collect();
    // SAFETY: both mappings are live and idle. Only the offset view of
    // the placed heap is submitted. All buffers outlive the copy fence.
    unsafe {
        std::ptr::copy_nonoverlapping(pattern.as_ptr(), map.add(STRIPE as usize), pattern.len());
        bytes.write_bytes(0x53, STRIPE as usize);
        list.list.CopyBufferRegion(&result, 0, &view, 0, STRIPE);
        list.list.CopyBufferRegion(&result, STRIPE, &object, 0, STRIPE);
    }
    let data = read_result(host, &list, &result, 2 * STRIPE as usize);
    assert!(data[..pattern.len()] == pattern, "placed subrange");
    assert!(data[pattern.len()..].iter().all(|&v| v == 0x53), "object");
}

#[test]
#[ignore = "requires D3DMetal on Apple silicon"]
fn sdr_scene_lifts_a_small_dip_but_preserves_lines_contrast_and_alpha() {
    let host = host().expect("D3D12");
    let list = host.new_list().unwrap();
    const PITCH: usize = 256;
    const W: usize = 24;
    const H: usize = 8;
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: W as u64,
        Height: H as u32,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    };
    let pass = crate::planes::scene_pass(&host.device, &desc, format).expect("SDR scene pipeline");
    let (upload, ptr) = host.upload_buffer(Pool::Bind, (PITCH * H) as u64).unwrap();
    let result = host.read_back_buffer(Pool::ReadBack, (PITCH * H) as u64).unwrap();
    let pixel = |x, y| match (x, y) {
        (4..=5, 3..=4) => 150u8, // Mild 2x2 speckle.
        (7, 3..=4) => 150,       // Another dip inside the first one's sampling ring.
        (12..=13, 3..=4) => 0,   // Strong contrast.
        (19, _) => 150,          // Continuous fine line.
        _ => 180,
    };
    // SAFETY: the aligned footprint spans the two mapped buffers. The
    // texture descriptors and the buffers are live through the readback.
    unsafe {
        let make_texture = |flags, state| {
            let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
            let mut tex: Option<ID3D12Resource> = None;
            host.device
                .CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &D3D12_RESOURCE_DESC { Flags: flags, ..desc },
                    state,
                    None,
                    &mut tex,
                )
                .unwrap();
            tex.unwrap()
        };
        let tex_loc = |tex: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(tex),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        let buf_loc = |buf: &ID3D12Resource| D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buf),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: format,
                        Width: W as u32,
                        Height: H as u32,
                        Depth: 1,
                        RowPitch: PITCH as u32,
                    },
                },
            },
        };
        let scene = make_texture(D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST);
        let back = make_texture(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_STATE_RENDER_TARGET);
        assert!(!ptr.is_null());
        for y in 0..H {
            for x in 0..W {
                let c = pixel(x, y);
                ptr.add(PITCH * y + 4 * x).cast::<[u8; 4]>().write([c, c, c, 92]);
            }
        }
        list.list.CopyTextureRegion(&tex_loc(&scene), 0, 0, 0, &buf_loc(&upload), None);
        list.list.ResourceBarrier(&[transition(
            &scene,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
        )]);
        pass.record(host, &list.list, &back, [W as u32, H as u32], &scene, format);
        list.list.ResourceBarrier(&[transition(
            &back,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.list.CopyTextureRegion(&buf_loc(&result), 0, 0, 0, &tex_loc(&back), None);
        let data = read_result(host, &list, &result, PITCH * H);
        for y in 0..H {
            for x in 0..W {
                let at = PITCH * y + 4 * x;
                let c = data[at];
                match (x, y) {
                    (4, 3..=4) => assert_eq!(c, 179, "isolated spot at {x},{y}"),
                    (5 | 7, 3..=4) => assert_eq!(c, 175, "neighboring spots at {x},{y}"),
                    _ => assert_eq!(c, pixel(x, y), "detail at {x},{y}"),
                }
                assert_eq!(data[at..at + 4], [c, c, c, 92], "RGBA at {x},{y}");
            }
        }
    }
}

#[test]
#[ignore = "requires D3DMetal on Apple silicon"]
fn early_twelve_byte_views_read_the_original_elements() {
    assert!(larp_core::host::on_macos());
    let host = host().expect("D3D12");
    let list = host.new_list().unwrap();
    let device = &host.device;
    const PREFIX: u64 = 2 * 65536;
    // Cover both dword shifts and the two offsets that produced null SRVs.
    let offsets = [4u64, 32, 81056, 84896];
    let (_primary, heap, mapped) = host.uav_buffer_in_mapped_heap(Pool::FedHeap, PREFIX, PREFIX).unwrap();
    let out = host.uav_buffer(Pool::Bind, 64).unwrap();
    let readback = host.read_back_buffer(Pool::ReadBack, 64).unwrap();
    let shader = compile(
        "Buffer<float3> src : register(t0); RWByteAddressBuffer dst : register(u0);
         cbuffer Args : register(b0) { uint at; };
         [numthreads(1,1,1)] void main(){ dst.Store3(at, asuint(src[0])); }",
        windows::core::s!("main"),
        windows::core::s!("cs_5_1"),
    )
    .unwrap();
    let range =
        D3D12_DESCRIPTOR_RANGE { RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV, NumDescriptors: 1, ..Default::default() };
    let table = D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: 1, pDescriptorRanges: &range },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let root = root_signature_from_params(
        device,
        &[table, root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0), root_param_constants(0, 1)],
    )
    .unwrap();
    let mut views = Vec::new();
    // SAFETY: each descriptor has its own slot. Only the read-only aliases
    // reach the GPU, after all CPU writes. All resources outlive the fence.
    unsafe {
        let pso: ID3D12PipelineState = device
            .CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE { pShaderBytecode: shader.as_ptr().cast(), BytecodeLength: shader.len() },
                ..Default::default()
            })
            .unwrap();
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        let descriptors: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: offsets.len() as u32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                ..Default::default()
            })
            .unwrap();
        let step = device.GetDescriptorHandleIncrementSize(kind);
        let mut cpu = descriptors.GetCPUDescriptorHandleForHeapStart();
        let mut gpu = descriptors.GetGPUDescriptorHandleForHeapStart();
        list.list.SetDescriptorHeaps(&[Some(descriptors.clone())]);
        list.list.SetComputeRootSignature(&root);
        list.list.SetPipelineState(&pso);
        list.list.ResourceBarrier(&[transition(
            &out,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        list.list.SetComputeRootUnorderedAccessView(1, out.GetGPUVirtualAddress());
        for (i, &offset) in offsets.iter().enumerate() {
            let (from, at, bytes) = crate::shadow::grid_alias(PREFIX, PREFIX, offset, 12).unwrap();
            let view = host.uav_buffer_from(&heap, from, bytes).unwrap();
            mapped.add(offset as usize).cast::<[f32; 3]>().write([i as f32 + 1.0, 9.5, -4.25]);
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV { FirstElement: at / 12, NumElements: 1, ..Default::default() },
                },
            };
            device.CreateShaderResourceView(&view, Some(&desc), cpu);
            list.list.SetComputeRootDescriptorTable(0, gpu);
            list.list.SetComputeRoot32BitConstant(2, 16 * i as u32, 0);
            list.list.Dispatch(1, 1, 1);
            views.push(view);
            cpu.ptr += step as usize;
            gpu.ptr += u64::from(step);
        }
        list.list.ResourceBarrier(&[transition(
            &out,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
        list.list.CopyBufferRegion(&readback, 0, &out, 0, 64);
        let data = read_result(host, &list, &readback, 64);
        for (i, &offset) in offsets.iter().enumerate() {
            let got = data.as_ptr().add(i * 16).cast::<[f32; 3]>().read_unaligned();
            assert_eq!(got, [i as f32 + 1.0, 9.5, -4.25], "offset {offset}");
        }
    }
}
