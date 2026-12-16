use super::*;

struct Fixture {
    m: Module,
    entry: usize,
    outer: usize,
    inner: usize,
    pre: usize,
    single: usize,
    latch: usize,
    x: V,
    r: V,
    gate: V,
    scale: V,
    output: V,
}

// Synthetic SSA only. The sampler and output intrinsics are scaffolding
// for the matcher, never serialized or run.
fn fixture(checked: bool) -> Fixture {
    let mut m = Module::default();
    let [
        entry,
        outer,
        inner,
        skip,
        enter,
        pre,
        single,
        join,
        second,
        start,
        head,
        fork,
        xy,
        xyz,
        none,
        latch,
        exit,
    ]: [usize; 17] = std::array::from_fn(|_| m.new_block());
    let t = m.int(32);
    let f = m.float();
    let one = m.i32(1);
    let z = m.i32(0);
    let zero = m.f32(0);
    let unit = m.f32(1.0f32.to_bits());
    let on = m.bool(true);
    let off = m.bool(false);
    let x = m.cmp(entry, pred::OLT, zero, unit);
    let consume = m.bin(entry, Bin::Or, on, x);
    m.terminate(entry, Term::CondBr(consume, outer, exit));
    let p = m.cmp(outer, pred::EQ, z, z);
    let q = m.cmp(outer, pred::OEQ, unit, unit);
    let k = m.cmp(outer, pred::EQ, z, one);
    let masked = m.select(outer, p, off, x);
    let out = m.select(outer, q, masked, on);
    m.terminate(outer, Term::CondBr(out, exit, inner));
    let rr = m.bin(inner, Bin::Mul, unit, zero);
    let r = m.cmp(inner, pred::OGT, unit, rr);
    let threshold = m.select(inner, r, off, k);
    m.terminate(inner, Term::CondBr(threshold, skip, enter));
    m.terminate(skip, Term::Br(join));
    m.terminate(enter, Term::CondBr(p, join, pre));
    let ret = m.named_struct("dx.types.ResRet.f32", vec![f, f, f, f, t]);
    let row = m.emit_dx_op(
        pre,
        "sampleLevel.f32",
        Attr::ReadOnly,
        ret,
        62,
        &[one, one, zero, unit],
    );
    let channels: [V; 3] = std::array::from_fn(|i| m.extract(pre, row, i as u32));
    let cmp = m.cmp(pre, pred::OLT, zero, channels[0]);
    let scale = m.emit_dx_op(pre, "unary.f32", Attr::ReadNone, f, 25, &[channels[1]]);
    m.terminate(pre, Term::Br(single));
    let neg = m.bin(single, Bin::Xor, x, on);
    let mask = m.bin(single, Bin::Or, p, neg);
    let a = m.select(single, k, off, mask);
    let cond = m.select(single, r, mask, a);
    let gate = m.bin(single, Bin::And, cmp, cond);
    let mut output = zero;
    for channel in channels {
        let mut product = m.bin(single, Bin::Mul, scale, channel);
        if checked {
            let eq = m.cmp(single, pred::OEQ, channel, zero);
            product = m.select(single, eq, zero, product);
        }
        output = m.select(single, gate, product, zero);
    }
    m.terminate(single, Term::CondBr(q, join, single));
    m.terminate(join, Term::CondBr(p, exit, second));
    m.terminate(second, Term::CondBr(x, exit, start));
    m.terminate(start, Term::Br(head));
    m.terminate(head, Term::CondBr(x, fork, xy));
    m.terminate(fork, Term::CondBr(p, none, xyz));
    for arm in [xy, xyz, latch] {
        let c = m.cmp(arm, pred::OLT, zero, unit);
        let n = m.bin(arm, Bin::Xor, x, on);
        let guard = m.bin(arm, Bin::Or, p, n);
        let enable = m.bin(arm, Bin::And, c, guard);
        m.select(arm, enable, unit, zero);
        if arm == latch {
            let c = m.cmp(latch, pred::OGT, unit, zero);
            let enable = m.bin(latch, Bin::And, c, guard);
            m.select(latch, enable, unit, zero);
        } else {
            m.terminate(arm, Term::Br(latch));
        }
    }
    m.terminate(none, Term::Br(latch));
    m.terminate(latch, Term::CondBr(q, exit, head));
    m.terminate(exit, Term::Ret);
    Fixture {
        m,
        entry,
        outer,
        inner,
        pre,
        single,
        latch,
        x,
        r,
        gate,
        scale,
        output,
    }
}

#[test]
fn checked_and_fast_vectors_only_move_to_their_entered_preheader() {
    for checked in [false, true] {
        let mut f = fixture(checked);
        let region = Proof::new(&f.m).region(f.outer).unwrap();
        let append = &region[0].hoist;
        assert_eq!(append.len(), if checked { 12 } else { 6 });
        assert_eq!(region.iter().map(|e| e.erase.len()).sum::<usize>(), 15);
        assert_eq!(region.iter().map(|e| e.replace.len()).sum::<usize>(), 7);
        let before: Vec<_> = f.m.blocks.iter().map(|b| format!("{:?}", b.term)).collect();
        assert!(apply(&mut f.m, &region));
        let after: Vec<_> = f.m.blocks.iter().map(|b| format!("{:?}", b.term)).collect();
        assert_eq!(before, after);
        assert!(f.m.blocks[f.pre].body.ends_with(append));
        assert!(f.m.blocks[f.single].body.is_empty());
        let uses = f.m.instruction_uses();
        for edit in region {
            for i in edit.erase {
                assert_eq!(uses[i as usize], 0);
            }
            for (i, _, new) in edit.replace {
                assert!(matches!(f.m.op_of(V::Inst(i)), Some(&Op::Select(c, ..)) if c == new));
            }
        }
    }
}

#[test]
fn no_partial_rewrite_for_other_edge_undef_or_masked_poison() {
    for case in 0..5 {
        let mut f = fixture(true);
        let (_, skip, enter) = branch(&f.m, f.inner).unwrap();
        match case {
            0 => f.m.terminate(f.entry, Term::Br(f.outer)), // X no longer demanded
            1 => f.m.terminate(f.entry, Term::CondBr(f.x, f.outer, enter)),
            2 => f.m.terminate(f.inner, Term::CondBr(f.r, enter, skip)),
            3 => {
                let t = f.m.float();
                let missing = f.m.undef(t);
                let zero = f.m.f32(0);
                f.m.insts[id(f.r).unwrap() as usize].op = Op::Cmp(pred::OGT, missing, zero);
            }
            _ => {
                let orphan = f.m.bool(false);
                f.m.bin(f.single, Bin::Or, f.gate, orphan);
            }
        }
        assert!(Proof::new(&f.m).region(f.outer).is_none(), "case {case}");
    }
}

#[test]
fn rejects_local_scale_signed_zero_and_escaping_latch_predicate() {
    for case in 0..3 {
        let mut f = fixture(true);
        match case {
            0 => {
                let i = id(f.scale).unwrap();
                f.m.blocks[f.pre].body.retain(|&v| v != i);
                f.m.blocks[f.single].body.insert(0, i);
            }
            1 => {
                let negative = f.m.f32((-0.0f32).to_bits());
                let op = &mut f.m.insts[id(f.output).unwrap() as usize].op;
                let Op::Select(_, _, z) = op else {
                    unreachable!()
                };
                *z = negative;
            }
            _ => {
                let i = Proof::new(&f.m).region(f.outer).unwrap()[3].erase[1];
                f.m.bin(f.latch, Bin::And, f.x, V::Inst(i));
            }
        }
        assert!(Proof::new(&f.m).region(f.outer).is_none(), "case {case}");
    }
}

#[test]
fn strict_output_dependency_change_rolls_back_all_conditions() {
    let mut f = fixture(false);
    f.m.set_fast_fp(true);
    let b = f.m.int(1);
    f.m.emit_dx_op(
        f.single,
        "isSpecialFloat.f32",
        Attr::ReadNone,
        b,
        8,
        &[f.output],
    );
    let region = Proof::new(&f.m).region(f.outer).unwrap();
    let original = format!("{:?}", f.m.blocks);
    assert!(!apply(&mut f.m, &region));
    assert_eq!(original, format!("{:?}", f.m.blocks));
    for &(i, old, _) in region.iter().flat_map(|e| &e.replace) {
        assert!(matches!(f.m.op_of(V::Inst(i)), Some(&Op::Select(c, ..)) if c == old));
    }
}

#[test]
fn every_defined_lane_reaches_only_proven_guards() {
    let mut reached = 0;
    for bits in 0u32..64 {
        let [p, x, q, r, k, ok] = std::array::from_fn(|i| bits & (1 << i) != 0);
        if if q { if p { false } else { x } } else { true } {
            continue;
        }
        let mask = p | !x;
        assert_eq!(ok & mask, ok);
        if if r { false } else { k } {
            continue;
        }
        let inner = if r {
            mask
        } else if k {
            false
        } else {
            mask
        };
        assert_eq!(ok & inner, ok);
        reached += 1;
    }
    assert_eq!(reached, 18);
}
