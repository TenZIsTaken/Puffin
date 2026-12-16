//! Differential driver proof for direct, indexed and mixed SRVs. Exercise
//! a hot raw prefix, sparse bundle, dense words, biases and shaped nulls.
//! This standalone compute test does not measure gameplay or bind title data.
use crate::emit::{
    self, HostShader, USER_PROMOTED_SRV_SHIFTS, USER_ZERO, UserData,
    bitcode::{Attr, Bin, Term, V, pred},
    host::Host,
    shader::Shader,
};
use crate::{HwStage, RootType};
use std::mem::ManuallyDrop;
use windows::Win32::Graphics::{
    Direct3D12::*,
    Dxgi::Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_R32G32B32A32_UINT, DXGI_SAMPLE_DESC},
};
use windows::core::Interface;

// t0 is separate. t2, t5 and t7 share a range with three holes. t5 is
// Buffer<uint4>. Keep the original raw shift indices 15, 13 and 8.
const TABLES: [(u8, u8, u32, u8); 4] =
    [(0, 3, 6, 11), (2, 3, 1, 11), (5, 9, 4, 0x8a), (7, 9, 2, 11)];
const OUTPUT: u8 = 94;
const TURNS: usize = 8;
// Keep all 64 original words including the sentinel tail. Both iterations
// of the new loop have their own output, followed by a second guard.
const CYCLIC: usize = 64;
const SITES: usize = 12;
const ROW: usize = 96;
const HEAP: u32 = 128;
const SENTINEL: u32 = 0x8ea7_19ce;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arm {
    Direct,
    Indexed,
    Mixed,
}

const ARMS: [Arm; 3] = [Arm::Direct, Arm::Indexed, Arm::Mixed];

fn read(s: &mut Shader, h: V, index: u32, zero: Option<V>) -> V {
    let mut row = s.m.i32(index / 4);
    if let Some(z) = zero {
        row = s.m.bin(s.entry, Bin::Add, row, z);
    }
    let r = s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, row],
    );
    s.m.extract(s.entry, r, index % 4)
}

fn generate(dynamic: bool, arm: Arm) -> HostShader {
    let mut s = Shader::new(false);
    s.threads = Some([1, 1, 1]);
    let b = s.entry;
    let out = s.root_uav_handle(OUTPUT);
    // Deliberately make some handles before the original user data and in
    // an order that differs from the binding order.
    let t7 = s.table_srv_handle(7, (11, 0));
    let t5 = s.table_srv_handle(5, (10, 0x405));
    let h = s.user_data_handle();
    let z = dynamic.then(|| read(&mut s, h, 17, None));
    let x = read(&mut s, h, 9, z);
    let y = read(&mut s, h, 14, z);
    let shifts = read(&mut s, h, 18, z);
    let t0 = s.table_srv_handle(0, (11, 0));
    let t2 = s.table_srv_handle(2, (11, 0));
    let mut payload = [s.m.i32(SENTINEL); ROW];
    payload[..4].copy_from_slice(&[x, y, shifts, z.unwrap_or_else(|| s.m.i32(0))]);
    let ret = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    let last = s.m.i32(28);
    let outside = s.m.i32(32);
    let mut first_bias = None;
    for (i, (reg, resource)) in [(0u32, t0), (2, t2), (7, t7)].into_iter().enumerate() {
        // Extract the packed byte bias exactly as Lower::view_shift does.
        let sh = s.m.i32(2 * (15 - reg) - 2);
        let two = s.m.bin(b, Bin::LShr, shifts, sh);
        let bits = s.m.i32(12);
        let bias = s.m.bin(b, Bin::And, two, bits);
        if reg == 0 {
            first_bias = Some(bias);
        }
        let next = s.m.bin(b, Bin::Add, bias, align);
        for (j, at) in [bias, next, last, outside].into_iter().enumerate() {
            let v = s.op(
                b,
                "rawBufferLoad.i32",
                Attr::ReadOnly,
                ret,
                139,
                &[resource, at, undef, mask, align],
            );
            payload[4 + i * 4 + j] = s.m.extract(b, v, 0);
        }
    }
    for (i, (element, channel)) in [(0, 0), (0, 2), (1, 3), (2, 0)].into_iter().enumerate() {
        let at = s.m.i32(element);
        let v = s.op(
            b,
            "bufferLoad.i32",
            Attr::ReadOnly,
            ret,
            68,
            &[t5, at, undef],
        );
        payload[16 + i] = s.m.extract(b, v, channel);
    }
    let mask = s.m.i8(15);
    for (i, v) in payload.chunks_exact(4).enumerate() {
        if (CYCLIC..CYCLIC + 2 * SITES).contains(&(i * 4)) {
            continue;
        }
        let dst = s.m.i32(i as u32 * 16);
        s.op(
            b,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            s.t.void,
            140,
            &[out, dst, undef, v[0], v[1], v[2], v[3], mask, align],
        );
    }
    // Real, reachable hot sites on the first single. Read all eight words
    // starting at the biased position, then four in reverse. Move the
    // starting position by one DWORD on round two. Both rounds are live.
    let body = s.m.new_block();
    let exit = s.m.new_block();
    s.m.terminate(b, Term::Br(body));
    let round = s.m.phi(body, s.t.i32);
    let step = s.m.bin(body, Bin::Mul, round, align);
    let phase = s.m.bin(body, Bin::Add, first_bias.unwrap(), step);
    let stride = s.m.i32(SITES as u32 * 4);
    let row_offset = s.m.bin(body, Bin::Mul, round, stride);
    let scalar = s.m.i8(1);
    for group in 0..SITES / 4 {
        let lanes: [V; 4] = std::array::from_fn(|lane| {
            let site = (group * 4 + lane) as u32;
            let at = if site < 8 {
                let add = s.m.i32(4 * site);
                let byte = s.m.bin(body, Bin::Add, phase, add);
                s.m.bin(body, Bin::And, byte, last)
            } else {
                let high = s.m.i32(4 * (15 - site));
                s.m.bin(body, Bin::Sub, high, phase)
            };
            let v = s.op(
                body,
                "rawBufferLoad.i32",
                Attr::ReadOnly,
                ret,
                139,
                &[t0, at, undef, scalar, align],
            );
            s.m.extract(body, v, 0)
        });
        let begin = s.m.i32((CYCLIC + group * 4) as u32 * 4);
        let dst = s.m.bin(body, Bin::Add, begin, row_offset);
        s.op(
            body,
            "rawBufferStore.i32",
            Attr::NoUnwind,
            s.t.void,
            140,
            &[out, dst, undef, lanes[0], lanes[1], lanes[2], lanes[3], mask, align],
        );
    }
    let zero = s.m.i32(0);
    let one = s.m.i32(1);
    let two = s.m.i32(2);
    let next = s.m.bin(body, Bin::Add, round, one);
    let more = s.m.cmp(body, pred::IULT, next, two);
    s.m.set_phi(round, vec![(zero, b), (next, body)]);
    s.m.terminate(body, Term::CondBr(more, body, exit));
    s.m.terminate(exit, Term::Ret);
    let mut words = vec![
        UserData {
            index: 9,
            slot: 1,
            root: RootType::Constants,
            dword: 0,
        },
        UserData {
            index: 14,
            slot: 1,
            root: RootType::Constants,
            dword: 5,
        },
    ];
    if dynamic {
        words.push(UserData {
            index: 17,
            slot: 0,
            root: RootType::Other(USER_ZERO),
            dword: 0,
        });
    }
    words.push(UserData {
        index: 18,
        slot: 0,
        root: RootType::Other(USER_PROMOTED_SRV_SHIFTS),
        dword: 0,
    });
    s.user_data =
        s.m.pack_user_rows(h, z, &mut words)
            .expect("sparse user layout");
    assert_eq!(s.user_data, if dynamic { 4 } else { 3 });
    match arm {
        Arm::Direct => assert_eq!(s.table_srvs.len(), TABLES.len()),
        Arm::Indexed => {
            assert!(s.index_table_srvs(&mut words, &TABLES, 3, 20, dynamic, false));
            assert!(s.table_srvs.is_empty());
        }
        Arm::Mixed => {
            assert!(s.index_partition(&mut words, &TABLES, 3, 20, dynamic, true, true));
            assert_eq!(s.m.loop_raw_count, 1);
            assert_eq!(s.table_srvs.len(), 1);
            assert_eq!((s.table_srvs[0].0, s.table_srvs[0].3), (0, t0));
        }
    }
    HostShader {
        stage: HwStage::Cs,
        root_uavs: vec![OUTPUT],
        promoted_table_srvs: TABLES.to_vec(),
        promoted_bundle: 3,
        user_data: words,
        dxil: s.finish(),
        ..emit::host::stub_ps()
    }
}

fn buffer(device: &ID3D12Device, bytes: usize, kind: D3D12_HEAP_TYPE) -> ID3D12Resource {
    let (state, flags) = match kind {
        D3D12_HEAP_TYPE_UPLOAD => (D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE),
        D3D12_HEAP_TYPE_READBACK => (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE),
        D3D12_HEAP_TYPE_DEFAULT => (
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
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
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: bytes as u64,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: flags,
        ..Default::default()
    };
    let mut out = None;
    // SAFETY: descriptions and output storage live through creation.
    unsafe {
        device
            .CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap()
    };
    out.unwrap()
}

// Each input view spans exactly eight words inside a sixteen-word row.
// Nonzero guards on both sides expose loss of descriptor bounds.
fn first(heap: usize, turn: usize, logical: usize) -> usize {
    ((heap * TURNS + turn) * 4 + logical) * 16 + 4
}

fn source(word: usize) -> u32 {
    0xd241_0001u32.wrapping_add(word as u32 * 3997)
}

fn null(turn: usize, logical: usize) -> bool {
    (turn + logical) % 7 == 0
}

fn direct(turn: usize, logical: usize) -> u32 {
    turn as u32 * 8 + [0, 1, 4, 6][logical]
}

fn scattered(turn: usize, logical: usize) -> u32 {
    // Odd stride modulo 64 gives distinct slots in the upper half, including 127.
    64 + ((turn as u32 * 4 + logical as u32) * 29 + 63) % 64
}

fn view_heap(
    device: &ID3D12Device,
    input: &ID3D12Resource,
    which: usize,
    step: usize,
) -> ID3D12DescriptorHeap {
    // SAFETY: the visible heap and input survive all reads. Every descriptor
    // is written before submission. No slot is mutated while in flight.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: HEAP,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
        let base = heap.GetCPUDescriptorHandleForHeapStart().ptr;
        let write = |slot: u32, typed: bool, first: Option<usize>| {
            assert!(slot < HEAP);
            let at = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: base + slot as usize * step,
            };
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: if typed {
                    DXGI_FORMAT_R32G32B32A32_UINT
                } else {
                    DXGI_FORMAT_R32_TYPELESS
                },
                ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_SRV {
                        FirstElement: (first.unwrap_or(0) / if typed { 4 } else { 1 }) as u64,
                        NumElements: if typed { 2 } else { 8 },
                        StructureByteStride: 0,
                        Flags: if typed {
                            D3D12_BUFFER_SRV_FLAG_NONE
                        } else {
                            D3D12_BUFFER_SRV_FLAG_RAW
                        },
                    },
                },
            };
            device.CreateShaderResourceView(first.map(|_| input), Some(&desc), at);
        };
        // Include nulls for every hole in the direct bundle.
        for slot in 0..HEAP {
            write(slot, false, None);
        }
        for turn in 0..TURNS {
            for logical in 0..4 {
                let address = (!null(turn, logical)).then(|| first(which, turn, logical));
                write(direct(turn, logical), logical == 2, address);
                write(scattered(turn, logical), logical == 2, address);
            }
        }
        heap
    }
}

// Redirect exactly one descriptor to the same shape in a different row.
// Moving by three avoids a null-to-null change at the wrap. The packed
// shifts and unrelated descriptors deliberately stay at the original turn.
fn view_turn(turn: usize, redirect: Option<usize>, logical: usize) -> usize {
    if redirect == Some(logical) { (turn + 3) % TURNS } else { turn }
}

fn inputs(
    heap: usize,
    turn: usize,
    dynamic: bool,
    arm: Arm,
    redirect: Option<usize>,
) -> ([u32; 8], [u32; ROW]) {
    assert!(redirect.is_none() || arm == Arm::Mixed);
    let mut constants = [0; 8];
    let mut expected = [SENTINEL; ROW];
    let x = 0x4343_0020 + (heap * TURNS + turn) as u32;
    let y = !x;
    let mut shifts = 0;
    for (i, logical) in [0usize, 1, 3].into_iter().enumerate() {
        let bias = (turn + logical) % 4;
        shifts |= (bias as u32) << [30u32, 26, 16][i];
    }
    constants[0] = x;
    constants[1] = y;
    let shift_word = if dynamic { 3 } else { 2 };
    constants[shift_word] = shifts;
    expected[..4].copy_from_slice(&[x, y, shifts, 0]);
    let head = match arm {
        Arm::Direct => 4,
        Arm::Indexed => 0,
        Arm::Mixed => 1,
    };
    for logical in head..4 {
        constants[shift_word + 1 + logical - head] =
            scattered(view_turn(turn, redirect, logical), logical);
    }
    // Independent position and byte-range oracle. No emitted metadata,
    // physical slot or actual result is consulted to predict a load.
    let fetch = |logical: usize, offset: usize| {
        let row = if redirect == Some(logical) { (turn + 3) % TURNS } else { turn };
        if null(row, logical) || offset >= 8 {
            0
        } else {
            source(first(heap, row, logical) + offset)
        }
    };
    for logical in 0..4 {
        let at = [4, 8, 16, 12][logical];
        let bias = (turn + logical) % 4;
        let offsets = if logical == 2 {
            [0, 2, 7, 8]
        } else {
            [bias, bias + 1, 7, 8]
        };
        for (j, offset) in offsets.into_iter().enumerate() {
            expected[at + j] = fetch(logical, offset);
        }
    }
    for round in 0..2 {
        let start = turn % 4 + round;
        let row = &mut expected[CYCLIC + round * SITES..][..SITES];
        let offsets = (0..8).map(|i| (start + i) % 8).chain((4..8).rev().map(|i| i - start));
        for (cell, offset) in row.iter_mut().zip(offsets) {
            *cell = fetch(0, offset);
        }
    }
    (constants, expected)
}

fn check_layout(shader: &HostShader, dynamic: bool, arm: Arm) {
    let (fixed, bundle, suffix, cost): (usize, usize, usize, u32) = match arm {
        Arm::Direct => (1, 3, 0, 8),
        Arm::Indexed => (0, 0, 4, 10),
        Arm::Mixed => (1, 0, 3, 11),
    };
    let words = shader.indexed_srv_inputs().unwrap();
    assert_eq!(words.len(), suffix);
    let flags = if arm == Arm::Mixed { 1 << 9 } else { 0 };
    for (n, word) in words.iter().enumerate() {
        let (reg, slot, _, _) = TABLES[fixed + n];
        assert_eq!(word.slot, slot);
        assert_eq!(word.index, 3 + u32::from(dynamic) + n as u32);
        assert_eq!(word.dword, flags | u32::from(reg));
    }
    assert_eq!(shader.table_srv_split(), (&TABLES[..fixed], &TABLES[4 - bundle..]));
    assert_eq!(shader.bundle_range(), (arm == Arm::Direct).then_some((2, 6)));
    assert_eq!(shader.user_data_dwords(), if arm == Arm::Direct { 4 } else { 8 });
    assert_eq!(shader.root_dwords(), cost);
}

#[test]
fn mixed_srv_cyclic_layout_and_independent_descriptor_mutations() {
    for dynamic in [false, true] {
        for arm in ARMS {
            let mut shader = generate(dynamic, arm);
            check_layout(&shader, dynamic, arm);
            if arm == Arm::Mixed {
                let first = shader.user_data.len() - 3;
                for i in first..first + 3 {
                    shader.user_data[i].dword ^= 1 << 9;
                    assert!(shader.indexed_srv_inputs().is_none());
                    shader.user_data[i].dword ^= 1 << 9;
                }
                shader.promoted_table_srvs[0].3 = 0x8a;
                assert!(shader.indexed_srv_inputs().is_none());
            }
        }
        for heap in 0..2 {
            for turn in 0..TURNS {
                let (nominal, direct) = inputs(heap, turn, dynamic, Arm::Mixed, None);
                for arm in ARMS {
                    assert_eq!(inputs(heap, turn, dynamic, arm, None).1, direct);
                }
                for logical in 0..4 {
                    let (changed, expected) = inputs(heap, turn, dynamic, Arm::Mixed, Some(logical));
                    // t0 uses its descriptor table. Only t2, t5 and t7
                    // occupy the three consecutive words after the bias.
                    let changed_word = 2 + usize::from(dynamic) + logical;
                    for i in 0..8 {
                        assert_eq!(nominal[i] != changed[i], logical != 0 && i == changed_word);
                    }
                    let start = [4, 8, 16, 12][logical];
                    for i in 0..ROW {
                        // Three in-bounds original reads, plus all t0 loop sites.
                        let touched = (start..start + 3).contains(&i)
                            || (logical == 0 && (CYCLIC..CYCLIC + 2 * SITES).contains(&i));
                        assert_eq!(direct[i] != expected[i], touched, "turn {turn} view {logical} word {i}");
                    }
                }
            }
        }
    }
}

#[test]
#[ignore = "isolated D3D12 ABI and typed/raw SRV readback, no timing"]
fn indexed_srv_heap_readback() {
    assert!(std::env::var_os("LARP_WARP").is_none());
    let sdk = emit::validator::Validator::default_path().expect("dxil.dll");
    let mut checker = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let host = Host::new().unwrap();
    let device = &host.device;
    let mut cases = Vec::new();
    for dynamic in [false, true] {
        for arm in ARMS {
            let mut shader = generate(dynamic, arm);
            checker.validate(&mut shader.dxil).unwrap();
            check_layout(&shader, dynamic, arm);
            let (root, pso) = host.compute_pipeline(&shader).unwrap();
            cases.push((dynamic, arm, root, pso));
        }
    }
    const READS: [Option<usize>; 5] = [None, Some(0), Some(1), Some(2), Some(3)];
    let mutations = 2 * 2 * TURNS * (READS.len() - 1);
    let rows = cases.len() * 2 * TURNS + mutations;
    let bytes = rows * ROW * 4;
    let input_words = 2 * TURNS * 4 * 16;
    let input = buffer(device, input_words * 4, D3D12_HEAP_TYPE_UPLOAD);
    let output = buffer(device, bytes, D3D12_HEAP_TYPE_DEFAULT);
    let back = buffer(device, bytes, D3D12_HEAP_TYPE_READBACK);
    // SAFETY: all resources, descriptors and PSOs remain live until the
    // queue's fence. Each dispatch writes a distinct, aligned UAV row.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        input
            .Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))
            .unwrap();
        assert!(!ptr.is_null());
        for i in 0..input_words {
            ptr.cast::<u32>().add(i).write(source(i));
        }
        input.Unmap(0, None);
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let heaps = [
            view_heap(device, &input, 0, step as usize),
            view_heap(device, &input, 1, step as usize),
        ];
        let samplers: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap();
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
        for (which, heap) in heaps.iter().enumerate() {
            let start = heap.GetGPUDescriptorHandleForHeapStart().ptr;
            let gpu = |slot: u32| D3D12_GPU_DESCRIPTOR_HANDLE {
                ptr: start + u64::from(slot) * u64::from(step),
            };
            list.SetDescriptorHeaps(&[Some(heap.clone()), Some(samplers.clone())]);
            let mut reference = 0;
            for &(dynamic, arm, ref root, ref pso) in &cases {
                list.SetPipelineState(pso);
                list.SetComputeRootSignature(root);
                if arm == Arm::Direct {
                    reference = expected.len();
                }
                let reads = if arm == Arm::Mixed { &READS[..] } else { &READS[..1] };
                for turn in 0..TURNS {
                    for &redirect in reads {
                        let (constants, truth) = inputs(which, turn, dynamic, arm, redirect);
                        list.SetComputeRoot32BitConstants(
                            0,
                            if arm == Arm::Direct { 4 } else { 8 },
                            constants.as_ptr().cast(),
                            0,
                        );
                        let address = output.GetGPUVirtualAddress() + (expected.len() * ROW * 4) as u64;
                        list.SetComputeRootUnorderedAccessView(1, address);
                        if arm != Arm::Indexed {
                            let row = view_turn(turn, redirect, 0);
                            list.SetComputeRootDescriptorTable(2, gpu(direct(row, 0)));
                        }
                        if arm == Arm::Direct {
                            list.SetComputeRootDescriptorTable(3, gpu(direct(turn, 1)));
                        }
                        list.Dispatch(1, 1, 1);
                        expected.push((truth, which, dynamic, arm, turn, redirect, reference + turn));
                    }
                }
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
            assert!(start.elapsed().as_secs() < 10, "diagnostic fence stalled");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason().unwrap();
        let mut ptr = std::ptr::null_mut();
        back.Map(
            0,
            Some(&D3D12_RANGE {
                Begin: 0,
                End: bytes,
            }),
            Some(&mut ptr),
        )
        .unwrap();
        assert!(!ptr.is_null());
        let result = std::slice::from_raw_parts(ptr.cast::<[u32; ROW]>(), rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        for (i, (truth, heap, dynamic, arm, turn, redirect, reference)) in expected.into_iter().enumerate() {
            assert_eq!(
                result[i],
                truth,
                "heap {heap} dynamic {dynamic} {arm:?} turn {turn} redirect {redirect:?}"
            );
            if redirect.is_some() {
                assert_ne!(result[i], result[reference], "undetected redirect at row {i}");
            } else {
                assert_eq!(result[i], result[reference], "direct vs {arm:?} row {i}");
            }
        }
        eprintln!(
            "indexed SRV programs={} dispatches={rows} words={} mixed_redirects={mutations}",
            cases.len(),
            rows * ROW
        );
    }
}
