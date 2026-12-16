//! Late, reversible mesh experiment. Combine A B A B into (A A) (B B)
//! only when each test denotes the very same lanes on both visits. B
//! contains one nested test. All arms reconverge before the next test.
//! Unlike general code motion, no instruction gains an executing lane.
//! The only setup moved over A used to run on every path through A.
//!
//! Keep both explicit-LOD samples even when they look identical. Only
//! common exact expressions from the corresponding arm of the first
//! visit. Preserve the original order, flags and operand order of each
//! remaining computation, including all floating-point operations.

use super::{
    Bin, Const, Effect, FxHashMap, Key, MdDef, Module, Op, Term, Tree, TypeDef, V,
    for_each_operand, map_operands,
};
use crate::emit::lower;
use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    let Some(report) =
        *MODE.get_or_init(|| match std::env::var("LARP_MESH_REPEAT_FUSE").as_deref() {
            Ok("1") => Some(false),
            Ok("report") => Some(true),
            _ => None,
        })
    else {
        return;
    };
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    let hash = crate::emit::by_hash::current_hash();
    // Initial rollout scope only. All semantic and cost checks below are
    // independent of the hash and of the block numbering in any capture.
    if hash != 0x4d13_d75c_51c8_ffca
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
        || m.pixel_stage
    {
        return;
    }
    let result = fuse(m);
    if report {
        match result {
            Ok(t) => eprintln!(
                "mesh repeat fuse hash={hash:016x} removed={} raw={} peak={} candidate={} loops={} kept={}",
                t.removed, t.raw, t.before, t.after, t.loops, t.kept
            ),
            Err(reason) => eprintln!("mesh repeat fuse hash={hash:016x} declined {reason}"),
        }
    }
}

#[derive(Debug)]
struct Trial {
    removed: usize,
    raw: usize,
    before: usize,
    after: usize,
    loops: usize,
    kept: bool,
}

type Region = [usize; 17];

// Match edges, not just adjacent blocks. RPO visits the false arm first.
// Each repeat occupies eight blocks
//   0 test A -> 2 skip / 1 work -> 3 join and test B
//   3 test B -> 7 skip / 4 work then test C -> 6 skip / 5 work
//   5, 6, 7 -> 8 join (also the next visit's block 0).
// The predecessor counts together with these explicit edges exclude any
// other entrances, including into the two joins.
fn shape(m: &Module, tree: &Tree, r: &Region) -> bool {
    for n in [0, 8] {
        for (i, yes, no) in [(0, 2, 1), (3, 7, 4), (4, 6, 5)] {
            let Some(Term::CondBr(v @ V::Inst(_), t, f)) = m.term(r[n + i]) else {
                return false;
            };
            if (t, f) != (r[n + yes], r[n + no])
                || !matches!(m.op_of(v), Some(Op::Cmp(..)))
                || (n == 8
                    && i != 4
                    && !matches!(m.term(r[i]), Some(Term::CondBr(c, ..)) if v == c))
            {
                return false;
            }
        }
        for (i, j) in [(1, 3), (2, 3), (5, 8), (6, 8), (7, 8)] {
            if !matches!(m.term(r[n+i]), Some(Term::Br(b)) if b == r[n+j]) {
                return false;
            }
        }
        for i in 1..=8 {
            let b = r[n + i];
            let preds = match i {
                3 => 2,
                8 => 3,
                _ => 1,
            };
            let block = &m.blocks[b];
            if tree.preds[b].len() != preds
                || (preds == 1 && !block.phis.is_empty())
                || (matches!(i, 2 | 6 | 7) && !block.body.is_empty())
                || (matches!(i, 1 | 4 | 5) && block.body.is_empty())
            {
                return false;
            }
        }
    }
    m.blocks[r[8]].body.is_empty() && m.blocks[r[11]].body.is_empty()
}

fn reverse_edges(tree: &Tree) -> Option<Vec<usize>> {
    // Same bound as mesh_schedule for compute_liveness_info's 16 sweeps.
    let mut rank = vec![usize::MAX; tree.preds.len()];
    let mut tails = Vec::new();
    for (i, &b) in tree.order.iter().enumerate() {
        rank[b] = i;
        for &p in &tree.preds[b] {
            if rank[p] >= i {
                if !Module::dominates(&tree.idom, b, p) || tails.len() >= 14 {
                    return None;
                }
                tails.push(p);
            }
        }
    }
    Some(tails)
}

// No shader writes to potentially aliased storage, including on other
// paths or lanes. Every effect in the program is a mesh export. The moved
// instructions are subject to a much smaller whitelist below.
fn read_only(m: &Module, tree: &Tree, effects: &[Effect]) -> bool {
    let mut counts = 0;
    for &b in &tree.order {
        for &i in &m.blocks[b].body {
            let op = &m.insts[i as usize].op;
            if let Op::Call(f, args) = op {
                let name = m.funcs[*f as usize].name.as_str();
                let code = args.first().and_then(|&v| m.int_k(v));
                match (name, code) {
                    ("dx.op.setMeshOutputCounts", Some((32, 168))) => {
                        counts += 1;
                        continue;
                    }
                    ("dx.op.emitIndices", Some((32, 169)))
                    | (
                        "dx.op.storeVertexOutput.i32" | "dx.op.storeVertexOutput.f32",
                        Some((32, 171)),
                    )
                    | (
                        "dx.op.storePrimitiveOutput.i32" | "dx.op.storePrimitiveOutput.f32",
                        Some((32, 172)),
                    ) => continue,
                    ("dx.op.annotateHandle", _) => {
                        let Some(V::Const(c)) = args.get(2) else {
                            return false;
                        };
                        let Const::Aggregate(words) = &m.consts[*c as usize].1 else {
                            return false;
                        };
                        if !words
                            .first()
                            .and_then(|&w| m.int_k(V::Const(w)))
                            .is_some_and(|(bits, x)| bits == 32 && (x & 0x1000) == 0)
                        {
                            return false;
                        }
                    }
                    _ => (),
                }
            }
            if m.class(effects, i) == Effect::Writes || matches!(op, Op::Load(..)) {
                return false;
            }
        }
    }
    counts == 1
}

fn undef(m: &Module, x: V) -> bool {
    matches!(x, V::Const(c) if matches!(m.consts[c as usize].1, Const::Undef))
}

// An identical SSA test is essential. Also reject explicit undef in its
// cone. The unused secondary index of a raw SRV load is required to be
// undef and is not part of the address.
fn guards_defined(m: &Module, r: &Region) -> bool {
    let mut visited = vec![false; m.insts.len()];
    let mut todo = Vec::new();
    for n in [0, 3, 4, 8, 11, 12] {
        let Some(Term::CondBr(v, ..)) = m.term(r[n]) else {
            return false;
        };
        todo.push(v);
    }
    while let Some(v) = todo.pop() {
        if undef(m, v) {
            return false;
        }
        let V::Inst(i) = v else { continue };
        if std::mem::replace(&mut visited[i as usize], true) {
            continue;
        }
        if let Some((_, [op, h, addr, unused, mask, align], _)) = m.raw_srv_load(i) {
            if !undef(m, *unused) {
                return false;
            }
            todo.extend([*op, *h, *addr, *mask, *align]);
        } else {
            for_each_operand(&m.insts[i as usize].op, |x| todo.push(x));
        }
    }
    true
}

// Exact key for the movable set. No commutation, no folding, no implicit
// texture derivatives, helper lanes, waves, quad ops, status extraction,
// stores or speculation. Explicit sampleLevel stays a distinct call.
fn key(m: &Module, i: u32, op: &Op) -> Result<Option<Key>, &'static str> {
    let inst = &m.insts[i as usize];
    let k = match op {
        Op::Bin(Bin::UDiv | Bin::URem, ..) => return Err("integer division"),
        Op::Bin(Bin::SDiv, ..) if !matches!(m.types[inst.ty.0 as usize], TypeDef::Float) => {
            return Err("integer division");
        }
        Op::Bin(op, a, b) => Key::Bin(*op as u8, *a, *b),
        Op::Cast(op, v) => Key::Cast(*op as u8, inst.ty, *v),
        Op::Cmp(p, a, b) => Key::Cmp(*p, *a, *b),
        Op::Select(c, a, b) => Key::Select(*c, *a, *b),
        Op::Extract(v, idx @ 0..=3) => Key::Extract(*v, *idx),
        Op::Call(f, args) => {
            let name = m.funcs[*f as usize].name.as_str();
            let Some((32, code)) = args.first().and_then(|&v| m.int_k(v)) else {
                return Err("opcode");
            };
            match (name, code, args.len()) {
                ("dx.op.unary.f32", 7 | 12 | 13 | 21 | 23..=26 | 29, 2)
                | ("dx.op.binary.f32", 35, 3)
                | ("dx.op.tertiary.f32", 46, 4)
                | ("dx.op.tertiary.i32", 49, 4)
                | ("dx.op.createHandleFromHeap", 218, 4)
                | ("dx.op.annotateHandle", 216, 3) => (),
                ("dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32", 139, 6)
                    if m.raw_srv_load(i).is_some() && undef(m, args[3]) =>
                {
                    ()
                }
                ("dx.op.sampleLevel.f32", 62, 11) => return Ok(None),
                _ => return Err("call"),
            }
            Key::Call(*f, args.clone())
        }
        _ => return Err("operation"),
    };
    Ok(Some(k))
}

// The writer adds fast flags only to these float binary ops. Identical
// integer/address/handle nodes can feed both position and non-position
// outputs. Do not assume the entire strict dataflow cone is unchanged.
fn fast(m: &Module, strict: &[bool], i: u32) -> bool {
    if !m.fast_fp || strict[i as usize] {
        return false;
    }
    let inst = &m.insts[i as usize];
    matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
        && matches!(inst.op, Op::Bin(op @ (Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv), a, _)
            if op != Bin::Sub || m.f32_value(a) != Some(0.0))
}

// Check the actual graph, including the predecessor edge of every phi.
// This is also the dependency check for motion. For example if A2 needed
// the first B join, moving it ahead of B would fail this check. Likewise
// for a setup that needs the first A join or a phi from the second visit
// that consumes a still-live first-visit phi at the same join.
fn valid_ssa(m: &Module, tree: &Tree) -> bool {
    let mut sites = vec![None; m.insts.len()];
    for &b in &tree.order {
        let block = &m.blocks[b];
        for (n, &i) in block.phis.iter().chain(&block.body).enumerate() {
            if sites[i as usize].replace((b, n)).is_some() {
                return false;
            }
        }
    }
    let available = |v, block, pos| {
        let V::Inst(id) = v else { return true };
        sites[id as usize].is_some_and(|(from, n)| {
            if from == block {
                n < pos
            } else {
                Module::dominates(&tree.idom, from, block)
            }
        })
    };
    for &b in &tree.order {
        let block = &m.blocks[b];
        for &i in &block.phis {
            let Op::Phi(values) = &m.insts[i as usize].op else {
                return false;
            };
            if values.len() != tree.preds[b].len()
                || values.iter().enumerate().any(|(n, &(v, from))| {
                    !tree.preds[b].contains(&from)
                        || values[..n].iter().any(|&(_, prev)| prev == from)
                        || !available(v, from, usize::MAX)
                })
            {
                return false;
            }
        }
        for (n, &i) in block.body.iter().enumerate() {
            let mut valid = true;
            for_each_operand(&m.insts[i as usize].op, |v| {
                valid &= available(v, b, block.phis.len() + n)
            });
            if !valid {
                return false;
            }
        }
        match block.term {
            Some(Term::CondBr(v, ..)) if !available(v, b, usize::MAX) => return false,
            None => return false,
            _ => (),
        }
    }
    true
}

fn edit(m: &mut Module, r: &Region, strict: &[bool]) -> Result<(usize, usize), &'static str> {
    let mut removed = 0;
    let mut raw = 0;
    let mut aliases = FxHashMap::default();
    let setup = std::mem::take(&mut m.blocks[r[3]].body);
    m.blocks[r[0]].body.extend(setup);
    for arm in [1, 4, 5] {
        let mut seen = FxHashMap::default();
        for &i in &m.blocks[r[arm]].body {
            let inst = &m.insts[i as usize];
            if let Some(k) = key(m, i, &inst.op)? {
                seen.insert((inst.ty, fast(m, strict, i), k), V::Inst(i));
            }
        }
        for i in std::mem::take(&mut m.blocks[r[arm + 8]].body) {
            let inst = &mut m.insts[i as usize];
            map_operands(&mut inst.op, |v| aliases.get(&v).copied().unwrap_or(v));
            let inst = &m.insts[i as usize];
            if let Some(k) = key(m, i, &inst.op)?
                && let Some(&old) = seen.get(&(inst.ty, fast(m, strict, i), k))
            {
                aliases.insert(V::Inst(i), old);
                removed += 1;
                raw += usize::from(m.raw_srv_load(i).is_some());
            } else {
                m.blocks[r[arm]].body.push(i);
            }
        }
    }
    let replace = |v| aliases.get(&v).copied().unwrap_or(v);
    // The inner test may have been rebuilt with different SSA ids. Only
    // accept it when the exact substitutions recovered the first test.
    match (m.term(r[4]), m.term(r[12])) {
        (Some(Term::CondBr(x, ..)), Some(Term::CondBr(y, ..))) if x == replace(y) => (),
        _ => return Err("nested predicate"),
    }
    if removed < 32 {
        return Err("insufficient reuse");
    }

    for join in [11, 16] {
        for &i in &m.blocks[r[join]].phis {
            let Op::Phi(values) = &mut m.insts[i as usize].op else {
                return Err("phi");
            };
            for (v, from) in values {
                *v = replace(*v);
                let n = r
                    .iter()
                    .position(|&b| b == *from)
                    .ok_or("phi predecessor")?;
                *from = r[n.checked_sub(8).ok_or("phi predecessor")?];
            }
        }
    }
    let a2 = std::mem::take(&mut m.blocks[r[11]].phis);
    m.blocks[r[3]].phis.extend(a2);
    let mut b1 = std::mem::take(&mut m.blocks[r[8]].phis);
    b1.append(&mut m.blocks[r[16]].phis);
    m.blocks[r[16]].phis = b1;
    for n in [5, 6, 7] {
        m.terminate(r[n], Term::Br(r[16]));
    }
    // Leave block ids stable. As in DCE, unreachable empty blocks are
    // skipped by the writer. No new call, declaration or constant is made.
    for &b in &r[8..16] {
        m.terminate(b, Term::Ret);
    }
    Ok((removed, raw))
}

fn fuse(m: &mut Module) -> Result<Trial, &'static str> {
    if m.pixel_stage
        || !(17..=1024).contains(&m.blocks.len())
        || m.insts.len() > 131_072
        || !m.whole_quad.is_empty()
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return Err("module");
    }
    let tree = m.dominator_tree();
    let mut matches = tree
        .order
        .windows(17)
        .filter_map(|window| <&Region>::try_from(window).ok())
        .filter(|r| shape(m, &tree, r));
    let r = matches.next().ok_or("shape")?;
    if matches.next().is_some() {
        return Err("multiple regions");
    }
    let tails = reverse_edges(&tree).ok_or("back edge")?;
    let depths = m.loop_depths(&tree);
    if r.iter().any(|&b| depths[b] != 0) {
        return Err("loop");
    }
    if !valid_ssa(m, &tree) || !guards_defined(m, r) {
        return Err("inputs");
    }
    let effects = m.effects();
    if !read_only(m, &tree, &effects) {
        return Err("shader effects");
    }
    for &b in &r[1..16] {
        for &i in &m.blocks[b].body {
            if !matches!(m.class(&effects, i), Effect::Pure | Effect::Reads) {
                return Err("region effects");
            }
            let op = &m.insts[i as usize].op;
            if let Op::Extract(V::Inst(src), lane) = *op
                && let Some((_, args, _)) = m.raw_srv_load(src)
                && (lane > 3
                    || !args
                        .get(4)
                        .and_then(|&v| m.int_value(v))
                        .is_some_and(|mask| mask & (1 << lane) != 0))
            {
                return Err("raw lane");
            }
            // The setup (block 3) moves unconditionally. Its old and new
            // masks are identical. Leave explicit samples on their arms.
            if key(m, i, op)?.is_none() && b == r[3] {
                return Err("setup sample");
            }
        }
    }

    let strict = m.strict_fp_insts();
    let (_, width, _, live, _, before) = m.compute_liveness_info(&tree);
    let blocks = r.map(|b| m.blocks[b].clone());
    // Only second-visit non-phi instructions and second-visit join phis
    // can change operands or edges. No instruction id is recycled.
    let mut saved = Vec::new();
    for n in [9, 12, 13, 11, 16] {
        let block = &m.blocks[r[n]];
        let ids = if n == 11 || n == 16 {
            &block.phis
        } else {
            &block.body
        };
        saved.extend(ids.iter().map(|&i| (i, m.insts[i as usize].op.clone())));
    }
    let result = (|| {
        let (removed, raw) = edit(m, r, &strict)?;
        let new = m.dominator_tree();
        if new.order.len() + 8 != tree.order.len()
            || reverse_edges(&new).as_ref() != Some(&tails)
            || !valid_ssa(m, &new)
        {
            return Err("moved dependency");
        }
        let now = m.strict_fp_insts();
        for &b in &new.order {
            for &i in &m.blocks[b].body {
                if fast(m, &strict, i) != fast(m, &now, i) {
                    return Err("changed precision");
                }
            }
        }
        let (_, w, _, values, _, after) = m.compute_liveness_info(&new);
        let edge = |bits: &[u64], w: usize, b: usize| {
            bits[b * w..(b + 1) * w]
                .iter()
                .map(|n| n.count_ones())
                .sum::<u32>()
        };
        let kept = after <= before
            && tails
                .iter()
                .all(|&b| edge(&values, w, b) <= edge(&live, width, b));
        Ok(Trial {
            removed,
            raw,
            before,
            after,
            loops: tails.len(),
            kept,
        })
    })();
    if !matches!(&result, Ok(t) if t.kept) {
        for (&b, block) in r.iter().zip(blocks) {
            m.blocks[b] = block;
        }
        for (i, op) in saved {
            m.insts[i as usize].op = op;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, pred};
    use super::*;

    // A small SSA program with independently varying guards. Each arm
    // has a common prefix followed by a different value on each visit.
    // The two inner tests have distinct instruction ids.
    fn fixture() -> Module {
        let mut m = Module::default();
        for _ in 0..17 {
            m.new_block();
        }
        let i32t = m.int(32);
        let void = m.void();
        let zero = m.i32(0);
        let one = m.i32(1);
        let two = m.i32(2);
        let four = m.i32(4);
        let input = m.emit_dx_op(
            0,
            "flattenedThreadIdInGroup.i32",
            Attr::ReadNone,
            i32t,
            96,
            &[],
        );
        m.emit_dx_op(
            0,
            "setMeshOutputCounts",
            Attr::NoUnwind,
            void,
            168,
            &[one, one],
        );
        let v = m.bin(0, Bin::And, input, one);
        let a = m.cmp(0, pred::EQ, v, zero);
        let v = m.bin(3, Bin::And, input, two);
        let b = m.cmp(3, pred::EQ, v, zero);
        let mut result = Vec::new();
        for n in [0, 8] {
            m.terminate(n, Term::CondBr(a, n + 2, n + 1));
            m.terminate(n + 3, Term::CondBr(b, n + 7, n + 4));
            for (i, j) in [(1, 3), (2, 3), (5, 8), (6, 8), (7, 8)] {
                m.terminate(n + i, Term::Br(n + j));
            }
            let mut work = |block: usize, start: V| {
                let mut x = start;
                for j in 1..=12 {
                    let c = m.i32(j);
                    x = m.bin(n + block, Bin::Add, x, c);
                }
                let k = m.i32((n + block) as u32 * 7);
                (x, m.bin(n + block, Bin::Add, x, k))
            };
            let (_, ax) = work(1, input);
            let (shared, bx) = work(4, input);
            let (_, cx) = work(5, shared);
            let v = m.bin(n + 4, Bin::And, input, four);
            let c = m.cmp(n + 4, pred::EQ, v, zero);
            m.terminate(n + 4, Term::CondBr(c, n + 6, n + 5));
            let first = m.phi(n + 3, i32t);
            let second = m.phi(n + 8, i32t);
            m.set_phi(first, vec![(zero, n + 2), (ax, n + 1)]);
            m.set_phi(second, vec![(bx, n + 6), (cx, n + 5), (one, n + 7)]);
            result.extend([first, second]);
        }
        m.emit_dx_op(16, "emitIndices", Attr::NoUnwind, void, 169, &result);
        m.terminate(16, Term::Ret);
        m
    }

    // Independent path interpreter for exactly the synthetic scalar set.
    // All 32 lanes, including all eight combinations, are evaluated.
    fn interpret(m: &Module, input: u32) -> Vec<u32> {
        let mut values = vec![None; m.insts.len()];
        let (mut block, mut prev) = (0, usize::MAX);
        for _ in 0..17 {
            let b = &m.blocks[block];
            for &i in b.phis.iter().chain(&b.body) {
                let get = |v| match v {
                    V::Inst(n) => values[n as usize].unwrap(),
                    _ => m.int_value(v).unwrap() as u32,
                };
                let x = match &m.insts[i as usize].op {
                    Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                        "dx.op.flattenedThreadIdInGroup.i32" => input,
                        "dx.op.setMeshOutputCounts" => continue,
                        "dx.op.emitIndices" => return args[1..].iter().copied().map(get).collect(),
                        _ => panic!("unexpected call"),
                    },
                    Op::Bin(Bin::Add, a, b) => get(*a) + get(*b),
                    Op::Bin(Bin::And, a, b) => get(*a) & get(*b),
                    Op::Cmp(pred::EQ, a, b) => u32::from(get(*a) == get(*b)),
                    Op::Phi(p) => get(p.iter().find(|x| x.1 == prev).unwrap().0),
                    _ => panic!("unexpected instruction"),
                };
                values[i as usize] = Some(x);
            }
            prev = block;
            block = match b.term.unwrap() {
                Term::Br(to) => to,
                Term::CondBr(V::Inst(i), t, f) => {
                    if values[i as usize].unwrap() != 0 {
                        t
                    } else {
                        f
                    }
                }
                _ => panic!("missing output"),
            };
        }
        panic!("unexpected loop")
    }

    fn declined(m: &mut Module) -> &'static str {
        let before = format!("{:?} {:?}", m.blocks, m.insts);
        let result = fuse(m).unwrap_err();
        assert_eq!(before, format!("{:?} {:?}", m.blocks, m.insts));
        result
    }

    #[test]
    fn repeated_diamonds_match_every_path_and_distinct_join_edge() {
        let mut m = fixture();
        let expected: Vec<_> = (0..32).map(|x| interpret(&m, x)).collect();
        let trial = fuse(&mut m).unwrap();
        assert!(trial.kept, "{trial:?}");
        assert_eq!(trial.removed, 38);
        assert_eq!(m.dominator_tree().order.len(), 9);
        for (lane, output) in expected.into_iter().enumerate() {
            assert_eq!(interpret(&m, lane as u32), output);
        }
        assert_eq!(declined(&mut m), "shape");
    }

    #[test]
    fn nested_predicate_must_match_after_exact_cse_or_restore() {
        let mut m = fixture();
        let Some(Term::CondBr(V::Inst(c), ..)) = m.term(12) else {
            unreachable!()
        };
        let Op::Cmp(ref mut p, ..) = m.insts[c as usize].op else {
            unreachable!()
        };
        *p = pred::NE;
        assert_eq!(declined(&mut m), "nested predicate");
    }

    #[test]
    fn setup_or_a2_requiring_an_unavailable_phi_restores_every_operand() {
        for (at, join) in [(3, 3), (9, 8)] {
            let mut m = fixture();
            // Change the private result of A2, leaving its common prefix
            // profitable so the test reaches the dominance check.
            let i = if at == 9 {
                *m.blocks[at].body.last().unwrap()
            } else {
                m.blocks[at].body[0]
            };
            let Op::Bin(_, ref mut x, _) = m.insts[i as usize].op else {
                unreachable!()
            };
            *x = V::Inst(m.blocks[join].phis[0]);
            assert_eq!(declined(&mut m), "moved dependency");
        }
    }

    #[test]
    fn skip_work_side_exit_loop_or_different_mask_refused() {
        for case in 0..4 {
            let mut m = fixture();
            let Some(Term::CondBr(a, ..)) = m.term(0) else {
                unreachable!()
            };
            match case {
                0 => {
                    m.bin(10, Bin::And, a, a);
                }
                1 => m.terminate(13, Term::Ret),
                2 => m.terminate(16, Term::CondBr(a, 0, 0)),
                _ => m.terminate(11, Term::CondBr(a, 15, 12)),
            }
            declined(&mut m);
        }
    }

    #[test]
    fn derivatives_waves_samples_and_writes_cannot_cross_the_region() {
        for (name, attr, code) in [
            ("unary.f32", Attr::ReadNone, 83),
            ("sample.f32", Attr::ReadOnly, 60),
            ("waveReadLaneFirst.i32", Attr::ReadOnly, 118),
            ("quadReadLaneAt.i32", Attr::NoUnwind, 122),
            ("barrier", Attr::NoDuplicate, 80),
            ("rawBufferStore.i32", Attr::NoUnwind, 140),
        ] {
            let mut m = fixture();
            let ty = m.int(32);
            let z = m.i32(0);
            m.emit_dx_op(12, name, attr, ty, code, &[z]);
            declined(&mut m);
        }
    }

    #[test]
    fn raw_uav_and_masked_lanes_refused_and_explicit_samples_never_merged() {
        let mut m = fixture();
        let t = m.int(32);
        let z = m.i32(0);
        for b in [1, 9] {
            m.emit_dx_op(b, "sampleLevel.f32", Attr::ReadOnly, t, 62, &[z; 10]);
        }
        assert!(fuse(&mut m).unwrap().kept);
        let samples = m.blocks[1]
            .body
            .iter()
            .filter(|&&i| matches!(m.insts[i as usize].op, Op::Call(..)))
            .count();
        assert_eq!(samples, 2);

        for (kind, lane) in [(11, 0), (0x100b, 0), (11, 1)] {
            let mut m = fixture();
            let t = m.int(32);
            let z = m.i32(0);
            let one = m.i32(1);
            let align = m.i32(4);
            let props_ty = m.named_struct("dx.types.ResourceProperties", vec![t; 2]);
            let first = m.i32(kind);
            let props = m.aggregate(props_ty, &[first, z]);
            let ret = m.named_struct("dx.types.ResRet.i32", vec![t; 5]);
            let undef = m.undef(t);
            for b in [1, 9] {
                let h = m.emit_dx_op(b, "annotateHandle", Attr::ReadNone, t, 216, &[one, props]);
                let row = m.emit_dx_op(
                    b,
                    "rawBufferLoad.i32",
                    Attr::ReadOnly,
                    ret,
                    139,
                    &[h, z, undef, one, align],
                );
                m.extract(b, row, lane);
            }
            if kind == 11 && lane == 0 {
                let trial = fuse(&mut m).unwrap();
                assert!(trial.kept);
                assert_eq!(trial.raw, 1);
            } else {
                declined(&mut m);
            }
        }
    }
}
