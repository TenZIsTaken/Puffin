//! Synthetic, post-optimization loop with two sibling matrix consumers.
//! Run either ignored test in a fresh process with LARP_SHADER_OPT=512
//! (fast FP, no subsequent generic optimizer). Only readback uses D3D12.
//! The wave gets a synthetic mask word, not a texture or title data.
//! The packed vector uses small integral half values without normalization
//! so the CPU can check every bit independently of RSqrt approximation.
//! No counters, cross-lane LDS, aliasing UAV views or timing.
use super::{Mode, optimize};
use crate::emit::{
    self, HostShader, UserData,
    bitcode::{Attr, Bin, Cast, Term, V, pred},
    host::Host,
    shader::{Shader, flags},
};
use crate::{HwStage, RootType};
use std::mem::ManuallyDrop;
use windows::Win32::Graphics::{
    Direct3D12::*,
    Dxgi::{
        Common::{DXGI_FORMAT_R32_TYPELESS, DXGI_SAMPLE_DESC},
        CreateDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS, IDXGIAdapter1, IDXGIFactory4,
    },
};
use windows::core::Interface;

const LANES: usize = 32;
const TURNS: usize = 20;
const OUT: u8 = 94;
const STRIDE: usize = 32768; // input DWORDs per case, including 64 KiB b128
const T0: usize = 16384;
const T1: usize = T0 + 256;
const GUARD: usize = 16;
const PAGE: usize = GUARD + 32 * LANES * 8 + GUARD;
const SENTINEL: u32 = 0x8ea7_19ce;

fn imm(s: &mut Shader, b: usize, op: Bin, v: V, k: u32) -> V {
    let k = s.m.i32(k);
    s.m.bin(b, op, v, k)
}

fn row(s: &mut Shader, b: usize, handle: V, i: u32) -> V {
    let index = s.m.i32(i);
    s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[handle, index],
    )
}

fn load(s: &mut Shader, b: usize, handle: V, addr: V, mask: u8) -> V {
    let unused = s.m.undef(s.t.i32);
    let mask = s.m.i8(mask);
    let align = s.m.i32(4);
    // Shader::op also clamps each final byte address to 0x7fff_ffc0.
    s.op(
        b,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        s.t.res_ret,
        139,
        &[handle, addr, unused, mask, align],
    )
}

fn store(s: &mut Shader, b: usize, out: V, dst: V, data: [V; 4]) {
    let unused = s.m.undef(s.t.i32);
    let mask = s.m.i8(15);
    let align = s.m.i32(4);
    s.op(
        b,
        "rawBufferStore.i32",
        Attr::NoUnwind,
        s.t.void,
        140,
        &[
            out, dst, unused, data[0], data[1], data[2], data[3], mask, align,
        ],
    );
}

struct Matrix {
    handle: V,
    record: V,
    packed: V,
}

impl Matrix {
    fn load(&self, s: &mut Shader, b: usize, field: u32, mask: u8) -> V {
        // Rematerialize the address at each site, including UMin before
        // adding the physical view bias. Do not alias SSA addresses by hand.
        let base = imm(s, b, Bin::Mul, self.record, 136);
        let off = imm(s, b, Bin::Add, base, field);
        let shift = imm(s, b, Bin::LShr, self.packed, 28);
        let bias = imm(s, b, Bin::And, shift, 12);
        let limit = s.m.i32(0x7fff_ffc0);
        let end = s.m.bin(b, Bin::Sub, limit, bias);
        let at = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[off, end]);
        let at = s.m.bin(b, Bin::Add, at, bias);
        load(s, b, self.handle, at, mask)
    }

    fn fields(&self, s: &mut Shader, b: usize, tail: Option<[V; 2]>) -> [V; 9] {
        let [a, x, y] = [16, 24, 32].map(|k| self.load(s, b, k, 3));
        let [z, d] = tail.unwrap_or_else(|| [self.load(s, b, 40, 3), self.load(s, b, 48, 1)]);
        let pairs = [a, x, y, z, d];
        std::array::from_fn(|i| s.m.extract(b, pairs[i / 2], (i % 2) as u32))
    }
}

fn products(s: &mut Shader, b: usize, m: [V; 9], [x, y, z]: [V; 3]) -> [V; 3] {
    // Preserve the emitter's multiply, then two ordered FMads.
    [0, 3, 6].map(|i| {
        let p = s.m.bin(b, Bin::Mul, m[i + 1], y);
        let q = s.op(
            b,
            "tertiary.f32",
            Attr::ReadNone,
            s.t.f32,
            46,
            &[m[i], x, p],
        );
        s.op(
            b,
            "tertiary.f32",
            Attr::ReadNone,
            s.t.f32,
            46,
            &[m[i + 2], z, q],
        )
    })
}

fn kernel(reduced: bool) -> HostShader {
    let mut s = Shader::new(false);
    s.threads = Some([32, 1, 1]);
    s.wave_size = Some(32);
    s.flags |= flags::WAVE_OPS;
    s.user_data = 4;
    s.m.set_fast_fp(true);
    let entry = s.entry;
    let cb = s.user_data_handle();
    let remap = s.root_cbv_handle(128);
    let t0 = s.table_srv_handle(0, (11, 0));
    let t1 = s.table_srv_handle(1, (11, 0));
    let out = s.root_uav_handle(OUT);
    let data = row(&mut s, entry, cb, 0);
    let [mask, packed, mode, lanes] = [0, 1, 2, 3].map(|i| s.m.extract(entry, data, i));
    let lane = s.op(
        entry,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    let initial = s.op(
        entry,
        "waveReadLaneFirst.i32",
        Attr::NoUnwind,
        s.t.i32,
        118,
        &[mask],
    );
    let zero = s.m.i32(0);
    let one = s.m.i32(1);
    let two = s.m.i32(2);
    let three = s.m.i32(3);
    let sentinel = s.m.i32(511);
    let word = imm(&mut s, entry, Bin::And, mode, 1);
    let prefix = imm(&mut s, entry, Bin::Shl, word, 5);
    let sh = imm(&mut s, entry, Bin::LShr, packed, 26);
    let bias1 = imm(&mut s, entry, Bin::And, sh, 12);
    let active_bit = s.m.bin(entry, Bin::Shl, one, lane);
    let active = s.m.bin(entry, Bin::And, lanes, active_bit);
    let active = s.m.cmp(entry, pred::NE, active, zero);
    let nonempty = s.m.cmp(entry, pred::NE, initial, zero);
    let [head, early, vector, matrix, choose, left, right, emit, exit] =
        std::array::from_fn(|_| s.m.new_block());
    s.m.terminate(entry, Term::CondBr(nonempty, head, exit));
    let remaining = s.m.phi(head, s.t.i32);
    let bit = s.op(
        head,
        "unaryBits.i32",
        Attr::ReadNone,
        s.t.i32,
        32,
        &[remaining],
    );
    let id = s.m.bin(head, Bin::Add, prefix, bit);
    let base = imm(&mut s, head, Bin::Shl, id, 9);
    let at = imm(&mut s, head, Bin::Or, base, 84);
    let limit = s.m.i32(0x7fff_ffc0);
    let end = s.m.bin(head, Bin::Sub, limit, bias1);
    let at = s.op(head, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[at, end]);
    let at = s.m.bin(head, Bin::Add, at, bias1);
    let record = load(&mut s, head, t1, at, 1);
    let value = s.m.extract(head, record, 0);
    let flags = s.m.cast(head, Cast::Bitcast, value, s.t.i32);
    let low = imm(&mut s, head, Bin::And, flags, 511);
    let valid = s.m.cmp(head, pred::NE, low, sentinel);
    let at = imm(&mut s, head, Bin::Add, base, 16);
    let at = s.m.bin(head, Bin::Add, at, bias1);
    let rec = load(&mut s, head, t1, at, 1);
    let key = s.m.extract(head, rec, 0);
    let key = s.m.cast(head, Cast::Bitcast, key, s.t.i32);
    let key = imm(&mut s, head, Bin::LShr, key, 9);
    let key = imm(&mut s, head, Bin::And, key, 511);
    let present = s.m.cmp(head, pred::NE, key, sentinel);
    let [(a, r0), (b, r1)] = [9, 10].map(|k| {
        let r = row(&mut s, head, remap, k);
        let candidate = s.m.extract(head, r, 0);
        (
            s.m.cmp(head, pred::EQ, key, candidate),
            s.m.extract(head, r, 1),
        )
    });
    let index = s.m.select(head, a, r0, r1);
    let matched = s.m.bin(head, Bin::Or, a, b);
    let use_key = s.m.bin(head, Bin::And, present, matched);
    let enabled = s.m.bin(head, Bin::And, valid, active);
    let run = s.m.bin(head, Bin::And, enabled, use_key);
    s.m.terminate(head, Term::CondBr(run, early, emit));

    let m = Matrix {
        handle: t0,
        record: index,
        packed,
    };
    let tail = [m.load(&mut s, early, 40, 3), m.load(&mut s, early, 48, 1)];
    s.m.terminate(early, Term::Br(vector));
    let at = imm(&mut s, vector, Bin::Add, base, 20);
    let at = s.m.bin(vector, Bin::Add, at, bias1);
    let halves = load(&mut s, vector, t1, at, 3);
    let [xy, zt] = [0, 1].map(|i| {
        let f = s.m.extract(vector, halves, i);
        s.m.cast(vector, Cast::Bitcast, f, s.t.i32)
    });
    let high = imm(&mut s, vector, Bin::LShr, xy, 16);
    let xyz =
        [xy, high, zt].map(|v| s.op(vector, "legacyF16ToF32", Attr::ReadNone, s.t.f32, 131, &[v]));
    let kind = imm(&mut s, vector, Bin::LShr, zt, 30);
    let kind_ok = s.m.cmp(vector, pred::EQ, kind, two);
    s.m.terminate(vector, Term::Br(matrix));
    let fields = m.fields(&mut s, matrix, Some(tail));
    let x = s.m.bin(matrix, Bin::Add, lane, one);
    let local = [x, two, one].map(|v| s.m.cast(matrix, Cast::UiToFp, v, s.t.f32));
    let first = products(&mut s, matrix, fields, local);
    let tag = m.load(&mut s, matrix, 0, 1);
    let tag = s.m.extract(matrix, tag, 0);
    let tag = s.m.cast(matrix, Cast::Bitcast, tag, s.t.i32);
    let bits = s.m.bin(matrix, Bin::And, tag, three);
    let eligible = s.m.cmp(matrix, pred::NE, bits, three);
    let consume = s.m.bin(matrix, Bin::And, eligible, kind_ok);
    s.m.terminate(matrix, Term::CondBr(consume, choose, emit));
    // Use both uniform routes and lane-divergent stress cases.
    let mix = imm(&mut s, choose, Bin::LShr, mode, 1);
    let route = s.m.bin(choose, Bin::And, mix, lane);
    let flag = imm(&mut s, choose, Bin::LShr, tag, 4);
    let route = s.m.bin(choose, Bin::Xor, flag, route);
    let route = s.m.bin(choose, Bin::And, route, one);
    let is_left = s.m.cmp(choose, pred::EQ, route, zero);
    s.m.terminate(choose, Term::CondBr(is_left, left, right));
    let [l, r] = [left, right].map(|arm| {
        let fields = m.fields(&mut s, arm, None);
        let mut results = products(&mut s, arm, fields, xyz);
        results.swap(0, 1);
        if arm == right {
            results.rotate_left(1);
        }
        s.m.terminate(arm, Term::Br(emit));
        results
    });
    let z = s.m.f32(0);
    let combine = |s: &mut Shader, values: [V; 4]| {
        let phi = s.m.phi(emit, s.m.type_of(values[0]));
        s.m.set_phi(
            phi,
            values
                .into_iter()
                .zip([head, matrix, left, right])
                .collect(),
        );
        phi
    };
    let path = combine(&mut s, [zero, one, two, three]);
    let a = first.map(|v| combine(&mut s, [z, v, v, v]));
    let b: [V; 3] = std::array::from_fn(|i| combine(&mut s, [z, z, l[i], r[i]]));
    let a = a.map(|v| s.m.cast(emit, Cast::Bitcast, v, s.t.i32));
    let b = b.map(|v| s.m.cast(emit, Cast::Bitcast, v, s.t.i32));
    let record = imm(&mut s, emit, Bin::Shl, bit, 5);
    let dst = s.m.bin(emit, Bin::Add, record, lane);
    let dst = imm(&mut s, emit, Bin::Shl, dst, 5);
    let marker = imm(&mut s, emit, Bin::Shl, id, 8);
    let marker = s.m.bin(emit, Bin::Or, marker, lane);
    store(&mut s, emit, out, dst, [a[0], a[1], a[2], path]);
    let dst = imm(&mut s, emit, Bin::Add, dst, 16);
    store(&mut s, emit, out, dst, [b[0], b[1], b[2], marker]);
    let used = s.m.bin(emit, Bin::Shl, one, bit);
    let next = s.m.bin(emit, Bin::Xor, remaining, used);
    let more = s.m.cmp(emit, pred::NE, next, zero);
    s.m.set_phi(remaining, vec![(initial, entry), (next, emit)]);
    s.m.terminate(emit, Term::CondBr(more, head, exit));
    s.m.terminate(exit, Term::Ret);

    let sites = |m: &crate::emit::bitcode::Module| {
        m.blocks
            .iter()
            .flat_map(|b| &b.body)
            .filter(|&&i| m.raw_srv_load(i).is_some())
            .count()
    };
    assert_eq!(sites(&s.m), 19);
    if reduced {
        assert_eq!(optimize(&mut s.m, Mode::Reduce), 3);
        assert_eq!(sites(&s.m), 9);
    }
    HostShader {
        stage: HwStage::Cs,
        root_cbvs: vec![128],
        root_uavs: vec![OUT],
        promoted_table_srvs: vec![(0, 0, 0, 11), (1, 0, 27, 11)],
        user_data: (0..4)
            .map(|index| UserData {
                index,
                slot: 0,
                root: RootType::Constants,
                dword: index,
            })
            .collect(),
        dxil: s.finish(),
        ..emit::host::stub_ps()
    }
}

struct Case {
    data: Vec<u32>,
    roots: [u32; 4],
    t0_len: usize,
}

fn case(turn: usize) -> Case {
    let mut data = vec![0; STRIDE];
    let bias = turn % 4;
    let dir_bias = turn / 4 % 4;
    let packed = ((bias as u32) << 30) | ((dir_bias as u32) << 28);
    let mask = match turn {
        12 => 1,
        13 => 1 << 31,
        14 => 0xaaaa_aaaa,
        15 => 0x8000_0001,
        18 => 0,
        _ => u32::MAX,
    };
    let lanes = match turn {
        4 => 1,
        5 => 1 << 31,
        6 | 7 => 0x5a5a_a5a5,
        19 => 0,
        _ => u32::MAX,
    };
    let roots = [mask, packed, (turn % 4) as u32, lanes];
    // Ordered duplicate match, and a large remap whose multiplication
    // wraps to exactly 136 bytes before the original UMin and bias.
    data[36] = 3;
    data[37] = 0;
    data[40] = if turn == 16 { 3 } else { 17 };
    data[41] = if turn == 17 { 0x2000_0001 } else { 1 };
    for row in 0..2 {
        let base = T0 + bias + row * 34;
        let inactive = turn % 7 == 3 && row == 0;
        data[base] = 0x3f00_0000 | ((row as u32) << 4) | if inactive { 3 } else { 0 };
        for i in 0..9 {
            let weight = 1 + (turn * 13 + row * 19 + i * 5) % 47;
            data[base + 4 + i] = (weight as f32).to_bits();
        }
    }
    // In the short views the last scalar has backing memory with a
    // nonzero value but lies immediately outside the descriptor.
    let t0_len = if turn % 4 == 3 {
        bias + 34 + 12
    } else {
        bias + 68
    };
    const HALF: [u32; 4] = [0x3c00, 0x4000, 0x4200, 0x4400];
    for id in 0..64 {
        let base = T1 + dir_bias + 128 * id;
        let code = (id + turn) % 11;
        let key = match code {
            1 => 511,
            2 => 23,
            _ if id % 2 == 0 => 3,
            _ => 17,
        };
        let kind = if code == 3 { 1 } else { 2 };
        let sign = if id & 4 == 0 { 0 } else { 0x8000 };
        let f = |offset: usize| HALF[(id + turn + offset) % 4] | sign;
        data[base + 4] = 0x3f00_0000 | (key << 9);
        data[base + 5] = f(0) | (f(1) << 16);
        data[base + 6] = (kind << 30) | 0x0100_0000 | f(2);
        data[base + 21] = 0x3f00_0000 | if code == 0 { 511 } else { 1 };
    }
    Case {
        data,
        roots,
        t0_len,
    }
}

fn half(v: u32) -> i32 {
    let magnitude = match v & 0x7fff {
        0x3c00 => 1,
        0x4000 => 2,
        0x4200 => 3,
        0x4400 => 4,
        _ => panic!("unexpected synthetic half"),
    };
    if v & 0x8000 != 0 {
        -magnitude
    } else {
        magnitude
    }
}

// Visit output locations in bit order, not with the shader's firstbitlow
// loop. Every product and partial sum fits in an exactly representable
// integer. A short view gives zero for the missing scalar alone.
fn oracle(c: &Case) -> Vec<u32> {
    let [mask, packed, mode, enabled] = c.roots;
    let mut page = vec![SENTINEL; PAGE];
    for bit in 0..32 {
        if mask & (1 << bit) == 0 {
            continue;
        }
        let id = bit + ((mode & 1) as usize) * 32;
        let rec = T1 + ((packed >> 28) as usize & 3) + id * 128;
        let key = (c.data[rec + 4] >> 9) & 511;
        let row = [36, 40].into_iter().find(|&i| c.data[i] == key);
        for lane in 0..LANES {
            let start = GUARD + (bit * LANES + lane) * 8;
            let dst = &mut page[start..start + 8];
            dst.fill(0);
            dst[7] = ((id as u32) << 8) | lane as u32;
            let Some(row) = row else { continue };
            if key == 511 || c.data[rec + 21] & 511 == 511 || enabled & (1 << lane) == 0 {
                continue;
            }
            let at = (c.data[row + 1].wrapping_mul(136) / 4 + (packed >> 30)) as usize;
            assert!(at + 11 < c.t0_len && at + 12 < T1 - T0);
            let product = |values: [i32; 3], r: usize| {
                let mut sum = 0i32;
                for (j, x) in values.into_iter().enumerate() {
                    let element = at + 4 + 3 * r + j;
                    if element < c.t0_len {
                        let weight = f32::from_bits(c.data[T0 + element]);
                        assert_eq!(weight, (weight as i32) as f32);
                        sum += x * weight as i32;
                    }
                }
                assert!(sum.abs() < 1 << 20);
                (sum as f32).to_bits()
            };
            for (r, value) in dst[..3].iter_mut().enumerate() {
                *value = product([lane as i32 + 1, 2, 1], r);
            }
            dst[3] = 1;
            let xy = c.data[rec + 5];
            let zt = c.data[rec + 6];
            let tag = c.data[T0 + at];
            if zt >> 30 != 2 || tag & 3 == 3 {
                continue;
            }
            let vector = [half(xy), half(xy >> 16), half(zt)];
            let right = (tag & 16 != 0) ^ (mode >= 2 && lane % 2 != 0);
            dst[3] = if right { 3 } else { 2 };
            let rows = if right { [0, 2, 1] } else { [1, 0, 2] };
            for (out, r) in dst[4..7].iter_mut().zip(rows) {
                *out = product(vector, r);
            }
        }
    }
    page
}

fn verified() -> ([HostShader; 2], Vec<Case>, Vec<u32>) {
    assert_eq!(
        emit::shader_opt(),
        emit::FAST_FP,
        "use a fresh process with LARP_SHADER_OPT=512"
    );
    let sdk = emit::validator::Validator::default_path().expect("dxil.dll");
    let mut validator = emit::validator::Validator::load(Some(&sdk)).unwrap();
    let programs = [false, true].map(|reduced| {
        let mut shader = kernel(reduced);
        validator.validate(&mut shader.dxil).unwrap();
        assert_eq!(shader.root_dwords(), 10);
        shader
    });
    assert_ne!(programs[0].dxil, programs[1].dxil);
    let cases: Vec<_> = (0..TURNS).map(case).collect();
    let truth: Vec<_> = cases.iter().flat_map(oracle).collect();
    assert_eq!(truth.len(), TURNS * PAGE);
    let mut counts = [0usize; 5];
    for page in truth.chunks_exact(PAGE) {
        for record in page[GUARD..PAGE - GUARD].chunks_exact(8) {
            counts[if record[3] == SENTINEL {
                4
            } else {
                record[3] as usize
            }] += 1;
        }
    }
    assert!(counts.iter().all(|&n| n > 0));
    // Mutation sensitivity with and without the descriptor bound.
    let mut short = case(7);
    let original = oracle(&short);
    short.data[T0 + short.t0_len] = 999.0f32.to_bits();
    assert_eq!(oracle(&short), original);
    short.t0_len += 1;
    assert_ne!(oracle(&short), original);
    for i in 0..9 {
        let mut c = case(0);
        c.data[T0 + 4 + i] = 123.0f32.to_bits();
        assert_ne!(oracle(&c), truth[..PAGE]);
    }
    eprintln!(
        "record reuse validated=2 transforms=3 raw=19/9 turns={TURNS} per_arm={counts:?} words={} dxil={}/{}",
        truth.len() * 2,
        programs[0].dxil.len(),
        programs[1].dxil.len()
    );
    (programs, cases, truth)
}

#[test]
#[ignore = "synthetic reduction SDK and oracle, LARP_SHADER_OPT=512"]
fn record_reuse_device_preflight() {
    let _ = verified();
}

fn buffer(device: &ID3D12Device, bytes: usize, kind: D3D12_HEAP_TYPE) -> ID3D12Resource {
    let props = D3D12_HEAP_PROPERTIES {
        Type: kind,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    let (state, flags) = match kind {
        D3D12_HEAP_TYPE_DEFAULT => (
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        ),
        D3D12_HEAP_TYPE_UPLOAD => (D3D12_RESOURCE_STATE_GENERIC_READ, D3D12_RESOURCE_FLAG_NONE),
        D3D12_HEAP_TYPE_READBACK => (D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_FLAG_NONE),
        _ => unreachable!(),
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
    // SAFETY: props, desc and the COM out parameter live through creation.
    unsafe {
        device
            .CreateCommittedResource(&props, D3D12_HEAP_FLAG_NONE, &desc, state, None, &mut out)
            .unwrap();
    }
    out.unwrap()
}

fn transition(
    list: &ID3D12GraphicsCommandList,
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) {
    let barrier = D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(resource.clone())),
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    };
    // SAFETY: the active union arm is Transition. Release our temporary
    // COM reference exactly once and keep the caller's until retirement.
    unsafe {
        list.ResourceBarrier(std::slice::from_ref(&barrier));
        let value = ManuallyDrop::into_inner(barrier.Anonymous.Transition);
        drop(ManuallyDrop::into_inner(value.pResource));
    }
}

fn heap(device: &ID3D12Device, kind: D3D12_DESCRIPTOR_HEAP_TYPE, n: u32) -> ID3D12DescriptorHeap {
    // SAFETY: descriptors are populated before dispatch and kept immutable.
    unsafe {
        device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: kind,
                NumDescriptors: n,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .unwrap()
    }
}

#[test]
#[ignore = "NVIDIA Wave32 offscreen reduction readback, LARP_SHADER_OPT=512, no timing"]
fn record_reuse_device_readback() {
    assert!(std::env::var_os("LARP_WARP").is_none());
    assert!(!larp_core::host::on_wine());
    let (programs, cases, truth) = verified();
    let host = Host::new().unwrap();
    let device = &host.device;
    // SAFETY: the device determines the adapter LUID, and CheckFeatureSupport
    // receives the appropriate writable structure of the supplied byte size.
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
        eprintln!("record reuse NVIDIA device={:x} wave=32", desc.DeviceId);
    }
    let (root, control) = host.compute_pipeline(&programs[0]).unwrap();
    let reduced = host
        .compute_pipeline_with(&root, &programs[1].dxil)
        .unwrap();
    let inputs = TURNS * STRIDE;
    let words = truth.len() * 2;
    let bytes = words * 4;
    let upload = buffer(device, (inputs + words) * 4, D3D12_HEAP_TYPE_UPLOAD);
    let output = buffer(device, bytes, D3D12_HEAP_TYPE_DEFAULT);
    let back = buffer(device, bytes, D3D12_HEAP_TYPE_READBACK);
    let views = heap(
        device,
        D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        (TURNS * 2) as u32,
    );
    let samplers = heap(device, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, 1);
    // SAFETY: the first portion of the upload allocation holds disjoint
    // 128 KiB input pages. Its tail is an equally sized sentinel image for
    // the output. Each dispatch owns exactly one output page, with nonempty
    // prefix and suffix guards. All COM objects survive the signal below.
    unsafe {
        let step = device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV);
        let cpu = views.GetCPUDescriptorHandleForHeapStart().ptr;
        let gpu = views.GetGPUDescriptorHandleForHeapStart().ptr;
        let mut ptr = std::ptr::null_mut();
        upload
            .Map(0, Some(&D3D12_RANGE::default()), Some(&mut ptr))
            .unwrap();
        assert!(!ptr.is_null());
        let dst = ptr.cast::<u32>();
        for (turn, c) in cases.iter().enumerate() {
            let base = turn * STRIDE;
            assert_eq!(c.data.len(), STRIDE);
            std::ptr::copy_nonoverlapping(c.data.as_ptr(), dst.add(base), STRIDE);
            for (i, (start, count)) in [(T0, c.t0_len), (T1, 64 * 128)].into_iter().enumerate() {
                assert!(start + count <= STRIDE && start % 4 == 0);
                let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R32_TYPELESS,
                    ViewDimension: D3D12_SRV_DIMENSION_BUFFER,
                    Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                    Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                        Buffer: D3D12_BUFFER_SRV {
                            FirstElement: (base + start) as u64,
                            NumElements: count as u32,
                            StructureByteStride: 0,
                            Flags: D3D12_BUFFER_SRV_FLAG_RAW,
                        },
                    },
                };
                let slot = 2 * turn + i;
                let handle = D3D12_CPU_DESCRIPTOR_HANDLE {
                    ptr: cpu + slot * step as usize,
                };
                device.CreateShaderResourceView(Some(&upload), Some(&desc), handle);
            }
        }
        for i in 0..words {
            dst.add(inputs + i).write(SENTINEL);
        }
        upload.Unmap(0, None);
        let queue: ID3D12CommandQueue = device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap();
        let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
        let alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .unwrap();
        let list: ID3D12GraphicsCommandList = device
            .CreateCommandList(
                0,
                D3D12_COMMAND_LIST_TYPE_DIRECT,
                &alloc,
                None::<&ID3D12PipelineState>,
            )
            .unwrap();
        list.CopyBufferRegion(&output, 0, &upload, (inputs * 4) as u64, bytes as u64);
        transition(
            &list,
            &output,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        );
        list.SetDescriptorHeaps(&[Some(views.clone()), Some(samplers.clone())]);
        list.SetComputeRootSignature(&root);
        for (turn, c) in cases.iter().enumerate() {
            for (arm, pso) in [&control, &reduced].into_iter().enumerate() {
                list.SetPipelineState(pso);
                let offset = (arm * TURNS + turn) * PAGE + GUARD;
                assert!(offset + 32 * LANES * 8 + GUARD <= words);
                let address = output.GetGPUVirtualAddress() + (offset * 4) as u64;
                let cb = upload.GetGPUVirtualAddress() + (turn * STRIDE * 4) as u64;
                assert_eq!((address % 16, cb % 256), (0, 0));
                // Host orders root views by slot before descriptor tables.
                list.SetComputeRoot32BitConstants(0, 4, c.roots.as_ptr().cast(), 0);
                list.SetComputeRootUnorderedAccessView(1, address);
                list.SetComputeRootConstantBufferView(2, cb);
                for i in 0..2 {
                    let slot = 2 * turn + i;
                    list.SetComputeRootDescriptorTable(
                        3 + i as u32,
                        D3D12_GPU_DESCRIPTOR_HANDLE {
                            ptr: gpu + slot as u64 * u64::from(step),
                        },
                    );
                }
                list.Dispatch(1, 1, 1);
            }
        }
        transition(
            &list,
            &output,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        );
        list.CopyBufferRegion(&back, 0, &output, 0, bytes as u64);
        list.Close().unwrap();
        queue.ExecuteCommandLists(&[Some(list.cast::<ID3D12CommandList>().unwrap())]);
        queue.Signal(&fence, 1).unwrap();
        let start = std::time::Instant::now();
        while fence.GetCompletedValue() < 1 {
            assert!(start.elapsed().as_secs() < 10, "record test fence stalled");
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
        let actual = std::slice::from_raw_parts(ptr.cast::<u32>(), words).to_vec();
        back.Unmap(0, Some(&D3D12_RANGE::default()));
        let (a, b) = actual.split_at(truth.len());
        for (i, expected) in truth.into_iter().enumerate() {
            assert_eq!(
                (a[i], b[i]),
                (expected, expected),
                "turn {} word {}",
                i / PAGE,
                i % PAGE
            );
        }
        eprintln!(
            "record reuse dispatches={} verified_words={words} mismatches=0",
            2 * TURNS
        );
    }
}
