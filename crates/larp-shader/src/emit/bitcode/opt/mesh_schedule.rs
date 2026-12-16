//! Optional, late mesh scheduling. No clones, reassociation, speculation or
//! changes to block boundaries. Compare the actual two schedules and keep the
//! old bodies whenever the estimated gain is small or harms a loop.

use super::{Bin, Effect, FxHashMap, Module, Op, Term, Tree, TypeDef, V, for_each_operand};
use std::sync::OnceLock;

#[cfg(test)]
thread_local! {
    pub(in crate::emit) static TEST_DISABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn run(m: &mut Module) {
    static MODE: OnceLock<Option<bool>> = OnceLock::new();
    let Some(report) = *MODE.get_or_init(|| match std::env::var("LARP_MESH_SCHEDULE").as_deref() {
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
    if m.pixel_stage
        || !m
            .funcs
            .iter()
            .any(|f| f.name == "dx.op.setMeshOutputCounts")
    {
        return;
    }
    let result = schedule(m);
    if report {
        let hash = crate::emit::by_hash::current_hash();
        if let Some(t) = result {
            eprintln!(
                "mesh schedule hash={hash:016x} peak={} candidate={} loops={} moved={} kept={}",
                t.before, t.after, t.back_edges, t.moved, t.kept
            );
        } else {
            eprintln!("mesh schedule hash={hash:016x} declined");
        }
    }
}

#[derive(Debug)]
struct Trial {
    before: usize,
    after: usize,
    back_edges: usize,
    moved: usize,
    kept: bool,
}

fn arithmetic(m: &Module, effects: &[Effect], id: u32) -> bool {
    let i = &m.insts[id as usize];
    if !matches!(
        m.types[i.ty.0 as usize],
        TypeDef::Int(1 | 32) | TypeDef::Float
    ) || m.class(effects, id) != Effect::Pure
    {
        return false;
    }
    // Even a read-only operation classified as pure (including accesses to
    // the host tables) stays put. In particular don't move a derivative,
    // group, wave or quad operation, or anything that produces a handle.
    match &i.op {
        Op::Bin(Bin::UDiv | Bin::SDiv | Bin::URem, ..) => false,
        Op::Bin(..) | Op::Cmp(..) | Op::Select(..) | Op::Cast(..) => true,
        Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
            "dx.op.unary.f32" | "dx.op.unary.i32" => args
                .first()
                .and_then(|&v| m.int_value(v))
                .is_some_and(|op| !matches!(op, 83..=86)),
            "dx.op.binary.f32"
            | "dx.op.binary.i32"
            | "dx.op.tertiary.i32"
            | "dx.op.tertiary.f32"
            | "dx.op.legacyF16ToF32"
            | "dx.op.legacyF32ToF16" => true,
            _ => false,
        },
        _ => false,
    }
}

struct Loops {
    // Deepest natural loop containing each block. None outside a loop.
    inner: Vec<Option<usize>>,
    tails: Vec<usize>,
}

impl Loops {
    fn new(tree: &Tree) -> Option<Self> {
        let mut rank = vec![usize::MAX; tree.preds.len()];
        for (n, &b) in tree.order.iter().enumerate() {
            rank[b] = n;
        }
        let mut inner = vec![None; rank.len()];
        let mut tails = Vec::new();
        let mut visited = vec![usize::MAX; rank.len()];
        for &head in &tree.order {
            for &tail in &tree.preds[head] {
                if rank[tail] < rank[head] {
                    continue;
                }
                // Reject irreducible control flow. Bound the number of
                // reverse-order edges in a simple path so the 16 rounds in
                // compute_liveness_info cover propagation and convergence.
                if !Module::dominates(&tree.idom, head, tail) || tails.len() >= 14 {
                    return None;
                }
                tails.push(tail);
                let mut pending = vec![tail];
                while let Some(b) = pending.pop() {
                    if visited[b] == head {
                        continue;
                    }
                    visited[b] = head;
                    if inner[b].is_none_or(|old: usize| tree.depth[head] > tree.depth[old]) {
                        inner[b] = Some(head);
                    }
                    if b != head {
                        pending.extend_from_slice(&tree.preds[b]);
                    }
                }
            }
        }
        Some(Self { inner, tails })
    }

    fn target(&self, tree: &Tree, from: usize, mut to: usize) -> usize {
        // 'from' dominates 'to'. If a loop header containing 'to' doesn't
        // dominate 'from', stop outside it. A sibling loop at equal nesting
        // depth must be excluded too.
        while let Some(h) = self.inner[to] {
            if Module::dominates(&tree.idom, h, from) {
                break;
            }
            to = tree.idom[h];
        }
        to
    }
}

fn note_use(tree: &Tree, uses: &mut [Option<usize>], value: V, at: usize) {
    if let V::Inst(id) = value {
        let site = &mut uses[id as usize];
        *site = Some(site.map_or(at, |prev| tree.common(prev, at)));
    }
}

fn schedule(m: &mut Module) -> Option<Trial> {
    let tree = m.dominator_tree();
    let loops = Loops::new(&tree)?;
    let mut uses = vec![None; m.insts.len()];
    let mut count_calls = 0;
    // Use phi values at their source edge. Branch conditions stay live at
    // the terminator. Body consumers are visited below at their NEW sites.
    for &b in &tree.order {
        let block = &m.blocks[b];
        for &id in &block.phis {
            let Op::Phi(incoming) = &m.insts[id as usize].op else {
                return None;
            };
            for &(v, from) in incoming {
                if !tree.preds[b].contains(&from) {
                    return None;
                }
                note_use(&tree, &mut uses, v, from);
            }
        }
        if let Term::CondBr(v, _, _) = block.term? {
            note_use(&tree, &mut uses, v, b);
        }
        for &id in &block.body {
            if let Op::Call(f, _) = &m.insts[id as usize].op
                && m.funcs[*f as usize].name == "dx.op.setMeshOutputCounts"
            {
                count_calls += 1;
            }
        }
    }
    if count_calls != 1 {
        return None;
    }
    let (index, words, live_in, live_out, peaks, before) = m.compute_liveness_info(&tree);
    let mut trial = Trial {
        before,
        after: before,
        back_edges: loops.tails.len(),
        moved: 0,
        kept: false,
    };
    if before < 80 {
        return Some(trial);
    }

    let effects = m.effects();
    let mut extra = FxHashMap::default();
    let mut candidate = vec![Vec::new(); m.blocks.len()];
    for &b in tree.order.iter().rev() {
        for &id in m.blocks[b].body.iter().rev() {
            let op = &m.insts[id as usize].op;
            let mut to = b;
            if let Some(site) = uses[id as usize]
                && site != b
                && arithmetic(m, &effects, id)
            {
                if !Module::dominates(&tree.idom, b, site) {
                    return None;
                }
                let dst = loops.target(&tree, b, site);
                // Replacing a live result with several long-lived inputs
                // can increase pressure. Charge at most one extra input
                // per move and reassess the combined result below.
                let mut new = None;
                let mut ok = dst != b;
                for_each_operand(op, |v| {
                    if let V::Inst(u) = v {
                        let ci = index[u as usize];
                        let live = ci != u32::MAX
                            && live_in[dst * words + ci as usize / 64] & (1u64 << (ci & 63)) != 0;
                        if !live && !extra.contains_key(&(dst, u)) {
                            if new.is_some_and(|n| n != u) {
                                ok = false;
                            }
                            new = Some(u);
                        }
                    }
                });
                if ok {
                    if let Some(u) = new {
                        extra.insert((dst, u), ());
                    }
                    to = dst;
                    trial.moved += 1;
                }
            }
            candidate[to].push(id);
            for_each_operand(op, |v| note_use(&tree, &mut uses, v, to));
        }
    }
    if trial.moved == 0 {
        return Some(trial);
    }
    // Reverse dominator order followed by reversing each body puts a
    // producer before every moved user, after phis. Leave empty or
    // unreachable blocks outside the transaction.
    for &b in &tree.order {
        candidate[b].reverse();
        std::mem::swap(&mut m.blocks[b].body, &mut candidate[b]);
    }
    let (_, new_words, _, new_out, new_peaks, after) = m.compute_liveness_info(&tree);
    trial.after = after;
    let total = |peaks: &[usize]| tree.order.iter().map(|&b| peaks[b]).sum::<usize>();
    let edge = |data: &[u64], width: usize, b: usize| {
        data[b * width..(b + 1) * width]
            .iter()
            .map(|x| x.count_ones())
            .sum::<u32>()
    };
    trial.kept = after + 4 <= before
        && total(&new_peaks) <= total(&peaks)
        && loops
            .tails
            .iter()
            .all(|&b| edge(&new_out, new_words, b) <= edge(&live_out, words, b));
    if !trial.kept {
        for &b in &tree.order {
            std::mem::swap(&mut m.blocks[b].body, &mut candidate[b]);
        }
    }
    Some(trial)
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, pred};
    use super::*;

    fn id(v: V) -> u32 {
        let V::Inst(i) = v else { unreachable!() };
        i
    }

    fn bodies(m: &Module) -> Vec<Vec<u32>> {
        m.blocks.iter().map(|b| b.body.clone()).collect()
    }

    // Toy IR. Independent arithmetic for a late output is made before a
    // high pressure region. The load and wave operation must stay put.
    fn example(early: u32, late: u32, phi: bool) -> (Module, Vec<u32>, Vec<u32>) {
        let mut m = Module::default();
        let i = m.int(32);
        let void = m.void();
        let count_ty = m.func_ty(void, vec![i, i, i]);
        let counts = m.function(
            "dx.op.setMeshOutputCounts",
            count_ty,
            Some(Attr::NoUnwind),
            false,
        );
        let output = m.function("test.output", count_ty, Some(Attr::NoUnwind), false);
        let read_ty = m.func_ty(i, vec![i, i]);
        let raw = m.function("dx.op.bufferLoad.i32", read_ty, Some(Attr::ReadOnly), false);
        let wave = m.function(
            "dx.op.waveReadLaneFirst.i32",
            read_ty,
            Some(Attr::ReadOnly),
            false,
        );
        let main = m.func_ty(void, vec![]);
        m.function("main", main, None, true);
        let start = m.new_block();
        let left = m.new_block();
        let right = m.new_block();
        let end = m.new_block();
        let one = m.i32(1);
        let alloc = m.i32(168);
        let c = m.call(start, counts, vec![alloc, one, one]);
        let read = m.call(start, raw, vec![one, one]);
        let first = m.call(start, wave, vec![one, read]);
        let test = m.cmp(start, pred::EQ, first, one);
        let fixed = vec![id(c), id(read), id(first), id(test)];
        let mut movable = vec![];
        let mut later = vec![];
        for n in 0..late {
            let k = m.i32(n);
            let x = m.bin(start, Bin::Add, first, k);
            let y = m.bin(start, Bin::Xor, x, one);
            movable.extend([id(x), id(y)]);
            later.push(y);
        }
        let scratch = (0..early)
            .map(|n| {
                let k = m.i32(n);
                m.bin(start, Bin::Mul, k, read)
            })
            .collect::<Vec<_>>();
        for v in scratch {
            m.call(start, output, vec![one, v, one]);
        }
        m.terminate(start, Term::CondBr(test, left, right));
        for value in later {
            if phi {
                let join = m.phi(end, i);
                m.set_phi(join, vec![(value, left), (one, right)]);
                m.call(end, output, vec![one, join, one]);
            } else {
                m.call(left, output, vec![one, value, one]);
            }
        }
        m.terminate(left, Term::Br(end));
        m.terminate(right, Term::Br(end));
        m.terminate(end, Term::Ret);
        (m, fixed, movable)
    }

    #[test]
    fn mesh_schedule_sinks_a_chain_to_the_use_or_phi_edge() {
        for phi in [false, true] {
            let (mut m, fixed, moved) = example(88, 12, phi);
            let original = bodies(&m);
            let trial = schedule(&mut m).unwrap();
            assert!(trial.kept, "{trial:?}");
            assert_eq!(trial.moved, moved.len());
            assert!(trial.after + 4 <= trial.before);
            assert!(m.blocks[0].body.starts_with(&fixed));
            assert_eq!(
                m.blocks[0].body,
                original[0]
                    .iter()
                    .copied()
                    .filter(|id| !moved.contains(id))
                    .collect::<Vec<_>>()
            );
            assert!(m.blocks[1].body.starts_with(&moved));
            assert_eq!(m.blocks[1].body[moved.len()..], original[1]);
            assert_eq!(m.blocks[2].body, original[2]);
            assert_eq!(m.blocks[3].body, original[3]);
        }
    }

    #[test]
    fn mesh_schedule_rolls_back_small_gains_and_ignores_low_pressure() {
        for (early, late, tried) in [(88, 2, true), (50, 12, false)] {
            let (mut m, _, _) = example(early, late, false);
            let original = bodies(&m);
            let trial = schedule(&mut m).unwrap();
            assert!(!trial.kept, "{trial:?}");
            assert_eq!(trial.moved > 0, tried);
            assert_eq!(bodies(&m), original);
        }
    }

    #[test]
    fn mesh_schedule_requires_exactly_one_count_call() {
        for n in [0, 2] {
            let (mut m, _, _) = example(88, 12, false);
            let call = m.blocks[0].body.remove(0);
            if n == 2 {
                let duplicate = m.insts[call as usize].clone();
                let second = m.insts.len() as u32;
                m.insts.push(duplicate);
                m.blocks[0].body.extend([call, second]);
            }
            let original = bodies(&m);
            assert!(schedule(&mut m).is_none());
            assert_eq!(bodies(&m), original);
        }
    }

    #[test]
    fn mesh_schedule_does_not_enter_nested_or_sibling_loops() {
        let mut m = Module::default();
        for _ in 0..7 {
            m.new_block();
        }
        let cond = m.bool(true);
        m.terminate(0, Term::Br(1));
        m.terminate(1, Term::Br(2));
        m.terminate(2, Term::CondBr(cond, 2, 3));
        m.terminate(3, Term::CondBr(cond, 1, 4));
        m.terminate(4, Term::Br(5));
        m.terminate(5, Term::CondBr(cond, 5, 6));
        m.terminate(6, Term::Ret);
        let tree = m.dominator_tree();
        let loops = Loops::new(&tree).unwrap();
        assert_eq!(loops.tails.len(), 3);
        assert_eq!(loops.target(&tree, 0, 2), 0);
        assert_eq!(loops.target(&tree, 1, 2), 1);
        assert_eq!(loops.target(&tree, 1, 3), 3);
        assert_eq!(loops.target(&tree, 1, 5), 4);
        assert_eq!(loops.target(&tree, 2, 5), 4);
    }

    #[test]
    fn mesh_schedule_rejects_irreducible_cycles() {
        let mut m = Module::default();
        for _ in 0..4 {
            m.new_block();
        }
        let cond = m.bool(true);
        m.terminate(0, Term::CondBr(cond, 1, 2));
        m.terminate(1, Term::Br(2));
        m.terminate(2, Term::CondBr(cond, 1, 3));
        m.terminate(3, Term::Ret);
        assert!(Loops::new(&m.dominator_tree()).is_none());
    }
}
