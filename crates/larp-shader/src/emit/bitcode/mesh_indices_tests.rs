use super::*;
use crate::emit::{bitcode::Attr, shader::Shader};
use std::collections::HashMap;

struct Example {
    s: Shader,
    count: V,
    flat: V,
    start: usize,
    initial: usize,
    gates: Vec<V>,
    exit: usize,
}

fn example(n: u32, branches: u32) -> Example {
    let mut s = Shader::new(false);
    let start = s.entry;
    let flat = s.op(
        start,
        "flattenedThreadIdInGroup.i32",
        Attr::ReadNone,
        s.t.i32,
        96,
        &[],
    );
    let count = s.m.i32(n);
    let vertices = s.m.i32(48);
    s.op(
        start,
        "setMeshOutputCounts",
        Attr::NoUnwind,
        s.t.void,
        168,
        &[vertices, count],
    );
    let initial = s.m.new_block();
    let mut head = s.m.new_block();
    let guard = s.m.cmp(start, pred::IULT, flat, count);
    s.m.terminate(start, Term::CondBr(guard, initial, head));
    let z = s.m.i32(0);
    s.op(
        initial,
        "emitIndices",
        Attr::NoUnwind,
        s.t.void,
        169,
        &[flat, z, z, z],
    );
    s.m.terminate(initial, Term::Br(head));
    let mut gates = Vec::new();
    for j in 0..branches {
        let bound = s.m.cmp(head, pred::IULT, flat, count);
        let gate = s.m.cmp(head, pred::IULT, flat, vertices);
        gates.push(gate);
        let guard = s.m.bin(head, Bin::And, gate, bound);
        let written = s.m.new_block();
        let join = s.m.new_block();
        s.m.terminate(head, Term::CondBr(guard, written, join));
        let args = [
            flat,
            s.m.i32(3 * j + 1),
            s.m.i32(3 * j + 2),
            s.m.i32(3 * j + 3),
        ];
        s.op(written, "emitIndices", Attr::NoUnwind, s.t.void, 169, &args);
        s.m.terminate(written, Term::Br(join));
        head = join;
    }
    s.m.terminate(head, Term::Ret);
    Example {
        s,
        count,
        flat,
        start,
        initial,
        gates,
        exit: head,
    }
}

fn trace(ex: &Example, lane: u32, mask: u32) -> Vec<[u32; 3]> {
    let m = &ex.s.m;
    let mut values = HashMap::new();
    let mut writes = Vec::new();
    let mut prev = usize::MAX;
    let mut b = ex.start;
    loop {
        let block = &m.blocks[b];
        for &i in block.phis.iter().chain(&block.body) {
            let id = V::Inst(i);
            let get = |v| {
                m.int_value(v)
                    .map(|n| n as u32)
                    .unwrap_or_else(|| values[&v])
            };
            let value = if id == ex.flat {
                lane
            } else if let Some(bit) = ex.gates.iter().position(|&v| v == id) {
                (mask >> bit) & 1
            } else {
                match &m.insts[i as usize].op {
                    Op::Cmp(pred::IULT, a, b) => u32::from(get(*a) < get(*b)),
                    Op::Bin(Bin::And, a, b) => get(*a) & get(*b),
                    Op::Phi(entries) => get(entries.iter().find(|e| e.1 == prev).unwrap().0),
                    Op::Call(f, args) => {
                        match m.funcs[*f as usize].name.as_str() {
                            "dx.op.setMeshOutputCounts" => {}
                            "dx.op.emitIndices" => {
                                assert_eq!(get(args[1]), lane);
                                writes.push([get(args[2]), get(args[3]), get(args[4])]);
                            }
                            name => panic!("unexpected {name}"),
                        }
                        continue;
                    }
                    _ => panic!("unhandled operation"),
                }
            };
            values.insert(id, value);
        }
        prev = b;
        b = match block.term.unwrap() {
            Term::Ret => break,
            Term::Br(target) => target,
            Term::CondBr(g, t, f) => {
                if values[&g] == 0 {
                    f
                } else {
                    t
                }
            }
        };
    }
    writes
}

#[test]
fn every_path_matches_the_last_real_write_or_a_degenerate_triangle() {
    for count in [0, 1, 7, 31, 32] {
        let old = example(count, 4);
        let mut new = example(count, 4);
        assert!(
            new.s
                .m
                .final_mesh_indices(new.start, new.flat, new.count, 32)
        );
        for lane in 0..32 {
            for mask in 0..16 {
                let before = trace(&old, lane, mask);
                let after = trace(&new, lane, mask);
                assert_eq!(before.last(), after.last());
                assert_eq!(after.len(), usize::from(lane < count));
                if mask == 0 && lane < count {
                    assert_eq!(after, [[0, 0, 0]]);
                }
            }
        }
    }
}

#[test]
fn reject_back_edges_early_returns_missing_counts_and_unknown_writes_atomically() {
    let mut empty = example(31, 0);
    assert!(
        !empty
            .s
            .m
            .final_mesh_indices(empty.start, empty.flat, empty.count, 32)
    );
    for case in 0..6 {
        let mut ex = example(31, 2);
        let m = &mut ex.s.m;
        let Term::Br(head) = m.term(ex.initial).unwrap() else {
            panic!()
        };
        let Term::CondBr(g, t, f) = m.term(head).unwrap() else {
            panic!()
        };
        match case {
            0 => m.terminate(ex.exit, Term::Br(head)),
            1 => m.terminate(t, Term::Ret),
            2 => m.terminate(head, Term::CondBr(ex.gates[0], t, f)),
            3 => {
                let id = m.blocks[ex.initial].body[0];
                let Op::Call(_, args) = &mut m.insts[id as usize].op else {
                    panic!()
                };
                args[2] = ex.flat;
            }
            4 => m.terminate(head, Term::CondBr(g, f, t)),
            _ => {
                let count = m.blocks[ex.start].body.iter().position(|&i| matches!(
                    &m.insts[i as usize].op, Op::Call(f, _) if m.funcs[*f as usize].name == "dx.op.setMeshOutputCounts"
                )).unwrap();
                m.blocks[ex.start].body.remove(count);
            }
        }
        let before = (format!("{:?}", m.blocks), format!("{:?}", m.insts));
        assert!(!m.final_mesh_indices(ex.start, ex.flat, ex.count, 32));
        assert_eq!(
            before,
            (format!("{:?}", m.blocks), format!("{:?}", m.insts))
        );
    }
}
