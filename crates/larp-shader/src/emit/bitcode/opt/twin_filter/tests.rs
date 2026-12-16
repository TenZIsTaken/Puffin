//! Pure IR tests. Synthetic inputs keep every combination of outer and
//! nested conditions independently controllable. No external shaders.
use super::super::Attr;
use super::*;
use crate::emit::shader::Shader;

fn fixture() -> Shader {
    let mut s = Shader::new(true);
    let cb = s.root_cbv_handle(1);
    let ty = s.t.i32;
    let m = &mut s.m;
    for _ in 1..14 {
        m.new_block();
    }
    let zero = m.i32(0);
    let one = m.i32(1);
    let two = m.i32(2);
    let four = m.i32(4);
    let col = m.i8(0);
    let yes = m.bool(true);
    let undef = m.undef(ty);
    let x = m.emit_dx_op(
        0,
        "loadInput.i32",
        Attr::ReadNone,
        ty,
        4,
        &[zero, zero, col, undef],
    );
    let bit_a = m.bin(0, Bin::And, x, one);
    let bit_b = m.bin(0, Bin::And, x, two);
    let a = m.cmp(0, pred::NE, bit_a, zero);
    let not_a = m.bin(0, Bin::Xor, a, yes);
    let not_b = m.cmp(7, pred::EQ, bit_b, zero);
    m.terminate(0, Term::CondBr(not_a, 5, 1));
    m.terminate(6, Term::CondBr(a, 12, 7));
    m.terminate(7, Term::CondBr(not_b, 11, 8));
    for (i, j) in [
        (2, 4),
        (3, 4),
        (4, 6),
        (5, 6),
        (9, 13),
        (10, 13),
        (11, 13),
        (12, 13),
    ] {
        m.terminate(i, Term::Br(j));
    }
    let first = m.phi(4, ty);
    let bridge = m.phi(6, ty);
    let output = m.phi(13, ty);
    m.set_phi(bridge, vec![(first, 4), (x, 5)]);
    for (start, input) in [(1, x), (8, bridge)] {
        let vec = m.emit_dx_op(
            start,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            s.t.cbuf_ret,
            59,
            &[cb, zero],
        );
        let c = m.extract(start, vec, 0);
        let mut acc = m.bin(start, Bin::Add, c, input);
        for j in 1..=32 {
            let k = m.i32(j);
            acc = m.bin(start, Bin::Add, acc, k);
        }
        let bit = m.bin(start, Bin::And, input, four);
        let pred = m.cmp(start, pred::EQ, bit, zero);
        m.terminate(start, Term::CondBr(pred, start + 2, start + 1));
        let left = m.bin(start + 1, Bin::Add, acc, two);
        let right = m.bin(start + 2, Bin::Sub, acc, two);
        if start == 1 {
            m.set_phi(first, vec![(left, 2), (right, 3)]);
        } else {
            m.set_phi(
                output,
                vec![(zero, 11), (bridge, 12), (right, 10), (left, 9)],
            );
        }
    }
    m.emit_dx_op(
        13,
        "storeOutput.i32",
        Attr::NoUnwind,
        s.t.void,
        5,
        &[zero, zero, col, output],
    );
    m.terminate(13, Term::Ret);
    s
}

// Evaluate each executed scalar op, including the exact phi predecessor.
// Count executed reads so a speculative filter cannot pass by returning
// a zero from a later select.
fn interpret(m: &Module, input: u32) -> (u32, u32) {
    let mut values = vec![None::<u32>; m.insts.len()];
    let mut reads = 0;
    let (mut b, mut prev) = (0, usize::MAX);
    for _ in 0..14 {
        let block = &m.blocks[b];
        for &i in block.phis.iter().chain(&block.body) {
            let get = |v: V| match v {
                V::Inst(j) => values[j as usize].unwrap(),
                _ => m.int_k(v).unwrap().1 as u32,
            };
            let value = match &m.insts[i as usize].op {
                Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                    "dx.op.createHandleFromBinding" | "dx.op.annotateHandle" => continue,
                    "dx.op.loadInput.i32" => input,
                    "dx.op.cbufferLoadLegacy.i32" => {
                        reads += 1;
                        103
                    }
                    "dx.op.storeOutput.i32" => return (get(args[4]), reads),
                    _ => panic!("unexpected call"),
                },
                Op::Extract(v, 0) => get(*v),
                Op::Bin(Bin::Add, x, y) => get(*x).wrapping_add(get(*y)),
                Op::Bin(Bin::Sub, x, y) => get(*x).wrapping_sub(get(*y)),
                Op::Bin(Bin::And, x, y) => get(*x) & get(*y),
                Op::Bin(Bin::Xor, x, y) => get(*x) ^ get(*y),
                Op::Cmp(pred::EQ, x, y) => u32::from(get(*x) == get(*y)),
                Op::Cmp(pred::NE, x, y) => u32::from(get(*x) != get(*y)),
                Op::Select(c, x, y) => get(if get(*c) != 0 { *x } else { *y }),
                Op::Phi(edges) => get(edges.iter().find(|p| p.1 == prev).unwrap().0),
                _ => panic!("unexpected op"),
            };
            values[i as usize] = Some(value);
        }
        prev = b;
        b = match block.term.unwrap() {
            Term::Br(t) => t,
            Term::CondBr(V::Inst(i), t, f) => {
                if values[i as usize].unwrap() != 0 {
                    t
                } else {
                    f
                }
            }
            _ => panic!("no output"),
        };
    }
    panic!("cycle")
}

fn declined(m: &mut Module) -> &'static str {
    let before = format!("{:?} {:?}", m.blocks, m.insts);
    let reason = transform(m).unwrap_err();
    assert_eq!(before, format!("{:?} {:?}", m.blocks, m.insts));
    reason
}

#[test]
fn every_mask_nested_exit_and_wrapping_input_executes_exactly_one_or_zero_reads() {
    let mut m = fixture().m;
    let expected: Vec<_> = (0..32u32)
        .chain((u32::MAX - 31)..=u32::MAX)
        .map(|x| {
            let actual = interpret(&m, x);
            let y = x.wrapping_add(103 + 528);
            let result = if x & 4 != 0 {
                y.wrapping_add(2)
            } else {
                y.wrapping_sub(2)
            };
            assert_eq!(actual, if x & 3 != 0 { (result, 1) } else { (0, 0) });
            (x, actual)
        })
        .collect();
    let t = transform(&mut m).unwrap();
    assert!(t.kept, "{t:?}");
    assert_eq!(t.reads, 1);
    assert_eq!(m.dominator_tree().order.len(), 6);
    for (x, expected) in expected {
        assert_eq!(interpret(&m, x), expected);
    }
    assert_eq!(declined(&mut m), "shape");
}

#[test]
fn both_masks_and_each_possible_result_must_be_proved() {
    for case in 0..6 {
        let mut m = fixture().m;
        let zero = m.i32(0);
        match case {
            0 => m.terminate(6, Term::CondBr(cond(&m, 0), 12, 7)),
            1 => m.terminate(8, Term::CondBr(cond(&m, 7), 10, 9)),
            2 | 3 => {
                let index = m.blocks[13].phis[0];
                let Op::Phi(ref mut edges) = m.insts[index as usize].op else {
                    unreachable!()
                };
                edges[case].0 = zero;
            }
            4 => {
                let index = m.blocks[6].phis[0];
                let Op::Phi(ref mut edges) = m.insts[index as usize].op else {
                    unreachable!()
                };
                edges[1].0 = zero;
            }
            _ => {
                let index = m.blocks[9].body[0];
                let Op::Bin(_, ref mut x, ref mut y) = m.insts[index as usize].op else {
                    unreachable!()
                };
                // Even adding in a different operand order must fail.
                std::mem::swap(x, y);
            }
        }
        declined(&mut m);
    }
}

#[test]
fn preserving_skip_paths_terminators_and_phi_ownership_is_mandatory() {
    for case in 0..5 {
        let mut m = fixture().m;
        let zero = m.i32(0);
        match case {
            0 => {
                m.bin(5, Bin::Add, zero, zero);
            }
            1 => m.terminate(3, Term::Ret),
            2 => m.terminate(13, Term::CondBr(cond(&m, 0), 0, 0)),
            3 => {
                let index = m.blocks[13].phis[0];
                let Op::Phi(ref mut edges) = m.insts[index as usize].op else {
                    unreachable!()
                };
                edges[1].1 = 11;
            }
            _ => m.mark_whole_quad(8),
        }
        declined(&mut m);
    }
}

#[test]
fn post_edit_escape_rolls_back_every_phi_operand_and_new_select() {
    let mut m = fixture().m;
    // A legal use before folding, unreachable definition after folding.
    let escape = V::Inst(m.blocks[6].phis[0]);
    m.bin(13, Bin::Add, escape, escape);
    assert_eq!(declined(&mut m), "moved dependency");
}

#[test]
fn only_boolean_tests_of_original_inputs_can_be_speculated() {
    let mut m = fixture().m;
    let bridge = V::Inst(m.blocks[6].phis[0]);
    let index = m.blocks[7].body[0];
    let Op::Cmp(_, ref mut x, _) = m.insts[index as usize].op else {
        unreachable!()
    };
    *x = bridge;
    assert_eq!(declined(&mut m), "guard dependency");
    let mut m = fixture().m;
    let zero = m.i32(0);
    m.bin(7, Bin::Add, zero, zero);
    assert_eq!(declined(&mut m), "speculation");
}

#[test]
fn even_identical_derivatives_wave_queries_and_writes_are_ineligible() {
    for (name, attr, code) in [
        ("unary.f32", Attr::ReadNone, 83),
        ("sample.f32", Attr::ReadOnly, 60),
        ("waveReadLaneFirst.i32", Attr::ReadOnly, 118),
        ("isHelperLane.i1", Attr::ReadOnly, 221),
        ("quadReadLaneAt.i32", Attr::NoUnwind, 122),
        ("barrier", Attr::NoDuplicate, 80),
        ("discard", Attr::NoUnwind, 82),
        ("rawBufferStore.i32", Attr::NoUnwind, 140),
    ] {
        let mut m = fixture().m;
        let ty = m.int(32);
        let zero = m.i32(0);
        for b in [2, 9] {
            m.emit_dx_op(b, name, attr, ty, code, &[zero]);
        }
        declined(&mut m);
    }
}

#[test]
fn raw_components_and_order_are_exact_and_no_resource_status_can_escape() {
    for case in 0..5 {
        let mut s = fixture();
        let h = s.root_srv_handle(128);
        let z = s.m.i32(0);
        let four = s.m.i32(4);
        let mask = s.m.i8(1);
        let undef = s.m.undef(s.t.i32);
        for b in [2, 9] {
            let order = if case == 4 && b == 9 {
                [four, z]
            } else {
                [z, four]
            };
            for offset in order {
                let addr = if case == 3 && b == 9 { four } else { offset };
                let v = s.op(
                    b,
                    "rawBufferLoad.f32",
                    Attr::ReadOnly,
                    s.t.res_ret,
                    139,
                    &[h, addr, undef, mask, four],
                );
                let lane = match case {
                    1 => 1,
                    2 => 4,
                    _ => 0,
                };
                s.m.extract(b, v, lane);
            }
        }
        if case == 0 {
            let t = transform(&mut s.m).unwrap();
            assert!(t.kept, "{t:?}");
            assert_eq!(t.reads, 3);
        } else {
            declined(&mut s.m);
        }
    }
}

#[test]
fn fixed_2d_reads_accept_explicit_lod_only_and_exact_handles_and_coordinates() {
    for variant in 0..4 {
        let mut s = fixture();
        let h = s.table_srv_handle(7, (2, 1033));
        let other = s.table_srv_handle(8, (2, 1033));
        let sampler = s.sampler_handle(0, 0);
        let zero = s.m.i32(0);
        let one = s.m.i32(1);
        let z = s.m.f32(0);
        let alt = s.m.f32(1f32.to_bits());
        let fu = s.m.undef(s.t.f32);
        let iu = s.m.undef(s.t.i32);
        for b in [2, 9] {
            let handle = if b == 9 && variant == 1 { other } else { h };
            let x = if b == 9 && variant == 2 { one } else { zero };
            let lod = if b == 9 && variant == 3 { alt } else { z };
            let loaded = s.op(
                b,
                "textureLoad.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                66,
                &[handle, zero, x, zero, iu, iu, iu, iu],
            );
            let u = s.m.extract(b, loaded, 0);
            s.op(
                b,
                "sampleLevel.f32",
                Attr::ReadOnly,
                s.t.res_ret,
                62,
                &[handle, sampler, u, z, fu, fu, zero, zero, iu, lod],
            );
        }
        if variant == 0 {
            let t = transform(&mut s.m).unwrap();
            assert!(t.kept, "{t:?}");
            assert_eq!(t.reads, 3);
        } else {
            declined(&mut s.m);
        }
    }
}

#[test]
fn floating_point_variants_and_moved_precision_boundaries_are_not_interchangeable() {
    let mut m = fixture().m;
    m.fast_fp = true;
    let a = m.f32(0.5f32.to_bits());
    let b = m.f32(1.0f32.to_bits());
    m.bin(2, Bin::Mul, a, b);
    m.bin(9, Bin::ExactMul, a, b);
    assert_eq!(declined(&mut m), "different filter");

    // A value reaching a float class check receives strict math, even
    // when otherwise identical to a value on the other path.
    let mut m = fixture().m;
    m.fast_fp = true;
    let a = m.f32(0.5f32.to_bits());
    let b = m.f32(1.0f32.to_bits());
    let first = m.bin(2, Bin::Mul, a, b);
    let second = m.bin(9, Bin::Mul, a, b);
    m.cmp(2, pred::UNO, first, first);
    let V::Inst(first) = first else {
        unreachable!()
    };
    let V::Inst(second) = second else {
        unreachable!()
    };
    let flags = m.strict_fp_insts();
    assert!(!fast(&m, &flags, first));
    assert!(fast(&m, &flags, second));
    assert_eq!(declined(&mut m), "different filter");
}
