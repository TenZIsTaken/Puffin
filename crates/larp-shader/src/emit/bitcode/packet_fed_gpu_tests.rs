//! Dynamic pixel raw-SRV projection. One unchanged mesh program and one
//! shared b0 address per pair. The original pixel program reads t128.. in
//! space 1. Its projected twin reads the fixed raw descriptor with dynamic
//! byte offsets in the suffix. All data and resources are synthetic.

use super::*;
use crate::emit::bitcode::opt::table_projection::fed::{test_finish, test_finish_biased};

#[path = "packet_fed_transition_tests.rs"]
mod transitions;
#[path = "packet_pages_gpu_tests.rs"]
mod pages;

// Mesh and PS payloads in DWORDs, followed by the selected register count.
const SHAPES: [(usize, usize, usize); 3] = [(8, 8, 2), (4, 12, 3), (12, 8, 4)];
const SLOT: u32 = 5;
const VIEWS: u32 = 8;
const SOURCE_ROWS: usize = 1 + TURNS * 8;
const PER_TURN: usize = 13;
const BIASED_PER_TURN: usize = PER_TURN + 3;
type Shape = (usize, usize, usize);

/// Match the ordinary promoted constant-offset path, including its raw
/// load clamp at lowering. Only the real optimizer can prove it redundant.
fn raw(s: &mut Shader, block: usize, h: V, shift: V, bytes: u32, commute: bool) -> [V; 4] {
    let k = s.m.i32(bytes);
    let at = if commute {
        s.m.bin(block, Bin::Add, shift, k)
    } else {
        s.m.bin(block, Bin::Add, k, shift)
    };
    let undef = s.m.undef(s.t.i32);
    let mask = s.m.i8(15);
    let align = s.m.i32(4);
    let r = s.op(
        block,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        s.t.res_ret,
        139,
        &[h, at, undef, mask, align],
    );
    std::array::from_fn(|i| {
        let x = s.m.extract(block, r, i as u32);
        s.m.cast(block, Cast::Bitcast, x, s.t.i32)
    })
}

fn promoted(s: &mut Shader, shift_word: V, k: usize) -> (V, V) {
    let h = s.root_srv_handle(emit::PROMOTED_SRV_BASE + k as u8);
    let b = s.entry;
    let mask = s.m.i32(12);
    let bias = match k {
        0 => {
            let three = s.m.i32(3);
            let two = s.m.i32(2);
            let bits = s.m.bin(b, Bin::And, shift_word, three);
            s.m.bin(b, Bin::Shl, bits, two)
        }
        1 => s.m.bin(b, Bin::And, shift_word, mask),
        _ => {
            let by = s.m.i32((2 * k - 2) as u32);
            let bits = s.m.bin(b, Bin::LShr, shift_word, by);
            s.m.bin(b, Bin::And, bits, mask)
        }
    };
    (h, bias)
}

fn shader((m, p, n): Shape) -> Shader {
    assert!(m + p + 8 * n < 64);
    let mut s = Shader::new(true);
    s.inputs.push(signature("SV_Position", 3, 0, 0, 4, 1, 9));
    s.inputs.extend((0..m as u32 / 4).map(|i| varying(i, true)));
    s.outputs.push(signature("SV_Target", 16, 0, 0, 0, 15, 5));
    let b = s.entry;
    let zero = s.m.i32(0);
    let first = s.m.i8(0);
    let undef = s.m.undef(s.t.i32);

    // Bootstrap USER_ZERO from an absolute b0 row. Every other b0 field,
    // including the packed biases, uses the dependent row expression.
    s.user_data = p as u32;
    let cb = s.user_data_handle();
    let z = read(&mut s, cb, 1, None);
    let mut words = Vec::new();
    let mut ps = Vec::new();
    for j in 0..p {
        let i = j as u32;
        match j {
            1 => {
                words.push(word(i, RootType::Other(USER_ZERO)));
                ps.push(z);
            }
            2 => ps.push(s.m.i32(UNREAD)),
            _ => {
                words.push(if j + 1 == p {
                    word(i, RootType::Other(emit::USER_PROMOTED_SRV_SHIFTS))
                } else {
                    UserData {
                        dword: i,
                        ..word(i, RootType::Constants)
                    }
                });
                ps.push(read(&mut s, cb, i, Some(z)));
            }
        }
    }

    let x = s.op(
        b,
        "loadInput.f32",
        Attr::ReadNone,
        s.t.f32,
        4,
        &[zero, zero, first, undef],
    );
    let column = s.m.cast(b, Cast::FpToUi, x, s.t.i32);
    let mut payload = Vec::new();
    for i in 0..m {
        let id = s.m.i32(1 + i as u32 / 4);
        let col = s.m.i8((i % 4) as u8);
        payload.push(s.op(
            b,
            "loadInput.i32",
            Attr::ReadNone,
            s.t.i32,
            4,
            &[id, zero, col, undef],
        ));
    }
    payload.extend_from_slice(&ps);
    let resources: Vec<_> = (0..n).map(|k| promoted(&mut s, ps[p - 1], k)).collect();
    for (k, &(h, bias)) in resources.iter().enumerate() {
        payload.extend(raw(&mut s, b, h, bias, 16 * k as u32, k % 2 != 0));
    }
    // Real branch and merge, with two *different* nonzero literal ranges.
    let [left, right, merge] = std::array::from_fn(|_| s.m.new_block());
    let take_left = s.m.cmp(b, pred::EQ, ps[0], zero);
    s.m.terminate(b, Term::CondBr(take_left, left, right));
    for (k, &(h, bias)) in resources.iter().enumerate() {
        let a = raw(&mut s, left, h, bias, 64 + 4 * k as u32, false);
        let b = raw(&mut s, right, h, bias, 128 + 8 * k as u32, true);
        for i in 0..4 {
            let v = s.m.phi(merge, s.t.i32);
            s.m.set_phi(v, vec![(a[i], left), (b[i], right)]);
            payload.push(v);
        }
    }
    s.m.terminate(left, Term::Br(merge));
    s.m.terminate(right, Term::Br(merge));

    let mut out = [s.m.i32(UNREAD); 4];
    for (j, row) in payload.chunks_exact(4).enumerate() {
        let x = s.m.i32(j as u32);
        let hit = s.m.cmp(merge, pred::EQ, column, x);
        for i in 0..4 {
            out[i] = s.m.select(merge, hit, row[i], out[i]);
        }
    }
    for (i, value) in out.into_iter().enumerate() {
        let lane = s.m.i8(i as u8);
        s.op(
            merge,
            "storeOutput.i32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[zero, zero, lane, value],
        );
    }
    s.m.terminate(merge, Term::Ret);
    assert!(matches!(
        attempt(Request::Pending(m as u32), &mut s, &words, true),
        Request::Applied(width) if width == (m + p) as u32
    ));
    s
}

fn project(shape: Shape, regs: &[(u8, u32)], biased: bool) -> Option<Vec<u8>> {
    let (m, p, _) = shape;
    let finish = if biased {
        test_finish_biased
    } else {
        test_finish
    };
    finish(
        shader(shape),
        regs,
        emit::heap_view_slot(),
        (m + p) as u32,
        (m + 1) as u32,
        (m + p - 1) as u32,
    )
}

struct Settings(bool, u32, u32, u32);

impl Settings {
    fn isolate() -> Self {
        assert!(std::env::args_os().any(|s| s == "--exact"), "run alone");
        let restore = Self(
            emit::host_nvidia(),
            emit::host_max_wave(),
            emit::view_title_limit(),
            emit::view_heap_limit(),
        );
        emit::set_host_nvidia(true);
        emit::set_host_max_wave(32);
        emit::set_view_title_limit(SLOT - 1);
        emit::set_view_heap_limit(VIEWS - 1);
        assert_eq!(emit::heap_view_slot(), SLOT);
        restore
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        emit::set_host_nvidia(self.0);
        emit::set_host_max_wave(self.1);
        emit::set_view_title_limit(self.2);
        emit::set_view_heap_limit(self.3);
    }
}

fn programs(biased: bool) -> Vec<[Vec<u8>; 3]> {
    let sdk = emit::validator::Validator::default_path().expect("Windows SDK dxil.dll");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    SHAPES
        .into_iter()
        .map(|shape @ (m, _, n)| {
            let mut regs: Vec<_> = (0..n)
                .map(|k| (emit::PROMOTED_SRV_BASE + k as u8, 144 + 8 * k as u32))
                .collect();
            let ms = mesh(m, true);
            let ordinary = shader(shape).finish();
            let fed = project(shape, &regs, biased)
                .unwrap_or_else(|| panic!("declined complete shape {shape:?}"));
            assert!(ordinary != fed && ordinary == shader(shape).finish());
            if biased {
                assert!(fed != project(shape, &regs, false).unwrap());
            }
            // The last branch touches the final DWORD of its proved range.
            regs[n - 1].1 -= 4;
            assert!(project(shape, &regs, biased).is_none());
            let mut modules = [ms, ordinary, fed];
            for (i, code) in modules.iter_mut().enumerate() {
                validator
                    .validate(code)
                    .unwrap_or_else(|e| panic!("shape {shape:?} module {i} SDK {e}"));
            }
            modules
        })
        .collect()
}

struct Strip {
    shape: usize,
    projected: bool,
    record: usize,
    roots: [usize; 4],
    expected: Row,
}

struct Inputs {
    raw: Vec<Row>,
    cbv: Vec<Row>,
    strips: Vec<Strip>,
}

// Work from the intended source DWORDs and independent per-register bias,
// without decoding either the packet offsets or the shader shift expression.
fn oracle((m, p, n): Shape, packet: &Row, raw: &[Row], roots: [usize; 4], bias: [usize; 4]) -> Row {
    let suffix = m + p;
    let mut out = [UNREAD; 64];
    out[..suffix].copy_from_slice(&packet[..suffix]);
    out[2] = UNREAD;
    out[m + 2] = UNREAD;
    for k in 0..n {
        let base = roots[k] + bias[k];
        for (r, at) in [
            (k, base + 4 * k),
            (
                n + k,
                base + if packet[m] == 0 { 16 + k } else { 32 + 2 * k },
            ),
        ] {
            assert!(at + 4 <= raw.len() * 64 && at / 64 == (at + 3) / 64);
            let from = at % 64;
            out[suffix + 4 * r..suffix + 4 * r + 4].copy_from_slice(&raw[at / 64][from..from + 4]);
        }
    }
    out
}

fn diff(a: &Row, b: &Row) -> usize {
    a.iter().zip(b).filter(|(x, y)| x != y).count()
}

// The CPU reads the existing packed word once and changes only the suffix.
// The independent oracle above uses the intended source DWORDs directly.
fn prebias(packet: &mut Row, suffix: usize, n: usize) {
    let packed = packet[suffix - 1];
    for k in 0..n {
        let at = &mut packet[suffix + k];
        assert_eq!(*at % 16, 0);
        *at = at.checked_add(4 * ((packed >> (2 * k)) & 3)).unwrap();
        assert!(*at as usize + 144 + 8 * k <= SOURCE_ROWS * PITCH);
    }
}

fn inputs(biased: bool) -> Inputs {
    assert_eq!(std::mem::size_of::<Row>(), PITCH);
    assert_eq!(TURNS, 8);
    let mut raw = Vec::new();
    for row in 0..SOURCE_ROWS {
        // Distinct positive finite floats, compared as exact raw bits.
        raw.push(std::array::from_fn::<_, 64, _>(|i| {
            0x3f00_0000 | (((64 * row + i) as u32).wrapping_mul(0x7a93) & 0x007f_ffff)
        }));
    }
    let mut cbv = Vec::new();
    let mut strips = Vec::new();
    for turn in 0..TURNS {
        let roots: [usize; 4] =
            std::array::from_fn(|k| (1 + 8 * turn + 2 * k) * 64 + 4 * (1 + (turn + k) % 3));
        let bias: [usize; 4] = std::array::from_fn(|k| (turn + 3 * k) % 4);
        let packed = |fields: [usize; 4]| {
            fields
                .iter()
                .enumerate()
                .fold(0x9137_5d00, |v, (k, &b)| v | ((b as u32) << (k * 2)))
        };
        for k in 0..4 {
            // The adjacent alias differs only in one live component.
            let page = roots[k] / 64;
            let at = roots[k] % 64 + bias[k] + 4 * k + ((turn + k) % 4);
            raw[page + 1] = raw[page];
            raw[page + 1][at] ^= 0x0001_0021;
        }
        for (shape, dims @ (m, p, n)) in SHAPES.into_iter().enumerate() {
            let suffix = m + p;
            let mut packet: Row = std::array::from_fn(|j| {
                ((shape * 1024 + turn * 64 + j + 1) as u32).wrapping_mul(0x9e37_79b9)
            });
            packet[m - 1] = 0;
            packet[m] = (turn / 4) as u32;
            packet[m + 1] = 0;
            packet[suffix - 1] = packed(bias);
            for k in 0..n {
                packet[suffix + k] = (4 * roots[k]) as u32;
            }

            let k = turn % n;
            let mut moved = packet;
            let mut shifted_roots = roots;
            shifted_roots[k] += 64;
            moved[suffix + k] += PITCH as u32;
            let mut changed = packet;
            let mut shifted_bias = bias;
            shifted_bias[k] = (bias[k] + 1) % 4;
            changed[suffix - 1] = packed(shifted_bias);
            let mut front = packet;
            front[0] ^= 0x8010_0100;
            let mut branch = packet;
            branch[m] ^= 1;

            let original = oracle(dims, &packet, &raw, roots, bias);
            let offset = oracle(dims, &moved, &raw, shifted_roots, bias);
            let shifted = oracle(dims, &changed, &raw, roots, shifted_bias);
            let earlier = oracle(dims, &front, &raw, roots, bias);
            let other = oracle(dims, &branch, &raw, roots, bias);
            assert_eq!(diff(&offset, &original), 1);
            assert_eq!(diff(&shifted, &original), 9);
            assert_eq!(diff(&earlier, &original), 1);
            assert_eq!(diff(&other, &original), 1 + 4 * n);
            let start = cbv.len();
            let mut records = [packet, moved, changed, front, branch];
            if biased {
                for record in &mut records {
                    prebias(record, suffix, n);
                }
            }
            cbv.extend(records);
            let mut push = |projected, delta: usize, roots, expected| {
                strips.push(Strip {
                    shape,
                    projected,
                    record: start + delta,
                    roots,
                    expected,
                });
            };
            // Even with altered b0 suffix bytes, t128.. on the original
            // PSO still read the same source until the actual root changes.
            push(false, 0, roots, original);
            push(true, 0, roots, original);
            push(false, 1, roots, original);
            push(true, 1, shifted_roots, offset);
            push(false, 1, shifted_roots, offset);
            for (d, expected) in [(2, shifted), (3, earlier), (4, other), (0, original)] {
                push(true, d, roots, expected);
                push(false, d, roots, expected);
            }
            if biased {
                // Flip bit zero in t128's packed field and republish its
                // byte address. The two source vectors move by one DWORD.
                let mut low = packet;
                low[suffix - 1] ^= 1;
                let mut fields = bias;
                fields[0] ^= 1;
                let changed = oracle(dims, &low, &raw, roots, fields);
                prebias(&mut low, suffix, n);
                assert_eq!(diff(&low, &records[0]), 2);
                assert_eq!(diff(&changed, &original), 9);
                // Negative control: alter just the packed word after
                // publication. Its output must change, but the projected
                // loads must still use the unmodified in-range addresses.
                let mut packed_only = records[0];
                packed_only[suffix - 1] ^= 1;
                let mut expected = original;
                expected[suffix - 1] ^= 1;
                cbv.extend([low, packed_only]);
                push(false, 5, roots, changed);
                push(true, 5, roots, changed);
                push(true, 6, roots, expected);
            }
        }
    }
    let per_turn = if biased { BIASED_PER_TURN } else { PER_TURN };
    assert_eq!(strips.len(), TURNS * SHAPES.len() * per_turn);
    Inputs { raw, cbv, strips }
}

#[test]
fn source_and_packet_mutations_are_observable() {
    let probe = inputs(false);
    for group in probe.strips.chunks_exact(PER_TURN) {
        let (m, p, n) = SHAPES[group[0].shape];
        let original = &group[0].expected;
        assert!(
            group
                .iter()
                .all(|s| s.expected[m + p + 8 * n..].iter().all(|&v| v == UNREAD))
        );
        for i in [1, 2, 11, 12] {
            assert!(group[i].expected == *original);
        }
        for i in [3, 5, 7, 9] {
            assert!(group[i].expected == group[i + 1].expected);
            assert_ne!(group[i].expected, *original);
        }
    }
}

#[test]
fn cpu_bias_changes_only_suffix_and_preserves_aligned_oracles() {
    let aligned = inputs(false);
    let biased = inputs(true);
    assert!(aligned.raw == biased.raw);
    let mut coverage = [0u8; 4];
    for (a, b) in aligned
        .strips
        .chunks_exact(PER_TURN)
        .zip(biased.strips.chunks_exact(BIASED_PER_TURN))
    {
        let (m, p, n) = SHAPES[a[0].shape];
        let suffix = m + p;
        for (x, y) in a.iter().zip(b) {
            assert_eq!(x.expected, y.expected);
            assert_eq!(x.roots, y.roots);
            assert_eq!(x.projected, y.projected);
            let before = &aligned.cbv[x.record];
            let after = &biased.cbv[y.record];
            assert_eq!(before[..suffix], after[..suffix]);
            assert_eq!(before[suffix + n..], after[suffix + n..]);
            for k in 0..n {
                let delta = after[suffix + k] - before[suffix + k];
                assert!(matches!(delta, 0 | 4 | 8 | 12));
                coverage[k] |= 1 << (delta / 4);
            }
        }
        assert_eq!(diff(&b[0].expected, &b[15].expected), 1);
        assert_eq!(diff(&b[14].expected, &b[15].expected), 8);
    }
    assert_eq!(coverage, [15; 4]);
}

#[test]
#[ignore = "isolated Windows SDK DXIL validation only, --exact"]
fn fed_packet_preflight() {
    preflight(false);
}

#[test]
#[ignore = "isolated Windows SDK CPU-biased DXIL validation, --exact"]
fn biased_fed_packet_preflight() {
    preflight(true);
}

fn preflight(biased: bool) {
    let _settings = Settings::isolate();
    let modules = programs(biased);
    let probe = inputs(biased);
    eprintln!(
        "fed packet cpu_bias={biased} programs={} strips={} bounds_rejections={}",
        3 * modules.len(),
        probe.strips.len(),
        modules.len()
    );
}

fn ordinary_root(device: &ID3D12Device, n: usize, shared: bool) -> ID3D12RootSignature {
    let descriptor = |kind, visibility, register, space| D3D12_ROOT_PARAMETER1 {
        ParameterType: kind,
        ShaderVisibility: visibility,
        Anonymous: D3D12_ROOT_PARAMETER1_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR1 {
                ShaderRegister: register,
                RegisterSpace: space,
                Flags: if shared && kind == D3D12_ROOT_PARAMETER_TYPE_SRV {
                    D3D12_ROOT_DESCRIPTOR_FLAG_DATA_VOLATILE
                } else {
                    D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC_WHILE_SET_AT_EXECUTE
                },
            },
        },
    };
    let mut params = vec![descriptor(
        D3D12_ROOT_PARAMETER_TYPE_CBV,
        D3D12_SHADER_VISIBILITY_ALL,
        0,
        emit::USER_DATA_SPACE,
    )];
    for k in 0..n {
        params.push(descriptor(
            D3D12_ROOT_PARAMETER_TYPE_SRV,
            D3D12_SHADER_VISIBILITY_PIXEL,
            u32::from(emit::PROMOTED_SRV_BASE) + k as u32,
            emit::ROOT_CBV_SPACE,
        ));
    }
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
    // SAFETY: the parameter vector and blob survive the synchronous calls.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeVersionedRootSignature(&desc, &mut blob, None).unwrap();
        let blob = blob.unwrap();
        let bytes =
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).unwrap()
    }
}

fn upload(device: &ID3D12Device, data: &[Row]) -> ID3D12Resource {
    let out = allocation(device, D3D12_HEAP_TYPE_UPLOAD, data.len());
    // SAFETY: completely initialize the private immutable upload before recording.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        out.Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))
            .unwrap();
        assert!(!ptr.is_null() && ptr.cast::<Row>().is_aligned());
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<Row>(), data.len());
        out.Unmap(0, None);
    }
    out
}

struct Pending(bool);
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.0 {
            // A failed Signal, timeout or removal cannot safely authorize
            // releasing live references. Fail-stop this isolated test.
            std::process::exit(125);
        }
    }
}

fn run(device: &ID3D12Device, list: &ID3D12GraphicsCommandList6) {
    // SAFETY: caller keeps the list, allocator, every resource, all heaps
    // and all states until this one direct submission has retired.
    unsafe {
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let commands = [Some(list.cast::<ID3D12CommandList>().unwrap())];
        let (stop, receiver) = std::sync::mpsc::channel::<()>();
        let watchdog = std::thread::spawn(move || {
            if receiver
                .recv_timeout(std::time::Duration::from_secs(12))
                .is_err()
            {
                std::process::exit(124);
            }
        });
        let mut pending = Pending(false);
        queue.ExecuteCommandLists(&commands);
        queue.Signal(&fence, 1).unwrap();
        let start = std::time::Instant::now();
        while fence.GetCompletedValue() == 0 {
            assert!(start.elapsed().as_secs() < 8, "fed readback timed out");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        device.GetDeviceRemovedReason().unwrap();
        assert_eq!(fence.GetCompletedValue(), 1);
        pending.0 = true;
        stop.send(()).unwrap();
        watchdog.join().unwrap();
    }
}

#[test]
#[ignore = "isolated native Windows D3D12 mesh and projected pixel readback, --exact"]
fn fed_packet_readback() {
    readback(false, false);
}

#[test]
#[ignore = "isolated native Windows D3D12 mesh and CPU-biased pixel readback, --exact"]
fn biased_fed_packet_readback() {
    readback(true, false);
}

#[test]
#[ignore = "isolated native Windows D3D12 shared-root transitions and GPU writes, --exact"]
fn shared_root_fed_packet_readback() {
    readback(true, true);
}

fn readback(biased: bool, shared: bool) {
    assert!(!larp_core::host::on_wine() && std::env::var_os("LARP_WARP").is_none());
    let _settings = Settings::isolate();
    let host = Host::new().unwrap();
    let device = &host.device;
    // SAFETY: interrogate the device selected for this test.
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
        eprintln!("fed packet NVIDIA device={:x} wave=32", desc.DeviceId);
    }

    let modules = programs(biased);
    let mut states = Vec::new();
    for (shape, &(m, p, n)) in SHAPES.iter().enumerate() {
        let [ms, ps, fed] = &modules[shape];
        let ordinary = ordinary_root(device, n, shared);
        let joint = if shared {
            ordinary.clone()
        } else {
            root(device, m, p, Arm::Joint)
        };
        let direct = host.mesh_pipeline_with(&ordinary, ms, ps).unwrap();
        let indexed = host.mesh_pipeline_with(&joint, ms, fed).unwrap();
        states.push([(ordinary, direct), (joint, indexed)]);
    }
    let mut data = inputs(biased);
    let transitions = shared.then(|| {
        assert!(biased);
        transitions::Shared::new(device, &mut data)
    });
    let Inputs { raw, cbv, strips } = data;
    let rows = strips.len() + 2;
    let image = allocation(device, D3D12_HEAP_TYPE_DEFAULT, rows);
    let back = allocation(device, D3D12_HEAP_TYPE_READBACK, rows);
    let records = upload(device, &cbv);
    let source = match &transitions {
        Some(t) => t.source.clone(),
        None => upload(device, &raw),
    };
    let poison = upload(device, &vec![[0x3f7f_ffff; 64]; raw.len()]);
    // SAFETY: all heap slots point into live buffers initialized before first use. Every
    // root VA is aligned, in bounds for both branches, and retained. The
    // complete upload, PSO and descriptor sets remain immutable until run.
    let actual = unsafe {
        let raw_base = source.GetGPUVirtualAddress();
        let cb_base = records.GetGPUVirtualAddress();
        assert!(raw_base != 0 && raw_base % 16 == 0);
        assert!(cb_base != 0 && cb_base % PITCH as u64 == 0);
        let heap = |kind, flags, size| -> ID3D12DescriptorHeap {
            device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: size,
                    Flags: flags,
                    NodeMask: 0,
                })
                .unwrap()
        };
        let views = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            VIEWS,
        );
        let samples = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
            D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
            1,
        );
        let rtvs = heap(
            D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
            1,
        );
        let rtv = rtvs.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(&image, None, rtv);
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: DXGI_FORMAT_R32_TYPELESS,
            ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_SRV {
                    FirstElement: 0,
                    NumElements: (raw.len() * 64) as u32,
                    StructureByteStride: 0,
                    Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                },
            },
        };
        for i in 0..VIEWS {
            let dst = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: views.GetCPUDescriptorHandleForHeapStart().ptr + (i * step) as usize,
            };
            let data = if i == SLOT { &source } else { &poison };
            device.CreateShaderResourceView(data, Some(&view), dst);
        }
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
        for (y, strip) in strips.iter().enumerate() {
            let (signature, state) = &states[strip.shape][strip.projected as usize];
            if let Some(t) = &transitions {
                t.bind(&list, y, strip, signature, state);
            } else {
                list.SetGraphicsRootSignature(signature);
                list.SetPipelineState(state);
            }
            list.RSSetScissorRects(&[RECT {
                left: 0,
                top: (y + 1) as i32,
                right: PIXELS as i32,
                bottom: (y + 2) as i32,
            }]);
            list.RSSetViewports(&[D3D12_VIEWPORT {
                Width: PIXELS as f32,
                Height: 1.,
                TopLeftY: (y + 1) as f32,
                MaxDepth: 1.,
                ..Default::default()
            }]);
            assert!(strip.record < cbv.len());
            list.SetGraphicsRootConstantBufferView(
                0,
                cb_base.checked_add((strip.record * PITCH) as u64).unwrap(),
            );
            if !shared && !strip.projected {
                for (k, &at) in strip.roots[..SHAPES[strip.shape].2].iter().enumerate() {
                    assert!(at % 4 == 0 && at + 3 + 36 + 2 * k <= raw.len() * 64);
                    list.SetGraphicsRootShaderResourceView(
                        1 + k as u32,
                        raw_base.checked_add((at * 4) as u64).unwrap(),
                    );
                }
            }
            list.DispatchMesh(1, 1, 1);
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
        let actual = std::slice::from_raw_parts(ptr.cast::<Row>(), rows).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        actual
    };
    assert_eq!(actual[0], [0; 64]);
    assert_eq!(actual[rows - 1], [0; 64]);
    for (y, strip) in strips.iter().enumerate() {
        if let Some(j) = actual[y + 1]
            .iter()
            .zip(&strip.expected)
            .position(|(got, want)| got != want)
        {
            panic!(
                "shape {:?} projected={} strip {y} word {j} got {:08x} expected {:08x}",
                SHAPES[strip.shape],
                strip.projected,
                actual[y + 1][j],
                strip.expected[j]
            );
        }
    }
    if let Some(t) = transitions {
        t.report(&actual);
        return;
    }
    let per_turn = if biased { BIASED_PER_TURN } else { PER_TURN };
    for (group, shape) in actual[1..rows - 1]
        .chunks_exact(per_turn)
        .zip(strips.chunks_exact(per_turn))
    {
        for j in [1, 2, 11, 12] {
            assert_eq!(diff(&group[0], &group[j]), 0);
        }
        for (j, changed) in [
            (3, 1),
            (5, 9),
            (7, 1),
            (9, 1 + 4 * SHAPES[shape[0].shape].2),
        ] {
            assert_eq!(diff(&group[0], &group[j]), changed);
            assert_eq!(diff(&group[j], &group[j + 1]), 0);
        }
        if biased {
            assert_eq!(diff(&group[0], &group[13]), 9);
            assert_eq!(diff(&group[13], &group[14]), 0);
            assert_eq!(diff(&group[0], &group[15]), 1);
            assert_eq!(diff(&group[14], &group[15]), 8);
        }
    }
    eprintln!(
        "fed packet cpu_bias={biased} shapes={} turns={TURNS} strips={} guard_rows=2 dwords={} slot={SLOT} mutation_pairs={} packed_only={}",
        SHAPES.len(),
        strips.len(),
        rows * 64,
        (4 + biased as usize) * TURNS * SHAPES.len(),
        biased as usize * TURNS * SHAPES.len()
    );
}
