//! Fold two mutually exclusive, equivalent pixel filters into one branch.
//!
//! On path !A the register bridge between the filters contains its bypass
//! operands. After that substitution we require the second filter to be an
//! exact copy of the first, including its nested predicate, read sequence,
//! floating-point flags and both results at every exit. Only boolean tests
//! from the second guard may be speculated. The gather feeding these tests
//! stays where it was. A lane executes a filter exactly when it did before.
//! Mixed waves can then run both sets of lanes together.

use super::{
    Bin, Cast, Const, Effect, FxHashMap, Key, MdDef, Module, Op, Term, Tree, TypeDef, V,
    for_each_operand, map_operands, pred,
};
use crate::emit::lower;
use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    let Some(report) = *MODE.get_or_init(|| match std::env::var("LARP_TWIN_FILTER").as_deref() {
        Ok("1") => Some(false),
        Ok("report") => Some(true),
        _ => None,
    }) else {
        return;
    };
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    let hash = crate::emit::by_hash::current_hash();
    // Rollout scope only. No semantic proof depends on this identity.
    if !m.pixel_stage
        || hash != 0x1cd9_bc63_4417_a981
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
    {
        return;
    }
    let result = transform(m);
    if report {
        match result {
            Ok(t) => eprintln!(
                "twin filter hash={hash:016x} removed={} reads={} peak={} candidate={} kept={}",
                t.removed, t.reads, t.before, t.after, t.kept
            ),
            Err(reason) => eprintln!("twin filter hash={hash:016x} declined {reason}"),
        }
    }
}

#[derive(Debug)]
struct Trial {
    removed: usize,
    reads: usize,
    before: usize,
    after: usize,
    kept: bool,
}

type Check<T> = Result<T, &'static str>;
type Region = [usize; 14];

// Layout in reverse postorder, listing true then false successors.
//   0 !A -> 5 (skip), 1 (filter -> 3 or 2)
//   2,3 -> 4 -> 6. 5 -> 6. 6 A -> 12 (done), 7
//   7 !B -> 11 (skip), 8 (filter -> 10 or 9)
//   9,10,11,12 -> 13
// Require these edges AND predecessor counts. 0 and 13 remain in place.
fn shape(m: &Module, tree: &Tree, r: &Region) -> bool {
    for (i, yes, no) in [(0, 5, 1), (1, 3, 2), (6, 12, 7), (7, 11, 8), (8, 10, 9)] {
        if !matches!(m.term(r[i]),Some(Term::CondBr(V::Inst(_),t,f)) if t==r[yes] && f==r[no]) {
            return false;
        }
    }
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
        if !matches!(m.term(r[i]), Some(Term::Br(t)) if t==r[j]) {
            return false;
        }
    }
    for (n, &b) in r.iter().enumerate().skip(1) {
        let expected = match n {
            4 | 6 => 2,
            13 => 4,
            _ => 1,
        };
        let blk = &m.blocks[b];
        if tree.preds[b].len() != expected
            || (expected == 1) != blk.phis.is_empty()
            || (matches!(n, 5 | 6 | 11 | 12) && !blk.body.is_empty())
            || m.whole_quad.contains(&b)
        {
            return false;
        }
    }
    true
}

fn cond(m: &Module, b: usize) -> V {
    let Some(Term::CondBr(v, ..)) = m.term(b) else {
        unreachable!()
    };
    v
}

fn incoming(m: &Module, join: usize, value: V, pred: usize) -> Check<V> {
    let V::Inst(i) = value else {
        return Err("expected join");
    };
    if !m.blocks[join].phis.contains(&i) {
        return Err("wrong join");
    }
    let Some(Op::Phi(edges)) = m.op_of(value) else {
        return Err("expected phi");
    };
    edges
        .iter()
        .find_map(|&(v, b)| (b == pred).then_some(v))
        .ok_or("missing edge")
}

// Check dominance even at phi incoming edges. Rechecking after the trial
// also catches an escaping value from *any* of the retired blocks.
fn valid_ssa(m: &Module, tree: &Tree) -> bool {
    let mut defs = vec![None; m.insts.len()];
    for &b in &tree.order {
        let blk = &m.blocks[b];
        for (n, &i) in blk.phis.iter().chain(&blk.body).enumerate() {
            if defs[i as usize].replace((b, n)).is_some() {
                return false;
            }
        }
    }
    let available = |v: V, b: usize, pos: usize| {
        let V::Inst(i) = v else { return true };
        defs[i as usize].is_some_and(|(from, n)| {
            if from == b {
                n < pos
            } else {
                Module::dominates(&tree.idom, from, b)
            }
        })
    };
    for &b in &tree.order {
        let blk = &m.blocks[b];
        for &i in &blk.phis {
            let Op::Phi(edges) = &m.insts[i as usize].op else {
                return false;
            };
            if edges.len() != tree.preds[b].len()
                || edges.iter().enumerate().any(|(n, &(v, p))| {
                    !tree.preds[b].contains(&p)
                        || edges[..n].iter().any(|&(_, other)| other == p)
                        || !available(v, p, usize::MAX)
                })
            {
                return false;
            }
        }
        for (n, &i) in blk.body.iter().enumerate() {
            let mut valid = true;
            for_each_operand(&m.insts[i as usize].op, |v| {
                valid &= available(v, b, n + blk.phis.len());
            });
            if !valid {
                return false;
            }
        }
        match blk.term {
            Some(Term::CondBr(v, ..)) if !available(v, b, usize::MAX) => return false,
            None => return false,
            _ => (),
        }
    }
    true
}

// Liveness uses a bounded number of reverse sweeps. Keep only reducible
// graphs with a bounded number of back edges, all outside this region.
fn tails(tree: &Tree) -> Check<Vec<usize>> {
    let mut seen = vec![false; tree.preds.len()];
    let mut out = Vec::new();
    for &b in &tree.order {
        for &p in &tree.preds[b] {
            if !seen[p] {
                if out.len() >= 14 || !Module::dominates(&tree.idom, b, p) {
                    return Err("loop structure");
                }
                out.push(p);
            }
        }
        seen[b] = true;
    }
    Ok(out)
}

fn words(m: &Module, v: V) -> Option<&[u32]> {
    let V::Const(c) = v else { return None };
    let Const::Aggregate(words) = &m.consts[c as usize].1 else {
        return None;
    };
    Some(words)
}

fn call<'a>(m: &'a Module, v: V, name: &str, code: u64) -> Option<&'a [V]> {
    let Op::Call(f, args) = m.op_of(v)? else {
        return None;
    };
    (m.funcs[*f as usize].name == name && m.int_k(*args.first()?) == Some((32, code)))
        .then_some(&args[1..])
}

// Even two identical dynamic handle expressions can be uniform separately
// on each branch but divergent after merging. Require singleton bindings.
fn fixed(m: &Module, v: V, kind: u64) -> bool {
    let Some([h, props]) = call(m, v, "dx.op.annotateHandle", 216) else {
        return false;
    };
    let Some([resource, _]) = words(m, *props) else {
        return false;
    };
    let Some([bind, index, nonuniform]) = call(m, *h, "dx.op.createHandleFromBinding", 217) else {
        return false;
    };
    let Some([lo, hi, _, class]) = words(m, *bind) else {
        return false;
    };
    let class_expected = match kind {
        2 | 11 => 0,
        13 => 2,
        14 => 3,
        _ => return false,
    };
    m.int_k(V::Const(*resource)) == Some((32, kind))
        && m.int_k(V::Const(*class)) == Some((8, class_expected))
        && *index == V::Const(*lo)
        && lo == hi
        && matches!(m.int_k(*index), Some((32, _)))
        && m.int_k(*nonuniform) == Some((1, 0))
}

// Reject potential writes even elsewhere in the program. Pixel exports
// and discards may exist outside the two filters only.
fn read_only(m: &Module, tree: &Tree, effects: &[Effect]) -> bool {
    for &b in &tree.order {
        for &i in &m.blocks[b].body {
            if let Op::Call(f, args) = &m.insts[i as usize].op {
                let name = m.funcs[*f as usize].name.as_str();
                let code = args.first().and_then(|&v| m.int_k(v));
                match (name, code) {
                    ("dx.op.storeOutput.i32" | "dx.op.storeOutput.f32", Some((32, 5)))
                    | ("dx.op.discard", Some((32, 82))) => continue,
                    ("dx.op.annotateHandle", _) => {
                        if !args
                            .get(2)
                            .and_then(|v| words(m, *v))
                            .and_then(|a| a.first())
                            .and_then(|&w| m.int_k(V::Const(w)))
                            .is_some_and(|(bits, x)| bits == 32 && x & 0x1000 == 0)
                        {
                            return false;
                        }
                    }
                    _ => (),
                }
            }
            if m.class(effects, i) == Effect::Writes
                || matches!(m.insts[i as usize].op, Op::Load(..))
            {
                return false;
            }
        }
    }
    true
}

// Reflect the exact fast flag rule in Module::write, including fneg.
fn fast(m: &Module, strict: &[bool], i: u32) -> bool {
    let inst = &m.insts[i as usize];
    m.fast_fp
        && !strict[i as usize]
        && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
        && matches!(inst.op, Op::Bin(op @ (Bin::Add | Bin::Sub | Bin::Mul | Bin::SDiv), a, _)
            if op != Bin::Sub || m.f32_value(a) != Some(0.0))
}

// Check both copies before substituting any operands. The key below
// preserves every argument including offsets, masks, bias, LOD and the
// required undef placeholders. No implicit LOD, derivatives, convergence,
// resource status, wave or helper queries, or ambiguous handle classes.
fn check_call(m: &Module, f: u32, a: &[V]) -> Check<bool> {
    let name = m.funcs[f as usize].name.as_str();
    let Some((32, code)) = a.first().and_then(|&v| m.int_k(v)) else {
        return Err("opcode");
    };
    let defined = |v| !m.undef_value(v);
    let absent = |v| m.undef_value(v);
    match (name, code, a.len()) {
        ("dx.op.unary.f32", 6 | 7 | 21..=23, 2)
        | ("dx.op.binary.f32", 35, 3)
        | ("dx.op.binary.i32", 40, 3)
        | ("dx.op.tertiary.f32", 46, 4)
        | ("dx.op.createHandleFromBinding", 217, 4)
        | ("dx.op.annotateHandle", 216, 3)
            if a.iter().copied().all(defined) =>
        {
            Ok(false)
        }
        ("dx.op.rawBufferLoad.f32" | "dx.op.rawBufferLoad.i32", 139, 6)
            if fixed(m, a[1], 11)
                && defined(a[2])
                && absent(a[3])
                && matches!(m.int_k(a[4]), Some((8, 1 | 3 | 7 | 15)))
                && m.int_k(a[5]) == Some((32, 4)) =>
        {
            Ok(true)
        }
        ("dx.op.cbufferLoadLegacy.i32", 59, 3)
            if fixed(m, a[1], 13) && matches!(m.int_k(a[2]), Some((32, _))) =>
        {
            Ok(true)
        }
        ("dx.op.textureLoad.f32", 66, 9)
            if fixed(m, a[1], 2)
                && a[2..5].iter().copied().all(defined)
                && a[5..].iter().copied().all(absent) =>
        {
            Ok(true)
        }
        ("dx.op.sampleLevel.f32", 62, 11)
            if fixed(m, a[1], 2)
                && fixed(m, a[2], 14)
                && defined(a[3])
                && defined(a[4])
                && absent(a[5])
                && absent(a[6])
                && defined(a[7])
                && defined(a[8])
                && absent(a[9])
                && defined(a[10]) =>
        {
            Ok(true)
        }
        _ => Err("unsupported intrinsic or handle"),
    }
}

fn key(m: &Module, i: u32, aliases: &FxHashMap<V, V>) -> Check<(Key, bool)> {
    let mut op = m.insts[i as usize].op.clone();
    let mut read = false;
    if let Op::Call(f, args) = &op {
        read = check_call(m, *f, args)?;
    } else {
        let mut valid = true;
        for_each_operand(&op, |v| valid &= !m.undef_value(v));
        if !valid {
            return Err("undefined input");
        }
    }
    map_operands(&mut op, |v| aliases.get(&v).copied().unwrap_or(v));
    let k = match op {
        Op::Bin(Bin::UDiv | Bin::URem, ..) => return Err("integer division"),
        Op::Bin(Bin::SDiv, ..)
            if !matches!(m.types[m.insts[i as usize].ty.0 as usize], TypeDef::Float) =>
        {
            return Err("integer division");
        }
        Op::Bin(code, x, y) => Key::Bin(code as u8, x, y),
        Op::Cast(code, x) => Key::Cast(code as u8, m.insts[i as usize].ty, x),
        Op::Cmp(code, x, y) => Key::Cmp(code, x, y),
        Op::Select(c, x, y) => Key::Select(c, x, y),
        Op::Extract(v @ V::Inst(src), lane @ 0..=3) => {
            if let Some((_, a, _)) = m.raw_srv_load(src)
                && !a
                    .get(4)
                    .and_then(|&v| m.int_value(v))
                    .is_some_and(|mask| mask & (1 << lane) != 0)
            {
                return Err("unread lane");
            }
            Key::Extract(v, lane)
        }
        Op::Call(f, a) => Key::Call(f, a),
        _ => return Err("operation"),
    };
    Ok((k, read))
}

fn guards(m: &Module, r: &Region) -> Check<()> {
    let a = cond(m, r[6]);
    let not_a = cond(m, r[0]);
    let Some(Op::Bin(Bin::Xor, x, y)) = m.op_of(not_a) else {
        return Err("not complementary");
    };
    if !((*x == a && m.int_k(*y) == Some((1, 1))) || (*y == a && m.int_k(*x) == Some((1, 1)))) {
        return Err("not complementary");
    }
    // Only speculate comparisons and boolean arithmetic. The old operands
    // must be available unchanged at the first test, not via a bridge phi.
    let origin = &m.blocks[r[0]].body;
    let test = &m.blocks[r[7]].body;
    if !(1..=32).contains(&test.len())
        || !matches!(a, V::Inst(i) if origin.contains(&i))
        || !matches!(not_a, V::Inst(i) if origin.contains(&i))
        || !matches!(cond(m,r[7]), V::Inst(i) if test.contains(&i))
    {
        return Err("guard location");
    }
    for &i in test {
        let inst = &m.insts[i as usize];
        if m.int_bits(inst.ty) != Some(1)
            || !matches!(
                inst.op,
                Op::Cmp(pred::OLT | pred::EQ | pred::NE, ..)
                    | Op::Bin(Bin::Xor | Bin::Or | Bin::And, ..)
            )
        {
            return Err("speculation");
        }
        let mut valid = true;
        for_each_operand(&inst.op, |v| {
            valid &= match v {
                V::Const(_) => !m.undef_value(v),
                V::Inst(i) => test.contains(&i) || origin.contains(&i),
                _ => false,
            };
        });
        if !valid {
            return Err("guard dependency");
        }
    }
    Ok(())
}

struct Plan {
    bypass: FxHashMap<V, V>,
    reads: usize,
}

fn prove(m: &Module, r: &Region, strict: &[bool], effects: &[Effect]) -> Check<Plan> {
    guards(m, r)?;
    let mut bypass = FxHashMap::default();
    for &i in &m.blocks[r[6]].phis {
        let v = V::Inst(i);
        let source = incoming(m, r[6], v, r[5])?;
        if m.undef_value(source) || m.type_of(v) != m.type_of(source) {
            return Err("bridge");
        }
        bypass.insert(v, source);
    }
    // This join can include bitcasts preparing registers which are only
    // live in the redundant bridge. Nothing else may disappear here.
    if !m.blocks[r[4]]
        .body
        .iter()
        .all(|&i| matches!(m.insts[i as usize].op, Op::Cast(Cast::Bitcast, _)))
    {
        return Err("first join");
    }
    let mut aliases = bypass.clone();
    let mut reads = 0;
    let empty = FxHashMap::default();
    for arm in [1, 2, 3] {
        let first = &m.blocks[r[arm]].body;
        let second = &m.blocks[r[arm + 7]].body;
        let mut matched = FxHashMap::default();
        let mut sequence = Vec::new();
        let mut next = 0;
        // Only intra-arm reordering of independent arithmetic is allowed.
        // A bijection of reads in their original order rules out merging,
        // losing or speculating even identical sampling instructions.
        for (body, copying) in [(first, false), (second, true)] {
            for &i in body {
                if !matches!(m.class(effects, i), Effect::Pure | Effect::Reads) {
                    return Err("effect");
                }
                let (k, read) = key(m, i, if copying { &aliases } else { &empty })?;
                let id = (m.insts[i as usize].ty, fast(m, strict, i), k);
                if !copying {
                    if matched.insert(id, i).is_some() {
                        return Err("ambiguous first arm");
                    }
                    if read {
                        sequence.push(i);
                    }
                } else {
                    let old = matched.remove(&id).ok_or("different filter")?;
                    if read {
                        if sequence.get(next) != Some(&old) {
                            return Err("read order");
                        }
                        next += 1;
                    }
                    aliases.insert(V::Inst(i), V::Inst(old));
                }
            }
        }
        if next != sequence.len()
            || !matched
                .values()
                .all(|&i| matches!(m.insts[i as usize].op, Op::Cast(Cast::Bitcast, _)))
        {
            return Err("unmatched first arm");
        }
        reads += next;
    }
    let resolve = |v| aliases.get(&v).copied().unwrap_or(v);
    if cond(m, r[1]) != resolve(cond(m, r[8])) {
        return Err("different inner predicate");
    }
    for &i in &m.blocks[r[13]].phis {
        let result = V::Inst(i);
        let bridge = incoming(m, r[13], result, r[12])?;
        let join = incoming(m, r[6], bridge, r[4])?;
        for arm in [2, 3] {
            let old = incoming(m, r[4], join, r[arm])?;
            let new = incoming(m, r[13], result, r[arm + 7])?;
            if m.undef_value(old) || resolve(new) != old {
                return Err("different result");
            }
        }
    }
    if reads == 0
        || [8, 9, 10]
            .iter()
            .map(|&n| m.blocks[r[n]].body.len())
            .sum::<usize>()
            < 32
    {
        return Err("small region");
    }
    Ok(Plan { bypass, reads })
}

// Keep the second body, which needs no register reconstruction. Select
// rather than bitwise AND so a lane with A ignores the second predicate.
// Only retire the A entry on each terminal phi. The original fallback
// value and both nested exit values remain on their own edges.
fn edit(m: &mut Module, r: &Region, plan: &Plan) -> usize {
    let not_a = cond(m, r[0]);
    let not_b = cond(m, r[7]);
    let setup = std::mem::take(&mut m.blocks[r[7]].body);
    m.blocks[r[0]].body.extend(setup);
    let skip = m.select(r[0], not_a, not_b, not_a);
    m.terminate(r[0], Term::CondBr(skip, r[11], r[8]));
    let replace = |v| plan.bypass.get(&v).copied().unwrap_or(v);
    for n in [8, 9, 10] {
        for &i in &m.blocks[r[n]].body {
            map_operands(&mut m.insts[i as usize].op, replace);
        }
    }
    for &i in &m.blocks[r[13]].phis {
        let Op::Phi(edges) = &mut m.insts[i as usize].op else {
            unreachable!()
        };
        edges.retain(|&(_, p)| p != r[12]);
        for (v, _) in edges {
            *v = replace(*v);
        }
    }
    let mut removed = 0;
    for n in [1, 2, 3, 4, 5, 6, 7, 12] {
        let blk = &mut m.blocks[r[n]];
        removed += blk.body.len() + blk.phis.len() + 1;
        blk.body.clear();
        blk.phis.clear();
        blk.term = Some(Term::Ret);
    }
    removed - 1 // new select
}

fn transform(m: &mut Module) -> Check<Trial> {
    if !m.pixel_stage
        || !(14..=1024).contains(&m.blocks.len())
        || m.insts.len() > 131_072
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return Err("module");
    }
    let tree = m.dominator_tree();
    let mut matches = tree
        .order
        .windows(14)
        .filter_map(|window| <&Region>::try_from(window).ok())
        .filter(|r| shape(m, &tree, r));
    let r = matches.next().ok_or("shape")?;
    if matches.next().is_some() {
        return Err("multiple regions");
    }
    let ends = tails(&tree)?;
    let depths = m.loop_depths(&tree);
    if r.iter()
        .any(|&b| depths[b] != 0 || m.blocks[b].phis.len() > 128 || m.blocks[b].body.len() > 1024)
    {
        return Err("loop or size");
    }
    if !valid_ssa(m, &tree) {
        return Err("ssa");
    }
    let effects = m.effects();
    if !read_only(m, &tree, &effects) {
        return Err("shader writes");
    }
    let strict = m.strict_fp_insts();
    let plan = prove(m, r, &strict, &effects)?;
    let (_, width, _, live, _, before) = m.compute_liveness_info(&tree);

    // No new types, constants, functions or metadata. Restore every
    // touched list, terminator, operand and phi in case of a failed trial.
    let old_len = m.insts.len();
    let blocks = r.map(|b| m.blocks[b].clone());
    let mut saved = Vec::new();
    for n in [8, 9, 10, 13] {
        let blk = &m.blocks[r[n]];
        let ids = if n == 13 { &blk.phis } else { &blk.body };
        saved.extend(ids.iter().map(|&i| (i, m.insts[i as usize].op.clone())));
    }

    let removed = edit(m, r, &plan);
    let result = (|| {
        let new = m.dominator_tree();
        if new.order.len() + 8 != tree.order.len() || tails(&new)? != ends || !valid_ssa(m, &new) {
            return Err("moved dependency");
        }
        let now = m.strict_fp_insts();
        for &b in &new.order {
            for &i in &m.blocks[b].body {
                if (i as usize) < old_len && fast(m, &strict, i) != fast(m, &now, i) {
                    return Err("changed precision");
                }
            }
        }
        let (_, w, _, values, _, after) = m.compute_liveness_info(&new);
        let edge = |bits: &[u64], w: usize, b: usize| {
            bits[b * w..(b + 1) * w]
                .iter()
                .map(|x| x.count_ones())
                .sum::<u32>()
        };
        let kept = after <= before
            && ends
                .iter()
                .all(|&b| edge(&values, w, b) <= edge(&live, width, b));
        Ok(Trial {
            removed,
            reads: plan.reads,
            before,
            after,
            kept,
        })
    })();
    if !matches!(&result, Ok(t) if t.kept) {
        m.insts.truncate(old_len);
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
mod tests;
