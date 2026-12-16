//! Rasterize one viewport per case. The independent native mesh program
//! comes from reference_mesh.hlsl, compiled by DXC outside the translator.
//! All three paths share a zero-output pixel shader and a white clear.
//! Tiling with integer boundaries makes the top-left edge rule exact.
use super::*;
use crate::emit::{
    self, HostShader, UserData,
    bitcode::{Attr, Cast},
    container::SigElement,
    host::Host,
    shader::{Mesh, Shader},
};
use crate::{HwStage, RootType};
use std::mem::ManuallyDrop;
use windows::Win32::{
    Foundation::RECT,
    Graphics::{
        Direct3D12::*,
        Dxgi::Common::{DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_SAMPLE_DESC},
    },
};
use windows::core::Interface;

const WIDTH: usize = 32;
const HEIGHT: usize = 16;
const PITCH: usize = WIDTH * 16;
const CASES: &[[u32; 4]] = &[
    [0, 255, 255, 0],
    [1, 1, 0, 0],
    [1, 1, 1, 0],
    [3, 7, 2, 0],
    [5, 0, 31, 0],
    [7, 255, 0, 0],
    [8, 0, 0, 0],
    [8, 255, 255, 0],
    [8, 85, 170, 0],
    [8, 150, 90, 0],
    [9, 170, 85, 0],
    [u32::MAX, 204, 102, 0],
];

fn shape(dxil: Vec<u8>) -> HostShader {
    HostShader {
        stage: HwStage::Ms,
        user_data: (0..3)
            .map(|index| UserData {
                index,
                slot: 0,
                root: RootType::Constants,
                dword: index,
            })
            .collect(),
        dxil,
        ..emit::host::stub_ps()
    }
}

fn emitted(merged: bool) -> HostShader {
    let mut s = Shader::new(false);
    s.mesh = Some(Mesh {
        max_vertices: 32,
        max_primitives: 8,
        topology: 2,
    });
    s.threads = Some([32, 1, 1]);
    s.outputs.push(SigElement {
        name: "SV_Position".into(),
        index: 0,
        kind: 3,
        comp: 9,
        interp: 0,
        row: Some(0),
        col: 0,
        cols: 4,
        usage: 15,
        half: false,
    });
    let b = s.entry;
    let tid = s.op(
        b,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    s.user_data = 3;
    let h = s.user_data_handle();
    let z = s.m.i32(0);
    let one = s.m.i32(1);
    let two = s.m.i32(2);
    let three = s.m.i32(3);
    let row = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, z],
    );
    let raw = s.m.extract(b, row, 0);
    let first = s.m.extract(b, row, 1);
    let second = s.m.extract(b, row, 2);
    let max = s.m.i32(8);
    let vertices = s.m.i32(32);
    let inside = s.m.cmp(b, pred::IULT, raw, max);
    let p = s.m.select(b, inside, raw, max);
    s.op(
        b,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[vertices, p],
    );

    let mut head = b;
    for (mask, shift) in [(None, 0), (Some(first), 0), (Some(second), 1)] {
        let test = s.m.cmp(head, pred::IULT, tid, p);
        let condition = if let Some(bits) = mask {
            let bit = s.m.bin(head, Bin::Shl, one, tid);
            let hit = s.m.bin(head, Bin::And, bits, bit);
            let yes = s.m.cmp(head, pred::NE, hit, z);
            s.m.bin(head, Bin::And, yes, test)
        } else {
            test
        };
        let yes = s.m.new_block();
        let next = s.m.new_block();
        s.m.terminate(head, Term::CondBr(condition, yes, next));
        let mut args = [tid, z, z, z];
        if mask.is_some() {
            let offset = s.m.bin(yes, Bin::Shl, tid, two);
            for (i, v) in args[1..].iter_mut().enumerate() {
                let corner = s.m.i32(i as u32 + shift);
                *v = s.m.bin(yes, Bin::Add, offset, corner);
            }
        }
        s.op(yes, "emitIndices", Attr::NoUnwind, s.t.void, 169, &args);
        s.m.terminate(yes, Term::Br(next));
        head = next;
    }
    let tile = s.m.bin(head, Bin::LShr, tid, two);
    let tile_x = s.m.bin(head, Bin::And, tile, three);
    let tile_y = s.m.bin(head, Bin::LShr, tile, two);
    let dx = s.m.bin(head, Bin::And, tid, one);
    let hi = s.m.bin(head, Bin::LShr, tid, one);
    let dy = s.m.bin(head, Bin::And, hi, one);
    let grid_x = s.m.bin(head, Bin::Add, tile_x, dx);
    let grid_y = s.m.bin(head, Bin::Add, tile_y, dy);
    let x = s.m.cast(head, Cast::UiToFp, grid_x, s.t.f32);
    let y = s.m.cast(head, Cast::UiToFp, grid_y, s.t.f32);
    let half = s.m.f32(0.5f32.to_bits());
    let unit = s.m.f32(1.0f32.to_bits());
    let x = s.m.bin(head, Bin::Mul, x, half);
    let x = s.m.bin(head, Bin::Sub, x, unit);
    let y = s.m.bin(head, Bin::Sub, unit, y);
    for (i, v) in [x, y, half, unit].into_iter().enumerate() {
        let column = s.m.i8(i as u8);
        s.op(
            head,
            "storeVertexOutput.f32",
            Attr::NoUnwind,
            s.t.void,
            171,
            &[z, z, column, v, tid],
        );
    }
    s.m.terminate(head, Term::Ret);
    if merged {
        assert!(s.m.final_mesh_indices(b, tid, p, 32));
    }
    shape(s.finish())
}

fn pixel(case: &[u32; 4], x: usize, y: usize) -> [u32; 4] {
    let tile = y / 8 * 4 + x / 8;
    let upper = x % 8 + y % 8 < 7;
    let bit = 1u32 << tile;
    let painted = tile < case[0] as usize
        && if case[2] & bit != 0 {
            !upper
        } else {
            case[1] & bit != 0 && upper
        };
    if painted { [0; 4] } else { [1f32.to_bits(); 4] }
}

fn resource(device: &ID3D12Device, rows: usize, back: bool) -> ID3D12Resource {
    let kind = if back {
        D3D12_HEAP_TYPE_READBACK
    } else {
        D3D12_HEAP_TYPE_DEFAULT
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: kind,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let mut desc = D3D12_RESOURCE_DESC {
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    let state = if back {
        desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        desc.Width = (PITCH * rows) as u64;
        desc.Height = 1;
        desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        D3D12_RESOURCE_STATE_COPY_DEST
    } else {
        desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        desc.Width = WIDTH as u64;
        desc.Height = rows as u32;
        desc.Format = DXGI_FORMAT_R32G32B32A32_FLOAT;
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        D3D12_RESOURCE_STATE_RENDER_TARGET
    };
    let mut out = None;
    // SAFETY: Both descriptors and the output location live through the synchronous call.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap();
    }
    out.unwrap()
}

#[test]
#[ignore = "isolated D3D12 mesh coverage against DXC output, no timing"]
fn native_mesh_coverage() {
    assert!(std::env::var_os("LARP_WARP").is_none());
    let path = std::env::var_os("LARP_TEST_NATIVE_MESH").unwrap();
    let sdk = emit::validator::Validator::default_path().unwrap();
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let host = Host::new().unwrap();
    let ps = emit::host::stub_ps();
    let mut variants = Vec::new();
    for (arm, ms) in [
        shape(std::fs::read(path).unwrap()),
        emitted(false),
        emitted(true),
    ]
    .into_iter()
    .enumerate()
    {
        validator
            .validate(&mut ms.dxil.clone())
            .unwrap_or_else(|e| panic!("variant {arm} validation {e}"));
        variants.push(
            host.mesh_pipeline(&ms, &ps)
                .unwrap_or_else(|e| panic!("variant {arm} pipeline {e}")),
        );
    }
    let device = &host.device;
    let rows = HEIGHT * CASES.len() * variants.len();
    let image = resource(device, rows, false);
    let back = resource(device, rows, true);
    // SAFETY: one command list with nonoverlapping viewports and a single
    // render target. All objects survive execution, fence and readback. The
    // row pitch is 512 bytes and each b0 block is exactly four words.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let rtv = heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&image, None, rtv);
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
        let list: ID3D12GraphicsCommandList6 = device
            .CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None::<&ID3D12PipelineState>,
            )
            .unwrap();
        list.ClearRenderTargetView(rtv, &[1.; 4], None);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetScissorRects(&[RECT {
            left: 0,
            top: 0,
            right: WIDTH as i32,
            bottom: rows as i32,
        }]);
        for (i, (root, pso)) in variants.iter().enumerate() {
            list.SetGraphicsRootSignature(root);
            list.SetPipelineState(pso);
            for (case, input) in CASES.iter().enumerate() {
                let top = (i * CASES.len() + case) * HEIGHT;
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: 0.,
                    TopLeftY: top as f32,
                    Width: WIDTH as f32,
                    Height: HEIGHT as f32,
                    MinDepth: 0.,
                    MaxDepth: 1.,
                }]);
                list.SetGraphicsRoot32BitConstants(0, 4, input.as_ptr().cast(), 0);
                list.DispatchMesh(1, 1, 1);
            }
        }
        let barrier = D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
            Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
            Anonymous: D3D12_RESOURCE_BARRIER_0 {
                Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                    pResource: ManuallyDrop::new(Some(image.clone())),
                    Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                    StateBefore: D3D12_RESOURCE_STATE_RENDER_TARGET,
                    StateAfter: D3D12_RESOURCE_STATE_COPY_SOURCE,
                }),
            },
        };
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        let transition = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
        drop(ManuallyDrop::into_inner(transition.pResource));
        let src = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(image.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        let dst = D3D12_TEXTURE_COPY_LOCATION {
            pResource: ManuallyDrop::new(Some(back.clone())),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                        Width: WIDTH as u32,
                        Height: rows as u32,
                        Depth: 1,
                        RowPitch: PITCH as u32,
                    },
                },
            },
        };
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        drop(ManuallyDrop::into_inner(src.pResource));
        drop(ManuallyDrop::into_inner(dst.pResource));
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let start = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(start.elapsed().as_secs() < 10, "mesh fence stalled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason().unwrap();
        let mut ptr = std::ptr::null_mut();
        back.Map(
            0,
            Some(&D3D12_RANGE {
                Begin: 0,
                End: rows * PITCH,
            }),
            Some(&mut ptr),
        )
        .unwrap();
        assert!(!ptr.is_null());
        let pixels = std::slice::from_raw_parts(ptr.cast::<[u32; 4]>(), WIDTH * rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        for (arm, picture) in pixels
            .chunks_exact(WIDTH * HEIGHT * CASES.len())
            .enumerate()
        {
            for (n, &value) in picture.iter().enumerate() {
                let case = n / (WIDTH * HEIGHT);
                let (x, y) = (n % WIDTH, n / WIDTH % HEIGHT);
                assert_eq!(
                    value,
                    pixel(&CASES[case], x, y),
                    "arm {arm} case {case} x {x} y {y}"
                );
            }
        }
        eprintln!(
            "programs={} cases={} pixels={} channels={}",
            variants.len(),
            CASES.len(),
            pixels.len(),
            pixels.len() * 4
        );
    }
}
