//! Recover the literal field offset of a bounded loop's record load.
//! Keep the proof local to widening. No counter, exit, clamp or shift
//! instruction is rewritten here.

use super::{Bin, Module, Op, Term, V, pred};

impl Module {
    fn stride_literal(&self, a: V, b: V) -> Option<(V, u32)> {
        match (self.int_k(a), self.int_k(b)) {
            (Some((32, k)), None) => Some((b, k as u32)),
            (None, Some((32, k))) => Some((a, k as u32)),
            _ => None,
        }
    }

    /// Return the entry predecessor and next value of a zero-based
    /// counter incremented unconditionally on the block's self-edge.
    fn stride_counter(&self, block: usize, counter: V) -> Option<(usize, V)> {
        let V::Inst(id) = counter else { return None };
        let Op::Phi(incoming) = self.op_of(counter)? else {
            return None;
        };
        let &[a, b] = incoming.as_slice() else {
            return None;
        };
        let ((zero, entry), (next, back)) = if a.1 == block { (b, a) } else { (a, b) };
        if back != block
            || entry == block
            || self.int_k(zero) != Some((32, 0))
            || !self.blocks[block].phis.contains(&id)
        {
            return None;
        }
        let &Op::Bin(Bin::Add, x, y) = self.op_of(next)? else {
            return None;
        };
        (self.stride_literal(x, y) == Some((counter, 1))).then_some((entry, next))
    }

    fn stride_index_max(&self, block: usize, index: V) -> Option<u32> {
        let (entry, _) = self.stride_counter(block, index)?;
        let Term::CondBr(stop, exit, back) = self.blocks[block].term? else {
            return None;
        };
        if exit == block || back != block {
            return None;
        }
        let bound = |test| {
            let &Op::Cmp(pred::IUGE, next, limit) = self.op_of(test)? else {
                return None;
            };
            let (32, n) = self.int_k(limit)? else {
                return None;
            };
            let &Op::Bin(Bin::Add, a, b) = self.op_of(next)? else {
                return None;
            };
            let (counter, 1) = self.stride_literal(a, b)? else {
                return None;
            };
            // The lowerer's watchdog can have its own phi. Both counters
            // start at zero on the same edge and advance by one on every
            // trip, so the exit's next value bounds either current index.
            if self.stride_counter(block, counter)? != (entry, next) {
                return None;
            }
            (n as u32).checked_sub(1)
        };
        match self.op_of(stop)? {
            &Op::Bin(Bin::Or, x, y) => bound(x).or_else(|| bound(y)),
            _ => bound(stop),
        }
    }

    pub(super) fn bounded_stride_address(
        &self,
        block: usize,
        at: V,
        shift: Option<V>,
        width: u32,
    ) -> Option<(V, u32)> {
        let &Op::Bin(Bin::Add, a, b) = self.op_of(at)? else {
            return None;
        };
        let (base, offset) = self.stride_literal(a, b)?;
        let &Op::Bin(Bin::Mul, x, y) = self.op_of(base)? else {
            return None;
        };
        let (index, stride) = self.stride_literal(x, y)?;
        if stride == 0 || !stride.is_multiple_of(4) || !offset.is_multiple_of(4) {
            return None;
        }
        let max = self.stride_index_max(block, index)?;
        // An overflowing displacement or saturated lane would make a
        // later address differ from the first plus its byte distance.
        let last = max
            .checked_mul(stride)?
            .checked_add(offset)?
            .checked_add((width - 1) * 4)?;
        let bias = shift.map_or(0, |v| self.unsigned_max(v, 32, 8));
        (u64::from(last) + bias <= 0x7fff_ffc0).then_some((base, offset))
    }
}
