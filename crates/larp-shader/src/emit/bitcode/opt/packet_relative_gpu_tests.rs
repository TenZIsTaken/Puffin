//! Real MS + PS emitter, synthetic data only. Each draw writes one 16-pixel
//! UINT4 strip. Never use a shifted bootstrap on an ordinary program.
use super::*;
use crate::emit::bitcode::packet_inline::{InlinePlan, fixture};

const MS: usize = 12;
const PS: usize = 8;
const JOINT: usize = 12;

// (original bootstrap index, live DWORD mask). The first layout needs PS
// bias, the second needs MS bias, the last shares the row-zero anchor.
const SHAPES: [[(usize, u64); 2]; 3] = [
    [(4, 0x02f), (2, 0x1a)],
    [(2, 0x0f3), (1, 0x31)],
    [(2, 0x0f1), (1, 0xf1)],
];
const BIASES: [[Option<(u8, u8)>; 2]; 3] = [
    [None, Some((9, 1))],
    [Some((0, 1)), None],
    [None, None],
];

fn metadata(shape: usize, stage: usize) -> Vec<UserData> {
    (0..[MS, PS][stage]).map(|i| {
        if i == SHAPES[shape][stage].0 {
            word(i as u32, RootType::Other(USER_ZERO))
        } else {
            UserData { dword: i as u32, ..word(i as u32, RootType::Constants) }
        }
    }).collect()
}

fn generate(shape: usize, stage: usize) -> Vec<u8> {
    let input = |s: &mut Shader| {
        let words = metadata(shape, stage);
        let (at, live) = SHAPES[shape][stage];
        s.user_data = words.len() as u32;
        let h = s.user_data_handle();
        let bootstrap = read(s, h, at as u32, None);
        let marker = s.m.i32(UNREAD);
        // Every ordinary input exists before cleanup. Only the selected
        // extracts survive DCE. Never export the bootstrap as user data.
        let payload = (0..words.len()).map(|i| {
            if i == at {
                return marker;
            }
            let value = read(s, h, i as u32, Some(bootstrap));
            if live & (1 << i) == 0 { marker } else { value }
        }).collect();
        (words, payload)
    };
    if stage == 0 {
        mesh_with(MS, input)
    } else {
        pixel_with(MS, PS, false, input)
    }
}

struct Strip {
    shape: usize,
    arm: usize, // 0 ordinary, 1 packed, 2 relative
    record: Row,
    expected: Row,
    label: &'static str,
}

fn batch(shape: usize, plans: &[InlinePlan; 2], turn: usize, strips: &mut Vec<Strip>) {
    let base = [0, MS];
    // The oracle consumes only the two original logical arrays. All other
    // output words, including the trailing 11 pixels, must be the marker.
    let mut local: Row = std::array::from_fn(|i| 0xbadd_0000 | i as u32);
    let mut expected = [UNREAD; 64];
    for (stage, (zero, live)) in SHAPES[shape].into_iter().enumerate() {
        local[base[stage] + zero] = 0;
        for j in 0..[MS, PS][stage] {
            if live & (1 << j) != 0 {
                let k = base[stage] + j;
                let bits = (0x9400_1000 | (shape as u32) << 16 | k as u32)
                    ^ (turn as u32 * 0x0140_0400);
                local[k] = bits;
                expected[k] = bits;
            }
        }
    }
    let encode = |plan: &InlinePlan, pad: u32| {
        let mut row = [pad; 64];
        let mut used = [false; JOINT];
        for stage in 0..2 {
            for &(src, dst) in plan.moves(stage) {
                let dst = usize::from(dst);
                assert!(!std::mem::replace(&mut used[dst], true));
                row[dst] = local[base[stage] + usize::from(src)];
            }
            if let Some((dst, value)) = plan.bias(stage) {
                let boot = &mut row[usize::from(dst)];
                assert_eq!(*boot, 0);
                *boot = u32::from(value);
            }
        }
        row
    };
    let packed = encode(&plans[0], 0);
    let relative = encode(&plans[1], 0);
    let guards = encode(&plans[1], 0xdec0_adde);
    assert_ne!(packed[..JOINT], relative[..JOINT]);
    let mut push = |arm, record, expected, label| {
        strips.push(Strip { shape, arm, record, expected, label });
    };
    push(0, local, expected, "ordinary");
    push(1, packed, expected, "packed");
    push(2, relative, expected, "relative");
    push(2, guards, expected, "padding poison");
    // Change exactly one live input in each half. A stale setter or
    // wrong lane must fail even if everything else matches.
    for stage in 0..2 {
        let live = SHAPES[shape][stage].1;
        let src = if turn % 2 == 0 { live.trailing_zeros() } else { 63 - live.leading_zeros() };
        let dst = plans[1].moves(stage).iter().find(|&&(i, _)| u32::from(i) == src).unwrap().1;
        let mut mutation = guards;
        mutation[usize::from(dst)] ^= 1 << ((turn * 7 + stage * 31) % 32);
        let mut changed = expected;
        let k = base[stage] + src as usize;
        changed[k] ^= 1 << ((turn * 7 + stage * 31) % 32);
        push(2, mutation, changed, "live bit");
    }
    // Negative control: dropping a required +1 reads the preceding row.
    // The lowered deltas remain nonnegative and in bounds. Specify the
    // resulting DWORDs independently by hand for these two layouts.
    let mut missed = guards;
    let mut wrong = expected;
    match shape {
        0 => {
            missed[9] = 0;
            wrong[MS + 1] = local[0];
            wrong[MS + 3] = local[1];
            wrong[MS + 4] = local[MS + 1];
        }
        1 => {
            missed[0] = 0;
            wrong[0] = 0;
            wrong[1] = local[MS];
            wrong[4..8].copy_from_slice(&[local[0], local[1], local[MS + 4], local[MS + 5]]);
        }
        _ => {}
    }
    if shape < 2 {
        assert_ne!(wrong, expected);
        push(2, missed, wrong, "dropped bias");
    }
    push(2, relative, expected, "restore");
    push(1, packed, expected, "packed again");
    push(2, relative, expected, "relative again");
}

type Programs = [[Vec<u8>; 2]; 3];

fn prepare() -> (Vec<Programs>, Vec<Strip>) {
    assert!(std::env::args_os().any(|s| s == "--exact"), "run alone");
    struct Restore(bool, u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            emit::set_host_nvidia(self.0);
            emit::set_host_max_wave(self.1);
        }
    }
    let _restore = Restore(emit::host_nvidia(), emit::host_max_wave());
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let sdk = emit::validator::Validator::default_path().expect("Windows SDK validator");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let mut shaders = Vec::new();
    let mut layouts = Vec::new();
    for (shape, pair) in SHAPES.into_iter().enumerate() {
        let (plans, mut programs) = fixture::programs(
            [metadata(shape, 0), metadata(shape, 1)],
            pair.map(|(_, live)| live),
            |stage| generate(shape, stage),
        );
        for plan in &plans {
            assert_eq!(plan.widths(), [MS as u32, PS as u32]);
            assert_eq!(plan.width(), JOINT as u32);
        }
        assert_eq!([0, 1].map(|i| plans[1].bias(i)), BIASES[shape]);
        assert!(programs[1] != programs[2]);
        for (i, module) in programs.iter_mut().flatten().enumerate() {
            validator.validate(module)
                .unwrap_or_else(|err| panic!("layout {shape} module {i} SDK {err}"));
        }
        layouts.push(plans);
        shaders.push(programs);
    }
    let mut strips = Vec::new();
    for turn in 0..TURNS {
        for n in 0..SHAPES.len() {
            let shape = (n + turn) % SHAPES.len();
            batch(shape, &layouts[shape], turn, &mut strips);
        }
    }
    assert_eq!(strips.len(), 29 * TURNS);
    eprintln!("relative SDK modules={} strips={} omitted-bias controls={} live-bit controls={}",
              shaders.len() * 6, strips.len(), TURNS * 2, TURNS * 6);
    (shaders, strips)
}

#[test]
#[ignore = "isolated Windows SDK, no device"]
fn relative_packet_preflight() {
    prepare();
}

#[test]
#[ignore = "isolated native Windows D3D12, --exact, no timing"]
fn relative_packet_readback() {
    assert!(!larp_core::host::on_wine() && std::env::var_os("LARP_WARP").is_none());
    let (programs, strips) = prepare();
    let host = Host::new().unwrap();
    let device = &host.device;
    // SAFETY: query the adapter and wave bounds on this exact device.
    unsafe {
        let factory: IDXGIFactory4 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByLuid(device.GetAdapterLuid()).unwrap();
        let desc = adapter.GetDesc1().unwrap();
        assert_eq!(desc.VendorId, 0x10de);
        let mut wave = D3D12_FEATURE_DATA_D3D12_OPTIONS1::default();
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS1,
            std::ptr::from_mut(&mut wave).cast(),
            size_of_val(&wave) as u32,
        ).unwrap();
        assert_eq!((wave.WaveLaneCountMin, wave.WaveLaneCountMax), (32, 32));
        eprintln!("relative packet NVIDIA device={:x} wave=32", desc.DeviceId);
    }
    let split = root(device, MS, PS, Arm::Constants);
    let shared = make_signature(device, &[D3D12_ROOT_PARAMETER1 {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Constants: D3D12_ROOT_CONSTANTS {
                ShaderRegister: 0,
                RegisterSpace: emit::USER_DATA_SPACE,
                Num32BitValues: JOINT as u32,
            },
        },
    }]);
    let states: Vec<_> = programs.iter().map(|stages| {
        [0, 1, 2].map(|i| {
            let [ms, ps] = &stages[i];
            let sig = if i == 0 { &split } else { &shared };
            host.mesh_pipeline_with(sig, ms, ps).unwrap()
        })
    }).collect();
    let rows = strips.len() + 2;
    assert_eq!(size_of::<Row>(), PITCH);
    let image = allocation(device, D3D12_HEAP_TYPE_DEFAULT, rows);
    let back = allocation(device, D3D12_HEAP_TYPE_READBACK, rows);
    // SAFETY: all constants are initialized for the active root signature.
    // No VA, descriptor load, indirect work, concurrent mutation or alias.
    // Retain the allocator, states, resources and heaps through retirement.
    let got = unsafe {
        let heap = |kind, flags| -> ID3D12DescriptorHeap {
            device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind, Flags: flags, NumDescriptors: 1, NodeMask: 0,
            }).unwrap()
        };
        let views = heap(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE);
        let samplers = heap(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE);
        let rtvs = heap(D3D12_DESCRIPTOR_HEAP_TYPE_RTV, D3D12_DESCRIPTOR_HEAP_FLAG_NONE);
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&image, None, rtv);
        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT).unwrap();
        let list: ID3D12GraphicsCommandList6 = device.CreateCommandList(
            0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None::<&ID3D12PipelineState>,
        ).unwrap();
        list.SetDescriptorHeaps(&[Some(views.clone()), Some(samplers.clone())]);
        list.ClearRenderTargetView(rtv, &[0.; 4], None);
        list.OMSetRenderTargets(1, Some(&rtv), false, None);
        let mut previous = None;
        for (i, strip) in strips.iter().enumerate() {
            let y = (i + 1) as i32;
            list.RSSetScissorRects(&[RECT { left: 0, top: y, right: PIXELS as i32, bottom: y + 1 }]);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: PIXELS as f32, Height: 1., TopLeftY: y as f32, MaxDepth: 1.,
                ..Default::default()
            }]);
            let ordinary = strip.arm == 0;
            // Retain the very same root across packed <-> relative PSO changes.
            if previous != Some(ordinary) {
                list.SetGraphicsRootSignature(if ordinary { &split } else { &shared });
                previous = Some(ordinary);
            }
            list.SetPipelineState(&states[strip.shape][strip.arm]);
            let ptr = strip.record.as_ptr();
            if ordinary {
                list.SetGraphicsRoot32BitConstants(0, MS as u32, ptr.cast(), 0);
                list.SetGraphicsRoot32BitConstants(1, PS as u32, ptr.add(MS).cast(), 0);
            } else {
                list.SetGraphicsRoot32BitConstants(0, JOINT as u32, ptr.cast(), 0);
            }
            list.DispatchMesh(1, 1, 1);
        }
        resolve(&list, &image, &back, rows);
        list.Close().unwrap();
        let queue: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
            Type: D3D12_COMMAND_LIST_TYPE_DIRECT, ..Default::default()
        }).unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        // No unwinding with live device work in this standalone process.
        if queue.Signal(&fence, 1).is_err() {
            std::process::exit(125);
        }
        let start = std::time::Instant::now();
        while fence.GetCompletedValue() == 0 {
            if start.elapsed().as_secs() >= 10 {
                std::process::exit(124);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason().unwrap();
        assert_eq!(fence.GetCompletedValue(), 1);
        let mut ptr = std::ptr::null_mut();
        back.Map(0, Some(&D3D12_RANGE { Begin: 0, End: rows * PITCH }), Some(&mut ptr)).unwrap();
        assert!(!ptr.is_null() && ptr.cast::<Row>().is_aligned());
        let data = std::slice::from_raw_parts(ptr.cast::<Row>(), rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        data
    };
    assert_eq!(got[0], [0; 64]);
    assert_eq!(got[rows - 1], [0; 64]);
    for (i, strip) in strips.iter().enumerate() {
        if let Some(j) = got[i + 1].iter().zip(&strip.expected).position(|(a, b)| a != b) {
            panic!("layout {} strip {i} {} word {j} got {:08x} expected {:08x}",
                   strip.shape, strip.label, got[i + 1][j], strip.expected[j]);
        }
    }
    eprintln!("relative readback PSOs={} strips={} DWORDs={} guard DWORDs=128",
              states.len() * 3, strips.len(), strips.len() * 64);
}
