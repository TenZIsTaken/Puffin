//! Single-group draws of a full-width triangle, with no title resources.
//! Every mesh word crosses a flat UINT4 varying. The pixel shader writes a
//! separate uint4 for each mesh or pixel row. No timing and no live renderer.
use super::*;
#[path = "packet_fed_gpu_tests.rs"]
mod fed;
use crate::emit::{
    bitcode::{Cast, Term, pred},
    container::SigElement,
    host::Host,
    shader::Mesh,
};
use std::mem::ManuallyDrop;
use windows::Win32::{
    Foundation::RECT,
    Graphics::{
        Direct3D::ID3DBlob,
        Direct3D12::*,
        Dxgi::{
            Common::*, CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
        },
    },
};
use windows::core::Interface;

#[path = "packet_stale_tests.rs"]
mod stale;

#[path = "opt/packet_relative_gpu_tests.rs"]
mod relative;

const WIDTHS: [(usize, usize); 7] = [(12, 8), (8, 12), (4, 16), (8, 4), (8, 8), (8, 16), (28, 36)];
const TURNS: usize = 8;
const PITCH: usize = 256;
const PIXELS: usize = 16;
const UNREAD: u32 = 0x59c2_734a;
type Row = [u32; 64];

fn signature(
    name: &str,
    kind: u8,
    index: u32,
    row: u32,
    interp: u8,
    usage: u8,
    comp: u8,
) -> SigElement {
    SigElement {
        name: name.into(),
        index,
        kind,
        comp,
        interp,
        row: Some(row),
        col: 0,
        cols: 4,
        usage,
        half: false,
    }
}

fn varying(row: u32, pixel: bool) -> SigElement {
    signature("TEXCOORD", 0, row, row + 1, u8::from(pixel), 15, 5)
}

fn values(s: &mut Shader, n: usize, observe_zero: bool) -> (Vec<UserData>, Vec<V>) {
    assert!(n >= 4 && n % 4 == 0);
    let at = if s.pixel { 1 } else { n - 1 };
    s.user_data = n as u32;
    let h = [s.user_data_handle(), s.user_data_handle()];
    let z = h.map(|a| read(s, a, at as u32, None));
    let mut words = Vec::new();
    let mut values = Vec::new();
    for j in 0..n {
        let i = j as u32;
        if j == 2 {
            // Sparse data gap. A poison word lives here in the actual record.
            values.push(s.m.i32(UNREAD));
        } else if j == at {
            words.push(word(i, RootType::Other(USER_ZERO)));
            values.push(if observe_zero { z[0] } else { s.m.i32(UNREAD) });
        } else {
            words.push(UserData {
                dword: i,
                ..word(i, RootType::Constants)
            });
            values.push(read(s, h[j % 2], i, Some(z[j % 2])));
        }
    }
    (words, values)
}

fn mesh(n: usize, observe_zero: bool) -> Vec<u8> {
    mesh_with(n, |s| values(s, n, observe_zero))
}

fn mesh_with(n: usize, input: impl FnOnce(&mut Shader) -> (Vec<UserData>, Vec<V>)) -> Vec<u8> {
    let mut s = Shader::new(false);
    s.mesh = Some(Mesh {
        max_vertices: 3,
        max_primitives: 1,
        topology: 2,
    });
    s.threads = Some([32, 1, 1]);
    s.outputs.push(signature("SV_Position", 3, 0, 0, 0, 15, 9));
    s.outputs
        .extend((0..n as u32 / 4).map(|i| varying(i, false)));
    let b = s.entry;
    let (words, payload) = input(&mut s);
    let lane = s.op(
        b,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    let [zero, one, two, three] = [0, 1, 2, 3].map(|i| s.m.i32(i));
    s.op(
        b,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[three, one],
    );
    let [indices, vertices, write, end] = std::array::from_fn(|_| s.m.new_block());
    let root = s.m.cmp(b, pred::EQ, lane, zero);
    s.m.terminate(b, Term::CondBr(root, indices, vertices));
    s.op(
        indices,
        "emitIndices",
        Attr::NoUnwind,
        s.t.void,
        169,
        &[zero, zero, one, two],
    );
    s.m.terminate(indices, Term::Br(vertices));
    let valid = s.m.cmp(vertices, pred::IULT, lane, three);
    s.m.terminate(vertices, Term::CondBr(valid, write, end));
    let [low, high, depth, w] = [-1f32, 3., 0.5, 1.].map(|f| s.m.f32(f.to_bits()));
    let [x, y] = [one, two].map(|which| {
        let yes = s.m.cmp(write, pred::EQ, lane, which);
        s.m.select(write, yes, high, low)
    });
    for (i, v) in [x, y, depth, w].into_iter().enumerate() {
        let col = s.m.i8(i as u8);
        s.op(
            write,
            "storeVertexOutput.f32",
            Attr::NoUnwind,
            s.t.void,
            171,
            &[zero, zero, col, v, lane],
        );
    }
    for (i, v) in payload.into_iter().enumerate() {
        let row = s.m.i32(1 + i as u32 / 4);
        let col = s.m.i8((i % 4) as u8);
        s.op(
            write,
            "storeVertexOutput.i32",
            Attr::NoUnwind,
            s.t.void,
            171,
            &[row, zero, col, v, lane],
        );
    }
    s.m.terminate(write, Term::Br(end));
    s.m.terminate(end, Term::Ret);
    assert!(
        matches!(attempt(Request::Pending(0), &mut s, &words, true), Request::Verified(k) if k==n as u32)
    );
    s.finish()
}

fn pixel(n: usize, p: usize, joint: bool, observe_zero: bool) -> Vec<u8> {
    pixel_with(n, p, joint, |s| values(s, p, observe_zero))
}

fn pixel_with(
    n: usize,
    p: usize,
    joint: bool,
    input: impl FnOnce(&mut Shader) -> (Vec<UserData>, Vec<V>),
) -> Vec<u8> {
    let mut s = Shader::new(true);
    s.inputs.push(signature("SV_Position", 3, 0, 0, 4, 1, 9));
    s.inputs.extend((0..n as u32 / 4).map(|i| varying(i, true)));
    s.outputs.push(signature("SV_Target", 16, 0, 0, 0, 15, 5));
    let b = s.entry;
    let (words, ps) = input(&mut s);
    let zero = s.m.i32(0);
    let first = s.m.i8(0);
    let undef = s.m.undef(s.t.i32);
    let x = s.op(
        b,
        "loadInput.f32",
        Attr::ReadNone,
        s.t.f32,
        4,
        &[zero, zero, first, undef],
    );
    let column = s.m.cast(b, Cast::FpToUi, x, s.t.i32);
    let mut out = [s.m.i32(UNREAD); 4];
    for row in 0..(n + p) / 4 {
        let at = s.m.i32(row as u32);
        let take = s.m.cmp(b, pred::EQ, column, at);
        for (lane, v) in out.iter_mut().enumerate() {
            let word = if 4 * row < n {
                let id = s.m.i32(1 + row as u32);
                let col = s.m.i8(lane as u8);
                s.op(
                    b,
                    "loadInput.i32",
                    Attr::ReadNone,
                    s.t.i32,
                    4,
                    &[id, zero, col, undef],
                )
            } else {
                ps[4 * row - n + lane]
            };
            *v = s.m.select(b, take, word, *v);
        }
    }
    for (i, v) in out.into_iter().enumerate() {
        let col = s.m.i8(i as u8);
        s.op(
            b,
            "storeOutput.i32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[zero, zero, col, v],
        );
    }
    s.m.terminate(b, Term::Ret);
    if joint {
        assert!(
            matches!(attempt(Request::Pending(n as u32), &mut s, &words, true), Request::Applied(k) if k==(n+p) as u32)
        );
    }
    s.finish()
}

#[derive(Debug, Clone, Copy)]
enum Arm {
    Constants,
    Split,
    Joint,
}

struct Draw {
    shape: usize,
    arm: Arm,
    index: usize,
    expected: Row,
}

struct Case {
    modules: Vec<[Vec<u8>; 3]>,
    records: Vec<Row>,
    draws: Vec<Draw>,
}

fn make_case() -> Case {
    let sdk = emit::validator::Validator::default_path().expect("Windows SDK dxil.dll");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let mut seed = 0xcc28_1983u32;
    let mut poison = || {
        std::array::from_fn::<_, 64, _>(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed
        })
    };
    let mut records = Vec::new();
    let mut draws = Vec::new();
    let mut modules = Vec::new();
    for (shape, (m, p)) in WIDTHS.into_iter().enumerate() {
        assert!(m + p <= 64);
        let mut parts = [
            mesh(m, true),
            pixel(m, p, false, true),
            pixel(m, p, true, true),
        ];
        for (i, dxil) in parts.iter_mut().enumerate() {
            validator
                .validate(dxil)
                .unwrap_or_else(|e| panic!("shape {m}+{p} module {i} validation {e}"));
        }
        assert!(parts[1] != parts[2]);
        modules.push(parts);
        for turn in 0..TURNS {
            let mut front = poison();
            let mut back = poison();
            front[0] = [0, u32::MAX, 0x8000_0000, 1][turn % 4];
            back[0] = !front[0];
            front[m - 1] = 0;
            back[1] = 0;
            // Generate the oracle independently of shader expressions,
            // descriptor selection, row indices and physical input layout.
            let mut expected = [UNREAD; 64];
            expected[..m].copy_from_slice(&front[..m]);
            expected[m..m + p].copy_from_slice(&back[..p]);
            expected[2] = UNREAD;
            expected[m + 2] = UNREAD;
            let mut packet = poison();
            packet[..m].copy_from_slice(&front[..m]);
            packet[m..m + p].copy_from_slice(&back[..p]);
            let base = records.len();
            records.extend([front, back, packet]);
            let mut order = [Arm::Constants, Arm::Split, Arm::Joint];
            order.rotate_left(turn % 3);
            for arm in order {
                let index = base + if matches!(arm, Arm::Joint) { 2 } else { 0 };
                draws.push(Draw {
                    shape,
                    arm,
                    index,
                    expected,
                });
            }
            // Use the same joint PSO to flip exactly one live word per
            // stage. Restore the original address in the sixth draw.
            for at in [
                if turn % 2 == 0 { 0 } else { 1 },
                if turn % 2 == 0 { m } else { m + p - 1 },
            ] {
                let mut changed = packet;
                let mut want = expected;
                changed[at] ^= 0x4000_0101;
                want[at] ^= 0x4000_0101;
                assert_eq!(
                    want.iter().zip(&expected).filter(|(a, b)| a != b).count(),
                    1
                );
                let index = records.len();
                records.push(changed);
                draws.push(Draw {
                    shape,
                    arm: Arm::Joint,
                    index,
                    expected: want,
                });
            }
            draws.push(Draw {
                shape,
                arm: Arm::Joint,
                index: base + 2,
                expected,
            });
        }
    }
    assert_eq!(std::mem::size_of::<Row>(), PITCH);
    assert_eq!(records.len(), WIDTHS.len() * TURNS * 5);
    assert_eq!(draws.len(), WIDTHS.len() * TURNS * 6);
    Case {
        modules,
        records,
        draws,
    }
}

#[test]
#[ignore = "Windows SDK mesh and pixel packet verification, no device"]
fn packet_device_preflight() {
    let probe = make_case();
    eprintln!(
        "packet programs={} records={} strips={} dwords={}",
        probe.modules.len() * 3,
        probe.records.len(),
        probe.draws.len(),
        64 * probe.draws.len()
    );
}

fn root(device: &ID3D12Device, m: usize, p: usize, arm: Arm) -> ID3D12RootSignature {
    let cbv = |vis| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
        ShaderVisibility: vis,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: 0,
                RegisterSpace: 0,
                Flags: D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE,
            },
        },
    };
    let inline = |vis, n: usize| D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        ShaderVisibility: vis,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: 0,
                Num32BitValues: n as u32,
            },
        },
    };
    let mesh = D3D12_SHADER_VISIBILITY_MESH;
    let pixel = D3D12_SHADER_VISIBILITY_PIXEL;
    let params = match arm {
        Arm::Constants => vec![inline(mesh, m), inline(pixel, p)],
        Arm::Split => vec![cbv(mesh), cbv(pixel)],
        Arm::Joint => vec![cbv(D3D12_SHADER_VISIBILITY_ALL)],
    };
    make_signature(device, &params)
}

fn make_signature(device: &ID3D12Device, params: &[D3D12_ROOT_PARAMETER1]) -> ID3D12RootSignature {
    let desc = D3D12_VERSIONED_ROOT_SIGNATURE_DESC {
        Version: D3D_ROOT_SIGNATURE_VERSION_1_1,
        Anonymous: D3D12_VERSIONED_ROOT_SIGNATURE_DESC_0 {
            Desc_1_1: D3D12_ROOT_SIGNATURE_DESC1 {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                Flags: D3D12_ROOT_SIGNATURE_FLAG_CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED
                    | D3D12_ROOT_SIGNATURE_FLAG_SAMPLER_HEAP_DIRECTLY_INDEXED,
                ..Default::default()
            },
        },
    };
    // SAFETY: parameters and serialized bytes survive both synchronous calls.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        let data =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, data).unwrap()
    }
}

fn allocation(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, rows: usize) -> ID3D12Resource {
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
    let state = if kind == D3D12_HEAP_TYPE_DEFAULT {
        desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
        desc.Width = PIXELS as u64;
        desc.Height = rows as u32;
        desc.Format = DXGI_FORMAT_R32G32B32A32_UINT;
        desc.Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET;
        D3D12_RESOURCE_STATE_RENDER_TARGET
    } else {
        desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
        desc.Width = (PITCH * rows) as u64;
        desc.Height = 1;
        desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
        if kind == D3D12_HEAP_TYPE_UPLOAD {
            D3D12_RESOURCE_STATE_GENERIC_READ
        } else {
            assert_eq!(kind, D3D12_HEAP_TYPE_READBACK);
            D3D12_RESOURCE_STATE_COPY_DEST
        }
    };
    let mut out = None;
    // SAFETY: all references remain valid for synchronous creation.
    unsafe {
        device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap();
    }
    out.unwrap()
}

fn resolve(
    list: &ID3D12GraphicsCommandList6,
    image: &ID3D12Resource,
    back: &ID3D12Resource,
    rows: usize,
) {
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
                    Format: DXGI_FORMAT_R32G32B32A32_UINT,
                    Width: PIXELS as u32,
                    Height: rows as u32,
                    Depth: 1,
                    RowPitch: PITCH as u32,
                },
            },
        },
    };
    // SAFETY: one 16xN uint4 slice. The caller owns both resources until
    // completion. Drop only the temporary references held by these unions.
    unsafe {
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        let part = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
        drop(ManuallyDrop::into_inner(part.pResource));
        list.CopyTextureRegion(&dst, 0, 0, 0, &src, None);
        drop(ManuallyDrop::into_inner(src.pResource));
        drop(ManuallyDrop::into_inner(dst.pResource));
    }
}

#[test]
#[ignore = "separate native Windows D3D12 draw packet readback, no timing"]
fn packet_device_readback() {
    assert!(!larp_core::host::on_wine() && std::env::var_os("LARP_WARP").is_none());
    let probe = make_case();
    let host = Host::new().unwrap();
    let device = &host.device;
    // SAFETY: select the real NVIDIA adapter with the expected native wave.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).unwrap();
        let desc = adapter.GetDesc1().unwrap();
        assert_eq!(desc.VendorId, 0x10de);
        let mut wave = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS1,
                std::ptr::from_mut(&mut wave).cast(),
                size_of_val(&wave) as u32,
            )
            .unwrap();
        assert_eq!((wave.WaveLaneCountMin, wave.WaveLaneCountMax), (32, 32));
        eprintln!("draw packet NVIDIA device={:x} wave=32", desc.DeviceId);
    }
    let mut states = Vec::new();
    for (shape, &(m, p)) in WIDTHS.iter().enumerate() {
        let [ms, ps, joint] = &probe.modules[shape];
        states.push([Arm::Constants, Arm::Split, Arm::Joint].map(|arm| {
            let sig = root(device, m, p, arm);
            let shader = if matches!(arm, Arm::Joint) { joint } else { ps };
            let pso = host
                .mesh_pipeline_with(&sig, ms, shader)
                .unwrap_or_else(|e| panic!("shape {m}+{p} arm {arm:?} creation {e}"));
            (sig, pso)
        }));
    }
    let rows = probe.draws.len();
    let image = allocation(device, D3D12_HEAP_TYPE_DEFAULT, rows);
    let back = allocation(device, D3D12_HEAP_TYPE_READBACK, rows);
    let upload = allocation(device, D3D12_HEAP_TYPE_UPLOAD, probe.records.len());
    // SAFETY: prefill immutable, aligned 256-byte slots. One render target,
    // disjoint integer viewports, one ordered readback. Descriptors, PSOs
    // and all allocations are owned until the direct queue fence completes.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        upload
            .Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))
            .unwrap();
        assert!(!ptr.is_null());
        std::ptr::copy_nonoverlapping(
            probe.records.as_ptr(),
            ptr.cast::<Row>(),
            probe.records.len(),
        );
        upload.Unmap(0, None);
        let start = upload.GetGPUVirtualAddress();
        assert!(start != 0 && start % PITCH as u64 == 0);
        let address = |i: usize| {
            assert!(i < probe.records.len());
            start.checked_add((i * PITCH) as u64).unwrap()
        };
        let heap = |kind, flags| -> ID3D12DescriptorHeap {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: 1,
                    Flags: flags,
                    NodeMask: 0,
                })
                .unwrap()
        };
        let views = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
        );
        let samples = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
        );
        let rtvs = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
        );
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&image, None, rtv);
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let list: ID3D12GraphicsCommandList6 = device
            .CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &allocator,
                None::<&ID3D12PipelineState>,
            )
            .unwrap();
        list.SetDescriptorHeaps(&[Some(views.clone()), Some(samples.clone())]);
        list.ClearRenderTargetView(rtv, &[0.; 4], None);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetScissorRects(&[RECT {
            left: 0,
            top: 0,
            right: PIXELS as i32,
            bottom: rows as i32,
        }]);
        for (y, d) in probe.draws.iter().enumerate() {
            let (sig, pso) = &states[d.shape][d.arm as usize];
            list.SetGraphicsRootSignature(sig);
            list.SetPipelineState(pso);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: PIXELS as f32,
                Height: 1.,
                TopLeftY: y as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]);
            let i = d.index;
            match d.arm {
                Arm::Constants => {
                    let (m, p) = WIDTHS[d.shape];
                    list.SetGraphicsRoot32BitConstants(
                        0,
                        m as u32,
                        probe.records[i].as_ptr().cast(),
                        0,
                    );
                    list.SetGraphicsRoot32BitConstants(
                        1,
                        p as u32,
                        probe.records[i + 1].as_ptr().cast(),
                        0,
                    );
                }
                Arm::Split => {
                    list.SetGraphicsRootConstantBufferView(0, address(i));
                    list.SetGraphicsRootConstantBufferView(1, address(i + 1));
                }
                Arm::Joint => list.SetGraphicsRootConstantBufferView(0, address(i)),
            }
            list.DispatchMesh(1, 1, 1);
        }
        resolve(&list, &image, &back, rows);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let waiting = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(
                waiting.elapsed().as_secs() < 10,
                "packet readback fence stalled"
            );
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
        let data = std::slice::from_raw_parts(ptr.cast::<Row>(), rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        for (y, (got, d)) in data.iter().zip(&probe.draws).enumerate() {
            if let Some(j) = got.iter().zip(&d.expected).position(|(a, b)| a != b) {
                panic!(
                    "shape {:?} strip {y} arm {:?} word {j} got {:08x} expected {:08x}",
                    WIDTHS[d.shape], d.arm, got[j], d.expected[j]
                );
            }
        }
        for group in data.chunks_exact(6) {
            assert!(group[0] == group[1] && group[1] == group[2] && group[0] == group[5]);
            for changed in &group[3..5] {
                assert_eq!(
                    changed
                        .iter()
                        .zip(&group[0])
                        .filter(|(a, b)| a != b)
                        .count(),
                    1
                );
            }
        }
        eprintln!(
            "packet shapes={} strips={rows} DWORDs={} mutations={} rebinds={}",
            WIDTHS.len(),
            rows * 64,
            rows / 3,
            rows / 6
        );
    }
}
