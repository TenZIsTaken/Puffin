//! Late, optional reuse of a nearby immutable draw-table DWORD. The pressure
//! profiles deliberately rematerialize address arithmetic. Never intern those
//! arithmetic instructions across blocks or speculate another descriptor read.
use super::{
    Attr, Bin, Const, MdDef, Module, Op, SLOT_TABLES, Term, Tree, USER_DATA_SPACE, V,
    for_each_operand, map_operands,
};
use std::sync::OnceLock;

#[cfg(test)]
mod tests;

pub(super) fn run(m: &mut Module) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var("LARP_TABLE_FORWARD").as_deref() == Ok("1")) {
        return;
    }
    let _trial = forward(m);
    #[cfg(test)]
    if let Some(t) = _trial {
        let hash = crate::emit::by_hash::current_hash();
        eprintln!(
            "table forward hash={hash:016x} pairs={} peak={} candidate={} kept={}",
            t.pairs, t.before, t.after, t.kept
        );
    }
}

const MAX_SITES: usize = 128;
const MAX_PAIRS: usize = 16;
const SPAN: usize = 256;
const LOCAL_USERS: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    handle: V,
    // Identity of the actual b0 extract includes its row (and any USER_ZERO
    // adjustment) and component. Never treat the adjustment as a literal.
    source: V,
    displacement: u32,
    clamped: bool,
}

struct Site {
    key: Key,
    // Innermost use first. Stop deleting at the first shared helper.
    address: Vec<u32>,
    block: usize,
    pos: usize,
    rank: usize,
    ordinal: usize,
    raw: u32,
    scalar: u32,
}

fn literal(m: &Module, x: V) -> Option<u32> {
    let (32, n) = m.int_k(x)? else { return None };
    u32::try_from(n).ok()
}

fn add_literal(m: &Module, x: V) -> Option<(V, u32)> {
    let &Op::Bin(Bin::Add, a, b) = m.op_of(x)? else {
        return None;
    };
    match (literal(m, a), literal(m, b)) {
        (Some(k), None) => Some((b, k)),
        (None, Some(k)) => Some((a, k)),
        _ => None,
    }
}

fn user_row(m: &Module, x: V) -> Option<V> {
    let &Op::Extract(row, 0..=3) = m.op_of(x)? else {
        return None;
    };
    let &[opcode, handle, index] = m.call_args(row, "dx.op.cbufferLoadLegacy.i32")? else {
        return None;
    };
    (literal(m, opcode) == Some(59)
        && m.int_bits(m.type_of(x)) == Some(32)
        && m.singleton_binding(handle) == Some((0, u64::from(USER_DATA_SPACE), 2)))
    .then_some(index)
}

fn index(m: &Module, v: V) -> Option<u32> {
    let V::Inst(i) = v else { return None };
    (m.int_bits(m.type_of(v)) == Some(32)).then_some(i)
}

// Match only the lowering of a fixed entry. Both shifts and every constant
// are exact, so equality holds for all source bits, including wrapping adds.
// There is no equivalence between guarded and unguarded addresses.
fn address(m: &Module, raw: u32) -> Option<(Key, Vec<u32>)> {
    let (f, args, bound) = m.raw_srv_load(raw)?;
    let &[code, handle, mut at, unused, mask, align] = args else {
        return None;
    };
    if m.funcs[f as usize].name != "dx.op.rawBufferLoad.i32"
        || m.funcs[f as usize].attr != Some(Attr::ReadOnly)
        || literal(m, code) != Some(139)
        || !m.undef_value(unused)
        || m.int_bits(m.type_of(unused)) != Some(32)
        || m.int_k(mask) != Some((8, 1))
        || literal(m, align) != Some(4)
        || !m.is_host_table_read(raw)
        || m.host_table_slot(handle) != Some(SLOT_TABLES)
    {
        return None;
    }
    let &[annotation, _, V::Const(props)] = m.call_args(handle, "dx.op.annotateHandle")? else {
        return None;
    };
    let Const::Aggregate(words) = &m.consts[props as usize].1 else {
        return None;
    };
    let &[create, _, slot, _] = m.call_args(bound, "dx.op.createHandleFromBinding")? else {
        return None;
    };
    if literal(m, annotation) != Some(216)
        || words.len() != 2
        || literal(m, V::Const(words[1])) != Some(0)
        || literal(m, create) != Some(217)
        || literal(m, slot) != Some(u32::from(SLOT_TABLES))
    {
        return None;
    }

    let mut path = Vec::with_capacity(4);
    let mut clamped = false;
    if let Some(&Op::Call(f, ref args)) = m.op_of(at) {
        let &[op, input, limit] = args.as_slice() else {
            return None;
        };
        if m.funcs[f as usize].name != "dx.op.binary.i32"
            || m.funcs[f as usize].attr != Some(Attr::ReadNone)
            || literal(m, op) != Some(40)
            || literal(m, limit) != Some(0x7fff_ffc0)
        {
            return None;
        }
        clamped = true;
        path.push(index(m, at)?);
        at = input;
    }
    let mut displacement = 0;
    if let Some((base, k)) = add_literal(m, at) {
        if k == 0 || k % 4 != 0 || k >= 0x10_0000 {
            return None;
        }
        path.push(index(m, at)?);
        displacement = k;
        at = base;
    }
    let &Op::Bin(Bin::Shl, shr, two) = m.op_of(at)? else {
        return None;
    };
    let &Op::Bin(Bin::LShr, source, five) = m.op_of(shr)? else {
        return None;
    };
    if literal(m, two) != Some(2) || literal(m, five) != Some(5) {
        return None;
    }
    path.push(index(m, at)?);
    path.push(index(m, shr)?);
    let row = user_row(m, source)?;
    if literal(m, row).is_none() {
        let input = add_literal(m, row).map_or(row, |(input, _)| input);
        literal(m, user_row(m, input)?)?;
    }
    Some((
        Key {
            handle,
            source,
            displacement,
            clamped,
        },
        path,
    ))
}

// A reverse-postorder interval for each back edge conservatively excludes
// entire loops, including nested loops. Don't extend a value across any of
// these intervals. Refuse irreducible CFGs and leave room for convergence
// in the 16-round liveness solver.
fn protected(tree: &Tree) -> Option<Vec<bool>> {
    let mut rank = vec![usize::MAX; tree.preds.len()];
    let mut loops = vec![false; rank.len()];
    let mut edges = 0;
    for (n, &b) in tree.order.iter().enumerate() {
        rank[b] = n;
    }
    for &head in &tree.order {
        for &tail in &tree.preds[head] {
            if rank[tail] < rank[head] {
                continue;
            }
            edges += 1;
            if edges > 14 || !Module::dominates(&tree.idom, head, tail) {
                return None;
            }
            for &b in &tree.order[rank[head]..=rank[tail]] {
                loops[b] = true;
            }
        }
    }
    Some(loops)
}

fn uses(m: &Module) -> Vec<usize> {
    let mut n = vec![0; m.insts.len()];
    let mut mark = |v| {
        if let V::Inst(i) = v {
            n[i as usize] += 1;
        }
    };
    for block in &m.blocks {
        for &id in block.phis.iter().chain(&block.body) {
            for_each_operand(&m.insts[id as usize].op, &mut mark);
        }
        if let Some(Term::CondBr(c, _, _)) = block.term {
            mark(c);
        }
    }
    for md in &m.mds {
        if let MdDef::Value(_, v) = md {
            mark(*v);
        }
    }
    n
}

fn local<'a>(m: &'a Module, site: &Site) -> &'a [u32] {
    let tail = &m.blocks[site.block].body[site.pos + 2..];
    &tail[..tail.len().min(LOCAL_USERS)]
}

fn plan(m: &Module, tree: &Tree, loops: &[bool], counts: &[usize]) -> Option<Vec<(u32, Site)>> {
    let mut seen = Vec::<Site>::new();
    let mut edits = Vec::new();
    let mut total = 0;
    let mut ordinal = 0;
    let mut counts_calls = 0;
    for (rank, &b) in tree.order.iter().enumerate() {
        let body = &m.blocks[b].body;
        if loops[b] {
            seen.clear();
        }
        for (pos, &raw) in body.iter().enumerate() {
            ordinal += 1;
            if let Some(args) = m.call_args(V::Inst(raw), "dx.op.setMeshOutputCounts") {
                if args.len() != 3 || literal(m, args[0]) != Some(168) {
                    return None;
                }
                counts_calls += 1;
            }
            if loops[b] || counts[raw as usize] != 1 || edits.len() == MAX_PAIRS {
                continue;
            }
            let Some(&scalar) = body.get(pos + 1) else {
                continue;
            };
            if !matches!(m.insts[scalar as usize].op, Op::Extract(V::Inst(i), 0) if i == raw)
                || m.int_bits(m.insts[scalar as usize].ty) != Some(32)
                || counts[scalar as usize] == 0
            {
                continue;
            }
            let Some((key, address)) = address(m, raw) else {
                continue;
            };
            total += 1;
            if total > MAX_SITES {
                return None;
            }
            let site = Site {
                key,
                address,
                block: b,
                pos,
                rank,
                ordinal,
                raw,
                scalar,
            };
            let mut n = 0;
            for &user in local(m, &site) {
                for_each_operand(&m.insts[user as usize].op, |x| {
                    n += usize::from(x == V::Inst(scalar))
                });
            }
            // The replacement is an existing scalar, never a raw tuple.
            // Requiring local uses excludes branch/phi and metadata rewrites.
            if n == counts[scalar as usize]
                && let Some(prev) = seen.iter().rev().find(|prev| {
                    prev.key == key
                        && ordinal - prev.ordinal <= SPAN
                        && rank - prev.rank <= 12
                        && Module::dominates(&tree.idom, prev.block, b)
                })
            {
                edits.push((prev.scalar, site));
                // Disjoint read pairs. Never forward from a removed read.
                seen.clear();
            } else {
                seen.push(site);
            }
        }
    }
    (counts_calls == 1 && !edits.is_empty()).then_some(edits)
}

#[cfg_attr(not(test), allow(dead_code))]
struct Trial {
    pairs: usize,
    before: usize,
    after: usize,
    kept: bool,
}

fn forward(m: &mut Module) -> Option<Trial> {
    if m.pixel_stage
        || m.blocks.is_empty()
        || !m
            .funcs
            .iter()
            .any(|f| f.name == "dx.op.setMeshOutputCounts")
        || m.blocks.len() > 768
        || m.insts.len() > 131_072
        || m.blocks
            .iter()
            .map(|b| b.phis.len() + b.body.len())
            .sum::<usize>()
            > 32_768
    {
        return None;
    }
    let tree = m.dominator_tree();
    let loops = protected(&tree)?;
    let mut counts = uses(m);
    let edits = plan(m, &tree, &loops, &counts)?;
    let (_, width, input, output, peaks, before) = m.compute_liveness_info(&tree);
    let mut removed = vec![false; m.insts.len()];
    let mut undo = Vec::new();
    for (source, site) in &edits {
        removed[site.raw as usize] = true;
        removed[site.scalar as usize] = true;
        // Only a linear chain of matched shifts, add and clamp can die here.
        // Shared helpers survive, as do the original source load and b0 word.
        for &id in &site.address {
            counts[id as usize] -= 1;
            if counts[id as usize] != 0 {
                break;
            }
            removed[id as usize] = true;
        }
        for pos in 0..local(m, site).len() {
            let user = local(m, site)[pos];
            let op = &mut m.insts[user as usize].op;
            let mut changed = false;
            for_each_operand(op, |v| changed |= v == V::Inst(site.scalar));
            if changed {
                undo.push((user, op.clone()));
                map_operands(op, |x| {
                    if x == V::Inst(site.scalar) {
                        V::Inst(*source)
                    } else {
                        x
                    }
                });
            }
        }
    }
    let mut bodies = Vec::new();
    for (b, blk) in m.blocks.iter_mut().enumerate() {
        if blk.body.iter().any(|&i| removed[i as usize]) {
            bodies.push((b, blk.body.clone()));
            blk.body.retain(|&i| !removed[i as usize]);
        }
    }
    // One joint trial on the actual post-rematerialization schedule. No
    // re-running CSE, DCE, reassociation, hoisting or register splitting.
    let (_, w, ins, outs, new_peaks, after) = m.compute_liveness_info(&tree);
    let live = |values: &[u64], width: usize, b: usize| {
        values[width * b..width * (b + 1)]
            .iter()
            .map(|v| v.count_ones())
            .sum::<u32>()
    };
    let kept = after <= before
        && tree.order.iter().all(|&b| {
            if loops[b] {
                new_peaks[b] <= peaks[b]
                    && live(&ins, w, b) <= live(&input, width, b)
                    && live(&outs, w, b) <= live(&output, width, b)
            } else {
                new_peaks[b] <= peaks[b] + 1
            }
        });
    if !kept {
        for (id, op) in undo.into_iter().rev() {
            m.insts[id as usize].op = op;
        }
        for (b, body) in bodies {
            m.blocks[b].body = body;
        }
    }
    Some(Trial {
        pairs: edits.len(),
        before,
        after,
        kept,
    })
}
