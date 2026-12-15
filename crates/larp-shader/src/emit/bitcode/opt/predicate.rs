//! Prove that no literal alternative of a packed flag word matches a test.
//! This never assumes that two observations of an undefined bit agree.

use super::{Bin, HashSet, Module, Op, V, pred};

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_LITERAL_MASKS").is_ok_and(|v| v.trim() == "1"))
}

impl Module {
    fn mask_literal(&self, a: V, b: V) -> Option<(V, u32)> {
        match (self.int_k(a), self.int_k(b)) {
            (None, Some((32, k))) => Some((a, k as u32)),
            (Some((32, k)), None) => Some((b, k as u32)),
            _ => None,
        }
    }

    /// Prove ((word & keep) | set) != target on every incoming value.
    /// Inspect both arms independently of the condition. Cycles, unknown
    /// data and exhausted budgets fail closed, even under an all-zero mask.
    fn excludes_word(
        &self,
        word: V,
        keep: u32,
        set: u32,
        target: u32,
        depth: u8,
        fuel: &mut usize,
    ) -> bool {
        if depth == 0 || *fuel == 0 {
            return false;
        }
        *fuel -= 1;
        if let Some((32, k)) = self.int_k(word) {
            return ((k as u32 & keep) | set) != target;
        }
        let mut child = |x, keep, set| self.excludes_word(x, keep, set, target, depth - 1, fuel);
        match self.op_of(word) {
            Some(&Op::Select(c, a, b)) if !self.undef_value(c) => {
                child(a, keep, set) && child(b, keep, set)
            }
            Some(Op::Phi(edges)) => {
                !edges.is_empty() && edges.iter().all(|&(v, _)| child(v, keep, set))
            }
            Some(&Op::Bin(op @ (Bin::And | Bin::Or), a, b)) => {
                let Some((x, k)) = self.mask_literal(a, b) else { return false };
                match op {
                    Bin::And => child(x, keep & k, set),
                    _ => child(x, keep, set | (keep & k)),
                }
            }
            _ => false,
        }
    }

    fn excluded_mask(&self, a: V, b: V, fuel: &mut usize) -> Option<bool> {
        let (test, target) = self.mask_literal(a, b)?;
        let (word, keep, expected) = match self.op_of(test)? {
            &Op::Bin(Bin::And, x, y) => {
                let (word, mask) = self.mask_literal(x, y)?;
                (word, mask, target)
            }
            Op::Call(..) if target == 1 => {
                let &[op, width, offset, word] = self.call_args(test, "dx.op.tertiary.i32")? else {
                    return None;
                };
                if self.int_k(op) != Some((32, 52)) || self.int_k(width) != Some((32, 1)) {
                    return None;
                }
                let (32, bit) = self.int_k(offset)? else { return None };
                let mask = 1u32.checked_shl(bit as u32)?;
                (word, mask, mask)
            }
            _ => return None,
        };
        Some(self.excludes_word(word, keep, 0, expected, 32, fuel))
    }

    /// Only shorten i1 selects. A predicate's branch, phi and other
    /// consumers continue to read the original value. No new evaluation
    /// of either arm, no reassociation and no new control flow.
    pub(super) fn fold_literal_mask_selects(&mut self) -> usize {
        let mut fuel = 65_536;
        let mut excluded = HashSet::new();
        for block in &self.blocks {
            for &id in &block.body {
                if let Op::Cmp(pred::EQ, a, b) = self.insts[id as usize].op
                    && self.excluded_mask(a, b, &mut fuel) == Some(true)
                {
                    excluded.insert(V::Inst(id));
                }
            }
        }
        if excluded.is_empty() {
            return 0;
        }
        let mut repl = vec![None; self.insts.len()];
        let mut changed = 0;
        for block in &self.blocks {
            for &id in &block.body {
                let inst = &self.insts[id as usize];
                let Op::Select(c, _, no) = inst.op else { continue };
                if self.int_bits(inst.ty) != Some(1) || self.undef_value(no) {
                    continue;
                }
                if excluded.contains(&c)
                    || matches!(self.op_of(c), Some(&Op::Bin(Bin::And, a, b))
                        if !self.undef_value(a) && !self.undef_value(b)
                            && (excluded.contains(&a) || excluded.contains(&b)))
                {
                    repl[id as usize] = Some(no);
                    changed += 1;
                }
            }
        }
        if changed != 0 {
            self.rewrite_values(&repl);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::bitcode::{Attr, Term};
    use crate::emit::shader::Shader;

    #[test]
    fn literal_masks_cover_both_arms_and_keep_shared_predicates() {
        let mut m = Module::default();
        let (b, left, right, join) = (m.new_block(), m.new_block(), m.new_block(), m.new_block());
        let ty = m.int(32);
        let ptr = m.global("word", ty, 3);
        let x = m.load(b, ptr);
        let (one, two, three, four) = (m.i32(1), m.i32(2), m.i32(3), m.i32(4));
        let c = m.cmp(b, pred::EQ, x, one);
        let word = m.select(b, c, one, two);
        let tagged = m.bin(b, Bin::Or, four, word);
        m.terminate(b, Term::CondBr(c, left, right));
        m.terminate(left, Term::Br(join));
        m.terminate(right, Term::Br(join));
        let phi = m.phi(join, ty);
        m.set_phi(phi, vec![(tagged, left), (two, right)]);
        let low = m.bin(join, Bin::And, phi, three);
        let never = m.cmp(join, pred::EQ, three, low);
        let possible = m.cmp(join, pred::EQ, low, two);
        let both = m.bin(join, Bin::And, c, never);
        let a = m.select(join, never, c, possible);
        let d = m.select(join, both, c, possible);
        let merged = m.bin(join, Bin::Or, a, d);
        let other = m.select(join, possible, one, two);
        m.store(join, ptr, other);
        let (done, alternate) = (m.new_block(), m.new_block());
        m.terminate(join, Term::CondBr(never, done, alternate));
        m.terminate(done, Term::Ret);
        m.terminate(alternate, Term::Ret);
        assert_eq!(m.fold_literal_mask_selects(), 2);
        assert!(matches!(m.op_of(merged), Some(&Op::Bin(Bin::Or, x, y))
            if x == possible && y == possible));
        assert!(matches!(m.op_of(other), Some(&Op::Select(p, _, _)) if p == possible));
        assert!(matches!(m.op_of(both), Some(&Op::Bin(Bin::And, _, p)) if p == never));
        assert!(matches!(m.blocks[join].term, Some(Term::CondBr(p, ..)) if p == never));
    }

    #[test]
    fn literal_masks_refuse_unknown_undef_cycles_and_exhausted_walks() {
        let mut m = Module::default();
        let (b, loop_block) = (m.new_block(), m.new_block());
        let ty = m.int(32);
        let ptr = m.global("input", ty, 3);
        let x = m.load(b, ptr);
        let (one, two, three) = (m.i32(1), m.i32(2), m.i32(3));
        let c = m.cmp(b, pred::EQ, x, one);
        let undef = m.undef(ty);
        let missing = m.select(b, c, one, undef);
        let maybe = m.select(b, c, one, three);
        let unknown = m.select(b, c, one, x);
        let known = m.select(b, c, one, two);
        let forced = m.bin(b, Bin::Or, known, three);
        let limited = m.bin(b, Bin::And, forced, two);
        let cycle = m.phi(loop_block, ty);
        m.set_phi(cycle, vec![(one, b), (cycle, loop_block)]);
        m.terminate(b, Term::Br(loop_block));
        m.terminate(loop_block, Term::Br(loop_block));
        for word in [missing, maybe, unknown, forced, cycle] {
            assert!(!m.excludes_word(word, 3, 0, 3, 32, &mut 100));
        }
        assert!(m.excludes_word(limited, 3, 0, 3, 32, &mut 100));
        assert!(!m.excludes_word(known, 3, 0, 3, 1, &mut 100));
        assert!(!m.excludes_word(known, 3, 0, 3, 32, &mut 2));
    }

    #[test]
    fn literal_masks_require_exact_unsigned_single_bit_extract() {
        let mut s = Shader::new(false);
        let b = s.entry;
        let (one, two, top, bad) = (s.m.i32(1), s.m.i32(2), s.m.i32(31), s.m.i32(32));
        let c = s.m.bool(true);
        let word = s.m.select(b, c, one, two);
        for (width, offset, expected) in [
            (one, top, Some(true)),
            (one, one, Some(false)),
            (two, one, None),
            (one, bad, None),
        ] {
            let bit = s.op(b, "tertiary.i32", Attr::ReadNone, s.t.i32, 52, &[width, offset, word]);
            assert_eq!(s.m.excluded_mask(bit, one, &mut 100), expected);
        }
    }
}
