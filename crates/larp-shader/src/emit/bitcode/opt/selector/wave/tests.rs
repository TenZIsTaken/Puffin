use super::super::super::Const;
use super::*;

// Synthetic constants, including negative i32 values. Never use a table
// taken from a shader or the planner as the oracle.
fn value(n: u32) -> u32 {
    if (1..30).contains(&n) {
        0x8000_0123 ^ (n * 7919)
    } else {
        0
    }
}

fn fixture() -> Module {
    let mut m = Module::default();
    let i = m.int(32);
    let bit = m.int(1);
    let sig = m.func_ty(bit, vec![i, bit]);
    let f = m.function("dx.op.waveAllTrue", sig, Some(Attr::NoUnwind), false);
    let vote = m.i32(114);
    let yes = m.bool(true);
    let zero = m.i32(0);
    let mask = m.i32(31);
    let src: Vec<_> = (0..10)
        .map(|k| m.global(&format!("input{k}"), if k < 2 { bit } else { i }, 3))
        .collect();
    let sink = m.global("output", i, 3);
    let start = m.new_block();
    let inputs: Vec<_> = src.iter().map(|&v| m.load(start, v)).collect();
    let mut enter = start;
    for carry in [false, true] {
        let head = m.new_block();
        let join = m.new_block();
        m.terminate(enter, Term::Br(head));
        let mut pending = [inputs[0], inputs[1]];
        let mut keys = [zero; 2];
        let mut primary = [zero; 2];
        let mut aux = [zero; 2];
        for h in 0..2 {
            let masked = m.bin(head, Bin::And, inputs[h + 2], mask);
            let disabled = if carry { inputs[h + 4] } else { zero };
            keys[h] = m.select(head, pending[h], masked, disabled);
            if carry {
                primary[h] = m.select(head, pending[h], zero, inputs[h + 6]);
                aux[h] = m.load(head, src[h + 8]);
            }
        }
        let mut b = head;
        let mut exits = Vec::new();
        for n in (0..=12).chain([28, 29]).chain(13..24) {
            let mut done = [yes; 2];
            let label = m.i32(n);
            let candidate = m.i32(value(n));
            for h in 0..2 {
                if n != 0 {
                    primary[h] = m.select(b, pending[h], candidate, primary[h]);
                }
                let other = m.cmp(b, pred::NE, label, keys[h]);
                pending[h] = m.bin(b, Bin::And, other, pending[h]);
                done[h] = m.bin(b, Bin::Xor, pending[h], yes);
            }
            let both = m.bin(b, Bin::And, done[0], done[1]);
            let all = m.call(b, f, vec![vote, both]);
            if b == head {
                // Unrelated observable work between vote and branch.
                m.store(b, sink, inputs[3]);
            }
            let hit = m.new_block();
            let next = m.new_block();
            m.terminate(b, Term::CondBr(all, hit, next));
            m.terminate(hit, Term::Br(join));
            exits.push((hit, [aux[0], aux[1], primary[0], primary[1]]));
            b = next;
        }
        for h in 0..2 {
            for n in [24, 25] {
                let k = m.i32(n);
                let c = m.i32(value(n));
                primary[h] = m.select(b, pending[h], c, primary[h]);
                let other = m.cmp(b, pred::NE, k, keys[h]);
                pending[h] = m.bin(b, Bin::And, other, pending[h]);
            }
            let k26 = m.i32(26);
            let k27 = m.i32(27);
            let c26 = m.i32(value(26));
            let c27 = m.i32(value(27));
            let ne26 = m.cmp(b, pred::NE, k26, keys[h]);
            let eq27 = m.cmp(b, pred::EQ, k27, keys[h]);
            let last = m.select(b, eq27, c27, zero);
            let finish = m.select(b, ne26, last, c26);
            primary[h] = m.select(b, pending[h], finish, primary[h]);
            aux[h] = m.select(b, pending[h], last, aux[h]);
        }
        m.terminate(b, Term::Br(join));
        exits.push((b, [aux[0], aux[1], primary[0], primary[1]]));
        for col in 0..4 {
            let phi = m.phi(join, i);
            m.set_phi(
                phi,
                exits
                    .iter()
                    .map(|&(from, words)| (words[col], from))
                    .collect(),
            );
            m.store(join, sink, phi);
        }
        enter = join;
    }
    m.terminate(enter, Term::Ret);
    m
}

// Interpret the actual test IR on one participating physical thread.
// With just this thread the first locally completed vote exits. Another
// active thread may delay exit until any later depth, including the tail.
// The ordinal resets at the entry to each independent selector.
fn simulate(m: &Module, inputs: [u32; 10], delay: usize) -> Vec<u32> {
    let mut vals = vec![0; m.insts.len()];
    let mut outputs = Vec::new();
    let (mut prev, mut b) = (0, 0);
    let mut depth = 0;
    for _ in 0..m.blocks.len() {
        let block = &m.blocks[b];
        for &id in block.phis.iter().chain(&block.body) {
            let get = |v: V| match v {
                V::Inst(i) => vals[i as usize],
                x => m.int_k(x).unwrap().1 as u32,
            };
            let n = match &m.insts[id as usize].op {
                Op::Load(V::Global(i)) => inputs[*i as usize],
                Op::Gep(_, V::Global(g), ix) => {
                    assert_eq!(get(ix[0]), 0);
                    let init = m.globals[*g as usize].init.unwrap();
                    let Const::Aggregate(fields) = &m.consts[init as usize].1 else {
                        panic!()
                    };
                    assert_eq!(fields.len(), 32);
                    get(V::Const(fields[get(ix[1]) as usize]))
                }
                Op::Load(p) => get(*p),
                Op::Cmp(pred::NE, a, b) => u32::from(get(*a) != get(*b)),
                Op::Cmp(pred::EQ, a, b) => u32::from(get(*a) == get(*b)),
                Op::Bin(Bin::And, a, b) => get(*a) & get(*b),
                Op::Bin(Bin::Xor, a, b) => get(*a) ^ get(*b),
                Op::Select(c, t, f) => get(if get(*c) == 0 { *f } else { *t }),
                Op::Call(_, args) => {
                    assert_eq!(get(args[0]), 114);
                    depth += 1;
                    u32::from(depth > delay && get(args[1]) != 0)
                }
                Op::Store(_, v) => {
                    outputs.push(get(*v));
                    0
                }
                Op::Phi(edges) => {
                    depth = 0;
                    get(edges.iter().find(|e| e.1 == prev).unwrap().0)
                }
                op => panic!("unexpected op {op:?}"),
            };
            vals[id as usize] = n;
        }
        prev = b;
        b = match block.term.unwrap() {
            Term::Br(next) => next,
            Term::CondBr(V::Inst(i), yes, no) => {
                if vals[i as usize] != 0 {
                    yes
                } else {
                    no
                }
            }
            Term::Ret => return outputs,
            _ => panic!(),
        }
    }
    panic!("loop")
}

fn check(before: &Module, after: &Module, a: u32, b: u32, delay: usize) {
    let input = [
        u32::from(a < 32),
        u32::from(b < 32),
        a | 0x8000_0020,
        b | 0xfe00_0000,
        u32::MAX,
        0x8000_001b,
        0x5555_5555,
        0xcccc_cccc,
        0xa000_0001,
        0x7fc0_0077,
    ];
    let mut expected = Vec::new();
    for carried in [false, true] {
        expected.push(input[3]);
        for (h, k) in [a, b].into_iter().enumerate() {
            expected.push(match k {
                27 => value(27),
                26 | 30 | 31 => 0,
                _ if carried => input[8 + h],
                _ => 0,
            });
        }
        for (h, k) in [a, b].into_iter().enumerate() {
            expected.push(if carried && k >= 32 {
                input[6 + h]
            } else {
                value(k)
            });
        }
    }
    assert_eq!(simulate(before, input, delay), expected);
    assert_eq!(simulate(after, input, delay), expected);
}

#[test]
fn every_logical_pair_matches_original_and_independent_oracle() {
    let before = fixture();
    let mut after = before.clone();
    run(&mut after);
    assert_eq!(after.globals.len(), before.globals.len() + 1);
    assert_eq!(after.globals.last().unwrap().name, NAME);
    assert!(plans(&after).is_none());
    for a in 0..=32 {
        for b in 0..=32 {
            for delay in [0, 26] {
                check(&before, &after, a, b, delay);
            }
        }
    }
    for delay in 0..=26 {
        for (a, b) in [(0, 0), (1, 32), (32, 1), (0, 29), (28, 0), (32, 32)] {
            check(&before, &after, a, b, delay);
        }
    }
}

fn refuse(mut change: impl FnMut(&mut Module, &Plan)) {
    let mut m = fixture();
    let [_, p] = plans(&m).unwrap();
    change(&mut m, &p);
    let counts = (m.globals.len(), m.insts.len(), m.blocks.len());
    assert!(plans(&m).is_none());
    run(&mut m);
    assert_eq!(counts, (m.globals.len(), m.insts.len(), m.blocks.len()));
}

#[test]
fn changing_a_vote_an_accumulator_or_a_carry_refuses_both() {
    refuse(|m, p| {
        let Some(Term::CondBr(V::Inst(v), _, _)) = m.term(p.head) else {
            panic!()
        };
        let opcode = m.i32(113);
        let Op::Call(_, args) = &mut m.insts[v as usize].op else {
            panic!()
        };
        args[0] = opcode;
    });
    refuse(|m, p| {
        let Op::Phi(edges) = &mut m.insts[p.phi[0] as usize].op else {
            panic!()
        };
        edges[4].0 = p.lanes[1].aux;
    });
    refuse(|m, p| {
        let Op::Phi(edges) = &mut m.insts[p.phi[3] as usize].op else {
            panic!()
        };
        edges[12].0 = p.lanes[1].primary;
    });
    refuse(|m, p| {
        let V::Inst(i) = p.lanes[0].primary else {
            panic!()
        };
        let Op::Select(cond, _, _) = &mut m.insts[i as usize].op else {
            panic!()
        };
        *cond = p.lanes[1].enable;
    });
    refuse(|m, p| {
        let V::Inst(i) = p.lanes[0].key else { panic!() };
        let mask = m.i32(63);
        let Op::Select(_, V::Inst(id), _) = m.insts[i as usize].op else {
            panic!()
        };
        let Op::Bin(_, _, n) = &mut m.insts[id as usize].op else {
            panic!()
        };
        *n = mask;
    });
}

#[test]
fn tail_mismatch_hidden_effects_and_escape_refuse_both() {
    refuse(|m, p| {
        let n = m.i32(28);
        let tail = *p.interior.last().unwrap();
        let id = m.blocks[tail]
            .body
            .iter()
            .find(|&&id| matches!(m.insts[id as usize].op, Op::Cmp(pred::EQ, _, _)))
            .unwrap();
        let Op::Cmp(_, key, _) = &mut m.insts[*id as usize].op else {
            panic!()
        };
        *key = n;
    });
    refuse(|m, p| m.store(p.interior[1], V::Global(2), p.lanes[1].key));
    refuse(|m, p| m.store(*p.interior.last().unwrap(), V::Global(2), p.lanes[1].key));
    refuse(|m, p| m.store(p.join, V::Global(0), V::Inst(p.head_ops[0])));
    refuse(|m, p| {
        let b = p.interior[0];
        m.terminate(b, Term::Br(p.interior[3]));
    });
}
