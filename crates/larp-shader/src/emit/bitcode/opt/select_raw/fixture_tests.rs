//! Private offscreen differential input for the standalone D3D12 runner.
//! Two synthetic pixel programs through Shader::finish, same real pass
//! order and flags. Only the opt-in transform is disabled for the control.
//! Requires an isolated process and an unused LARP_TEST_SELECT_RAW path.
//!
//! All .u32 and .f32 files are headerless, little endian. A fullscreen
//! triangle writes a 256x128 R32G32B32A32_UINT render target. Root b0
//! holds the corresponding 4 DWORDs from cases.u32. In space 2 bind t3
//! as a bounded RAW SRV of all 4096 DWORDs (never a root SRV), t4 as a
//! single mip R32_FLOAT texture and s0 as a point clamp sampler.
//! expected.u32 is case-major, then y, x, channel. No timing here.

use super::{Attr, Bin, TEST_DISABLED, V, pred};
use crate::emit::{
    self,
    bitcode::{Cast, Term},
    container::SigElement,
    shader::Shader,
    validator::Validator,
};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

const W: usize = 256;
const H: usize = 128;
const WORDS: usize = 4096;
const CASES: [(u32, u32); 16] = [
    (0, 0),
    (0, 4),
    (0, 8),
    (0, 12),
    (0x200, 0),
    (0x704, 4),
    (0x1600, 8),
    (0x3000, 12),
    (0x3400, 0),
    (0x3800, 4),
    (0x3ff0, 8),
    (0x4000, 12),
    (0x7fff_ff80, 8),
    (0x8000_0000, 12),
    (0xffff_fe80, 4),
    (0xffff_ffc0, 12),
];

fn signature(name: &str, kind: u8, comp: u8, interp: u8, usage: u8) -> SigElement {
    SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp,
        interp,
        row: Some(0),
        col: 0,
        cols: 4,
        usage,
        half: false,
    }
}

// Match the normal address path *before* optimization. Shader::op applies
// the Blackwell clamp. share_view_shift_bounds must recover the shared
// limit and bias, exactly as it does in the ordinary translated shader.
fn read(s: &mut Shader, handle: V, off: V, bias: V) -> V {
    let b = s.entry;
    let sum = s.m.bin(b, Bin::Add, off, bias);
    let at = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 39, &[off, sum]);
    let unused = s.m.undef(s.t.i32);
    let mask = s.m.i8(1);
    let align = s.m.i32(4);
    let value = s.op(
        b,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        s.t.res_ret,
        139,
        &[handle, at, unused, mask, align],
    );
    s.m.extract(b, value, 0)
}

fn shader() -> Shader {
    let mut s = Shader::new(true);
    s.inputs.push(signature("SV_Position", 3, 9, 4, 3));
    s.outputs.push(signature("SV_Target", 16, 5, 0, 15));
    let b = s.entry;
    let z = s.m.i32(0);
    let zi = s.m.undef(s.t.i32);
    let uf = s.m.undef(s.t.f32);
    let zero = s.m.f32(0);
    s.user_data = 4;
    let cb = s.user_data_handle();
    let root = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[cb, z],
    );
    // Preserve the ordinary dynamic user-data dependency. cb.z is zero
    // in every case, keeping this one-row buffer in bounds.
    let row = s.m.extract(b, root, 2);
    let values = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[cb, row],
    );
    let base = s.m.extract(b, values, 0);
    let packed = s.m.extract(b, values, 1);
    let twelve = s.m.i32(12);
    let bias = s.m.bin(b, Bin::And, packed, twelve);
    let raw = s.table_srv_handle(3, (11, 0));
    let texture = s.table_srv_handle(4, (2, 0x409));
    let sampler = s.table_sampler_handle(0, false);
    let [x, y] = [(0, W), (1, H)].map(|(n, dim)| {
        let lane = s.m.i8(n);
        let pos = s.op(
            b,
            "loadInput.f32",
            Attr::ReadNone,
            s.t.f32,
            4,
            &[z, z, lane, zi],
        );
        let scale = s.m.f32((1.0f32 / dim as f32).to_bits());
        s.m.bin(b, Bin::Mul, pos, scale)
    });
    let texel = s.op(
        b,
        "sampleBias.f32",
        Attr::ReadOnly,
        s.t.res_ret,
        61,
        &[texture, sampler, x, y, uf, uf, z, z, zi, zero, uf],
    );
    let scalar = s.m.extract(b, texel, 0);
    let eight = s.m.f32(8.0f32.to_bits());
    let scaled = s.m.bin(b, Bin::Mul, scalar, eight);
    let index = s.m.cast(b, Cast::FpToUi, scaled, s.t.i32);
    let cap = s.m.i32(7);
    let k = s.op(b, "binary.i32", Attr::ReadNone, s.t.i32, 40, &[cap, index]);
    let shift = s.m.i32(4);
    let offset = s.m.bin(b, Bin::Shl, k, shift);
    let dynamic = s.m.bin(b, Bin::Add, base, offset);
    let first = read(&mut s, raw, dynamic, bias);
    let mut out = [z; 4];
    out[0] = s.m.cast(b, Cast::Bitcast, first, s.t.i32);
    let tests: Vec<_> = (1..=7)
        .map(|n| {
            let c = s.m.i32(n);
            s.m.cmp(b, pred::EQ, c, k)
        })
        .collect();
    for j in 0..24 {
        let words: [V; 8] = std::array::from_fn(|i| {
            let c = s.m.i32(64 + 128 * j + 16 * i as u32);
            let at = s.m.bin(b, Bin::Add, base, c);
            read(&mut s, raw, at, bias)
        });
        let mut value = words[0];
        for i in 1..8 {
            value = s.m.select(b, tests[i - 1], words[i], value);
        }
        let bits = s.m.cast(b, Cast::Bitcast, value, s.t.i32);
        let dest = &mut out[(j % 4) as usize];
        *dest = s.m.bin(b, Bin::Xor, *dest, bits);
    }
    for (i, bits) in out.into_iter().enumerate() {
        let col = s.m.i8(i as u8);
        s.op(
            b,
            "storeOutput.i32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[z, z, col, bits],
        );
    }
    s.m.terminate(b, Term::Ret);
    s
}

fn raw_words() -> Vec<u32> {
    let mut state = 0xba87_240du32;
    (0..WORDS)
        .map(|i| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            // Raw bits, including nonfinite IEEE values and signed zeros.
            match i % 113 {
                0 => 0x7fc0_0234,
                1 => 0xff80_0041,
                2 => 0x8000_0000,
                3 => 0x7f80_0000,
                4 => 0,
                5 => 1,
                _ => state,
            }
        })
        .collect()
}

fn texture() -> Vec<f32> {
    (0..W * H)
        .map(|i| {
            let (x, y) = (i % W, i / W);
            let n = (5 * x + 11 * y + x / 8) % 8;
            let boundary = (((n + 1) as f32) / 8.0).to_bits();
            match ((x / 16) ^ y) & 7 {
                0 => f32::from_bits(boundary - 1),
                1 => f32::from_bits(boundary),
                2 => f32::from_bits(boundary + 1),
                3 => 0.0,
                4 => 1.25,
                _ => (n as f32 + 0.5) / 8.0,
            }
        })
        .collect()
}

// Independent classification by thresholds and an actual eight-row
// table gather. Scalar SRV reads beyond the view produce zero. Wrapping
// happens at the selected component address before adding the view bias.
fn oracle(raw: &[u32], case: (u32, u32), sample: f32) -> [u32; 4] {
    let index = (1..=7).filter(|&i| sample >= i as f32 / 8.0).count();
    let read = |displacement: u32| {
        let offset = case.0.wrapping_add(displacement);
        let at = (u64::from(offset) + u64::from(case.1 & 12)).min(0x7fff_ffc0);
        raw.get((at / 4) as usize).copied().unwrap_or(0)
    };
    let mut output = [read(index as u32 * 16), 0, 0, 0];
    for j in 0..24 {
        let rows: [u32; 8] = std::array::from_fn(|i| read((64 + 128 * j + 16 * i) as u32));
        output[j % 4] ^= rows[index];
    }
    output
}

#[test]
fn selector_covers_thresholds_and_raw_edges() {
    let texture = texture();
    let raw = raw_words();
    for k in 1..=8 {
        let bits = (k as f32 / 8.0).to_bits();
        for n in [bits - 1, bits, bits + 1] {
            assert!(texture.contains(&f32::from_bits(n)));
        }
    }
    let mut rows = std::collections::HashSet::new();
    for n in 0..8 {
        let v = (n as f32 + 0.5) / 8.0;
        assert!(texture.contains(&v));
        assert!(rows.insert(oracle(&raw, CASES[0], v)));
        for &case in &CASES[11..14] {
            assert_eq!(oracle(&raw, case, v), [0; 4]);
        }
        for &case in &CASES[14..] {
            assert_ne!(oracle(&raw, case, v), [0; 4]);
        }
    }
}

fn write(dir: &Path, name: &str, values: impl IntoIterator<Item = u32>) {
    let path = dir.join(name);
    let mut out = BufWriter::new(fs::File::create_new(path).unwrap());
    for v in values {
        out.write_all(&v.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
}

#[test]
#[ignore = "Windows SDK, isolated process and a fresh private output directory"]
fn selected_raw_device_inputs() {
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_SELECT_RAW").unwrap());
    assert!(dir.is_absolute() && !dir.exists());
    assert!(matches!(
        std::env::var("LARP_SELECT_RAW").as_deref(),
        Ok("1" | "report")
    ));
    emit::set_host_nvidia(true);
    emit::set_host_max_wave(32);
    let mut sdk = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    let saved = TEST_DISABLED.replace(true);
    let mut control = shader().finish();
    TEST_DISABLED.set(false);
    let mut candidate = shader().finish();
    TEST_DISABLED.set(saved);
    assert!(
        control != candidate,
        "ordinary compiler path did not apply the pass"
    );
    sdk.validate(&mut control).expect("selector control");
    sdk.validate(&mut candidate).expect("selector candidate");
    assert!(candidate.len() < control.len());

    let tex = texture();
    let raw = raw_words();
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("control.dxil"), &control).unwrap();
    fs::write(dir.join("candidate.dxil"), &candidate).unwrap();
    write(&dir, "raw.u32", raw.iter().copied());
    write(&dir, "selector.f32", tex.iter().map(|v| v.to_bits()));
    write(
        &dir,
        "cases.u32",
        CASES.into_iter().flat_map(|(x, y)| [x, y, 0, 0]),
    );
    // Precompute each independent row result once per case, then map
    // sampled values to the same threshold intervals for the whole image.
    let mut pixels = Vec::with_capacity(CASES.len() * H * W * 4);
    for case in CASES {
        let rows: [[u32; 4]; 8] =
            std::array::from_fn(|i| oracle(&raw, case, (i as f32 + 0.5) / 8.0));
        for &v in &tex {
            let i = (1..=7).filter(|&k| v >= k as f32 / 8.0).count();
            pixels.extend(rows[i]);
        }
    }
    write(&dir, "expected.u32", pixels);
    eprintln!(
        "selected raw SDK control={} candidate={} cases={} pixels={}",
        control.len(),
        candidate.len(),
        CASES.len(),
        CASES.len() * H * W
    );
}
