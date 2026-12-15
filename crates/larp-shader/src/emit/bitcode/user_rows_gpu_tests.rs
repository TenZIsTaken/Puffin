//! Execute a known-answer workload through the production DXIL emitter,
//! relocation pass, cleanup and Windows driver without a game or swapchain.
//! Static and dynamic addressing are both exercised in compute shaders.
//! Pixel and mesh execution still need their own regression coverage.
use super::*;
use crate::emit::{HostShader, bitcode::Term, host::Host};
use std::mem::ManuallyDrop;
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::DXGI_SAMPLE_DESC};
use windows::core::Interface;

const SLOT: u8 = 94;
const SENTINEL: u32 = 0xc1a07000;
const DISPATCHES: usize = 32;
const LAYOUTS: &[(&[u32], Option<u32>)] = &[
    (&[8, 9, 14, 17, 18], Some(17)),
    (&[8, 9, 10, 13, 14, 17, 18], Some(17)),
    (&[4, 5, 6, 7, 12], None),
    (&[0, 15, 16, 31, 36, 41, 42, 59], None),
    (&[0, 3, 9, 12, 18, 19, 38, 54, 57], Some(54)),
];

fn generate(indices: &[u32], zero: Option<u32>, pack: bool) -> HostShader {
    let mut s = Shader::new(false);
    s.threads = Some([1, 1, 1]);
    let h = s.user_data_handle();
    let target = s.root_uav_handle(SLOT);
    let mut words = indices
        .iter()
        .map(|&old| {
            let mut u = word(old);
            if zero == Some(old) {
                u.root = RootType::Other(USER_ZERO);
            }
            u
        })
        .collect::<Vec<_>>();
    let z = zero.map(|i| read(&mut s, h, i, None));
    let mut payload = [s.m.i32(SENTINEL); 64];
    for (i, &old) in indices.iter().enumerate() {
        payload[i] = if Some(old) == zero {
            z.unwrap()
        } else {
            read(&mut s, h, old, z)
        };
    }
    // Read in a different order a second time. Old and new words cannot be
    // distinguished by comparing zero-filled padding alone.
    for (i, &old) in indices.iter().rev().enumerate() {
        payload[32 + i] = if Some(old) == zero {
            z.unwrap()
        } else {
            read(&mut s, h, old, z)
        };
    }
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(15);
    let align = s.m.i32(4);
    for (i, v) in payload.chunks_exact(4).enumerate() {
        let dst = s.m.i32(i as u32 * 16);
        s.op(
            s.entry,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            s.t.void,
            140,
            &[target, dst, undef, v[0], v[1], v[2], v[3], mask, align],
        );
    }
    s.m.terminate(s.entry, Term::Ret);
    s.user_data = if pack {
        s.m.pack_user_rows(h, z, &mut words)
            .expect("eligible diagnostic layout")
    } else {
        indices.last().unwrap() + 1
    };
    HostShader {
        stage: crate::HwStage::Cs,
        root_uavs: vec![SLOT],
        user_data: words,
        dxil: s.finish(),
        ..emit::host::stub_ps()
    }
}

fn buffer(device: &ID3D12Device, len: usize, readback: bool) -> ID3D12Resource {
    let heap = D3D12_HEAP_PROPERTIES {
        Type: if readback {
            D3D12_HEAP_TYPE_READBACK
        } else {
            D3D12_HEAP_TYPE_DEFAULT
        },
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: len as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: if readback {
            D3D12_RESOURCE_FLAG_NONE
        } else {
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS
        },
        ..Default::default()
    };
    let mut out = None;
    let state = if readback {
        D3D12_RESOURCE_STATE_COPY_DEST
    } else {
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS
    };
    // SAFETY: the heap, description and output pointer are valid through creation.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap()
    }
    out.unwrap()
}

fn inputs(turn: usize, old: u32, zero: Option<u32>) -> u32 {
    if Some(old) == zero {
        return 0;
    }
    // Alternate all-new words, partial updates and identical repeats.
    let epoch = turn / 4;
    let seed = (epoch as u32).wrapping_mul(0x9e3779b9) ^ old.wrapping_mul(0x211d7119) ^ 0xaaaaffff;
    if turn % 4 >= 2 && old % 3 == (epoch as u32) % 3 {
        !seed
    } else {
        seed
    }
}

struct Case {
    shader: HostShader,
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

#[test]
#[ignore = "one isolated D3D12 hardware correctness pass, no timing"]
fn sparse_and_packed_readback() {
    assert!(std::env::var_os("LARP_WARP").is_none());
    let sdk = emit::validator::Validator::default_path().expect("dxil.dll");
    let mut checker = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let host = Host::new().unwrap();
    let mut cases = Vec::new();
    for &(indices, zero) in LAYOUTS {
        for packed in [false, true] {
            let shader = generate(indices, zero, packed);
            checker.validate(&mut shader.dxil.clone()).unwrap();
            assert!(shader.user_data_dwords() <= 60);
            let (root, pipeline) = host.compute_pipeline(&shader).unwrap();
            cases.push(Case {
                shader,
                root,
                pipeline,
            });
        }
    }
    let device = &host.device;
    let rows = cases.len() * DISPATCHES;
    let bytes = rows * 256;
    let output = buffer(device, bytes, false);
    let back = buffer(device, bytes, true);
    // SAFETY: queue, allocator, list, every PSO and both buffers stay alive
    // through fence completion. Each root UAV covers its own 256-byte row.
    // The test shaders only access the current constants and those 64 words.
    unsafe {
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None::<&ID3D12PipelineState>,
            )
            .unwrap();
        let mut expected = Vec::with_capacity(rows);
        for (which, case) in cases.iter().enumerate() {
            let (indices, zero) = LAYOUTS[which / 2];
            list.SetPipelineState(&case.pipeline);
            list.SetComputeRootSignature(&case.root);
            let mut prior = vec![0; case.shader.user_data_dwords() as usize];
            for turn in 0..DISPATCHES {
                let mut constants = vec![0; prior.len()];
                for word in &case.shader.user_data {
                    constants[word.index as usize] = inputs(turn, word.dword - 7, zero);
                }
                let changed = |i: &usize| turn == 0 || constants[*i] != prior[*i];
                if let Some(first) = (0..constants.len()).find(changed) {
                    let end = (first..constants.len()).rfind(changed).unwrap() + 1;
                    list.SetComputeRoot32BitConstants(
                        0,
                        (end - first) as u32,
                        constants[first..end].as_ptr().cast(),
                        first as u32,
                    );
                }
                prior = constants;
                let address = output.GetGPUVirtualAddress() + (expected.len() * 256) as u64;
                list.SetComputeRootUnorderedAccessView(1, address);
                list.Dispatch(1, 1, 1);
                // The expected row uses original register indices only. It
                // does not read the compiler's layout, code or emitted ranges.
                let mut row = [SENTINEL; 64];
                for (i, &old) in indices.iter().enumerate() {
                    row[i] = inputs(turn, old, zero);
                    row[32 + indices.len() - 1 - i] = row[i];
                }
                expected.push(row);
            }
        }
        assert_eq!(expected.len(), rows);
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(output.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                    StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                }),
            },
        };
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        let trans = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
        drop(ManuallyDrop::into_inner(trans.pResource));
        list.CopyBufferRegion(&back, 0, &output, 0, bytes as u64);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let start = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(
                start.elapsed().as_secs() < 10,
                "no progress on diagnostic fence"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason().unwrap();
        let mut ptr = std::ptr::null_mut();
        let range = D3D12_RANGE {
            Begin: 0,
            End: bytes,
        };
        back.Map(0, Some(&range), Some(&mut ptr)).unwrap();
        assert!(!ptr.is_null());
        let result = std::slice::from_raw_parts(ptr.cast::<[u32; 64]>(), rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        for (i, (actual, truth)) in result.iter().zip(expected).enumerate() {
            assert_eq!(
                *actual,
                truth,
                "case {} turn {}",
                i / DISPATCHES,
                i % DISPATCHES
            );
        }
        eprintln!(
            "programs={} dispatches={rows} checked_words={}",
            cases.len(),
            rows * 64
        );
    }
}
