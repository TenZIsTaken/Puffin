use super::super::{Attr, Term};
use super::*;

struct Fixture {
    m: Module,
    sample: V,
    tests: [V; 5],
    coords: [V; 3],
    uv: [V; 4],
    face: V,
    cast: V,
}

// Generate a six-face lookup using scalar selects and integer
// comparisons. Formal inputs allow arbitrary values of all five tests.
fn fixture() -> Fixture {
    let mut m = Module::default();
    m.pixel_stage = true;
    let b = m.new_block();
    let f = m.float();
    let i = m.int(32);
    let void = m.void();
    let ty = m.named_struct("dx.types.Handle", vec![i]);
    let props = m.named_struct("dx.types.ResourceProperties", vec![i, i]);
    let ret = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, i]);
    let zero = m.i32(0);
    let one = m.i32(1);
    let no = m.bool(false);
    let yes = m.bool(true);
    let heap = m.emit_dx_op(
        b,
        "createHandleFromHeap",
        Attr::ReadNone,
        ty,
        218,
        &[one, no, no],
    );
    let cube = m.i32(5);
    let fmt = m.i32(1033);
    let view = m.aggregate(props, &[cube, fmt]);
    let h = m.emit_dx_op(b, "annotateHandle", Attr::ReadNone, ty, 216, &[heap, view]);
    let sampler = m.emit_dx_op(
        b,
        "createHandleFromHeap",
        Attr::ReadNone,
        ty,
        218,
        &[one, yes, no],
    );
    let no_index = m.undef(i);
    let [x, y, z] = [0, 1, 2].map(|k| {
        let c = m.i8(k);
        m.emit_dx_op(
            b,
            "loadInput.f32",
            Attr::ReadNone,
            f,
            4,
            &[zero, zero, c, no_index],
        )
    });
    let zx = m.cmp(b, pred::OGE, z, x);
    let zy = m.cmp(b, pred::OGE, z, y);
    let zm = m.bin(b, Bin::And, zx, zy);
    let ym = m.cmp(b, pred::OGE, y, x);
    let [c0, c1, c2, c3, c4, c5] = [0.0f32, 1.0, 2.0, 3.0, 4.0, 5.0].map(|x| m.f32(x.to_bits()));
    let nx = m.cmp(b, pred::OLT, x, c0);
    let ny = m.cmp(b, pred::OLT, y, c0);
    let nz = m.cmp(b, pred::OLT, z, c0);
    let zf = m.select(b, nz, c5, c4);
    let yf = m.select(b, ny, c3, c2);
    let xf = m.select(b, nx, c1, c0);
    let xy = m.select(b, ym, yf, xf);
    let face = m.select(b, zm, zf, xy);
    let neg_three = m.f32((-3.0f32).to_bits());
    let u = m.emit_dx_op(
        b,
        "tertiary.f32",
        Attr::ReadNone,
        f,
        46,
        &[x, c2, neg_three],
    );
    let v = m.emit_dx_op(
        b,
        "tertiary.f32",
        Attr::ReadNone,
        f,
        46,
        &[y, c2, neg_three],
    );
    let neg_zero = m.f32((-0.0f32).to_bits());
    let nu = m.bin(b, Bin::Sub, neg_zero, u);
    let nv = m.bin(b, Bin::Sub, neg_zero, v);
    let minus = m.f32((-1.0f32).to_bits());
    let cast = m.cast(b, Cast::FpToUi, face, i);
    let cmp = |m: &mut Module, n| {
        let k = m.i32(n);
        m.cmp(b, pred::EQ, cast, k)
    };
    let a = cmp(&mut m, 1);
    let a1 = m.select(b, a, minus, c1);
    let t2 = cmp(&mut m, 2);
    let t3 = cmp(&mut m, 3);
    let t23 = m.bin(b, Bin::Or, t3, t2);
    let t4 = cmp(&mut m, 4);
    let t234 = m.bin(b, Bin::Or, t4, t23);
    let a2 = m.select(b, t234, u, a1);
    let t5 = cmp(&mut m, 5);
    let sx = m.select(b, t5, nu, a2);
    let a3 = m.select(b, t2, c1, nv);
    let a4 = m.select(b, t3, minus, a3);
    let t45 = m.bin(b, Bin::Or, t5, t4);
    let sy = m.select(b, t45, nv, a4);
    let a5 = m.select(b, a, u, nu);
    let a6 = m.select(b, t2, v, a5);
    let a7 = m.select(b, t3, nv, a6);
    let a8 = m.select(b, t4, c1, a7);
    let sz = m.select(b, t5, minus, a8);
    let nothing = m.undef(f);
    let sample = m.emit_dx_op(
        b,
        "sampleLevel.f32",
        Attr::ReadOnly,
        ret,
        62,
        &[
            h, sampler, sx, sy, sz, nothing, no_index, no_index, no_index, c0,
        ],
    );
    let result = m.extract(b, sample, 0);
    let c = m.i8(0);
    m.emit_dx_op(
        b,
        "storeOutput.f32",
        Attr::NoUnwind,
        void,
        5,
        &[zero, zero, c, result],
    );
    m.terminate(b, Term::Ret);
    Fixture {
        m,
        sample,
        tests: [nz, ny, nx, ym, zm],
        coords: [sx, sy, sz],
        uv: [u, v, nu, nv],
        face,
        cast,
    }
}

// None models poison. Do not evaluate the unselected arm. The four
// rounded coordinates are opaque tokens, including nonfinite payloads.
fn eval(m: &Module, v: V, inputs: &[(V, Option<u32>)]) -> Option<u32> {
    if let Some((_, result)) = inputs.iter().find(|(key, _)| *key == v) {
        return *result;
    }
    if let Some((_, k)) = m.int_k(v) {
        return Some(k as u32);
    }
    if let Some(x) = m.f32_value(v) {
        return Some(x.to_bits());
    }
    let get = |x| eval(m, x, inputs);
    match *m.op_of(v).unwrap() {
        Op::Select(c, t, f) => get(if get(c)? == 1 { t } else { f }),
        Op::Cast(Cast::FpToUi, x) => {
            let n = f32::from_bits(get(x)?);
            assert!((0.0..=5.0).contains(&n) && n.fract() == 0.0);
            Some(n as u32)
        }
        Op::Cmp(pred::EQ, a, b) => Some(u32::from(get(a)? == get(b)?)),
        Op::Bin(Bin::Or, a, b) => Some(get(a)? | get(b)?),
        _ => panic!("unexpected dependency"),
    }
}

#[test]
fn exact_choice_including_poison_signs_and_both_major_predicates() {
    let Fixture {
        mut m,
        sample,
        tests,
        coords,
        uv,
        ..
    } = fixture();
    let before = m.clone();
    let result = transform(&mut m).unwrap();
    assert_eq!(result.sites, 1);
    assert!(result.after <= result.before);
    assert_eq!(m.blocks[0].body.len() + 10, before.blocks[0].body.len());
    assert_eq!(
        m.call_args(sample, "dx.op.sampleLevel.f32"),
        before.call_args(sample, "dx.op.sampleLevel.f32"),
    );
    for words in [
        [0, 0x8000_0000, 0x7fc0_000a, 0xffc0_000b],
        [0x7f80_0000, 0xff80_0000, 1, 0x8000_0001],
    ] {
        for mut state in 0..243 {
            let mut args = Vec::new();
            for p in tests {
                args.push((p, [Some(0), Some(1), None][state % 3]));
                state /= 3;
            }
            for (v, token) in uv.into_iter().zip(words) {
                args.push((v, Some(token)));
            }
            for v in coords {
                assert_eq!(eval(&before, v, &args), eval(&m, v, &args));
            }
        }
    }
    assert!(transform(&mut m).is_err());
}

fn change(m: &mut Module, v: V) -> &mut Op {
    let V::Inst(i) = v else { panic!() };
    &mut m.insts[i as usize].op
}

fn refuse(mut f: Fixture) {
    let before = format!("{:?}{:?}", f.m.insts, f.m.blocks);
    assert!(transform(&mut f.m).is_err());
    assert_eq!(format!("{:?}{:?}", f.m.insts, f.m.blocks), before);
}

#[test]
fn no_escaping_face_cast_or_decoded_coordinate() {
    for n in 0..3 {
        let mut f = fixture();
        let v = [f.face, f.cast, f.coords[0]][n];
        f.m.cmp(0, if n == 1 { pred::EQ } else { pred::OEQ }, v, v);
        refuse(f);
    }
}

#[test]
fn no_undefined_condition_transitive_undef_or_future_dependency() {
    let mut f = fixture();
    let t = f.m.int(1);
    let no = f.m.undef(t);
    let Op::Select(c, ..) = change(&mut f.m, f.face) else {
        panic!()
    };
    *c = no;
    refuse(f);
    let mut f = fixture();
    let t = f.m.float();
    let no = f.m.undef(t);
    let Op::Cmp(_, src, _) = change(&mut f.m, f.tests[0]) else {
        panic!()
    };
    *src = no;
    refuse(f);
    let mut f = fixture();
    let body = &mut f.m.blocks[0].body;
    let i = body.iter().position(|&i| V::Inst(i) == f.tests[4]).unwrap();
    let test = body.remove(i);
    body.push(test);
    refuse(f);
}

#[test]
fn refuse_wrong_axes_constants_signed_zero_and_changed_rounding() {
    let mut f = fixture();
    let Op::Select(_, x, y) = change(&mut f.m, f.coords[1]) else {
        panic!()
    };
    std::mem::swap(x, y);
    refuse(f);
    let mut f = fixture();
    let zero = f.m.f32(0);
    *change(&mut f.m, f.uv[2]) = Op::Bin(Bin::Sub, zero, f.uv[0]);
    refuse(f);
    let mut f = fixture();
    let wrong = f.m.f32((-3.001f32).to_bits());
    let Op::Call(_, args) = change(&mut f.m, f.uv[0]) else {
        panic!()
    };
    args[3] = wrong;
    refuse(f);
    let mut f = fixture();
    let Op::Call(_, args) = change(&mut f.m, f.sample) else {
        panic!()
    };
    args.swap(3, 4);
    refuse(f);
}

#[test]
fn refuse_an_interposed_call_without_dropping_work() {
    let mut f = fixture();
    let void = f.m.void();
    let x = f.m.bool(false);
    f.m.emit_dx_op(0, "discard", Attr::NoUnwind, void, 82, &[x]);
    let body = &mut f.m.blocks[0].body;
    let inserted = body.pop().unwrap();
    let idx = body.iter().position(|&id| V::Inst(id) == f.cast).unwrap();
    body.insert(idx + 2, inserted);
    refuse(f);
}
