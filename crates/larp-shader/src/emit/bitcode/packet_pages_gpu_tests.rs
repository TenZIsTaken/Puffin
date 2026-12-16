//! WARP-only test of the retained-root byte-offset projection. A procedural
//! VS forwards the same flat integer prefix as the mesh test. No mesh
//! capability or title asset is required. This exercises the actual emitted
//! PS and D3D12 root changes, not the GPU crate's resolver or list caches.

use super::*;
use crate::emit::bitcode::opt::table_projection::fed::test_finish_pages;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST;

// Two adjacent selected roots, sparse roots, then the same nonzero rank
// pair as the 64ea pixel layout. Keep ordinary roots alive alongside them.
const CASES: [(Shape, [usize; 2]); 3] = [
    ((8, 8, 2), [0, 1]),
    ((4, 12, 3), [0, 2]),
    ((12, 12, 4), [1, 2]),
];
const ROWS: usize = 1 + 4 * TURNS;
const GROUP: usize = 8;

fn vertex(width: usize) -> Vec<u8> {
    let mut s = Shader::new(false);
    s.inputs.push(SigElement {
        cols: 1,
        ..signature("SV_VertexID", 1, 0, 0, 0, 1, 5)
    });
    s.outputs.push(signature("SV_Position", 3, 0, 0, 0, 15, 9));
    s.outputs
        .extend((0..width as u32 / 4).map(|j| varying(j, false)));
    let b = s.entry;
    let (words, payload) = values(&mut s, width, true);
    let zero = s.m.i32(0);
    let first = s.m.i8(0);
    let undef = s.m.undef(s.t.i32);
    let lane = s.op(
        b,
        "loadInput.i32",
        Attr::ReadNone,
        s.t.i32,
        4,
        &[zero, zero, first, undef],
    );
    let [lo, hi, z, w] = [-1f32, 3., 0.5, 1.].map(|f| s.m.f32(f.to_bits()));
    let [x, y] = [1, 2].map(|k| {
        let id = s.m.i32(k);
        let hit = s.m.cmp(b, pred::EQ, lane, id);
        s.m.select(b, hit, hi, lo)
    });
    for (i, v) in [x, y, z, w].into_iter().chain(payload).enumerate() {
        let row = s.m.i32(i as u32 / 4);
        let col = s.m.i8((i % 4) as u8);
        let name = if i < 4 {
            "storeOutput.f32"
        } else {
            "storeOutput.i32"
        };
        s.op(b, name, Attr::NoUnwind, s.t.void, 5, &[row, zero, col, v]);
    }
    s.m.terminate(b, Term::Ret);
    assert!(matches!(attempt(Request::Pending(0), &mut s, &words, true),
                     Request::Verified(n) if n == width as u32));
    s.finish()
}

fn validated() -> Vec<[Vec<u8>; 3]> {
    let sdk = emit::validator::Validator::default_path().expect("Windows SDK dxil.dll");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    CASES
        .into_iter()
        .map(|(shape @ (m, p, _), selected)| {
            let mut regs =
                selected.map(|k| (emit::PROMOTED_SRV_BASE + k as u8, 144 + 8 * k as u32));
            let pages = |r: &[(u8, u32)]| {
                test_finish_pages(
                    shader(shape),
                    r,
                    emit::heap_view_slot(),
                    (m + p) as u32,
                    (m + 1) as u32,
                    (m + p - 1) as u32,
                )
            };
            let ordinary = shader(shape).finish();
            let rebased = pages(&regs).expect("complete page bounds refused");
            assert_ne!(ordinary, rebased);
            assert_ne!(
                rebased,
                project(shape, &regs, true).expect("fixed-heap control refused")
            );
            assert_eq!(ordinary, shader(shape).finish());
            for i in 0..2 {
                regs[i].1 -= 4;
                assert!(pages(&regs).is_none(), "unproved last lane");
                regs[i].1 += 4;
            }
            let mut modules = [vertex(m), ordinary, rebased];
            for (i, bytes) in modules.iter_mut().enumerate() {
                validator
                    .validate(bytes)
                    .unwrap_or_else(|e| panic!("shape {shape:?}, module {i}: {e}"));
            }
            modules
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Variant {
    Ordinary,
    Pages,
    WrongOffset,
    WrongBuffer,
    ChangedPackedBias,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Root {
    buffer: usize,
    bytes: usize,
}

struct Draw {
    case: usize,
    variant: Variant,
    packet: Row,
    roots: [Root; 4],
    expected: Row,
}

fn source(turn: usize, k: usize) -> (usize, usize, usize) {
    // Consecutive turns share a buffer, with disjoint 256-byte slices.
    // The expected data and addresses are constructed in DWORDs.
    let bank = (k + turn / 2) % 2;
    let first = (1 + 4 * turn + k) * 64 + 4 * (1 + (turn + k) % 3);
    (bank, first, (turn + 3 * k) % 4)
}

fn draw(case: usize, turn: usize, variant: Variant, data: &[Row]) -> Draw {
    let (shape @ (m, p, n), selected) = CASES[case];
    let suffix = m + p;
    let mut packet: Row = std::array::from_fn(|j| {
        ((j + 1 + 64 * turn + 1024 * case) as u32).wrapping_mul(0x9e37_79b9)
    });
    packet[m - 1] = 0;
    packet[m] = (turn / 4) as u32;
    packet[m + 1] = 0;
    packet[suffix - 1] = 0x9137_5d00;
    let mut locations = [0; 4];
    let mut bias = [0; 4];
    let mut roots = [Root {
        buffer: 0,
        bytes: 0,
    }; 4];
    for k in 0..n {
        let (mut bank, first, shift) = source(turn, k);
        let rank = selected.iter().position(|&i| i == k);
        let mutant = k == selected[turn % 2];
        if mutant && variant == Variant::WrongBuffer {
            bank ^= 1;
        }
        let delta = usize::from(mutant && variant == Variant::WrongOffset);
        // Oracle indexes the source array without decoding any suffix,
        // packed bits or actual root pointers sent to the command list.
        locations[k] = bank * ROWS * 64 + first + delta;
        bias[k] = shift;
        packet[suffix - 1] |= (shift as u32) << (k * 2);
        if mutant && variant == Variant::ChangedPackedBias {
            packet[suffix - 1] ^= 1 << (k * 2);
        }
        roots[k] = Root {
            buffer: bank,
            bytes: first * 4,
        };
        let mut offset = shift * 4;
        if let Some(rank) = rank
            && variant != Variant::Ordinary
        {
            // Test the byte-valued record ABI, including every bias.
            offset += roots[k].bytes + delta * 4;
            packet[suffix + rank] = u32::try_from(offset).unwrap();
            roots[k].bytes = 0;
        }
        let start = roots[k].bytes + offset;
        assert_eq!(roots[k].bytes % 16, 0);
        assert!(start + 144 + 8 * k <= ROWS * PITCH);
        assert_eq!(start / PITCH, (start + 143 + 8 * k) / PITCH);
    }
    let expected = oracle(shape, &packet, data, locations, bias);
    Draw {
        case,
        variant,
        packet,
        roots,
        expected,
    }
}

fn fixture() -> (Vec<Row>, Vec<Draw>) {
    use Variant::*;
    assert_eq!(TURNS, 8);
    assert_eq!(PITCH, size_of::<Row>());
    // Distinct positive normal f32 bits in two separate backing buffers.
    let mut data: Vec<Row> = (0..2 * ROWS)
        .map(|r| std::array::from_fn(|i| 0x3f00_0000 | (64 * r + i) as u32))
        .collect();
    for t in 4..TURNS {
        for k in 0..4 {
            let (bank, first, shift) = source(t, k);
            let last = first + shift + 35 + 2 * k;
            // A synthetic padded final DWORD followed by a live canary.
            data[bank * ROWS + last / 64][last % 64] = 0;
        }
    }
    let mut draws = Vec::new();
    for case in 0..CASES.len() {
        for turn in 0..TURNS {
            for (t, variant) in [
                (turn, Ordinary),
                (turn, Pages),
                (turn ^ 1, Pages),
                (turn ^ 1, WrongOffset),
                (turn ^ 1, WrongBuffer),
                (turn ^ 1, ChangedPackedBias),
                (turn ^ 1, Pages),
                (turn ^ 1, Ordinary),
            ] {
                draws.push(draw(case, t, variant, &data));
            }
        }
    }
    (data, draws)
}

fn check(rows: &[Row]) {
    assert_eq!(rows.len(), CASES.len() * TURNS * GROUP);
    for group in rows.chunks_exact(GROUP) {
        assert_eq!(group[0], group[1]);
        assert_eq!(group[2], group[6]);
        assert_eq!(group[2], group[7]);
        // Exactly two uint4 results from one selected binding change.
        assert_eq!(diff(&group[2], &group[3]), 8);
        assert_eq!(diff(&group[2], &group[4]), 8);
        // Selected reads no longer consume those bits, but the PS also
        // exports the packed word itself. No other value should change.
        assert_eq!(diff(&group[2], &group[5]), 1);
    }
}

#[test]
fn owner_and_byte_mutations_are_observable() {
    let (_, draws) = fixture();
    check(&draws.iter().map(|d| d.expected).collect::<Vec<_>>());
    for group in draws.chunks_exact(GROUP) {
        for k in CASES[group[0].case].1 {
            assert_eq!(group[1].roots[k], group[2].roots[k]);
            assert_ne!(group[6].roots[k], group[7].roots[k]);
        }
    }
}

#[test]
#[ignore = "isolated SDK validation of synthetic page-based projection, --exact"]
fn pages_preflight() {
    let _settings = Settings::isolate();
    assert_eq!(validated().len(), CASES.len());
    eprintln!(
        "pages SDK VS/PS shapes={} modules={}",
        CASES.len(),
        CASES.len() * 3
    );
}

#[test]
#[ignore = "isolated synthetic WARP page readback, LARP_WARP=1 and --exact"]
fn pages_warp_readback() {
    let _settings = Settings::isolate();
    assert!(!larp_core::host::on_wine());
    assert_eq!(std::env::var("LARP_WARP").as_deref(), Ok("1"));
    let host = Host::new().expect("SM6.6 WARP");
    let device = &host.device;
    // SAFETY: query only this live device and the factory's WARP adapter.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
        let warp: IDXGIAdapter1 = factory.EnumWarpAdapter().unwrap();
        let desc = warp.GetDesc1().unwrap();
        let luid = device.GetAdapterLuid();
        assert_ne!(desc.Flags & 2, 0);
        assert_eq!(desc.AdapterLuid.HighPart, luid.HighPart);
        assert_eq!(desc.AdapterLuid.LowPart, luid.LowPart);
    }
    let (data, draws) = fixture();
    check(&draws.iter().map(|d| d.expected).collect::<Vec<_>>());
    let states: Vec<_> = validated()
        .into_iter()
        .zip(CASES)
        .map(|([vs, ps, pages], ((_, _, n), _))| {
            let root = ordinary_root(device, n, true);
            let ordinary = host.pipeline_with(&root, &vs, &ps).expect("ordinary PSO");
            let projected = host
                .pipeline_with(&root, &vs, &pages)
                .expect("retained root PSO");
            (root, ordinary, projected)
        })
        .collect();
    let rows = draws.len() + 2;
    let image = allocation(device, D3D12_HEAP_TYPE_DEFAULT, rows);
    let back = allocation(device, D3D12_HEAP_TYPE_READBACK, rows);
    let records = upload(device, &draws.iter().map(|d| d.packet).collect::<Vec<_>>());
    let buffers = [upload(device, &data[..ROWS]), upload(device, &data[ROWS..])];
    let poison = upload(device, &[[0x3f7f_ffff; 64]; ROWS]);
    let mut sent = 0;
    let mut reused = 0;
    // SAFETY: private full-width triangle draws. All roots and offset
    // ranges, including negative controls, are checked within the two live
    // buffers. Data, descriptors, list and states outlive fence completion.
    let actual = unsafe {
        let starts = buffers.each_ref().map(|b| b.GetGPUVirtualAddress());
        assert_ne!(starts[0], starts[1]);
        assert!(starts.iter().all(|&gpu| gpu != 0 && gpu % 16 == 0));
        let cbv = records.GetGPUVirtualAddress();
        assert!(cbv != 0 && cbv % PITCH as u64 == 0);
        let heap = |kind, flags, count| -> ID3D12DescriptorHeap {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    Flags: flags,
                    NumDescriptors: count,
                    NodeMask: 0,
                })
                .unwrap()
        };
        let rtvs = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            1,
        );
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&image, None, rtv);
        let views = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            VIEWS,
        );
        let samplers = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            1,
        );
        // An accidental read of the previous FED slot must not pass.
        let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0,
                    NumElements: (ROWS * 64) as u32,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        for i in 0..VIEWS {
            let ptr = views.GetCPUDescriptorHandleForHeapStart().ptr + (i * step) as usize;
            device.CreateShaderResourceView(
                &poison,
                Some(&desc),
                D3D12_CPU_DESCRIPTOR_HANDLE { ptr },
            );
        }
        let alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let list: ID3D12GraphicsCommandList6 = device
            .CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &alloc,
                None::<&ID3D12PipelineState>,
            )
            .unwrap();
        list.SetDescriptorHeaps(&[Some(views.clone()), Some(samplers.clone())]);
        list.ClearRenderTargetView(rtv, &[0.; 4], None);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        let mut previous = None;
        let mut addresses = [None; 4];
        for (y, d) in draws.iter().enumerate() {
            let (root, ordinary, pages) = &states[d.case];
            if previous != Some(d.case) {
                list.SetGraphicsRootSignature(root);
                addresses.fill(None);
                previous = Some(d.case);
            }
            list.SetPipelineState(if d.variant == Variant::Ordinary {
                ordinary
            } else {
                pages
            });
            list.SetGraphicsRootConstantBufferView(0, cbv.checked_add((y * PITCH) as u64).unwrap());
            let ((_, _, n), _) = CASES[d.case];
            for (k, r) in d.roots[..n].iter().enumerate() {
                let gpu = starts[r.buffer].checked_add(r.bytes as u64).unwrap();
                if addresses[k] != Some(gpu) {
                    list.SetGraphicsRootShaderResourceView(1 + k as u32, gpu);
                    addresses[k] = Some(gpu);
                    sent += 1;
                } else {
                    reused += 1;
                }
            }
            list.RSSetScissorRects(&[RECT {
                left: 0,
                right: PIXELS as i32,
                top: y as i32 + 1,
                bottom: y as i32 + 2,
            }]);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: PIXELS as f32,
                Height: 1.,
                TopLeftY: (y + 1) as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]);
            list.DrawInstanced(3, 1, 0, 0);
        }
        resolve(&list, &image, &back, rows);
        list.Close().unwrap();
        run(device, &list);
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
        assert!(!ptr.is_null() && ptr.cast::<Row>().is_aligned());
        let result = std::slice::from_raw_parts(ptr.cast::<Row>(), rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        result
    };
    assert!(reused >= CASES.len() * TURNS * 2 && sent > 0);
    assert_eq!(actual[0], [0; 64]);
    assert_eq!(actual[rows - 1], [0; 64]);
    for (i, d) in draws.iter().enumerate() {
        assert_eq!(
            actual[i + 1],
            d.expected,
            "case {} strip {i} {:?}",
            d.case,
            d.variant
        );
    }
    check(&actual[1..rows - 1]);
    eprintln!(
        "WARP retained-root pages shapes={} strips={} guard_rows=2 checked_dwords={} roots={sent} reused={reused}",
        CASES.len(),
        draws.len(),
        rows * 64
    );
}
