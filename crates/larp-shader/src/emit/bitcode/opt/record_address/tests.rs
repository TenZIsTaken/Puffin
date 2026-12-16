use super::*;

struct Fixture {
    m: Module,
    head: usize,
    latch: usize,
    exit: usize,
    index: V,
    clock: V,
    word: V,
    base: V,
    shift: V,
    bias: V,
    cap: V,
    next: V,
    tick: V,
    done: V,
    check: V,
    stop: V,
    loads: Vec<V>,
}

// Synthetic irregular offsets, all four widths, two independent induction
// variables, two identical but distinct limits on the self edge. The
// multi-block version reads the last field first and has a split body.
fn fixture(single: bool) -> Fixture {
    let mut m = Module::default();
    let pre = m.new_block();
    let head = m.new_block();
    let latch = if single { head } else { m.new_block() };
    let exit = m.new_block();
    let t = m.int(32);
    let byte = m.int(8);
    let f = m.float();
    let void = m.void();
    let ty = m.named_struct("dx.types.Handle", vec![t]);
    let props = m.named_struct("dx.types.ResourceProperties", vec![t, t]);
    let binding = m.named_struct("dx.types.ResBind", vec![t, t, t, byte]);
    let row = m.named_struct("dx.types.CBufRet.i32", vec![t; 4]);
    let ret = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, t]);
    let z = m.i32(0);
    let one = m.i32(1);
    let four = m.i32(4);
    let secondary = m.undef(t);
    let class = m.i8(2);
    let space = m.i32(USER_DATA_SPACE);
    let bind = m.aggregate(binding, &[z, z, space, class]);
    let uniform = m.bool(false);
    let a = m.emit_dx_op(
        pre,
        "createHandleFromBinding",
        Attr::ReadNone,
        ty,
        217,
        &[bind, z, uniform],
    );
    let kind = m.i32(13);
    let length = m.i32(32);
    let cbv = m.aggregate(props, &[kind, length]);
    let h = m.emit_dx_op(pre, "annotateHandle", Attr::ReadNone, ty, 216, &[a, cbv]);
    let b0 = m.emit_dx_op(
        pre,
        "cbufferLoadLegacy.i32",
        Attr::ReadOnly,
        row,
        59,
        &[h, z],
    );
    let word = m.extract(pre, b0, 1);
    let stop_at = m.extract(pre, b0, 2);
    let slot = m.extract(pre, b0, 3);
    let heap = m.emit_dx_op(
        pre,
        "createHandleFromHeap",
        Attr::ReadNone,
        ty,
        218,
        &[slot, uniform, uniform],
    );
    let kind = m.i32(11);
    let desc = m.aggregate(props, &[kind, z]);
    let handle = m.emit_dx_op(
        pre,
        "annotateHandle",
        Attr::ReadNone,
        ty,
        216,
        &[heap, desc],
    );
    m.terminate(pre, Term::Br(head));
    let clock = m.phi(head, t);
    let index = m.phi(head, t);
    let stride = m.i32(if single { 60 } else { 144 });
    let base = m.bin(head, Bin::Mul, index, stride);
    let n = m.i32(18);
    let shift = m.bin(head, Bin::LShr, word, n);
    let mask = m.i32(12);
    let bias = m.bin(head, Bin::And, shift, mask);
    let limit = m.i32(LIMIT);
    let cap = m.bin(head, Bin::Sub, limit, bias);
    let mut loads = Vec::new();
    let fields: &[(u32, u8)] = if single {
        &[(0, 3), (12, 7), (32, 15), (56, 1), (48, 3)]
    } else {
        &[
            (140, 1),
            (16, 3),
            (0, 15),
            (28, 7),
            (40, 1),
            (64, 15),
            (48, 3),
            (96, 15),
            (80, 7),
            (120, 15),
        ]
    };
    for &(off, mask) in fields {
        let bound = if single && off == 48 {
            m.bin(head, Bin::Sub, limit, bias)
        } else {
            cap
        };
        let addr = if off == 0 {
            base
        } else {
            let k = m.i32(off);
            m.bin(head, Bin::Add, base, k)
        };
        let min = m.emit_dx_op(head, "binary.i32", Attr::ReadNone, t, 40, &[addr, bound]);
        let at = m.bin(head, Bin::Add, min, bias);
        let mask = m.i8(mask);
        let raw = m.emit_dx_op(
            head,
            "rawBufferLoad.f32",
            Attr::ReadOnly,
            ret,
            139,
            &[handle, at, secondary, mask, four],
        );
        loads.push(raw);
    }
    if !single {
        let arm = m.new_block();
        let fork = m.cmp(head, pred::EQ, index, one);
        m.terminate(head, Term::CondBr(fork, arm, latch));
        m.terminate(arm, Term::Br(latch));
    }
    let next = m.bin(latch, Bin::Add, index, one);
    let tick = m.bin(latch, Bin::Add, clock, one);
    let done = m.cmp(
        latch,
        if single { pred::IUGE } else { pred::EQ },
        next,
        stop_at,
    );
    let max = m.i32(256);
    let check = m.cmp(latch, pred::IUGE, tick, max);
    let stop = m.bin(latch, Bin::Or, done, check);
    m.terminate(latch, Term::CondBr(stop, exit, head));
    m.set_phi(index, vec![(z, pre), (next, latch)]);
    m.set_phi(clock, vec![(tick, latch), (z, pre)]);
    m.emit_dx_op(
        exit,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        void,
        168,
        &[one, one],
    );
    for &raw in &loads {
        let x = m.extract(exit, raw, 0);
        m.emit_dx_op(
            exit,
            "storeVertexOutput.f32",
            Attr::NoUnwind,
            void,
            171,
            &[z, z, z, x, z],
        );
    }
    m.terminate(exit, Term::Ret);
    Fixture {
        m,
        head,
        latch,
        exit,
        index,
        clock,
        word,
        base,
        shift,
        bias,
        cap,
        next,
        tick,
        done,
        check,
        stop,
        loads,
    }
}

fn args(m: &Module, raw: V) -> &[V] {
    m.raw_srv_load(id(raw).unwrap()).unwrap().1
}

fn edit(m: &mut Module, v: V) -> &mut Op {
    &mut m.insts[id(v).unwrap() as usize].op
}

fn eval(m: &Module, v: V, index: (V, u32), root: (V, u32)) -> u32 {
    if v == index.0 {
        return index.1;
    }
    if v == root.0 {
        return root.1;
    }
    if let Some(k) = lit(m, v) {
        return k;
    }
    let get = |x| eval(m, x, index, root);
    let op = m.op_of(v).unwrap();
    match *op {
        Op::Bin(Bin::Add, a, b) => get(a).wrapping_add(get(b)),
        Op::Bin(Bin::Sub, a, b) => get(a).wrapping_sub(get(b)),
        Op::Bin(Bin::Mul, a, b) => get(a).wrapping_mul(get(b)),
        Op::Bin(Bin::LShr, a, b) => get(a) >> get(b),
        Op::Bin(Bin::And, a, b) => get(a) & get(b),
        _ => {
            let (a, b) = m.binary_i32_operands(op, 40).unwrap();
            get(a).min(get(b))
        }
    }
}

#[test]
fn all_indices_shifts_and_masks_exact_without_hoisting_reads() {
    for single in [false, true] {
        let Fixture {
            mut m,
            loads,
            head,
            word,
            index,
            ..
        } = fixture(single);
        let before = m.clone();
        let removed = if single { 11 } else { 20 };
        assert_eq!(optimize(&mut m), (1, loads.len(), removed));
        assert_eq!(optimize(&mut m), (0, 0, 0));
        assert_eq!(
            m.blocks[head].body.len() + removed,
            before.blocks[head].body.len()
        );
        assert!(m.peak_live_scalars() <= before.peak_live_scalars());
        assert_eq!(m.blocks.len(), before.blocks.len());
        for (a, b) in m.blocks.iter().zip(&before.blocks) {
            assert_eq!(
                format!("{:?}", (a.term, &a.phis)),
                format!("{:?}", (b.term, &b.phis))
            );
        }
        let order: Vec<_> = m.blocks[head]
            .body
            .iter()
            .copied()
            .filter(|&i| m.raw_srv_load(i).is_some())
            .map(V::Inst)
            .collect();
        assert_eq!(order, loads);
        for raw in loads {
            let a = args(&before, raw);
            let b = args(&m, raw);
            assert_eq!(a[..2], b[..2]);
            assert_eq!(a[3..], b[3..]);
            assert!(matches!(m.op_of(b[2]), Some(Op::Bin(Bin::Add, ..))));
            for i in 0..256 {
                for w in [0, 4 << 18, 8 << 18, 12 << 18, u32::MAX] {
                    let x = eval(&before, a[2], (index, i), (word, w));
                    let y = eval(&m, b[2], (index, i), (word, w));
                    assert_eq!(x, y);
                    assert_eq!(y % 4, 0);
                }
            }
        }
    }
}

fn refused(mut f: Fixture) {
    let original = format!("{:?}{:?}", f.m.blocks, f.m.insts);
    assert_eq!(optimize(&mut f.m), (0, 0, 0));
    assert_eq!(format!("{:?}{:?}", f.m.blocks, f.m.insts), original);
}

#[test]
fn both_phis_must_have_zero_entry_and_same_increment_on_the_latch() {
    for single in [false, true] {
        for clock in [false, true] {
            let mut f = fixture(single);
            let phi = if clock { f.clock } else { f.index };
            let bad = f.m.i32(1);
            let Op::Phi(incoming) = edit(&mut f.m, phi) else {
                panic!()
            };
            incoming.iter_mut().find(|(_, b)| *b == 0).unwrap().0 = bad;
            refused(f);

            let mut f = fixture(single);
            let (phi, next) = if clock {
                (f.clock, f.tick)
            } else {
                (f.index, f.next)
            };
            let two = f.m.i32(2);
            *edit(&mut f.m, next) = Op::Bin(Bin::Add, phi, two);
            refused(f);
        }
    }
}

#[test]
fn watchdog_must_force_exit_on_every_backedge() {
    let mut f = fixture(false);
    f.m.terminate(f.latch, Term::CondBr(f.stop, f.head, f.exit));
    refused(f);
    let mut f = fixture(false);
    *edit(&mut f.m, f.stop) = Op::Bin(Bin::And, f.done, f.check);
    refused(f);
    let mut f = fixture(false);
    let bound = f.m.i32(256);
    *edit(&mut f.m, f.check) = Op::Cmp(pred::SGE, f.tick, bound);
    refused(f);
    let mut f = fixture(false);
    // Extra path bypassing the only proven latch.
    let cond = f.m.bool(false);
    f.m.terminate(f.head, Term::CondBr(cond, f.head, f.latch));
    refused(f);
}

#[test]
fn multiplication_wrap_crossing_limit_and_last_component_checked() {
    for max in [0, u32::MAX, 1 << 25, LIMIT / 144 + 1] {
        let mut f = fixture(false);
        let n = f.m.i32(max);
        *edit(&mut f.m, f.check) = Op::Cmp(pred::IUGE, f.tick, n);
        refused(f);
    }
    let mut f = fixture(true);
    // A mask extending past the stride must not silently skip that field.
    let wide = f.m.i8(15);
    let Op::Call(_, args) = edit(&mut f.m, f.loads[3]) else {
        panic!()
    };
    args[4] = wide;
    refused(f);
    let mut f = fixture(false);
    let k = f.m.i32(u32::MAX - 3);
    *edit(&mut f.m, f.base) = Op::Bin(Bin::Mul, f.index, k);
    refused(f);
}

#[test]
fn shift_limit_extra_uses_and_wrong_handles_reject_whole_header() {
    let mut f = fixture(false);
    let scope = f.m.i32(28);
    *edit(&mut f.m, f.bias) = Op::Bin(Bin::And, f.shift, scope);
    refused(f);
    let mut f = fixture(false);
    let poison = f.m.i32(32);
    *edit(&mut f.m, f.shift) = Op::Bin(Bin::LShr, f.word, poison);
    refused(f);
    let mut f = fixture(false);
    let limit = f.m.i32(LIMIT - 4);
    *edit(&mut f.m, f.cap) = Op::Bin(Bin::Sub, limit, f.bias);
    refused(f);
    let mut f = fixture(false);
    let at = args(&f.m, f.loads[0])[2];
    f.m.bin(f.head, Bin::Xor, at, f.cap);
    refused(f);
    let mut f = fixture(false);
    let handle = args(&f.m, f.loads[0])[1];
    let ty = f.m.type_of(handle);
    let duplicate = f.m.insts[id(handle).unwrap() as usize].op.clone();
    let shadow = f.m.push(0, ty, duplicate);
    let Op::Call(_, a) = edit(&mut f.m, f.loads[1]) else {
        panic!()
    };
    a[1] = shadow;
    refused(f);
}
