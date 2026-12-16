//! Carry the remaining bytes of a loop's raw index word. For i=4q..4q+3
//! the entire address computation, including wrapping adds, clamp and bias,
//! receives identical operands. Keep the original read on i=4q only. The
//! other three trips shift the bits already fetched, never reading a byte
//! beyond the last demanded DWORD. A partial final word needs no epilogue.
//!
//! Reuse the redundant watchdog PHI slot for the carried bits, after
//! proving the watchdog and index identical. The 256 cap, independent
//! data exit, lane-local loop and every other memory access are retained.

use super::{
    Attr, Bin, Cast, Const, Effect, MdDef, Module, Op, Term, Tree, TypeDef, USER_DATA_SPACE, V,
    for_each_operand, pred, successors,
};
use crate::emit::lower;
use std::sync::OnceLock;

mod source;
#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    if !*ACTIVE.get_or_init(|| std::env::var("LARP_PACKED_CURSOR").as_deref() == Ok("1"))
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
        || crate::emit::by_hash::current_hash() != 0x4d13_d75c_51c8_ffca
    {
        return;
    }
    #[cfg(test)]
    if TEST_DISABLED.get() {
        return;
    }
    let _trial = transform(m, 4);
    #[cfg(test)]
    match _trial {
        Ok((before, after)) => eprintln!("packed cursor loops=4 peak={before} candidate={after}"),
        Err(e) => eprintln!("packed cursor declined {e}"),
    }
}

type Check<T> = Result<T, &'static str>;

fn id(v: V) -> Option<u32> {
    let V::Inst(i) = v else { return None };
    Some(i)
}

fn lit(m: &Module, v: V) -> Option<u32> {
    let (32, x) = m.int_k(v)? else { return None };
    u32::try_from(x).ok()
}

fn i32_value(m: &Module, v: V) -> bool {
    matches!(v, V::Const(_) | V::Inst(_)) && m.int_bits(m.type_of(v)) == Some(32)
}

// Check each SSA use on its actual edge, both before and after the split.
// This includes phi dependencies in unmodified successors.
fn valid(m: &Module, tree: &Tree) -> bool {
    let mut sites = vec![None; m.insts.len()];
    for &b in &tree.order {
        let block = &m.blocks[b];
        for (pos, &i) in block.phis.iter().chain(&block.body).enumerate() {
            if sites[i as usize].replace((b, pos)).is_some() {
                return false;
            }
        }
    }
    let available = |v, b, pos| {
        let V::Inst(i) = v else { return true };
        sites[i as usize].is_some_and(|(from, n)| {
            if from == b {
                n < pos
            } else {
                Module::dominates(&tree.idom, from, b)
            }
        })
    };
    for &b in &tree.order {
        let block = &m.blocks[b];
        for &p in &block.phis {
            let Op::Phi(edges) = &m.insts[p as usize].op else {
                return false;
            };
            if edges.len() != tree.preds[b].len()
                || edges.iter().enumerate().any(|(n, &(v, from))| {
                    !tree.preds[b].contains(&from)
                        || edges[..n].iter().any(|e| e.1 == from)
                        || !available(v, from, usize::MAX)
                })
            {
                return false;
            }
        }
        for (n, &i) in block.body.iter().enumerate() {
            let mut ok = true;
            for_each_operand(&m.insts[i as usize].op, |v| {
                ok &= available(v, b, n + block.phis.len())
            });
            if !ok {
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

struct Plan {
    head: usize,
    prefix: [u32; 17],
    clock: V,
    tick: u32,
    next: V,
    check: u32,
    cap: V,
    mask: V,
}

fn induction(m: &Module, head: usize, pre: usize, latch: usize, next: V) -> Option<V> {
    let &Op::Bin(Bin::Add, v, one) = m.op_of(next)? else {
        return None;
    };
    let Op::Phi(edges) = m.op_of(v)? else {
        return None;
    };
    (lit(m, one)? == 1
        && i32_value(m, next)
        && i32_value(m, v)
        && m.blocks[head].phis.contains(&id(v)?)
        && edges.len() == 2
        && edges.contains(&(next, latch))
        && edges
            .iter()
            .any(|&(k, from)| from == pre && lit(m, k) == Some(0)))
    .then_some(v)
}

// Reject nested or irreducible bodies, other exits and any intervening
// operation that can change, synchronize, or observe memory or active lanes.
fn body_ok(m: &Module, tree: &Tree, depth: &[u32], head: usize, latch: usize) -> bool {
    let mut member = vec![false; m.blocks.len()];
    let mut todo = vec![latch];
    while let Some(b) = todo.pop() {
        if std::mem::replace(&mut member[b], true) {
            continue;
        }
        if !Module::dominates(&tree.idom, head, b)
            || depth[b] != 1
            || m.whole_quad.contains(&b)
            || !source::loop_body(m, b)
        {
            return false;
        }
        if b != head {
            todo.extend_from_slice(&tree.preds[b]);
        }
    }
    member[head]
        && tree
            .order
            .iter()
            .all(|&b| !member[b] || b == latch || successors(m.term(b)).iter().all(|&s| member[s]))
}

fn plan(m: &Module, tree: &Tree, depth: &[u32], head: usize, uses: &[u32]) -> Option<Plan> {
    let &[a, b] = tree.preds[head].as_slice() else {
        return None;
    };
    let (pre, latch) = if Module::dominates(&tree.idom, head, a) {
        (b, a)
    } else {
        (a, b)
    };
    let Term::CondBr(stop, exit, back) = m.term(latch)? else {
        return None;
    };
    let Term::CondBr(_, yes, no) = m.term(head)? else {
        return None;
    };
    if head == latch
        || yes == no
        || depth[pre] != 0
        || depth[exit] != 0
        || !matches!(m.term(pre), Some(Term::Br(h)) if h == head)
        || !m.blocks[yes].phis.is_empty()
        || !m.blocks[no].phis.is_empty()
        || back != head
        || !body_ok(m, tree, depth, head, latch)
    {
        return None;
    }
    let &Op::Bin(Bin::Or, done, watchdog) = m.op_of(stop)? else {
        return None;
    };
    let &Op::Cmp(pred::EQ, next, end) = m.op_of(done)? else {
        return None;
    };
    let &Op::Cmp(pred::IUGE, tick, cap) = m.op_of(watchdog)? else {
        return None;
    };
    let index = induction(m, head, pre, latch, next)?;
    let clock = induction(m, head, pre, latch, tick)?;
    if clock == index
        || lit(m, cap)? != 256
        || !i32_value(m, end)
        || m.undef_value(end)
        || m.blocks[latch].body.as_slice()
            != [id(next)?, id(done)?, id(tick)?, id(watchdog)?, id(stop)?]
        || uses[id(clock)? as usize] != 1
        || uses[id(tick)? as usize] != 2
        || uses[id(next)? as usize] != 2
        || uses[id(index)? as usize] != 3
    {
        return None;
    }
    let prefix: [u32; 17] = m.blocks[head].body.get(..17)?.try_into().ok()?;
    let p = prefix.map(V::Inst);
    // The load tuple, bits and all intermediate address/shift values are
    // private to this prefix. Only the decoded byte may have other uses.
    for (n, &i) in prefix[..16].iter().enumerate() {
        if uses[i as usize] != if n == 4 { 2 } else { 1 } {
            return None;
        }
    }
    source::prefix(m, tree, pre, index, p)?;
    let bin = |v, op, lhs, rhs| matches!(m.op_of(v), Some(&Op::Bin(k, a, b)) if k == op && a == lhs && lit(m, b) == Some(rhs));
    let &Op::Bin(Bin::And, shifted, mask) = m.op_of(p[16])? else {
        return None;
    };
    if !p[10..].iter().all(|&v| i32_value(m, v))
        || !bin(p[11], Bin::And, index, 3)
        || !bin(p[12], Bin::Shl, p[11], 3)
        || !bin(p[13], Bin::Or, p[12], 0x80000)
        || !bin(p[14], Bin::And, p[13], 31)
        || !matches!(m.op_of(p[15]), Some(&Op::Bin(Bin::LShr, a, b)) if a == p[10] && b == p[14])
        || shifted != p[15]
        || lit(m, mask)? != 255
    {
        return None;
    }
    Some(Plan {
        head,
        prefix,
        clock,
        tick: id(tick)?,
        next,
        check: id(watchdog)?,
        cap,
        mask,
    })
}

impl Plan {
    fn apply(&self, m: &mut Module) {
        let h = self.head;
        let p = self.prefix.map(V::Inst);
        let fetch = m.new_block();
        let decode = m.new_block();
        let old = std::mem::take(&mut m.blocks[h].body);
        let old_term = m.blocks[h].term;
        m.blocks[h].body.push(self.prefix[11]);
        let zero = m.i32(0);
        let first = m.cmp(h, pred::EQ, p[11], zero);
        m.terminate(h, Term::CondBr(first, fetch, decode));
        m.blocks[fetch].body.extend_from_slice(&old[..11]);
        m.terminate(fetch, Term::Br(decode));

        let word = m.phi(decode, m.type_of(self.clock));
        m.set_phi(word, vec![(self.clock, h), (p[10], fetch)]);
        m.insts[self.prefix[16] as usize].op = Op::Bin(Bin::And, word, self.mask);
        m.blocks[decode].body.extend_from_slice(&old[16..]);
        m.blocks[decode].term = old_term;

        // The old clock initializer (0) is never consumed on the first
        // trip. All later latch visits carry the remaining high bytes.
        let eight = m.i32(8);
        m.insts[self.tick as usize].op = Op::Bin(Bin::LShr, word, eight);
        m.insts[self.check as usize].op = Op::Cmp(pred::IUGE, self.next, self.cap);
    }
}

fn tails(tree: &Tree) -> Option<Vec<(usize, usize)>> {
    let mut seen = vec![false; tree.preds.len()];
    let mut out = Vec::new();
    for &h in &tree.order {
        for &p in &tree.preds[h] {
            if !seen[p] {
                if out.len() >= 14 || !Module::dominates(&tree.idom, h, p) {
                    return None;
                }
                out.push((p, h));
            }
        }
        seen[h] = true;
    }
    Some(out)
}

fn transform(m: &mut Module, expected: usize) -> Check<(usize, usize)> {
    if m.pixel_stage
        || m.blocks.is_empty()
        || m.blocks.len() > 512
        || m.insts.len() > 131072
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return Err("module");
    }
    let tree = m.dominator_tree();
    let ends = tails(&tree).ok_or("loop budget")?;
    if !valid(m, &tree) || !source::immutable(m, &tree) {
        return Err("SSA or writes");
    }
    let depth = m.loop_depths(&tree);
    let uses = m.instruction_uses();
    let plans: Vec<_> = tree
        .order
        .iter()
        .filter_map(|&h| plan(m, &tree, &depth, h, &uses))
        .collect();
    if plans.is_empty() || plans.len() != expected {
        return Err("loop proofs");
    }
    // A single small pilot MS. Trial on a copy so refusal restores even
    // auxiliary maps, literal indices and all unused block state exactly.
    let mut trial = m.clone();
    for p in &plans {
        p.apply(&mut trial);
    }
    let new_tree = trial.dominator_tree();
    if new_tree.order.len() != tree.order.len() + 2 * plans.len()
        || tails(&new_tree).as_ref() != Some(&ends)
        || !valid(&trial, &new_tree)
    {
        return Err("changed backedges or SSA");
    }
    let strict = m.strict_fp_insts();
    let after_strict = trial.strict_fp_insts();
    if tree.order.iter().any(|&b| {
        m.blocks[b].body.iter().any(|&id| {
            let n = id as usize;
            m.types[m.insts[n].ty.0 as usize] == TypeDef::Float && strict[n] != after_strict[n]
        })
    }) {
        return Err("precision");
    }
    let (_, w, _, out, _, before) = m.compute_liveness_info(&tree);
    let (_, v, _, new_out, _, after) = trial.compute_liveness_info(&new_tree);
    let count = |bits: &[u64], width: usize, b: usize| {
        bits[b * width..(b + 1) * width]
            .iter()
            .map(|w| w.count_ones())
            .sum::<u32>()
    };
    if after > before
        || ends
            .iter()
            .any(|&(b, _)| count(&new_out, v, b) > count(&out, w, b))
    {
        return Err("register pressure");
    }
    *m = trial;
    Ok((before, after))
}
