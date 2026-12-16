//! Bounded, synthetic post-opt IR. Request LARP_SHADER_OPT=0 in a fresh
//! ignored-test process so finish does not run another optimizer after the
//! real late projection pass. No original title data, dispatch or timing.
use super::*;
use crate::emit::{self, HostShader, bitcode::pred, container::SigElement, host::Host};
use std::mem::ManuallyDrop;
use windows::Win32::Graphics::{
    Direct3D::D3D_SHADER_FEATURE_UAVS_AT_EVERY_STAGE,
    Direct3D12::*,
    Dxgi::{
        Common::*, CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
    },
};
use windows::core::Interface;

const LANES: usize = 128;
const COLS: usize = 32;
const OUTPUT: usize = LANES * COLS;
const INPUT: usize = 512;
const TURNS: usize = 6;
const SENTINEL: u32 = 0x3ace_9a44;

// Two physical layouts from the static study. Synthetic slot entries have
// the same repeat counts and occupy the same b0 columns as the originals.
struct Profile {
    first: usize,
    keys: &'static [(u8, u32, usize)],
}

const PROFILES: &[Profile] = &[
    Profile {
        first: 9,
        keys: &[(2, 0, 9), (0, 15, 4), (0, 127, 4), (1, 7, 4)],
    },
    Profile {
        first: 8,
        keys: &[
            (1, 0, 8),
            (0, 13, 5),
            (0, 143, 4),
            (1, 3, 3),
            (1, 15, 3),
            (2, 0, 3),
        ],
    },
];

fn synthetic_layout(p: &Profile) -> Vec<UserData> {
    (0..p.first as u32)
        .map(|index| {
            let (slot, root, dword) = match index {
                0..=2 => (index as u8, RootType::Table, 0),
                3 => (4, RootType::Constants, 0),
                4 => (0, RootType::Other(USER_ZERO), 0),
                5 => (0, RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS), 0),
                _ => (0, RootType::Other(USER_INDEXED_SRV), index - 6),
            };
            UserData {
                index,
                slot,
                root,
                dword,
            }
        })
        .collect()
}

fn raw(s: &mut Shader, b: usize, handle: V, base: V, k: u32) -> V {
    let five = s.m.i32(5);
    let two = s.m.i32(2);
    let shr = s.m.bin(b, Bin::LShr, base, five);
    let at = s.m.bin(b, Bin::Shl, shr, two);
    let offset = s.m.i32(4 * k);
    let at = if k == 0 {
        at
    } else {
        s.m.bin(b, Bin::Add, at, offset)
    };
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    let ret = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    // Model the exact surviving raw read at the late pass boundary. The
    // complete address range is checked for each submitted input below.
    let i = s.t.i32;
    let byte = s.m.int(8);
    let ty = s.m.func_ty(ret, vec![i, s.t.handle, i, i, byte, i]);
    s.m.ptr(ty);
    let f =
        s.m.function("dx.op.rawBufferLoad.i32", ty, Some(Attr::ReadOnly), false);
    let code = s.m.i32(139);
    let value = s.m.call(b, f, vec![code, handle, at, undef, mask, align]);
    s.m.extract(b, value, 0)
}

fn store(s: &mut Shader, b: usize, out: V, lane_offset: V, column: usize, word: V) {
    assert!(column < COLS);
    let col = s.m.i32(4 * column as u32);
    let at = s.m.bin(b, Bin::Add, lane_offset, col);
    let u = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    s.op(
        b,
        "rawBufferStore.i32",
        Attr::NoUnwind,
        s.t.void,
        140,
        &[out, at, u, word, u, u, u, mask, align],
    );
}

// Emit a single, fixed triangle. A raw UAV is the observation point, so
// every active lane is observable independent of rasterization and depth.
fn exports(s: &mut Shader, b: usize, lane: V) {
    let [n, one, two, three] = [0, 1, 2, 3].map(|n| s.m.i32(n));
    let [triangle, vertices, write, end] = std::array::from_fn(|_| s.m.new_block());
    let first = s.m.cmp(b, pred::EQ, lane, n);
    s.m.terminate(b, Term::CondBr(first, triangle, vertices));
    s.op(
        triangle,
        "emitIndices",
        Attr::NoUnwind,
        s.t.void,
        169,
        &[n, n, one, two],
    );
    s.m.terminate(triangle, Term::Br(vertices));
    let valid = s.m.cmp(vertices, pred::IULT, lane, three);
    s.m.terminate(vertices, Term::CondBr(valid, write, end));
    let a = s.m.f32((-0.5f32).to_bits());
    let z = s.m.f32(0.5f32.to_bits());
    let w = s.m.f32(1f32.to_bits());
    let pos = [one, two].map(|i| {
        let eq = s.m.cmp(write, pred::EQ, lane, i);
        s.m.select(write, eq, z, a)
    });
    for (i, value) in [pos[0], pos[1], z, w].into_iter().enumerate() {
        let col = s.m.i8(i as u8);
        s.op(
            write,
            "storeVertexOutput.f32",
            Attr::NoUnwind,
            s.t.void,
            171,
            &[n, n, col, value, lane],
        );
    }
    s.m.terminate(write, Term::Br(end));
    s.m.terminate(end, Term::Ret);
}

fn program(p: &Profile, projected: bool) -> Vec<u8> {
    let mut s = Shader::new(false);
    s.mesh = Some(Mesh {
        max_vertices: 3,
        max_primitives: 1,
        topology: 2,
    });
    s.threads = Some([LANES as u32, 1, 1]);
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
    let cb = s.user_data_handle();
    let table = s.root_srv_handle(SLOT_TABLES);
    let out = s.root_uav_handle(0);
    // Our synthetic observation UAV is written in the mesh stage. Declare
    // UAVsAtEveryStage in both the DXIL metadata and the SFI0 below.
    s.flags |= 1 << 16;
    s.user_data = p.first as u32;
    let width = s.user_data.next_multiple_of(4);
    let fields = [s.m.i32(13), s.m.i32(width * 4)];
    let props = s.m.aggregate(s.t.props, &fields);
    body_args(&mut s, inst(cb).unwrap())[2] = props;
    let [one, three, seven] = [1, 3, 7].map(|n| s.m.i32(n));
    let lane = s.op(
        b,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    s.op(
        b,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[three, one],
    );
    let offset = s.m.bin(b, Bin::Shl, lane, seven);
    let group = s.m.bin(b, Bin::And, lane, three);
    let zero = cb_word(&mut s, cb, one, 0);
    let roots = [0, 1, 2].map(|n| cb_word(&mut s, cb, zero, n));
    // Existing constants and index fields must survive the extension.
    let mut col = 0;
    for i in (3..p.first).filter(|&i| i != 4) {
        let k = s.m.i32(i as u32 / 4);
        let row = s.m.bin(b, Bin::Add, k, zero);
        let v = cb_word(&mut s, cb, row, i as u32 % 4);
        store(&mut s, b, out, offset, col, v);
        col += 1;
    }
    // This singleton remains a t252 read in both programs.
    let retained = raw(&mut s, b, table, roots[2], 1);
    store(&mut s, b, out, offset, col, retained);
    col += 1;
    let mut head = b;
    for &(slot, k, repeats) in p.keys {
        for _ in 0..repeats {
            let [yes, next] = std::array::from_fn(|_| s.m.new_block());
            let cut = s.m.i32((col % 4) as u32);
            let active = s.m.cmp(head, pred::NE, group, cut);
            s.m.terminate(head, Term::CondBr(active, yes, next));
            let v = raw(&mut s, yes, table, roots[slot as usize], k);
            store(&mut s, yes, out, offset, col, v);
            s.m.terminate(yes, Term::Br(next));
            head = next;
            col += 1;
        }
    }
    assert!(col < COLS);
    exports(&mut s, head, lane);
    if projected {
        // t252 and u0 each take one descriptor table.
        let keys = project(&mut s, &synthetic_layout(p), width + 2)
            .expect("fixture must exercise projection");
        assert_eq!(
            keys,
            p.keys
                .iter()
                .map(|&(slot, k, _)| (slot, k))
                .collect::<Vec<_>>()
        );
        assert_eq!(s.user_data.next_multiple_of(4), 16);
    }
    let reads =
        s.m.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|&&i| s.m.raw_srv_load(i).is_some())
            .count();
    assert_eq!(
        reads,
        if projected {
            1
        } else {
            1 + p.keys.iter().map(|k| k.2).sum::<usize>()
        }
    );
    // The production writer has no SFI0 mapping for this test-only use.
    // Complete its first feature part, then re-hash before SDK validation.
    let mut blob = s.finish();
    let first = u32::from_le_bytes(blob[32..36].try_into().unwrap()) as usize;
    assert_eq!(&blob[first..first + 8], b"SFI0\x08\x00\x00\x00");
    let field = &mut blob[first + 8..first + 16];
    let flags = u64::from_le_bytes(field[..].try_into().unwrap());
    field.copy_from_slice(
        &(flags | u64::from(D3D_SHADER_FEATURE_UAVS_AT_EVERY_STAGE)).to_le_bytes(),
    );
    let digest = emit::container::hash(&blob[20..]);
    blob[4..20].copy_from_slice(&digest);
    blob
}

struct Draw {
    arm: usize,
    profile: usize,
    turn: usize,
    b0: [u32; 16],
    expected: Vec<u32>,
}

// The CPU uses byte-addressed input storage and physical placement,
// independently of the shader's two shifts and the generated b0 suffix.
fn cases() -> (Vec<u32>, Vec<Draw>) {
    let mut rng = 0x2563_fb17u32;
    let mut draws = Vec::new();
    let mut input = Vec::new();
    for (profile, p) in PROFILES.iter().enumerate() {
        for turn in 0..TURNS {
            let mut data = [0u32; INPUT];
            for v in &mut data {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = rng;
            }
            let starts = [4 + turn % 4, 172 + (turn + 1) % 4, 340 + (turn + 3) % 4];
            let mut b0 = [0xdeaf_0001u32; 16];
            for (slot, &base) in starts.iter().enumerate() {
                assert!(base + 156 <= INPUT);
                b0[slot] = (base * 4 * 8) as u32;
            }
            b0[3] = !rng;
            b0[4] = 0;
            b0[5] = rng;
            for (i, v) in b0[6..p.first].iter_mut().enumerate() {
                *v = ((i + 3) * (turn + 9)) as u32;
            }
            for (j, &(slot, entry, _)) in p.keys.iter().enumerate() {
                let loc = starts[usize::from(slot)] + entry as usize;
                let v = data[loc] & 0x00ff_ffff;
                data[loc] = match (turn + j) % 6 {
                    0 => 0,
                    1 => u32::MAX,
                    2 => v | 0x8000_0000,
                    3 => v | 0x1000_0000,
                    4 => v | 0x2000_0000,
                    _ => v | 0x3000_0000,
                };
                b0[p.first + j] = data[loc];
            }
            let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
            let value = |slot: u8, k: u32| {
                let address = starts[usize::from(slot)] * 4 + k as usize * 4;
                assert!(k < 156 && address + 4 <= bytes.len());
                u32::from_le_bytes(bytes[address..address + 4].try_into().unwrap())
            };
            let mut expected = vec![SENTINEL; OUTPUT];
            let mut corrupt = expected.clone();
            let flipped = turn % p.keys.len();
            let mut affected = 0;
            for (lane, (row, neg)) in expected
                .chunks_exact_mut(COLS)
                .zip(corrupt.chunks_exact_mut(COLS))
                .enumerate()
            {
                let prefix = p.first - 4;
                row[0] = b0[3];
                row[1..prefix].copy_from_slice(&b0[5..p.first]);
                row[prefix] = value(2, 1);
                let mut col = prefix + 1;
                for (j, &(slot, k, count)) in p.keys.iter().enumerate() {
                    for _ in 0..count {
                        if lane % 4 != col % 4 {
                            row[col] = value(slot, k);
                            if j == flipped {
                                neg[col] = row[col] ^ 0x4000_0000;
                                affected += 1;
                            }
                        }
                        col += 1;
                    }
                }
                for i in 0..COLS {
                    if neg[i] == SENTINEL {
                        neg[i] = row[i];
                    }
                }
            }
            assert_eq!(affected, LANES * 3 / 4 * p.keys[flipped].2);
            assert_eq!(
                expected
                    .iter()
                    .zip(&corrupt)
                    .filter(|(a, b)| a != b)
                    .count(),
                affected
            );
            let view = input.len() / INPUT;
            input.extend_from_slice(&data);
            // Alternate order. Poison the unused suffix for the ordinary
            // shader. Flip one live word in a third dispatch. These words
            // are observed as data only, never dereferenced as handles.
            for arm in [turn % 2, 1 - turn % 2, 2] {
                let mut constants = b0;
                if arm == 0 {
                    constants[p.first..].fill(0xfedc_ba98);
                } else if arm == 2 {
                    constants[p.first + flipped] ^= 0x4000_0000;
                }
                draws.push(Draw {
                    arm,
                    profile,
                    turn: view,
                    b0: constants,
                    expected: if arm == 2 {
                        corrupt.clone()
                    } else {
                        expected.clone()
                    },
                });
            }
        }
    }
    (input, draws)
}

fn resource(device: &ID3D12Device, kind: D3D12_HEAP_TYPE, bytes: usize) -> ID3D12Resource {
    let image = bytes == 0;
    let (flags, state) = match kind {
        D3D12_HEAP_TYPE_UPLOAD => (D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_GENERIC_READ),
        D3D12_HEAP_TYPE_READBACK => (D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST),
        D3D12_HEAP_TYPE_DEFAULT if image => (
            D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
            D3D12_RESOURCE_STATE_RENDER_TARGET,
        ),
        D3D12_HEAP_TYPE_DEFAULT => (
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_DEST,
        ),
        _ => unreachable!(),
    };
    let props = D3D12_HEAP_PROPERTIES {
        Type: kind,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: if image {
            D3D12_RESOURCE_DIMENSION_TEXTURE2D
        } else {
            D3D12_RESOURCE_DIMENSION_BUFFER
        },
        Width: if image { 8 } else { bytes as u64 },
        Height: if image { 8 } else { 1 },
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: if image {
            DXGI_FORMAT_R32G32B32A32_FLOAT
        } else {
            DXGI_FORMAT_UNKNOWN
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: if image {
            D3D12_TEXTURE_LAYOUT_UNKNOWN
        } else {
            D3D12_TEXTURE_LAYOUT_ROW_MAJOR
        },
        Flags: flags,
        ..Default::default()
    };
    let mut out = None;
    // SAFETY: descriptors and output pointer live for synchronous creation.
    unsafe {
        device
            .CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap()
    };
    out.unwrap()
}

fn upload(device: &ID3D12Device, data: &[u32]) -> ID3D12Resource {
    let r = resource(device, D3D12_HEAP_TYPE_UPLOAD, size_of_val(data));
    let mut ptr = std::ptr::null_mut();
    // SAFETY: a fresh upload allocation of the exact input size, never read.
    unsafe {
        r.Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))
            .unwrap();
        assert!(!ptr.is_null());
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u32>(), data.len());
        r.Unmap(0, None);
    }
    r
}

fn transition(
    list: &ID3D12GraphicsCommandList6,
    r: &ID3D12Resource,
    from: D3D12_RESOURCE_STATES,
    to: D3D12_RESOURCE_STATES,
) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(r.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: from,
                StateAfter: to,
            }),
        },
    };
    // SAFETY: only the transition member is active. The caller retains
    // the resource through completion and sequences all transitions.
    unsafe {
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        let transition = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
        drop(ManuallyDrop::into_inner(transition.pResource));
    }
}

fn verified_programs() -> Vec<Vec<u8>> {
    assert_eq!(
        emit::shader_opt(),
        0,
        "use an isolated process with LARP_SHADER_OPT=0"
    );
    let sdk = emit::validator::Validator::default_path().expect("dxil.dll");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let mut modules = Vec::new();
    for p in PROFILES {
        for projected in [false, true] {
            let mut dxil = program(p, projected);
            validator.validate(&mut dxil).unwrap();
            modules.push(dxil);
        }
        let n = modules.len();
        assert_ne!(modules[n - 2], modules[n - 1]);
    }
    modules
}

#[test]
#[ignore = "isolated SDK validation of synthetic late mesh IR, LARP_SHADER_OPT=0"]
fn table_words_device_preflight() {
    let modules = verified_programs();
    let (data, draws) = cases();
    assert_eq!(draws.len(), PROFILES.len() * TURNS * 3);
    assert_eq!(data.len(), PROFILES.len() * TURNS * INPUT);
    eprintln!(
        "table words validated={} draws={} output_words={}",
        modules.len(),
        draws.len(),
        draws.len() * OUTPUT
    );
}

#[test]
#[ignore = "isolated native Windows D3D12 mesh differential, LARP_SHADER_OPT=0, no timing"]
fn table_words_device_readback() {
    assert!(std::env::var_os("LARP_WARP").is_none());
    assert!(!larp_core::host::on_wine());
    let modules = verified_programs();
    let (data, draws) = cases();
    let host = Host::new().unwrap();
    let device = &host.device;
    // SAFETY: require a real NVIDIA device and the expected fixed wave size.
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
        eprintln!("mesh table NVIDIA device={:x} wave=32", desc.DeviceId);
    }
    let ps = emit::host::stub_ps();
    // A common enlarged b0 parameter, matching the dual-PSO host contract.
    // The ordinary program's CBV stays narrower. Both see all 16 constants.
    let shape = HostShader {
        stage: HwStage::Ms,
        user_data: vec![UserData {
            index: 15,
            slot: 0,
            root: RootType::Constants,
            dword: 0,
        }],
        root_srvs: vec![SLOT_TABLES],
        root_uavs: vec![0],
        ..emit::host::stub_ps()
    };
    let root = host
        .root_signature_for(&[
            (&shape, D3D12_SHADER_VISIBILITY_MESH),
            (&ps, D3D12_SHADER_VISIBILITY_PIXEL),
        ])
        .unwrap();
    let states = modules
        .iter()
        .map(|dxil| host.mesh_pipeline_with(&root, dxil, &ps.dxil).unwrap())
        .collect::<Vec<_>>();
    let count = draws.len() * OUTPUT;
    let input = upload(device, &data);
    let initial = upload(device, &vec![SENTINEL; count]);
    let output = resource(device, D3D12_HEAP_TYPE_DEFAULT, 4 * count);
    let back = resource(device, D3D12_HEAP_TYPE_READBACK, 4 * count);
    let target = resource(device, D3D12_HEAP_TYPE_DEFAULT, 0);
    // SAFETY: the immutable SRV and UAV descriptors have disjoint in-bounds
    // slices. A draw cannot address another draw's output. Every resource,
    // heap, command object and PSO lives through the signal and readback.
    unsafe {
        let n = data.len() / INPUT;
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: (n + draws.len()) as u32,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let samplers: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let rtvs: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&target, None, rtv);
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV)
            as usize;
        let dst = |i: usize| D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: heap.GetCPUDescriptorHandleForHeapStart().ptr + step * i,
        };
        let gpu = |i: usize| D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: heap.GetGPUDescriptorHandleForHeapStart().ptr + (step * i) as u64,
        };
        for j in 0..n {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: (j * INPUT) as u64,
                        NumElements: INPUT as u32,
                        StructureByteStride: 0,
                        Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                    },
                },
            };
            device.CreateShaderResourceView(&input, Some(&desc), dst(j));
        }
        for j in 0..draws.len() {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_TYPELESS,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV {
                        FirstElement: (j * OUTPUT) as u64,
                        NumElements: OUTPUT as u32,
                        StructureByteStride: 0,
                        CounterOffsetInBytes: 0,
                        Flags: D3D12_BUFFER_UAV_FLAG_RAW,
                    },
                },
            };
            device.CreateUnorderedAccessView(&output, None, Some(&desc), dst(n + j));
        }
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
        list.CopyBufferRegion(&output, 0, &initial, 0, (count * 4) as u64);
        transition(
            &list,
            &output,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        list.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
        list.SetGraphicsRootSignature(&root);
        list.SetGraphicsRoot32BitConstant(1, 0, 0);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.RSSetViewports(&[D3D12_VIEWPORT {
            Width: 8.,
            Height: 8.,
            MaxDepth: 1.,
            ..Default::default()
        }]);
        list.RSSetScissorRects(&[windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: 8,
            bottom: 8,
        }]);
        for (i, d) in draws.iter().enumerate() {
            list.SetPipelineState(&states[d.profile * 2 + d.arm.min(1)]);
            list.SetGraphicsRoot32BitConstants(0, 16, d.b0.as_ptr().cast(), 0);
            // Host::root_signature_for sorts root views by register, then kind.
            list.SetGraphicsRootDescriptorTable(2, gpu(n + i)); // u0
            list.SetGraphicsRootDescriptorTable(3, gpu(d.turn)); // t252
            list.DispatchMesh(1, 1, 1);
        }
        transition(
            &list,
            &output,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        list.CopyBufferRegion(&back, 0, &output, 0, (count * 4) as u64);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let started = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(
                started.elapsed().as_secs() < 10,
                "mesh diagnostic fence stalled"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason().unwrap();
        let mut ptr = std::ptr::null_mut();
        back.Map(
            0,
            Some(&D3D12_RANGE {
                Begin: 0,
                End: count * 4,
            }),
            Some(&mut ptr),
        )
        .unwrap();
        assert!(!ptr.is_null());
        let result = std::slice::from_raw_parts(ptr.cast::<u32>(), count).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        for (i, d) in draws.iter().enumerate() {
            let row = &result[i * OUTPUT..(i + 1) * OUTPUT];
            if let Some(j) = row.iter().zip(&d.expected).position(|(a, b)| a != b) {
                panic!(
                    "turn {} arm {} lane {} column {} got {:08x} expected {:08x}",
                    d.turn,
                    d.arm,
                    j / COLS,
                    j % COLS,
                    row[j],
                    d.expected[j]
                );
            }
        }
        for triplet in result.chunks_exact(OUTPUT * 3) {
            let (first, rest) = triplet.split_at(OUTPUT);
            let (second, negative) = rest.split_at(OUTPUT);
            assert!(first == second && first != negative);
        }
        eprintln!(
            "mesh table programs={} dispatches={} DWORDs={} corruptions={}",
            states.len(),
            draws.len(),
            count,
            n
        );
    }
}
