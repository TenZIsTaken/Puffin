//! Fold signed byte selection only where the generated watchdog proves a
//! small counter. No memory instruction moves here. Guard removal, load
//! eligibility, component masks and vectorization stay with the normal passes.

use super::{Bin, FxHashMap, Module, Op, Term, V, for_each_operand, map_operands, pred, resolve};

#[cfg(all(test, windows, feature = "host"))]
mod device_tests;
#[cfg(test)]
mod tests;

impl Module {
    // Only ordinary scalar arithmetic and raw reads between fields. In
    // particular, never collect across a wave or convergence operation.
    pub(super) fn packed_fence(&self, id: u32) -> bool {
        match &self.insts[id as usize].op {
            Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) => false,
            Op::Call(f, _) => !matches!(
                self.funcs[*f as usize].name.as_str(),
                "dx.op.rawBufferLoad.i32"
                    | "dx.op.rawBufferLoad.f32"
                    | "dx.op.binary.i32"
                    | "dx.op.tertiary.i32"
                    | "dx.op.binary.f32"
                    | "dx.op.tertiary.f32"
            ),
            _ => true,
        }
    }

    /// The only two ways to enter the header set this i32 phi to zero or
    /// to itself plus one, respectively. The latter must be unconditional
    /// on every path that takes the latch edge.
    fn packed_increment(&self, id: u32, entry: usize, latch: usize) -> Option<V> {
        let Op::Phi(edges) = self.op_of(V::Inst(id))? else {
            return None;
        };
        let &[a, b] = edges.as_slice() else {
            return None;
        };
        let ((zero, from), (next, back)) = if a.1 == entry { (a, b) } else { (b, a) };
        if from != entry || back != latch || self.int_k(zero) != Some((32, 0)) {
            return None;
        }
        let &Op::Bin(Bin::Add, x, y) = self.op_of(next)? else {
            return None;
        };
        [(x, y), (y, x)]
            .into_iter()
            .any(|(v, k)| v == V::Inst(id) && self.int_k(k) == Some((32, 1)))
            .then_some(next)
    }

    fn packed_bounds(&self) -> FxHashMap<V, u32> {
        let mut result = FxHashMap::default();
        if self.blocks.is_empty() {
            return result;
        }
        let tree = self.dominator_tree();
        for &head in &tree.order {
            let [a, b] = tree.preds[head][..] else {
                continue;
            };
            if head == 0 || self.blocks[head].phis.is_empty() {
                continue;
            }
            let (entry, latch) = match (
                Self::dominates(&tree.idom, head, a),
                Self::dominates(&tree.idom, head, b),
            ) {
                (false, true) => (a, b),
                (true, false) => (b, a),
                _ => continue,
            };
            let Some(Term::CondBr(stop, exit, back)) = self.blocks[latch].term else {
                continue;
            };
            if back != head || exit == head {
                continue;
            }
            let phis = &self.blocks[head].phis;
            let bound = |test| {
                let &Op::Cmp(pred::IUGE, tick, limit) = self.op_of(test)? else {
                    return None;
                };
                let (32, n @ 1..=0x8000_0000) = self.int_k(limit)? else {
                    return None;
                };
                phis.iter()
                    .any(|&id| self.packed_increment(id, entry, latch) == Some(tick))
                    .then_some(n as u32 - 1)
            };
            let max = match self.op_of(stop) {
                Some(&Op::Bin(Bin::Or, x, y)) => bound(x).or_else(|| bound(y)),
                _ => bound(stop),
            };
            let Some(max) = max else { continue };
            // A second induction variable is equal to the watchdog by
            // induction on the shared edges, even with early loop exits.
            for &id in phis {
                if self.packed_increment(id, entry, latch).is_some() {
                    result.insert(V::Inst(id), max);
                }
            }
        }
        result
    }

    /// x - ((x + correction) & mask). The correction is zero when
    /// x is nonnegative. For every bit in mask, subtraction borrows
    /// nothing because the subtrahend is a bit subset of x.
    fn packed_remainder(&self, x: V, sub: V, max: u32) -> Option<u32> {
        let &Op::Bin(Bin::And, a, b) = self.op_of(sub)? else {
            return None;
        };
        let (sum, mask) = match (self.int_k(a), self.int_k(b)) {
            (Some((32, k)), None) => (b, k as u32),
            (None, Some((32, k))) => (a, k as u32),
            _ => return None,
        };
        if sum != x {
            let &Op::Bin(Bin::Add, a, b) = self.op_of(sum)? else {
                return None;
            };
            let correction = if a == x {
                b
            } else if b == x {
                a
            } else {
                return None;
            };
            let &Op::Bin(Bin::LShr, sign, n) = self.op_of(correction)? else {
                return None;
            };
            let &Op::Bin(Bin::AShr, index, bits) = self.op_of(sign)? else {
                return None;
            };
            if index != x
                || self.int_k(bits) != Some((32, 31))
                || !matches!(self.int_k(n), Some((32, 0..=31)))
            {
                return None;
            }
        }
        let possible = u32::MAX.checked_shr(max.leading_zeros()).unwrap_or(0);
        Some(possible & !mask)
    }

    /// A packed control word may carry both the field width and a
    /// variable shift. If the lower bits cannot reach the width field,
    /// the width is a literal regardless of the iteration or payload.
    fn packed_width(&self, v: V) -> Option<u32> {
        let &[opcode, w, off, word] = self.call_args(v, "dx.op.tertiary.i32")? else {
            return None;
        };
        if self.int_k(opcode) != Some((32, 52)) {
            return None;
        }
        let (32, width @ 1..=31) = self.int_k(w)? else {
            return None;
        };
        let (32, shift @ 1..=31) = self.int_k(off)? else {
            return None;
        };
        if width + shift > 32 {
            return None;
        }
        let &Op::Bin(Bin::Or, a, b) = self.op_of(word)? else {
            return None;
        };
        for (literal, low) in [(a, b), (b, a)] {
            if let Some((32, bits)) = self.int_k(literal)
                && self.unsigned_max(low, 32, 6) < (1u64 << shift)
            {
                return Some(((bits >> shift) & ((1 << width) - 1)) as u32);
            }
        }
        None
    }

    pub(super) fn simplify_packed_indices(&mut self) -> bool {
        let limits = self.packed_bounds();
        if limits.is_empty() {
            return false;
        }
        let mut edits = Vec::new();
        for block in &self.blocks {
            for &id in &block.body {
                if let Op::Bin(Bin::Sub, index, sub) = self.insts[id as usize].op
                    && let Some(&max) = limits.get(&index)
                    && let Some(mask) = self.packed_remainder(index, sub, max)
                {
                    edits.push((id, index, mask));
                }
            }
        }
        if edits.is_empty() {
            return false;
        }
        let mut derived = vec![false; self.insts.len()];
        for (id, index, mask) in edits {
            derived[id as usize] = true;
            self.insts[id as usize].op = Op::Bin(Bin::And, index, self.i32(mask));
        }
        let mut replacements = vec![None; self.insts.len()];
        let zero = self.i32(0);
        // The ordinary optimizer already contracted floating-point math.
        // A full merge here can simplify those FMads again. Propagate only
        // through integer users rooted at the proven expressions.
        for b in self.dominator_tree().order {
            for pos in 0..self.blocks[b].body.len() {
                let id = self.blocks[b].body[pos];
                let inst = &self.insts[id as usize];
                if !matches!(self.int_bits(inst.ty), Some(1 | 32)) {
                    continue;
                }
                let op = &inst.op;
                if let &Op::Bin(Bin::AShr, x, k) = op
                    && limits.contains_key(&x)
                    && self.int_k(k) == Some((32, 31))
                {
                    replacements[id as usize] = Some(zero);
                    derived[id as usize] = true;
                    continue;
                }
                if !matches!(
                    op,
                    Op::Bin(..) | Op::Cmp(..) | Op::Select(..) | Op::Call(..)
                ) || self.packed_fence(id)
                {
                    continue;
                }
                let mut depends = false;
                for_each_operand(op, |v| {
                    if let V::Inst(i) = v {
                        depends |= derived[i as usize];
                    }
                });
                if !depends {
                    continue;
                }
                derived[id as usize] = true;
                map_operands(&mut self.insts[id as usize].op, |v| {
                    resolve(&replacements, v)
                });
                let mut changed = false;
                replacements[id as usize] = if let Some(width) = self.packed_width(V::Inst(id)) {
                    Some(self.i32(width))
                } else {
                    self.simplify(id, &mut changed)
                        .or_else(|| self.simplify_integer(id, &mut changed))
                };
            }
        }
        self.rewrite_values(&replacements);
        true
    }
}
