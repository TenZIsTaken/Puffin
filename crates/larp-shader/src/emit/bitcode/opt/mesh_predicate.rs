//! Remove repeated EXEC tests already imposed by the two incoming
//! branches of a mesh lighting region. Each first loop also normalizes
//! the *same* three sample components on every trip. Once the guard is
//! proven, move just that arithmetic into its unconditional preheader.
//! No sampling, calls, PHIs, record addresses or loop control move.

use super::{Attr, Bin, MdDef, Module, Op, Term, Tree, TypeDef, V, pred};
use crate::emit::lower;
use std::sync::OnceLock;

mod defined;
#[cfg(test)]
mod tests;

pub(super) fn run(m: &mut Module) {
    static ACTIVE: OnceLock<bool> = OnceLock::new();
    if !*ACTIVE.get_or_init(|| std::env::var("LARP_MESH_PREDICATE").as_deref() == Ok("1"))
        || !cfg!(windows)
        || larp_core::host::on_wine()
        || !lower::host_nvidia()
        || lower::host_max_wave() != 32
        || !lower::host_uses_wave32()
        || crate::emit::by_hash::current_hash() != 0xadc5_c689_b055_2cc2
    {
        return;
    }
    let _applied = optimize(m);
    #[cfg(test)]
    eprintln!("mesh predicate adc5 applied={_applied}");
}

fn id(v: V) -> Option<u32> {
    let V::Inst(i) = v else { return None };
    Some(i)
}

fn bit(m: &Module, v: V) -> bool {
    matches!(v, V::Inst(_)) && m.int_bits(m.type_of(v)) == Some(1)
}

fn float(m: &Module, v: V) -> bool {
    matches!(m.types[m.type_of(v).0 as usize], TypeDef::Float)
}

fn branch(m: &Module, b: usize) -> Option<(V, usize, usize)> {
    let Term::CondBr(c, yes, no) = m.term(b)? else {
        return None;
    };
    (yes != no && bit(m, c)).then_some((c, yes, no))
}

fn jump(m: &Module, b: usize) -> Option<usize> {
    let Term::Br(to) = m.term(b)? else {
        return None;
    };
    Some(to)
}

struct Proof<'a> {
    m: &'a Module,
    tree: Tree,
    depth: Vec<u32>,
    uses: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Guards {
    p: V,
    x: V,
    r: V,
    k: V,
}

struct Edit {
    block: usize,
    erase: Vec<u32>,
    // Existing select, old condition, replacement condition.
    replace: Vec<(u32, V, V)>,
    pre: usize,
    hoist: Vec<u32>,
}

impl<'a> Proof<'a> {
    fn new(m: &'a Module) -> Self {
        let tree = m.dominator_tree();
        let depth = m.loop_depths(&tree);
        let uses = m.instruction_uses();
        Self {
            m,
            tree,
            depth,
            uses,
        }
    }

    fn dominates(&self, a: usize, b: usize) -> bool {
        Module::dominates(&self.tree.idom, a, b)
    }

    fn guards(&self, outer: usize) -> Option<(Guards, usize, usize)> {
        let m = self.m;
        let (out, _, inner) = branch(m, outer)?;
        let &Op::Select(q, masked, yes) = m.op_of(out)? else {
            return None;
        };
        let &Op::Select(p, no, x) = m.op_of(masked)? else {
            return None;
        };
        let (inside, skip, enter) = branch(m, inner)?;
        let &Op::Select(r, off, k) = m.op_of(inside)? else {
            return None;
        };
        // Only the false edges reach the corresponding regions. On the
        // outer one, select(Q,select(P,false,X),true) == false implies
        // P || !X. The inner false edge gives R || !K. P and R must
        // themselves have been defined on these paths. The old inner
        // expression does not demand K when R is true, just like the
        // branch. Unlike a select, OR consumes X even if P is true.
        // Require a dominating unmasked consumption of that same X so
        // a poison operand cannot be hidden by the rewrite.
        if self.tree.preds[inner] != [outer]
            || self.tree.preds[enter] != [inner]
            || [outer, inner, enter].iter().any(|&b| self.depth[b] != 0)
            || m.int_k(yes)? != (1, 1)
            || m.int_k(no)? != (1, 0)
            || m.int_k(off)? != (1, 0)
            || ![q, masked, p, x, r, k].into_iter().all(|v| bit(m, v))
            || !matches!(m.op_of(q)?, Op::Cmp(pred::OEQ, ..))
            || !matches!(m.op_of(p)?, Op::Cmp(pred::EQ, ..))
            || !matches!(m.op_of(r)?, Op::Cmp(pred::OGT, ..))
            || !matches!(m.op_of(k)?, Op::Cmp(pred::EQ, ..))
            || !self.tree.order.iter().any(|&b| {
                self.depth[b] == 0
                    && b != outer
                    && self.dominates(b, outer)
                    && matches!(branch(m, b).and_then(|(c, _, _)| m.op_of(c)),
                        Some(&Op::Bin(Bin::Or | Bin::And, a, b)) if a == x || b == x)
            })
        {
            return None;
        }
        defined::inputs(m, [p, x, r, k])?;
        Some((Guards { p, x, r, k }, skip, enter))
    }

    fn gate(&self, b: usize, g: Guards, fanout: u32) -> Option<Edit> {
        let m = self.m;
        let mut gates = m.blocks[b].body.windows(2).filter(|pair| {
            let (inv, or) = (V::Inst(pair[0]), V::Inst(pair[1]));
            matches!(m.op_of(inv), Some(&Op::Bin(Bin::Xor, x, one))
                if x == g.x && m.int_k(one) == Some((1, 1)))
                && matches!(m.op_of(or), Some(&Op::Bin(Bin::Or, p, v)) if p == g.p && v == inv)
        });
        let pair = gates.next()?;
        if gates.next().is_some()
            || self.uses[pair[0] as usize] != 1
            || self.uses[pair[1] as usize] != fanout
            || pair.iter().any(|&i| !bit(m, V::Inst(i)))
        {
            return None;
        }
        Some(Edit {
            block: b,
            erase: pair.to_vec(),
            replace: Vec::new(),
            pre: b,
            hoist: Vec::new(),
        })
    }

    fn vector(&self, pre: usize, b: usize, g: Guards) -> Option<Edit> {
        let m = self.m;
        let mut edit = self.gate(b, g, 2)?;
        let or = V::Inst(edit.erase[1]);
        let body = &m.blocks[b].body;
        let start = body.iter().position(|&i| V::Inst(i) == or)? + 1;
        let &[a, r, gate] = body.get(start..start + 3)? else {
            return None;
        };
        let &Op::Select(k, off, v) = m.op_of(V::Inst(a))? else {
            return None;
        };
        let &Op::Select(test, pass, fail) = m.op_of(V::Inst(r))? else {
            return None;
        };
        let &Op::Bin(Bin::And, ok, guard) = m.op_of(V::Inst(gate))? else {
            return None;
        };
        if (k, m.int_k(off)?, v) != (g.k, (1, 0), or)
            || (test, pass, fail) != (g.r, or, V::Inst(a))
            || guard != V::Inst(r)
            || self.uses[a as usize] != 1
            || self.uses[r as usize] != 1
            || self.uses[gate as usize] != 3
            || ![V::Inst(a), V::Inst(r), V::Inst(gate), ok]
                .into_iter()
                .all(|v| bit(m, v))
            || !matches!(m.op_of(ok)?, Op::Cmp(pred::OLT, ..))
            || !m.blocks[pre].body.contains(&id(ok)?)
        {
            return None;
        }
        edit.erase.extend([a, r, gate]);
        edit.pre = pre;
        // Matched preheader data only. Keep the exact legacy zero
        // product checks when present, including their operand order.
        let mut at = start + 3;
        let mut inputs = None;
        for lane in 0..3 {
            let mul = V::Inst(*body.get(at)?);
            let &Op::Bin(Bin::Mul | Bin::ExactMul, scale, component) = m.op_of(mul)? else {
                return None;
            };
            let &Op::Extract(row, index) = m.op_of(component)? else {
                return None;
            };
            let &[rsqrt, _] = m.call_args(scale, "dx.op.unary.f32")? else {
                return None;
            };
            let &[sample, _, _, u, v, ..] = m.call_args(row, "dx.op.sampleLevel.f32")? else {
                return None;
            };
            if index != lane
                || m.int_k(rsqrt)? != (32, 25)
                || m.int_k(sample)? != (32, 62)
                || m.undef_value(u)
                || m.undef_value(v)
                || ![mul, component, scale].into_iter().all(|v| float(m, v))
                || !m.blocks[pre].body.contains(&id(scale)?)
                || !m.blocks[pre].body.contains(&id(component)?)
                || !m.blocks[pre].body.contains(&id(row)?)
            {
                return None;
            }
            at += 1;
            let cmp = V::Inst(*body.get(at)?);
            let mut product = mul;
            if let &Op::Cmp(pred::OEQ, lhs, rhs) = m.op_of(cmp)? {
                product = V::Inst(*body.get(at + 1)?);
                let &Op::Select(cond, zero, other) = m.op_of(product)? else {
                    return None;
                };
                if lhs != component
                    || m.f32_value(rhs)?.to_bits() != 0
                    || cond != cmp
                    || other != mul
                    || m.f32_value(zero)?.to_bits() != 0
                {
                    return None;
                }
                at += 2;
            }
            let signature = (row, scale, product != mul);
            if *inputs.get_or_insert(signature) != signature {
                return None;
            }
            let select = *body.get(at)?;
            let &Op::Select(cond, value, zero) = m.op_of(V::Inst(select))? else {
                return None;
            };
            if cond != V::Inst(gate) || value != product || m.f32_value(zero)?.to_bits() != 0 {
                return None;
            }
            edit.replace.push((select, cond, ok));
            at += 1;
        }
        edit.hoist.extend_from_slice(&body[start + 3..at]);
        Some(edit)
    }

    fn arm(&self, b: usize, g: Guards, expected: u32) -> Option<Edit> {
        let m = self.m;
        let mut edit = self.gate(b, g, expected)?;
        let or = V::Inst(edit.erase[1]);
        let body = &m.blocks[b].body;
        for &i in body {
            let &Op::Bin(Bin::And, cmp, mask) = m.op_of(V::Inst(i))? else {
                continue;
            };
            if mask != or {
                continue;
            }
            if !bit(m, cmp)
                || !bit(m, V::Inst(i))
                || self.uses[i as usize] != 1
                || !matches!(m.op_of(cmp)?, Op::Cmp(pred::OLT | pred::OGT, ..))
                || !body.contains(&id(cmp)?)
            {
                return None;
            }
            let &select = body.iter().find(|&&s| {
                matches!(m.op_of(V::Inst(s)),
                Some(&Op::Select(cond, _, _)) if cond == V::Inst(i))
            })?;
            edit.erase.push(i);
            edit.replace.push((select, V::Inst(i), cmp));
        }
        (edit.replace.len() == expected as usize).then_some(edit)
    }

    fn region(&self, outer: usize) -> Option<[Edit; 4]> {
        let m = self.m;
        let (g, skip, enter) = self.guards(outer)?;
        let (_, _, pre) = branch(m, enter)?;
        let single = jump(m, pre)?;
        let (_, _, back) = branch(m, single)?;
        let (_, _, second) = branch(m, jump(m, skip)?)?;
        let (_, _, start) = branch(m, second)?;
        let head = jump(m, start)?;
        let (_, fork, xy) = branch(m, head)?;
        let (_, none, xyz) = branch(m, fork)?;
        let latch = jump(m, xy)?;
        let (_, _, repeat) = branch(m, latch)?;
        // The writer may fold an empty latch. Accept either spelling.
        let returns = |to, head| to == head || jump(m, to) == Some(head);
        if !returns(back, single)
            || !returns(repeat, head)
            || jump(m, none)? != latch
            || jump(m, xyz)? != latch
            || self.depth[pre] != 0
            || self.depth[start] != 0
            || self.depth[single] != 1
            || !self.dominates(pre, single)
            || !self.dominates(enter, pre)
            || !self.dominates(self.tree.preds[enter][0], start)
            || !self.dominates(start, head)
            || [head, xy, xyz, latch]
                .into_iter()
                .any(|b| self.depth[b] != 1 || !self.dominates(head, b))
        {
            return None;
        }
        Some([
            self.vector(pre, single, g)?,
            self.arm(xy, g, 1)?,
            self.arm(xyz, g, 1)?,
            self.arm(latch, g, 2)?,
        ])
    }
}

fn apply(m: &mut Module, edits: &[Edit]) -> bool {
    // DXIL fast flags are computed at write time by backward slicing.
    // Test the prospective edges, rolling them back if cutting even
    // one guard could inadvertently relax *any* float arithmetic.
    let strict = m.fast_fp.then(|| m.strict_fp_insts());
    let change = |m: &mut Module, forward: bool| {
        for edit in edits {
            for &(i, old, new) in &edit.replace {
                let Op::Select(c, _, _) = &mut m.insts[i as usize].op else {
                    unreachable!("verified select")
                };
                *c = if forward { new } else { old };
            }
        }
    };
    change(m, true);
    if let Some(before) = strict {
        let after = m.strict_fp_insts();
        if m.insts.iter().enumerate().any(|(i, inst)| {
            before[i] != after[i]
                && matches!(inst.op, Op::Bin(..))
                && matches!(m.types[inst.ty.0 as usize], TypeDef::Float)
        }) {
            change(m, false);
            return false;
        }
    }
    for edit in edits {
        m.blocks[edit.block]
            .body
            .retain(|i| !edit.erase.contains(i) && !edit.hoist.contains(i));
        m.blocks[edit.pre].body.extend_from_slice(&edit.hoist);
    }
    true
}

fn optimize(m: &mut Module) -> bool {
    if m.pixel_stage
        || m.blocks.is_empty()
        || m.blocks.len() > 512
        || m.insts.len() > 131072
        || m.mds
            .iter()
            .any(|md| matches!(md, MdDef::Value(_, V::Inst(_))))
    {
        return false;
    }
    let proof = Proof::new(m);
    let mesh = proof
        .tree
        .order
        .iter()
        .flat_map(|&b| &m.blocks[b].body)
        .filter(|&&i| {
            matches!(m.call_args(V::Inst(i), "dx.op.setMeshOutputCounts"),
            Some([op, _, _]) if m.int_k(*op) == Some((32, 168)))
        });
    if mesh.count() != 1 {
        return false;
    }
    // Freeze the pilot to the full four disjoint pairs. No partial arm
    // or mixed experiment if an earlier lowering produces another shape.
    let mut edits: Vec<Edit> = Vec::new();
    for &outer in &proof.tree.order {
        if let Some(region) = proof.region(outer) {
            for edit in region {
                if edits.len() == 16 || edits.iter().any(|e| e.block == edit.block) {
                    return false;
                }
                edits.push(edit);
            }
        }
    }
    edits.len() == 16
        && edits.iter().map(|e| e.hoist.len()).sum::<usize>() == 36
        && apply(m, &edits)
}
