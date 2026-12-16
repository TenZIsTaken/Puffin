use super::super::{SinkRematMode, pred};
use super::*;
use crate::emit::shader::Shader;

fn id(v: V) -> u32 {
    let V::Inst(i) = v else { unreachable!() };
    i
}

fn args(m: &mut Module, value: V) -> &mut [V] {
    let Op::Call(_, args) = &mut m.insts[id(value) as usize].op else {
        unreachable!()
    };
    args
}

fn word(s: &mut Shader, h: V, row: V, component: u32) -> V {
    let value = s.op(
        s.entry,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        s.t.cbuf_ret,
        59,
        &[h, row],
    );
    s.m.extract(s.entry, value, component)
}

struct Read {
    result: V,
    scalar: V,
    add: V,
    shl: V,
    shr: V,
}

fn read(s: &mut Shader, b: usize, handle: V, source: V) -> Read {
    let two = s.m.i32(2);
    let five = s.m.i32(5);
    let offset = s.m.i32(36);
    let shr = s.m.bin(b, Bin::LShr, source, five);
    let shl = s.m.bin(b, Bin::Shl, shr, two);
    let add = s.m.bin(b, Bin::Add, shl, offset);
    let mask = s.m.i8(1);
    let unset = s.m.undef(s.t.i32);
    let alignment = s.m.i32(4);
    let ret = s.m.named_struct("dx.types.ResRet.i32", vec![s.t.i32; 5]);
    let result = s.op(
        b,
        "rawBufferLoad.i32",
        Attr::ReadOnly,
        ret,
        139,
        &[handle, add, unset, mask, alignment],
    );
    let scalar = s.m.extract(b, result, 0);
    Read {
        result,
        scalar,
        add,
        shl,
        shr,
    }
}

fn pressure(s: &mut Shader, b: usize, p: V, count: usize) {
    let scratch = (0..count).map(|_| s.m.load(b, p)).collect::<Vec<_>>();
    for v in scratch {
        s.m.store(b, p, v);
    }
}

struct Example {
    s: Shader,
    a: usize,
    b: usize,
    exit: usize,
    first: Read,
    last: Read,
    source: V,
    handle: V,
    user: V,
    zero_row: V,
    p: V,
    c: V,
}

fn example(early: usize, late: usize) -> Example {
    let mut s = Shader::new(false);
    let e = s.entry;
    let a = s.m.new_block();
    let b = s.m.new_block();
    let exit = s.m.new_block();
    let one = s.m.i32(1);
    let zero = s.m.i32(0);
    let handle = s.root_srv_handle(SLOT_TABLES);
    let user = s.user_data_handle();
    s.op(
        e,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[one, one],
    );
    let p = s.m.global("scratch", s.t.i32, 3);
    pressure(&mut s, e, p, early);
    let zero_row = word(&mut s, user, one, 0);
    let source = word(&mut s, user, zero_row, 2);
    let c = s.m.cmp(e, pred::NE, source, zero);
    s.m.terminate(e, Term::Br(a));
    let first = read(&mut s, a, handle, source);
    s.m.store(a, p, first.scalar);
    s.op(a, "barrier", Attr::NoDuplicate, s.t.void, 80, &[one]);
    pressure(&mut s, a, p, late);
    s.m.terminate(a, Term::Br(b));
    let last = read(&mut s, b, handle, source);
    s.m.store(b, p, last.scalar);
    s.m.terminate(b, Term::Br(exit));
    s.m.terminate(exit, Term::Ret);
    Example {
        s,
        a,
        b,
        exit,
        first,
        last,
        source,
        handle,
        user,
        zero_row,
        p,
        c,
    }
}

fn snapshot(m: &Module) -> String {
    format!("{:?} {:?}", m.blocks, m.insts)
}

fn unchanged(mut e: Example) {
    let original = snapshot(&e.s.m);
    assert!(forward(&mut e.s.m).is_none());
    assert_eq!(snapshot(&e.s.m), original);
}

#[test]
fn shares_only_the_scalar_preserves_effects_and_is_idempotent() {
    for clamped in [false, true] {
        let mut e = example(32, 3);
        let m = &mut e.s.m;
        if !clamped {
            for r in [&e.first, &e.last] {
                let clamp = args(m, r.result)[2];
                args(m, r.result)[2] = r.add;
                let b = if r.result == e.first.result { e.a } else { e.b };
                m.blocks[b].body.retain(|&i| i != id(clamp));
            }
        }
        let untouched = m.blocks[e.a].body.clone();
        let trial = forward(m).unwrap();
        assert!(trial.kept);
        assert_eq!(trial.pairs, 1);
        assert_eq!(trial.before, trial.after);
        assert_eq!(m.blocks[e.a].body, untouched);
        let &[store] = m.blocks[e.b].body.as_slice() else {
            panic!("left dead helpers")
        };
        assert!(
            matches!(m.insts[store as usize].op, Op::Store(p, v) if p == e.p && v == e.first.scalar)
        );
        assert!(forward(m).is_none());
    }
}

#[test]
fn preserves_shared_address_and_rematerialized_uses() {
    let mut e = example(72, 1);
    let m = &mut e.s.m;
    // Keep the shift input live past the last use of its output so the
    // actual rematerializer splits that lifetime before forwarding runs.
    let store = m.store_id(e.b, e.p, e.last.shl);
    m.store(e.b, e.p, e.last.shr);
    m.sink_and_rematerialize(SinkRematMode::CrossBlockAndRemat);
    m.split_integer_lifetime(e.b, 1);
    let Op::Store(_, copy) = m.insts[store as usize].op else {
        unreachable!()
    };
    assert_ne!(copy, e.last.shl);
    assert!(matches!(m.op_of(copy), Some(&Op::Bin(Bin::Shl, x, _)) if x == e.last.shr));
    let before = m.peak_live_scalars();
    let trial = forward(m).unwrap();
    assert!(trial.kept);
    assert!(m.peak_live_scalars() <= before);
    assert!(m.blocks[e.b].body.contains(&id(copy)));
    assert!(m.blocks[e.b].body.contains(&id(e.last.shr)));
    assert!(!m.blocks[e.b].body.contains(&id(e.last.result)));
    assert!(matches!(m.insts[store as usize].op, Op::Store(_, v) if v == copy));
}

#[test]
fn global_peak_regression_restores_exact_schedule_and_operands() {
    let mut e = example(0, 64);
    // Keep the b0 input independently live across the pressure region.
    // Without this use, deleting the second address can release that
    // source and pay for the extended lifetime of the forwarded scalar.
    e.s.m.store(e.b, e.p, e.source);
    let original = snapshot(&e.s.m);
    let trial = forward(&mut e.s.m).unwrap();
    assert!(trial.after > trial.before);
    assert!(!trial.kept);
    assert_eq!(snapshot(&e.s.m), original);
}

#[test]
fn excludes_non_mesh_siblings_loops_and_long_intervals() {
    for case in 0..7 {
        let mut e = example(32, 1);
        let entry = e.s.entry;
        match case {
            0 => e.s.m.pixel_stage = true,
            1 => {
                let m = &mut e.s.m;
                let count = m.blocks[entry]
                    .body
                    .iter()
                    .copied()
                    .find(|&i| {
                        m.call_args(V::Inst(i), "dx.op.setMeshOutputCounts")
                            .is_some()
                    })
                    .unwrap();
                m.blocks[entry].body.retain(|&i| i != count);
            }
            2 => {
                let one = e.s.m.i32(1);
                e.s.op(
                    entry,
                    "setMeshOutputCounts",
                    Attr::NoUnwind,
                    e.s.t.void,
                    168,
                    &[one, one],
                );
            }
            3 => {
                e.s.m.terminate(entry, Term::CondBr(e.c, e.a, e.b));
                e.s.m.terminate(e.a, Term::Br(e.exit));
            }
            4 => e.s.m.terminate(e.b, Term::CondBr(e.c, e.exit, e.b)),
            5 => {
                let middle = e.s.m.new_block();
                e.s.m.terminate(e.a, Term::Br(middle));
                e.s.m.terminate(middle, Term::CondBr(e.c, middle, e.b));
            }
            _ => pressure(&mut e.s, e.a, e.p, SPAN),
        }
        unchanged(e);
    }
}

#[test]
fn rejects_nonidentical_indices_unknowns_or_different_user_zero() {
    for case in 0..8 {
        let mut e = example(32, 0);
        let four = e.s.m.i32(4);
        let one = e.s.m.i32(1);
        let two = e.s.m.i32(2);
        let bad = match case {
            0 => Op::Bin(Bin::LShr, e.source, four),
            1 => {
                let other = word(&mut e.s, e.user, e.zero_row, 1);
                let five = e.s.m.i32(5);
                Op::Bin(Bin::LShr, other, five)
            }
            2 => {
                let other_zero = word(&mut e.s, e.user, one, 1);
                let other = word(&mut e.s, e.user, other_zero, 2);
                let five = e.s.m.i32(5);
                Op::Bin(Bin::LShr, other, five)
            }
            3 => Op::Bin(Bin::Shl, e.last.shr, one),
            4 => Op::Bin(Bin::Add, e.last.shl, four),
            5 => Op::Bin(Bin::Add, e.last.shl, two),
            6 => {
                let unknown = e.s.m.load(e.s.entry, e.p);
                let five = e.s.m.i32(5);
                e.s.m.insts[id(e.first.shr) as usize].op = Op::Bin(Bin::LShr, unknown, five);
                Op::Bin(Bin::LShr, unknown, five)
            }
            _ => Op::Bin(Bin::AShr, e.source, e.s.m.i32(5)),
        };
        let dest = match case {
            3 => e.last.shl,
            4 | 5 => e.last.add,
            _ => e.last.shr,
        };
        e.s.m.insts[id(dest) as usize].op = bad;
        unchanged(e);
    }
}

#[test]
fn rejects_other_bindings_shapes_masks_status_and_external_uses() {
    for case in 0..14 {
        let mut e = example(32, 0);
        let m = &mut e.s.m;
        let load = e.last.result;
        match case {
            0 => {
                let other = e.s.root_srv_handle(3);
                args(&mut e.s.m, load)[1] = other;
                args(&mut e.s.m, e.first.result)[1] = other;
            }
            1 => {
                let other = e.s.table_srv_handle(SLOT_TABLES, (11, 0));
                args(&mut e.s.m, load)[1] = other;
                args(&mut e.s.m, e.first.result)[1] = other;
            }
            2 => args(m, load)[3] = m.i32(0),
            3 => args(m, load)[4] = m.i8(3),
            4 => args(m, load)[5] = m.i32(8),
            5 => args(m, load)[0] = m.i32(68),
            6 => {
                m.extract(e.a, e.first.result, 4);
            }
            7 => {
                m.extract(e.b, load, 4);
            }
            8 => m.insts[id(e.last.scalar) as usize].op = Op::Extract(load, 1),
            9 => m.store(e.exit, e.p, e.last.scalar),
            10 => args(m, load)[2] = e.last.add,
            11 => {
                let bound = args(m, e.handle)[1];
                args(m, bound)[3] = m.bool(true);
            }
            12 => {
                let bound = args(m, e.handle)[1];
                let h = e.s.annotate(e.s.entry, bound, 11, 0);
                args(&mut e.s.m, load)[1] = h;
            }
            _ => {
                let bound = args(m, e.handle)[1];
                let h = e.s.annotate(e.s.entry, bound, 11 | 0x1000, 0);
                args(&mut e.s.m, load)[1] = h;
                args(&mut e.s.m, e.first.result)[1] = h;
            }
        }
        unchanged(e);
    }
}
