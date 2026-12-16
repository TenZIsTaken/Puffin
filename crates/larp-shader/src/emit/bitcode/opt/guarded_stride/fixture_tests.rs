//! Private synthetic input for an offscreen driver differential. No title
//! material or device work. Run only the ignored emission test in its own
//! process with a new absolute LARP_TEST_GUARDED_STRIDE directory.
//!
//! PS 6.6, fullscreen triangle, 256 x 128 RGBA32_UINT, one sample, clear
//! to zero before each draw, no blending, depth or stencil. Root b0 space 0
//! has 4 DWORDs from cases.u32. Directly indexed CBV_SRV_UAV heap containing
//! bounded RAW SRVs (R32_TYPELESS, stride 0, RAW, FirstElement 0):
//! slot 1 = index.u32 (32768 words), slots 2..5 = the same raw.u32 resource
//! (4096, 4095, 23, 22 words respectively). No root SRVs and no samplers.
//! All files ending in .u32 are headerless little-endian. expected.u32
//! order is case, y, x, RGBA. The discard requires a fresh zero clear.
//!
//! x<128 tests interior records on the two full-size views. x>=128 tests
//! mixed cohorts, saturation, wraparound, both sides of the safety test,
//! and narrower views of a larger allocation. Each odd x ending in 7 mod 8
//! discards. Its X derivative still contributes to the preceding even
//! output. Different per-lane trip counts leave partial waves in the loop.

use super::{Attr, Bin, Cast, TEST_DISABLED, Term, V, pred};
use crate::emit::{
    self,
    container::SigElement,
    lower::TEST_HOST_WAVE32,
    shader::{HEAP_HANDLES, Shader},
    validator::Validator,
};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};

const W: usize = 256;
const H: usize = 128;
const PAGE: usize = 4096;
const VIEWS: [usize; 4] = [4096, 4095, 23, 22];
const MULT: u32 = 0x0100_0193;
const SALT: u32 = 0xa5a5_5a5a;
const EDGES: [u32; 32] = [
    0,
    4,
    16284,
    16288,
    16292,
    16296,
    16292,
    16296,
    0,
    4,
    16300,
    16304,
    16308,
    16312,
    16292,
    16288,
    0x7fff_ff68,
    0x7fff_ff6c,
    0x7fff_ffbc,
    0x7fff_ffc0,
    0x7fff_ffc4,
    0x8000_0000,
    0,
    4,
    0xffff_ffb0,
    0xffff_ffb4,
    0xffff_ffb8,
    0xffff_ffc0,
    0xffff_ffd8,
    0xffff_ffe0,
    0xffff_fffc,
    0,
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

fn load(s: &mut Shader, b: usize, handle: V, at: V) -> V {
    let secondary = s.m.undef(s.t.i32);
    let scalar = s.m.i8(1);
    let four = s.m.i32(4);
    // Shader::op adds the normal per-read GPU address clamp.
    let raw = s.op(
        b,
        "rawBufferLoad.f32",
        Attr::ReadOnly,
        s.t.res_ret,
        139,
        &[handle, at, secondary, scalar, four],
    );
    s.m.extract(b, raw, 0)
}

fn field(s: &mut Shader, head: usize, raw: V, base: V, bias: V, delta: u32) -> V {
    let c = s.m.i32(delta);
    let off = s.m.bin(head, Bin::Add, base, c);
    let sum = s.m.bin(head, Bin::Add, off, bias);
    let safe = s.op(head, "binary.i32", Attr::ReadNone, s.t.i32, 39, &[off, sum]);
    load(s, head, raw, safe)
}

// Vary the byte offset on every pixel, without varying a heap descriptor
// index. Branches select constants through genuine phis so all possible
// data values of the index-address cone are defined integer expressions.
// Do not add a test-only exemption for position casts to the optimizer.
fn pixel_offset(s: &mut Shader, x: V, y: V) -> (usize, V) {
    let z = s.m.i32(0);
    let mut at = z;
    let mut block = s.entry;
    for bit in 0..12 {
        let input = if bit < 8 { x } else { y };
        let mask = s.m.i32(1 << (bit % 8));
        let test = s.m.bin(block, Bin::And, input, mask);
        let set = s.m.cmp(block, pred::NE, test, z);
        let yes = s.m.new_block();
        let join = s.m.new_block();
        s.m.terminate(block, Term::CondBr(set, yes, join));
        s.m.terminate(yes, Term::Br(join));
        let value = s.m.i32(4 << bit);
        let chosen = s.m.phi(join, s.t.i32);
        s.m.set_phi(chosen, vec![(value, yes), (z, block)]);
        at = s.m.bin(join, Bin::Or, at, chosen);
        block = join;
    }
    (block, at)
}

fn shader() -> Shader {
    let mut s = Shader::new(true);
    s.inputs.push(signature("SV_Position", 3, 9, 4, 3));
    s.outputs.push(signature("SV_Target", 16, 5, 0, 15));
    let b = s.entry;
    let z = s.m.i32(0);
    let one = s.m.i32(1);
    let seven = s.m.i32(7);
    let unused = s.m.undef(s.t.i32);
    s.user_data = 4;
    let cb = s.user_data_handle();
    let row = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[cb, z],
    );
    let dynamic = s.m.extract(b, row, 3);
    let actual = s.op(
        b,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[cb, dynamic],
    );
    let index_slot = s.m.extract(b, actual, 0);
    let raw_slot = s.m.extract(b, actual, 1);
    let packed = s.m.extract(b, actual, 2);
    let index = s.heap_handle(b, index_slot, false, false, (11, 0));
    let raw = s.heap_handle(b, raw_slot, false, false, (11, 0));
    let [x, y] = [0, 1].map(|col| {
        let lane = s.m.i8(col);
        let pos = s.op(
            b,
            "loadInput.f32",
            Attr::ReadNone,
            s.t.f32,
            4,
            &[z, z, lane, unused],
        );
        s.m.cast(b, Cast::FpToUi, pos, s.t.i32)
    });
    let column = s.m.bin(b, Bin::And, x, seven);
    let helper = s.m.cmp(b, pred::EQ, column, seven);
    s.op(b, "discard", Attr::NoUnwind, s.t.void, 82, &[helper]);
    let parity = s.m.bin(b, Bin::Xor, x, y);
    let masked = s.m.bin(b, Bin::And, parity, seven);
    let trips = s.m.bin(b, Bin::Add, masked, one);
    let (pre, offset) = pixel_offset(&mut s, x, y);
    let [head, salted, latch, exit] = std::array::from_fn(|_| s.m.new_block());
    s.m.terminate(pre, Term::Br(head));
    let iteration = s.m.phi(head, s.t.i32);
    let hash: [V; 4] = std::array::from_fn(|_| s.m.phi(head, s.t.i32));
    let page = s.m.i32(14);
    let displacement = s.m.bin(head, Bin::Shl, iteration, page);
    let at = s.m.bin(head, Bin::Add, offset, displacement);
    let index_float = load(&mut s, head, index, at);
    let idx = s.m.cast(head, Cast::Bitcast, index_float, s.t.i32);
    let stride = s.m.i32(84);
    let base = s.m.bin(head, Bin::Mul, idx, stride);
    let twelve = s.m.i32(12);
    let shifted = s.m.bin(head, Bin::LShr, packed, page);
    let bias = s.m.bin(head, Bin::And, shifted, twelve);
    let values: [V; 19] =
        std::array::from_fn(|j| field(&mut s, head, raw, base, bias, 4 * (j as u32 + 1)));
    let multiplier = s.m.i32(MULT);
    let mut state = hash;
    for (j, val) in values.into_iter().enumerate() {
        let k = j % 4;
        let bits = s.m.cast(head, Cast::Bitcast, val, s.t.i32);
        let scaled = s.m.bin(head, Bin::Mul, state[k], multiplier);
        state[k] = s.m.bin(head, Bin::Xor, scaled, bits);
    }
    let bit = s.m.bin(head, Bin::And, state[0], one);
    let odd = s.m.cmp(head, pred::NE, bit, z);
    s.m.terminate(head, Term::CondBr(odd, salted, latch));
    let salt = s.m.i32(SALT);
    let changed = s.m.bin(salted, Bin::Xor, state[3], salt);
    s.m.terminate(salted, Term::Br(latch));
    let joined = s.m.phi(latch, s.t.i32);
    s.m.set_phi(joined, vec![(changed, salted), (state[3], head)]);
    state[3] = joined;
    let next = s.m.bin(latch, Bin::Add, iteration, one);
    let done = s.m.cmp(latch, pred::IUGE, next, trips);
    let maximum = s.m.i32(128);
    let watchdog = s.m.cmp(latch, pred::IUGE, next, maximum);
    let stop = s.m.bin(latch, Bin::Or, done, watchdog);
    s.m.terminate(latch, Term::CondBr(stop, exit, head));
    s.m.set_phi(iteration, vec![(z, pre), (next, latch)]);
    for k in 0..4 {
        s.m.set_phi(hash[k], vec![(z, pre), (state[k], latch)]);
    }

    // Require the discarded neighbor's result. All arithmetic from
    // conversion through the derivative is exact in binary32. Adding
    // 65536 avoids depending on the sign of a zero derivative.
    let low = s.m.i32(65535);
    let input = s.m.bin(exit, Bin::And, state[0], low);
    let fp = s.m.cast(exit, Cast::UiToFp, input, s.t.f32);
    let dx = s.op(exit, "unary.f32", Attr::ReadNone, s.t.f32, 85, &[fp]);
    let positive = s.m.f32(65536.0f32.to_bits());
    let shifted = s.m.bin(exit, Bin::Add, dx, positive);
    let integral = s.m.cast(exit, Cast::FpToUi, shifted, s.t.i32);
    state[3] = s.m.bin(exit, Bin::Xor, state[3], integral);
    for (n, bits) in state.into_iter().enumerate() {
        let col = s.m.i8(n as u8);
        s.op(
            exit,
            "storeOutput.i32",
            Attr::NoUnwind,
            s.t.void,
            5,
            &[z, z, col, bits],
        );
    }
    s.m.terminate(exit, Term::Ret);
    s
}

fn index_words() -> Vec<u32> {
    // 84 = 4*21. Multiplicative inverse of 21 modulo 2^32 yields
    // dword-aligned target bytes even for a wrapped initial product.
    let inv = (0..5).fold(1u32, |v, _| {
        v.wrapping_mul(2u32.wrapping_sub(21u32.wrapping_mul(v)))
    });
    assert_eq!(inv.wrapping_mul(21), 1);
    (0..8 * PAGE)
        .map(|p| {
            let (x, y, i) = (p % W, (p / W) % 16, p / PAGE);
            if x < 128 {
                ((x + 3 * y + 11 * i) % 192) as u32
            } else {
                (EDGES[x & 31] / 4).wrapping_mul(inv)
            }
        })
        .collect()
}

fn raw_words() -> Vec<u32> {
    let mut state = 0x7e9a_2c15u32;
    (0..4096)
        .map(|j| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            match j % 61 {
                0 => 0x7fc0_042a,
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

fn cases() -> impl Iterator<Item = [u32; 4]> {
    (2..=5).flat_map(|slot| [0, 4, 8, 12].map(move |bias| [1, slot, bias << 14, 0]))
}

// Independent reference: explicit modulo after the product and per
// component displacement, then a wide addition/clamp and a scalar
// lookup in the logical view. No GetDimensions predicate or vectors.
fn read(raw: &[u32], index: u32, bias: u32, field: usize) -> u32 {
    let off = (u64::from(index) * 84 + 4 * (field as u64 + 1)) & 0xffff_ffff;
    let at = (off + u64::from(bias)).min(0x7fff_ffc0);
    raw.get((at / 4) as usize).copied().unwrap_or(0)
}

fn digest(indices: &[u32], raw: &[u32], bias: u32, x: usize, y: usize) -> [u32; 4] {
    let mut h = [0u32; 4];
    for i in 0..=((x ^ y) & 7) {
        let index = indices[x + W * (y % 16) + PAGE * i];
        for (channel, value) in h.iter_mut().enumerate() {
            for j in (channel..19).step_by(4) {
                *value = value.wrapping_mul(MULT) ^ read(raw, index, bias, j);
            }
        }
        if h[0] & 1 != 0 {
            h[3] ^= SALT;
        }
    }
    h
}

fn pair(indices: &[u32], raw: &[u32], bias: u32, x: usize, y: usize) -> [[u32; 4]; 2] {
    debug_assert_eq!(x % 2, 0);
    let mut result = [x, x + 1].map(|col| digest(indices, raw, bias, col, y));
    let dx = 65536 + (result[1][0] & 65535) - (result[0][0] & 65535);
    for pixel in &mut result {
        pixel[3] ^= dx;
    }
    if x % 8 == 6 {
        result[1] = [0; 4];
    }
    result
}

#[test]
fn guarded_stride_oracle_checks_boundary_helpers_and_tail_aliases() {
    let indices = index_words();
    let raw = raw_words();
    assert_eq!(indices.len(), 8 * PAGE);
    for (p, &v) in indices.iter().enumerate() {
        if p % W < 128 {
            assert!(u64::from(v) * 84 + 92 <= 4095 * 4);
        } else {
            assert_eq!(v.wrapping_mul(84), EDGES[p % 32]);
        }
    }
    // Both the last eligible base and the following aligned base for
    // all three lengths which have a nonempty admissible interval.
    for words in [4096u32, 4095, 23] {
        let last = words * 4 - 92;
        assert!(EDGES.contains(&last) && EDGES.contains(&(last + 4)));
    }
    let at = |base| indices[128 + EDGES.iter().position(|&x| x == base).unwrap()];
    assert_eq!(read(&raw[..22], 0, 12, 18), 0);
    assert_eq!(read(&raw[..23], 0, 12, 18), raw[22]);
    assert_ne!(raw[22], 0);
    assert_eq!(read(&raw[..4095], at(16292), 12, 18), 0);
    assert_eq!(read(&raw, at(16292), 12, 18), raw[4095]);
    assert_ne!(raw[4095], 0);
    assert_eq!(read(&raw, at(0xffff_fffc), 0, 0), raw[0]);
    assert_eq!(read(&raw, at(0xffff_ffb4), 0, 18), raw[0]);
    assert_eq!(read(&raw, at(0x8000_0000), 12, 0), 0);
    for [_, slot, packed, zero] in cases() {
        assert_eq!(zero, 0);
        let raw = &raw[..VIEWS[slot as usize - 2]];
        let bias = packed >> 14;
        // A discarded neighbor with a different value still affects
        // the exported even lane. Do not count an all-zero discarded
        // image as success.
        assert!((0..16).any(|y| (6..W).step_by(8).any(|x| {
            let [out, discarded] = pair(&indices, raw, bias, x, y);
            assert_eq!(discarded, [0; 4]);
            let left = digest(&indices, raw, bias, x, y);
            let right = digest(&indices, raw, bias, x + 1, y);
            out[3] != (left[3] ^ (65536 - (left[0] & 65535)))
                && (left[0] & 65535) != (right[0] & 65535)
        })));
    }
}

// Restore even if SDK validation or an assertion aborts the test. The
// NVIDIA switch is process-wide, hence the isolated process requirement.
struct Reset {
    nvidia: bool,
    wave: Option<bool>,
    handles: Vec<(bool, bool)>,
    disabled: bool,
}

impl Drop for Reset {
    fn drop(&mut self) {
        emit::set_host_nvidia(self.nvidia);
        TEST_HOST_WAVE32.set(self.wave);
        HEAP_HANDLES.with(|h| *h.borrow_mut() = std::mem::take(&mut self.handles));
        TEST_DISABLED.set(self.disabled);
    }
}

fn bytecode() -> (Vec<u8>, Vec<u8>) {
    assert_eq!(emit::view_heap_limit(), 0, "use a fresh emitter process");
    let _reset = Reset {
        nvidia: emit::host_nvidia(),
        wave: TEST_HOST_WAVE32.replace(Some(true)),
        handles: HEAP_HANDLES.with(|h| h.take()),
        disabled: TEST_DISABLED.replace(true),
    };
    emit::set_host_nvidia(true);
    let mut control = shader().finish();
    TEST_DISABLED.set(false);
    let mut candidate = shader().finish();
    assert!(
        control != candidate,
        "ordinary compiler did not select the guarded record"
    );
    let mut sdk = Validator::load(Some(&Validator::default_path().unwrap())).unwrap();
    sdk.validate(&mut control).expect("guarded stride control");
    sdk.validate(&mut candidate)
        .expect("guarded stride candidate");
    assert!(
        candidate.len() > control.len(),
        "unexpected loss of scalar fallback"
    );
    (control, candidate)
}

fn output(dir: &Path, name: &str) -> BufWriter<fs::File> {
    BufWriter::new(fs::File::create_new(dir.join(name)).unwrap())
}

fn words(dir: &Path, name: &str, values: impl IntoIterator<Item = u32>) {
    let mut file = output(dir, name);
    for word in values {
        file.write_all(&word.to_le_bytes()).unwrap();
    }
    file.flush().unwrap();
}

#[test]
#[ignore = "Windows SDK, separate process, fresh LARP_TEST_GUARDED_STRIDE path"]
fn guarded_stride_device_inputs() {
    let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_GUARDED_STRIDE").unwrap());
    assert!(dir.is_absolute() && !dir.exists());
    assert!(matches!(
        std::env::var("LARP_GUARDED_STRIDE").as_deref(),
        Ok("1" | "report")
    ));
    let (control, candidate) = bytecode();
    let indices = index_words();
    let raw = raw_words();
    fs::create_dir(&dir).unwrap();
    words(&dir, "index.u32", indices.iter().copied());
    words(&dir, "raw.u32", raw.iter().copied());
    words(&dir, "cases.u32", cases().flatten());

    let mut expected = output(&dir, "expected.u32");
    for [_, slot, packed, _] in cases() {
        let view = &raw[..VIEWS[slot as usize - 2]];
        // Paired coverage and trips repeat exactly every 16 scanlines.
        let mut tile = Vec::with_capacity(PAGE * 16);
        for y in 0..16 {
            for x in (0..W).step_by(2) {
                for v in pair(&indices, view, packed >> 14, x, y)
                    .into_iter()
                    .flatten()
                {
                    tile.extend(v.to_le_bytes());
                }
            }
        }
        assert_eq!(tile.len(), PAGE * 16);
        for _ in 0..H / 16 {
            expected.write_all(&tile).unwrap();
        }
    }
    expected.flush().unwrap();

    for (name, binary) in [("control.dxil", &control), ("candidate.dxil", &candidate)] {
        let mut file = output(&dir, name);
        file.write_all(binary).unwrap();
        file.flush().unwrap();
    }
    eprintln!(
        "guarded stride SDK control={} candidate={} cases={} pixels={}",
        control.len(),
        candidate.len(),
        cases().count(),
        cases().count() * H * W
    );
}
