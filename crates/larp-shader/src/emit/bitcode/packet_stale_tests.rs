//! Offscreen root CBV stress, never bind these fixed rows as root constants.
//! The same 256-byte slots get new contents only after a completed fence.
//! The two joint PSOs intentionally retain the same root signature while
//! alternating between a new binding and inheritance of the current CBV.
use super::*;
use crate::emit::bitcode::packet_static::fixed_fixture;

const EPOCHS: usize = 8;
const SLOTS: usize = WIDTHS.len() * TURNS * 4;
const STRIPS: usize = WIDTHS.len() * TURNS * 8;
type Programs = [Vec<u8>; 5];

fn programs() -> Vec<Programs> {
    let sdk = emit::validator::Validator::default_path().unwrap();
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    WIDTHS
        .into_iter()
        .map(|(m, p)| {
            let (prefix, _) = values(&mut Shader::new(false), m, false);
            let (suffix, _) = values(&mut Shader::new(true), p, false);
            let mut modules = [
                mesh(m, false),
                pixel(m, p, false, false),
                pixel(m, p, true, false),
                fixed_fixture(HwStage::Ms, 0, &prefix, || mesh(m, false))
                    .unwrap_or_else(|| panic!("fixed mesh declined {m}")),
                fixed_fixture(HwStage::Ps, m as u32, &suffix, || pixel(m, p, true, false))
                    .unwrap_or_else(|| panic!("fixed pixel declined {m}+{p}")),
            ];
            assert!(modules[0] != modules[3] && modules[2] != modules[4]);
            assert!(modules[0] == mesh(m, false) && modules[2] == pixel(m, p, true, false));
            // A separately visible use of zero must fail even if the lane
            // would happen to read zero with these inputs.
            assert!(fixed_fixture(HwStage::Ms, 0, &prefix, || mesh(m, true)).is_none());
            assert!(
                fixed_fixture(HwStage::Ps, m as u32, &suffix, || pixel(m, p, true, true)).is_none()
            );
            for (i, code) in modules.iter_mut().enumerate() {
                validator
                    .validate(code)
                    .unwrap_or_else(|e| panic!("shape {m}+{p} module {i} SDK {e}"));
            }
            modules
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Split,
    Dynamic,
    Fixed,
}
struct Strip {
    shape: usize,
    mode: Mode,
    slot: usize,
    expected: Row,
}

fn batch(epoch: usize) -> (Vec<Row>, Vec<Strip>) {
    use Mode::*;
    assert!(epoch < EPOCHS);
    assert_eq!(size_of::<Row>(), PITCH);
    let mut seed = 0x47a3_105du32;
    let mut random = || {
        std::array::from_fn::<_, 64, _>(|_| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            // Every fill differs across epochs even at the same slot.
            seed ^ (epoch as u32).wrapping_mul(0x1d36_62b3)
        })
    };
    let mut packets = Vec::with_capacity(SLOTS);
    let mut strips = Vec::with_capacity(STRIPS);
    for turn in 0..TURNS {
        for i in 0..WIDTHS.len() {
            let shape = (i + turn) % WIDTHS.len();
            let (m, p) = WIDTHS[shape];
            let mut front = random();
            let mut back = random();
            front[m - 1] = 0;
            back[1] = 0;
            let slot = packets.len();
            // Independent expected output, including both poisoned holes,
            // both private zero words and all unused render target lanes.
            let mut clean = [UNREAD; 64];
            clean[..m].copy_from_slice(&front[..m]);
            clean[m..m + p].copy_from_slice(&back[..p]);
            for j in [2, m - 1, m + 1, m + 2] {
                clean[j] = UNREAD;
            }
            let mut a = random();
            a[..m].copy_from_slice(&front[..m]);
            a[m..m + p].copy_from_slice(&back[..p]);
            let mut b = a;
            // Alternate single-bit mutations of either segment at both ends.
            let k = [0, m, if m == 4 { 1 } else { m - 2 }, m + p - 1][turn % 4];
            assert!(![2, m - 1, m + 1, m + 2].contains(&k));
            let bit = 1u32 << ((31 + epoch + turn * 7) % 32);
            b[k] ^= bit;
            let mut changed = clean;
            changed[k] ^= bit;
            packets.extend([a, b, front, back]);
            for (mode, index) in [
                (Split, 2),
                (Fixed, 0),
                (Dynamic, 0),
                (Fixed, 0),
                (Fixed, 1),
                (Fixed, 0),
                (Dynamic, 1),
                (Split, 2),
            ] {
                strips.push(Strip {
                    shape,
                    mode,
                    slot: slot + index,
                    expected: if index == 1 { changed } else { clean },
                });
            }
        }
    }
    assert_eq!((packets.len(), strips.len()), (SLOTS, STRIPS));
    (packets, strips)
}

#[test]
fn fenced_slots_change_all_observable_words() {
    let mut previous: Vec<Strip> = Vec::new();
    for epoch in 0..EPOCHS {
        let (packets, strips) = batch(epoch);
        for (i, d) in strips.iter().enumerate() {
            let (m, p) = WIDTHS[d.shape];
            for j in 0..64 {
                let want = if j >= m + p || [2, m - 1, m + 1, m + 2].contains(&j) {
                    UNREAD
                } else if d.mode == Mode::Split && j >= m {
                    packets[d.slot + 1][j - m]
                } else {
                    packets[d.slot][j]
                };
                assert_eq!(want, d.expected[j]);
                if epoch > 0 && j < m + p && ![2, m - 1, m + 1, m + 2].contains(&j) {
                    assert_eq!(d.slot, previous[i].slot);
                    assert_ne!(d.expected[j], previous[i].expected[j]);
                }
            }
        }
        previous = strips;
    }
}

#[test]
#[ignore = "Windows SDK validation only, isolated child process"]
fn fixed_packet_preflight() {
    let modules = programs();
    eprintln!(
        "fixed packet SDK modules={} observed-zero refusals={} epochs={EPOCHS} strips={}",
        modules.len() * 5,
        modules.len() * 2,
        EPOCHS * STRIPS
    );
}

#[test]
#[ignore = "Windows native dedicated D3D12 test, no timing"]
fn fixed_packet_stale_readback() {
    assert!(!larp_core::host::on_wine() && std::env::var_os("LARP_WARP").is_none());
    let modules = programs();
    let host = Host::new().unwrap();
    let device = &host.device;
    // SAFETY: query the actual adapter and native wave width of this device.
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
        eprintln!("fixed packet NVIDIA device={:x} wave=32", desc.DeviceId);
    }
    let mut states = Vec::new();
    for (i, &(m, p)) in WIDTHS.iter().enumerate() {
        let [ms, ps, shifted, fixed_ms, fixed_ps] = &modules[i];
        let split = root(device, m, p, Arm::Split);
        let joint = root(device, m, p, Arm::Joint);
        let psos = [
            host.mesh_pipeline_with(&split, ms, ps).unwrap(),
            host.mesh_pipeline_with(&joint, ms, shifted).unwrap(),
            host.mesh_pipeline_with(&joint, fixed_ms, fixed_ps).unwrap(),
        ];
        states.push(([split, joint], psos));
    }
    let upload = allocation(device, D3D12_HEAP_TYPE_UPLOAD, SLOTS);
    let back = allocation(device, D3D12_HEAP_TYPE_READBACK, STRIPS);
    // SAFETY: slots are immutable throughout execution. The CPU waits on
    // this list's fence before reading results or modifying any resource,
    // descriptor, or upload word. Each fixed PSO uses a single root CBV.
    unsafe {
        let start = upload.GetGPUVirtualAddress();
        assert!(start != 0 && start % PITCH as u64 == 0);
        let address = |i: usize| {
            assert!(i < SLOTS);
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
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let mut inherited = 0;
        let mut previous: Vec<Strip> = Vec::new();
        for epoch in 0..EPOCHS {
            let (packets, strips) = batch(epoch);
            let mut ptr = std::ptr::null_mut();
            upload
                .Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))
                .unwrap();
            assert!(!ptr.is_null());
            std::ptr::copy_nonoverlapping(packets.as_ptr(), ptr.cast::<Row>(), SLOTS);
            upload.Unmap(0, None);
            let image = allocation(device, D3D12_HEAP_TYPE_DEFAULT, STRIPS);
            device.CreateRenderTargetView(&image, None, rtv);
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
            list.SetDescriptorHeaps(&[Some(views.clone()), Some(samples.clone())]);
            list.ClearRenderTargetView(rtv, &[0.; 4], None);
            list.OMSetRenderTargets(1, Some(&rtv), false, None);
            list.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: PIXELS as i32,
                bottom: STRIPS as i32,
            }]);
            let mut signature = None;
            let mut bound = None;
            for (y, d) in strips.iter().enumerate() {
                let (roots, psos) = &states[d.shape];
                let joint = d.mode != Mode::Split;
                if signature != Some((d.shape, joint)) {
                    list.SetGraphicsRootSignature(&roots[joint as usize]);
                    signature = Some((d.shape, joint));
                    bound = None;
                }
                list.SetPipelineState(&psos[d.mode as usize]);
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    Width: PIXELS as f32,
                    Height: 1.,
                    TopLeftY: y as f32,
                    MaxDepth: 1.,
                    ..Default::default()
                }]);
                if joint && bound == Some(d.slot) {
                    inherited += 1;
                } else {
                    list.SetGraphicsRootConstantBufferView(0, address(d.slot));
                    if !joint {
                        list.SetGraphicsRootConstantBufferView(1, address(d.slot + 1));
                    }
                    bound = Some(d.slot);
                }
                list.DispatchMesh(1, 1, 1);
            }
            resolve(&list, &image, &back, STRIPS);
            list.Close().unwrap();
            queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
            let target = epoch as u64 + 1;
            queue.Signal(&fence, target).unwrap();
            let waiting = std::time::Instant::now();
            while fence.GetCompletedValue() < target {
                assert!(
                    waiting.elapsed().as_secs() < 10,
                    "fixed packet fence stalled"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            device.GetDeviceRemovedReason().unwrap();
            let mut ptr = std::ptr::null_mut();
            back.Map(
                0,
                Some(&D3D12_RANGE {
                    Begin: 0,
                    End: STRIPS * PITCH,
                }),
                Some(&mut ptr),
            )
            .unwrap();
            assert!(!ptr.is_null());
            let data = std::slice::from_raw_parts(ptr.cast::<Row>(), STRIPS).to_vec();
            back.Unmap(0, Some(&D3D12_RANGE::default()));
            for (y, (got, d)) in data.iter().zip(&strips).enumerate() {
                if let Some(j) = got.iter().zip(&d.expected).position(|(a, b)| a != b) {
                    let old = previous.get(y).map(|old| old.expected[j]);
                    panic!(
                        "epoch {epoch} strip {y} shape {:?} {:?} slot {} word {j} actual {:08x} expected {:08x} previous epoch {old:x?}",
                        WIDTHS[d.shape], d.mode, d.slot, got[j], d.expected[j]
                    );
                }
            }
            for group in data.chunks_exact(8) {
                assert!([1, 2, 3, 5, 7].into_iter().all(|i| group[0] == group[i]));
                assert_eq!(group[4], group[6]);
                assert_eq!(
                    group[4]
                        .iter()
                        .zip(&group[0])
                        .map(|(a, b)| (a ^ b).count_ones())
                        .sum::<u32>(),
                    1
                );
            }
            previous = strips;
        }
        assert_eq!(inherited, EPOCHS * STRIPS / 4);
        eprintln!(
            "fixed packet epochs={EPOCHS} slots={SLOTS} rewrites={} strips={} DWORDs={} mutations={} inherited={inherited}",
            SLOTS * (EPOCHS - 1),
            EPOCHS * STRIPS,
            EPOCHS * STRIPS * 64,
            EPOCHS * STRIPS / 8
        );
    }
}
