//! Optional early mesh allocation. Keep actual output writes, live-count
//! checks and lanes in their original blocks. Cross only read-only work
//! with a closed path to the original call and bounded back edges.

use super::{Bin, Effect, Module, Op, Term, Tree, V, for_each_operand, pred};
use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    let Some(report) =
        *MODE.get_or_init(
            || match std::env::var("LARP_MESH_EARLY_COUNTS").as_deref() {
                Ok("1") => Some(false),
                Ok("report") => Some(true),
                _ => None,
            },
        )
    else {
        return;
    };
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    if m.pixel_stage
        || !m
            .funcs
            .iter()
            .any(|f| f.name == "dx.op.setMeshOutputCounts")
    {
        return;
    }
    let result = try_early(m);
    if report {
        let hash = crate::emit::by_hash::current_hash();
        if let Some(t) = result {
            eprintln!(
                "mesh early counts hash={hash:016x} compact={} crossed={} loops={} peak={} candidate={} kept={}",
                t.compact, t.crossed, t.loops, t.before, t.after, t.kept
            );
        } else {
            eprintln!("mesh early counts hash={hash:016x} declined");
        }
    }
}

#[derive(Debug)]
struct Trial {
    compact: bool,
    crossed: usize,
    loops: usize,
    before: usize,
    after: usize,
    kept: bool,
}

fn id(v: V) -> Option<u32> {
    if let V::Inst(i) = v { Some(i) } else { None }
}

fn plus_one(m: &Module, n: V) -> Option<V> {
    let &Op::Bin(Bin::Add, a, b) = m.op_of(n)? else {
        return None;
    };
    if m.int_k(b) == Some((32, 1)) {
        Some(a)
    } else if m.int_k(a) == Some((32, 1)) {
        Some(b)
    } else {
        None
    }
}

struct Checks {
    // The late checks are also consumed by primitive and vertex guards.
    result: [u32; 2],
    bad: u32,
    raw: [V; 2],
    nodes: Vec<u32>,
}

// Recognize the shared invalid-pair test and both individual clamps. No
// inference about the size, validity or wave uniformity of the raw data.
fn checked_counts(m: &Module, pair: [V; 2]) -> Option<Checks> {
    let mut nodes = Vec::new();
    let mut unpack = |v| {
        let &Op::Select(c, yes, no) = m.op_of(v)? else {
            return None;
        };
        nodes.push(id(v)?);
        if m.int_k(yes) == Some((32, 1)) {
            return Some((c, no));
        }
        let &Op::Cmp(pred::IULT, x, limit) = m.op_of(c)? else {
            return None;
        };
        if x != yes || limit != no || m.int_k(limit) != Some((32, 128)) {
            return None;
        }
        let &Op::Select(bad, one, raw) = m.op_of(x)? else {
            return None;
        };
        nodes.extend([id(c)?, id(x)?]);
        (m.int_k(one) == Some((32, 1))).then_some((bad, raw))
    };
    let (bad, v) = unpack(pair[0])?;
    let (other, p) = unpack(pair[1])?;
    if bad != other || v == p {
        return None;
    }
    // Exactly the four comparisons, in any order or OR tree.
    let mut pending = vec![bad];
    let mut flags = 0;
    while let Some(check) = pending.pop() {
        let n = id(check)?;
        if nodes.contains(&n) || nodes.len() >= 13 {
            return None;
        }
        nodes.push(n);
        match *m.op_of(check)? {
            Op::Bin(Bin::Or, a, b) => pending.extend([a, b]),
            Op::Cmp(pred::EQ, a, b) => {
                let raw = if m.int_k(b) == Some((32, 0)) {
                    a
                } else if m.int_k(a) == Some((32, 0)) {
                    b
                } else {
                    return None;
                };
                flags |= if raw == v {
                    1
                } else if raw == p {
                    2
                } else {
                    return None;
                };
            }
            Op::Cmp(pred::IULT, limit, raw) | Op::Cmp(pred::IUGT, raw, limit)
                if m.int_k(limit) == Some((32, 128)) =>
            {
                flags |= if raw == v {
                    4
                } else if raw == p {
                    8
                } else {
                    return None;
                };
            }
            _ => return None,
        }
    }
    if flags != 15 {
        return None;
    }
    Some(Checks {
        result: [id(pair[0])?, id(pair[1])?],
        bad: id(bad)?,
        raw: [v, p],
        nodes,
    })
}

// A back edge is taken only when a real unsigned watchdog stays below a
// finite cap. The counter starts at zero at the unique forward predecessor,
// advances by one on each repeat and reaches its cap without wrapping.
fn capped(m: &Module, tree: &Tree, rank: &[usize], tail: usize, head: usize) -> bool {
    let Some(Term::CondBr(stop, exit, back)) = m.term(tail) else {
        return false;
    };
    if back != head || rank[exit] <= rank[tail] || tree.preds[head].len() != 2 {
        return false;
    }
    let test = |c| -> Option<()> {
        let &Op::Cmp(pred::IUGE, next, cap) = m.op_of(c)? else {
            return None;
        };
        let (32, 1..=1_048_576) = m.int_k(cap)? else {
            return None;
        };
        let counter = plus_one(m, next)?;
        if !m.blocks[head].phis.contains(&id(counter)?) {
            return None;
        }
        let Op::Phi(incoming) = m.op_of(counter)? else {
            return None;
        };
        let &[x, y] = incoming.as_slice() else {
            return None;
        };
        let ((n, latch), (zero, front)) = if x.1 == tail { (x, y) } else { (y, x) };
        (n == next
            && latch == tail
            && rank[front] < rank[head]
            && tree.preds[head].contains(&front)
            && m.int_k(zero) == Some((32, 0)))
        .then_some(())
    };
    match m.op_of(stop) {
        Some(&Op::Bin(Bin::Or, x, y)) => test(x).or_else(|| test(y)).is_some(),
        _ => test(stop).is_some(),
    }
}

struct Region {
    crossed: usize,
    tails: Vec<usize>,
}

fn region(m: &Module, tree: &Tree, early: usize, late: usize, call: u32) -> Option<Region> {
    if early == late || !Module::dominates(&tree.idom, early, late) {
        return None;
    }
    let effects = m.effects();
    let mut rank = vec![usize::MAX; m.blocks.len()];
    for (n, &b) in tree.order.iter().enumerate() {
        rank[b] = n;
    }
    let mut tails = Vec::new();
    let mut crossed = 0;
    for &b in &tree.order {
        let above_late = !Module::dominates(&tree.idom, late, b);
        if matches!(m.term(b)?, Term::Ret) && above_late {
            return None;
        }
        // All reverse-order edges must be natural, finite and outside
        // either call site. An infinite path would have a least-ranked
        // recurring header, but that header's counter must eventually exit.
        for &tail in &tree.preds[b] {
            if rank[tail] >= rank[b] {
                if tails.len() >= 14
                    || !Module::dominates(&tree.idom, b, tail)
                    || Module::dominates(&tree.idom, b, early)
                    || Module::dominates(&tree.idom, b, late)
                    || !capped(m, tree, &rank, tail, b)
                {
                    return None;
                }
                tails.push(tail);
            }
        }
        if b == early || !Module::dominates(&tree.idom, early, b) || (b != late && !above_late) {
            continue;
        }
        for &i in &m.blocks[b].body {
            if i == call {
                break;
            }
            if !matches!(m.class(&effects, i), Effect::Pure | Effect::Reads) {
                return None;
            }
            if b != late {
                crossed += 1;
            }
        }
    }
    Some(Region { crossed, tails })
}

// In the general case the entire old cone must be local. Internal values
// cannot escape. Preserve the original SSA identifiers for the two counts
// and the invalid flag, which later output guards still consume.
fn local_checks(m: &Module, c: &Checks, late: usize, call: u32) -> bool {
    if c.nodes.len() != 13 {
        return false;
    }
    let mut external = m.instruction_uses();
    let mut found = 0;
    for &i in &m.blocks[late].body {
        if i == call {
            break;
        }
        if c.nodes.contains(&i) {
            found += 1;
            for_each_operand(&m.insts[i as usize].op, |v| {
                if let V::Inst(n) = v {
                    external[n as usize] -= 1;
                }
            });
        }
    }
    found == c.nodes.len()
        && c.nodes
            .iter()
            .all(|&n| c.result.contains(&n) || n == c.bad || external[n as usize] == 0)
}

// For u32 inputs the pair is in 1..=128 iff the high bits of both decremented
// words are clear. Zero wraps to all ones. A single bad count forces BOTH
// outputs to one. Emit six ops near the call and six where the output guards
// need them, replacing thirteen without making three values live across the
// entire vertex region. The late values retain their original SSA ids.
fn emit_checked(m: &mut Module, b: usize, c: &Checks, late: bool) -> [V; 2] {
    let one = m.i32(1);
    let limit = m.i32(128);
    let x = m.bin(b, Bin::Sub, c.raw[0], one);
    let y = m.bin(b, Bin::Sub, c.raw[1], one);
    let pair = m.bin(b, Bin::Or, x, y);
    if late {
        m.insts[c.bad as usize].op = Op::Cmp(pred::IUGE, pair, limit);
        m.blocks[b].body.push(c.bad);
        for (i, raw) in c.result.into_iter().zip(c.raw) {
            m.insts[i as usize].op = Op::Select(V::Inst(c.bad), one, raw);
            m.blocks[b].body.push(i);
        }
        c.result.map(V::Inst)
    } else {
        let bad = m.cmp(b, pred::IUGE, pair, limit);
        c.raw.map(|raw| m.select(b, bad, one, raw))
    }
}

fn try_early(m: &mut Module) -> Option<Trial> {
    if m.blocks.is_empty() {
        return None;
    }
    let tree = m.dominator_tree();
    let mut site = vec![usize::MAX; m.insts.len()];
    let mut original = None;
    for &b in &tree.order {
        for &n in m.blocks[b].phis.iter().chain(&m.blocks[b].body) {
            site[n as usize] = b;
            if let Op::Call(f, args) = &m.insts[n as usize].op
                && m.funcs[*f as usize].name == "dx.op.setMeshOutputCounts"
            {
                let &[opcode, v, p] = args.as_slice() else {
                    return None;
                };
                if m.int_k(opcode) != Some((32, 168))
                    || original.replace((n, *f, opcode, [v, p])).is_some()
                {
                    return None;
                }
            }
        }
    }
    let (call, function, opcode, pair) = original?;
    let late = site[call as usize];
    let checks = checked_counts(m, pair)?;
    let mut available = [0; 2];
    let mut additions = Vec::new();
    let mut compact = false;
    for (i, v) in checks.raw.into_iter().enumerate() {
        if let Some(x) = plus_one(m, v) {
            // One plus a seven-bit field is already in range. Only the add
            // may move. Load and extract operations stay where they are.
            match m.op_of(x)? {
                Op::Bin(Bin::And, ..) => {}
                Op::Call(f, args)
                    if m.funcs[*f as usize].name == "dx.op.tertiary.i32"
                        && args.len() == 4
                        && m.int_k(args[0]) == Some((32, 52))
                        && m.int_k(args[1]) == Some((32, 7))
                        && matches!(m.int_k(args[2]), Some((32, 0..=25))) => {}
                _ => return None,
            }
            if m.unsigned_max(x, 32, 1) > 127 {
                return None;
            }
            available[i] = site[id(x)? as usize];
            additions.push(id(v)?);
        } else {
            // Preserve the exact participating lanes and value of each
            // existing first-lane read. Never move or recompute a wave op.
            let Op::Call(f, args) = m.op_of(v)? else {
                return None;
            };
            if m.funcs[*f as usize].name != "dx.op.waveReadLaneFirst.i32"
                || args.len() != 2
                || m.int_k(args[0]) != Some((32, 118))
            {
                return None;
            }
            available[i] = site[id(v)? as usize];
            compact = true;
        }
    }
    if compact && (!additions.is_empty() || !local_checks(m, &checks, late, call)) {
        return None;
    }
    if available.contains(&usize::MAX) || additions.iter().any(|&i| site[i as usize] == usize::MAX)
    {
        return None;
    }
    let early = *available.iter().max_by_key(|&&b| tree.depth[b])?;
    if !available
        .iter()
        .all(|&b| Module::dominates(&tree.idom, b, early))
    {
        return None;
    }
    let span = region(m, &tree, early, late, call)?;
    if span.crossed < 64 {
        return None;
    }
    let mut affected = vec![early, late];
    additions.retain(|&i| !Module::dominates(&tree.idom, site[i as usize], early));
    for &n in &additions {
        let from = site[n as usize];
        if !Module::dominates(&tree.idom, early, from) || !Module::dominates(&tree.idom, from, late)
        {
            return None;
        }
        if !affected.contains(&from) {
            affected.push(from);
        }
    }

    let (_, width, _, live, _, before) = m.compute_liveness_info(&tree);
    let old_len = m.insts.len();
    let bodies: Vec<_> = affected
        .iter()
        .map(|&b| (b, m.blocks[b].body.clone()))
        .collect();
    let saved = [call, checks.bad, checks.result[0], checks.result[1]]
        .map(|i| (i, m.insts[i as usize].op.clone()));
    let [v, p] = if compact {
        let original = std::mem::take(&mut m.blocks[late].body);
        let mut inserted = false;
        for n in original {
            if checks.nodes.contains(&n) {
                if !inserted {
                    emit_checked(m, late, &checks, true);
                    inserted = true;
                }
            } else if n != call {
                m.blocks[late].body.push(n);
            }
        }
        emit_checked(m, early, &checks, false)
    } else {
        m.blocks[late].body.retain(|&i| i != call);
        for n in additions {
            m.blocks[site[n as usize]].body.retain(|&i| i != n);
            m.blocks[early].body.push(n);
        }
        checks.raw
    };
    m.insts[call as usize].op = Op::Call(function, vec![opcode, v, p]);
    m.blocks[early].body.push(call);

    let (_, new_width, _, new_live, _, after) = m.compute_liveness_info(&tree);
    let edge = |bits: &[u64], w: usize, b: usize| {
        bits[b * w..(b + 1) * w]
            .iter()
            .map(|v| v.count_ones())
            .sum::<u32>()
    };
    let kept = after <= before
        && span
            .tails
            .iter()
            .all(|&b| edge(&new_live, new_width, b) <= edge(&live, width, b));
    if !kept {
        m.insts.truncate(old_len);
        for (n, op) in saved {
            m.insts[n as usize].op = op;
        }
        for (b, body) in bodies {
            m.blocks[b].body = body;
        }
    }
    Some(Trial {
        compact,
        crossed: span.crossed,
        loops: span.tails.len(),
        before,
        after,
        kept,
    })
}

#[cfg(test)]
mod tests {
    use super::super::Attr;
    use super::*;

    struct Fixture {
        m: Module,
        raw: [V; 2],
        checked: [V; 2],
        call: u32,
        exit_test: V,
        counter: V,
        helper: V,
    }

    // A divergent vertex path with an independently bounded loop. The early
    // block has two pre-existing wave reads or two masked field producers.
    fn fixture(fields: bool) -> Fixture {
        let mut m = Module::default();
        let i = m.int(32);
        let void = m.void();
        let l = m.func_ty(i, vec![i, i]);
        let wave = m.function(
            "dx.op.waveReadLaneFirst.i32",
            l,
            Some(Attr::ReadOnly),
            false,
        );
        let w = m.func_ty(void, vec![i, i, i]);
        let counts = m.function("dx.op.setMeshOutputCounts", w, Some(Attr::NoUnwind), false);
        let output = m.function("test.output", w, Some(Attr::NoUnwind), false);
        let main = m.func_ty(void, vec![]);
        m.function("main", main, None, true);
        let early = m.new_block();
        let body = m.new_block();
        let join = m.new_block();
        let late = m.new_block();
        let zero = m.i32(0);
        let one = m.i32(1);
        let max = m.i32(128);
        let read = m.i32(118);
        let masked = m.i32(127);
        let a = m.call(early, wave, vec![read, one]);
        let b = m.call(early, wave, vec![read, zero]);
        let raw = if fields {
            let x = m.bin(early, Bin::And, a, masked);
            let y = m.bin(early, Bin::And, b, masked);
            [
                m.bin(early, Bin::Add, x, one),
                m.bin(join, Bin::Add, one, y),
            ]
        } else {
            [a, b]
        };
        let test = m.cmp(early, pred::IULT, raw[0], max);
        m.terminate(early, Term::CondBr(test, body, join));

        let counter = m.phi(body, i);
        let mut chain = Vec::new();
        for j in 0..36 {
            let k = m.i32(j);
            chain.push(m.bin(body, Bin::Add, raw[0], k));
        }
        let mut sum = zero;
        for x in chain {
            sum = m.bin(body, Bin::Xor, sum, x);
        }
        let done = m.cmp(body, pred::EQ, sum, zero);
        let next = m.bin(body, Bin::Add, counter, one);
        m.set_phi(counter, vec![(zero, early), (next, body)]);
        let watchdog = m.cmp(body, pred::IUGE, next, max);
        let exit_test = m.bin(body, Bin::Or, done, watchdog);
        m.terminate(body, Term::CondBr(exit_test, join, body));
        m.terminate(join, Term::Br(late));

        let x = m.cmp(late, pred::EQ, raw[0], zero);
        let y = m.cmp(late, pred::EQ, zero, raw[1]);
        let z = m.cmp(late, pred::IULT, max, raw[0]);
        let t = m.cmp(late, pred::IUGT, raw[1], max);
        let none = m.bin(late, Bin::Or, y, x);
        let too_many = m.bin(late, Bin::Or, z, t);
        let bad = m.bin(late, Bin::Or, none, too_many);
        let sanitized = raw.map(|v| m.select(late, bad, one, v));
        let checked = sanitized.map(|v| {
            let c = m.cmp(late, pred::IULT, v, max);
            m.select(late, c, v, max)
        });
        let op = m.i32(168);
        let call = id(m.call(late, counts, vec![op, checked[0], checked[1]])).unwrap();
        m.call(late, output, vec![one, checked[0], checked[1]]);
        m.terminate(late, Term::Ret);
        Fixture {
            m,
            raw,
            checked,
            call,
            exit_test,
            counter,
            helper: sanitized[0],
        }
    }

    fn eval(m: &Module, v: V, raw: [V; 2], input: [u32; 2]) -> u32 {
        if v == raw[0] {
            return input[0];
        }
        if v == raw[1] {
            return input[1];
        }
        if let Some(k) = m.int_value(v) {
            return k as u32;
        }
        let e = |x| eval(m, x, raw, input);
        match *m.op_of(v).unwrap() {
            Op::Bin(Bin::Sub, a, b) => e(a).wrapping_sub(e(b)),
            Op::Bin(Bin::Or, a, b) => e(a) | e(b),
            Op::Cmp(pred::IUGE, a, b) => u32::from(e(a) >= e(b)),
            Op::Select(c, a, b) => {
                if e(c) != 0 {
                    e(a)
                } else {
                    e(b)
                }
            }
            _ => panic!("unexpected check"),
        }
    }

    #[test]
    fn early_counts_both_sites_agree_for_full_range_and_wrapping_edges() {
        let Fixture {
            mut m,
            call,
            raw,
            checked,
            ..
        } = fixture(false);
        let original: usize = m.blocks.iter().map(|b| b.body.len()).sum();
        let trial = try_early(&mut m).unwrap();
        assert!(trial.kept && trial.compact && trial.loops == 1, "{trial:?}");
        assert_eq!(m.blocks[0].body.last(), Some(&call));
        assert_eq!(
            m.blocks.iter().map(|b| b.body.len()).sum::<usize>(),
            original - 1
        );
        let Op::Call(_, args) = &m.insts[call as usize].op else {
            unreachable!()
        };
        let cases = (0..=256).chain([0x7fff_ffff, 0x8000_0000, 0xffff_ff80, u32::MAX]);
        for v in cases.clone() {
            for p in cases.clone() {
                let input = [v, p];
                let valid = input.iter().all(|x| (1..=128).contains(x));
                let expected = if valid { input } else { [1, 1] };
                let read = |x| eval(&m, x, raw, input);
                assert_eq!([args[1], args[2]].map(read), expected);
                assert_eq!(checked.map(read), expected);
            }
        }
    }

    #[test]
    fn early_counts_proven_seven_bit_fields_only_move_the_add_and_call() {
        let Fixture {
            mut m, call, raw, ..
        } = fixture(true);
        let old = m.blocks[0].body.clone();
        let trial = try_early(&mut m).unwrap();
        assert!(trial.kept && !trial.compact, "{trial:?}");
        assert!(m.blocks[0].body.starts_with(&old));
        assert_eq!(m.blocks[0].body[old.len()..], [id(raw[1]).unwrap(), call]);
        assert!(m.blocks[2].body.is_empty());
        let Op::Call(_, args) = &m.insts[call as usize].op else {
            unreachable!()
        };
        assert_eq!(args[1..], raw);
    }

    #[test]
    fn early_counts_rolls_back_when_first_block_is_under_pressure() {
        let Fixture { mut m, raw, .. } = fixture(false);
        // Keep a large set alive only on the edge which skips the loop.
        // Moving the count here creates a higher transient peak.
        let through = m.new_block();
        let bridge = m.new_block();
        let Some(Term::CondBr(cond, yes, join)) = m.term(0) else {
            unreachable!()
        };
        m.terminate(0, Term::CondBr(cond, yes, through));
        let zero = m.i32(0);
        let mut acc = zero;
        for n in 0..80 {
            let k = m.i32(n);
            let x = m.bin(0, Bin::Add, k, raw[0]);
            acc = m.bin(through, Bin::Xor, acc, x);
        }
        let test = m.cmp(through, pred::EQ, acc, zero);
        m.terminate(through, Term::CondBr(test, join, bridge));
        m.terminate(bridge, Term::Br(join));
        let snapshot = |m: &Module| format!("{:?}{:?}{:?}", m.blocks, m.insts, m.consts);
        let original = snapshot(&m);
        let trial = try_early(&mut m).unwrap();
        assert!(!trial.kept && trial.after > trial.before, "{trial:?}");
        assert_eq!(snapshot(&m), original);
    }

    #[test]
    fn early_counts_rejects_bypass_nontermination_effects_and_escaped_values() {
        for case in 0..7 {
            let Fixture {
                mut m,
                call,
                raw,
                exit_test,
                counter,
                helper,
                ..
            } = fixture(case == 6);
            match case {
                0 => m.terminate(1, Term::Ret),
                1 => m.terminate(1, Term::CondBr(exit_test, 1, 2)),
                2 => {
                    let Op::Phi(inc) = m.op_of(counter).unwrap() else {
                        unreachable!()
                    };
                    let next = inc[1];
                    let one = m.i32(1);
                    m.set_phi(counter, vec![(one, 0), next]);
                }
                3 => {
                    let n = *m.blocks[3].body.last().unwrap();
                    let Op::Call(f, _) = m.insts[n as usize].op else {
                        unreachable!()
                    };
                    m.call(1, V::Func(f), vec![raw[0]; 3]);
                }
                4 => {
                    let n = *m.blocks[3].body.last().unwrap();
                    let Op::Call(_, args) = &mut m.insts[n as usize].op else {
                        unreachable!()
                    };
                    args[1] = helper;
                }
                5 => {
                    let Op::Call(_, args) = &mut m.insts[call as usize].op else {
                        unreachable!()
                    };
                    args[2] = raw[1];
                }
                6 => {
                    let x = plus_one(&m, raw[1]).unwrap();
                    let mask = m.i32(255);
                    let Op::Bin(_, _, k) = &mut m.insts[id(x).unwrap() as usize].op else {
                        unreachable!()
                    };
                    *k = mask;
                }
                _ => unreachable!(),
            }
            let snapshot = |m: &Module| format!("{:?}{:?}", m.blocks, m.insts);
            let original = snapshot(&m);
            assert!(try_early(&mut m).is_none(), "case {case}");
            assert_eq!(snapshot(&m), original);
        }
    }
}
