use super::*;
use crate::cardzones::{OnList, close_on, marked, stamps_for};
use windows::core::{Interface, s};

#[test]
fn every_prefix_resolves_exactly_the_finished_slots() {
    for first in 0..STEP {
        let plan = Plan { first };
        let mut used = 0;
        for mark in 0..4095 {
            assert_eq!(plan.count(mark), used);
            if let Some(slot) = plan.slot(mark) {
                assert_eq!(slot, used);
                assert_eq!(mark, first + STEP * slot);
                used += 1;
            }
        }
        assert_eq!(plan.count(4095), used);
        assert!(used <= 4095_u32.div_ceil(STEP));
    }
}

#[test]
fn each_sample_is_counted_once_and_mesh_coverage_is_explicit() {
    let mut totals = Totals::default();
    let basic = D3D12_QUERY_DATA_PIPELINE_STATISTICS {
        PSInvocations: 57,
        VSInvocations: 8,
        ..Default::default()
    };
    let ext = D3D12_QUERY_DATA_PIPELINE_STATISTICS1 {
        MSInvocations: 14,
        MSPrimitives: 70,
        ASInvocations: 3,
        ..Default::default()
    };
    totals.record("draws: mesh 12 + pixel 99", 0, basic, Some(ext));
    totals.record("draws: vertex 34 + pixel 99", 55, basic, None);
    totals.record(
        "compute 55",
        40,
        D3D12_QUERY_DATA_PIPELINE_STATISTICS {
            CSInvocations: 8,
            ..Default::default()
        },
        None,
    );
    assert_eq!(totals.samples.len(), 2);
    let draw = &totals.samples["pixel 99"];
    assert_eq!((draw.count, draw.ticks, draw.ps, draw.vs), (2, 55, 114, 16));
    assert_eq!(
        (
            draw.mesh_count,
            draw.amplification,
            draw.mesh,
            draw.primitives
        ),
        (1, 3, 14, 70)
    );
    assert_eq!(totals.samples["compute 55"].cs, 8);
}

#[test]
#[ignore = "requires native D3D12 hardware and LARP_CARD_TIMES=stats"]
fn direct_dispatch_matches_invocation_count() -> windows::core::Result<()> {
    use crate::host;
    use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
    use windows::Win32::Graphics::Dxgi::*;

    assert!(requested(), "run with LARP_CARD_TIMES=stats");
    const N: u32 = 2 * STEP;
    const THREADS: u32 = 64;
    const PITCH: u64 = N as u64 * THREADS as u64 * 4;
    // SAFETY: every referenced object lives through the blocking fence wait.
    // Each dispatch writes an independent range of a sufficiently large UAV.
    unsafe {
        let factory = CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0))?;
        let adapter: IDXGIAdapter1 =
            factory.EnumAdapterByGpuPreference(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)?;
        let desc = adapter.GetDesc1()?;
        assert_eq!(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32, 0);
        let mut device = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device)?;
        let device: ID3D12Device = device.unwrap();
        let mesh = mesh_supported(&device);
        eprintln!(
            "adapter={} mesh_supported={mesh}",
            String::from_utf16_lossy(&desc.Description).trim_end_matches('\0')
        );

        let root = host::root_signature_from_params(
            &device,
            &[host::root_param_descriptor(
                D3D12_ROOT_PARAMETER_TYPE_UAV,
                0,
            )],
        )?;
        let code = host::compile(
            "RWByteAddressBuffer outData : register(u0);
             [numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
                 outData.Store(id.x * 4, id.x);
             }",
            s!("main"),
            s!("cs_5_1"),
        )?;
        let pso: ID3D12PipelineState =
            device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: code.as_ptr().cast(),
                    BytecodeLength: code.len(),
                },
                ..Default::default()
            })?;
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: kind,
            ..Default::default()
        })?;
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE)?;
        for extended in [false, true] {
            if extended && !mesh {
                continue;
            }
            let allocator: ID3D12CommandAllocator = device.CreateCommandAllocator(kind)?;
            let list: ID3D12GraphicsCommandList =
                device.CreateCommandList(0, kind, &allocator, &pso)?;
            assert!(enabled_for(&list));
            let mut output: Option<ID3D12Resource> = None;
            device.CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_DEFAULT,
                    ..Default::default()
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                    ..crate::poolheap::buffer_desc(PITCH * u64::from(N))
                },
                D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                None,
                &mut output,
            )?;
            let output = output.unwrap();
            list.SetComputeRootSignature(&root);
            let zones = OnList::default();
            let stats = Sampler::make(&device, N, extended).expect("pipeline counter heap");
            zones.marks().stamps =
                Some(stamps_for(&device, N + 2, Some(stats)).expect("timestamp heap"));
            for i in 0..N {
                marked(
                    &list,
                    &zones,
                    u64::from(i + 1),
                    None,
                    format!("dispatch {i}").into(),
                );
                list.SetComputeRootUnorderedAccessView(
                    0,
                    output.GetGPUVirtualAddress() + PITCH * u64::from(i),
                );
                list.Dispatch(i + 1, 1, 1);
            }
            close_on(&list, &zones);
            list.Close()?;
            queue.ExecuteCommandLists(&[Some(list.cast()?)]);
            let value = u64::from(extended) + 1;
            queue.Signal(&fence, value)?;
            fence.SetEventOnCompletion(value, Default::default())?;
            assert_eq!(fence.GetCompletedValue(), value, "device removed");

            let m = zones.marks();
            assert_eq!(m.closed, N as usize + 1);
            let stamps = m.stamps.as_ref().unwrap();
            let times = std::slice::from_raw_parts(stamps.at, m.closed);
            assert!(times.windows(2).all(|pair| pair[1] >= pair[0]));
            let stats = stamps.statistics.as_ref().unwrap();
            let mut totals = Totals::default();
            stats.read(
                stamps.at.add(stamps.count as usize * 2),
                &m.marks,
                times,
                &mut totals,
            );
            assert_eq!(totals.samples.len(), 2);
            for i in [stats.plan.first, stats.plan.first + STEP] {
                let sample = &totals.samples[&format!("dispatch {i}")];
                assert_eq!(sample.mesh_count, u64::from(extended));
                assert_eq!(sample.cs, u64::from((i + 1) * THREADS));
                assert_eq!(sample.ticks, times[i as usize + 1] - times[i as usize]);
                eprintln!(
                    "extended={extended} mark={i} cs={} ticks={}",
                    sample.cs, sample.ticks
                );
            }
        }
    }
    Ok(())
}
