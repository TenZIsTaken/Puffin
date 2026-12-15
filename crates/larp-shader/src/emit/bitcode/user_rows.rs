//! Compact the host root-constant buffer after the final set of reads is
//! known. No guest address, root slot, shader computation or table changes.
//! Only Lower::user_at makes reads through this particular annotated handle.

use super::{Bin, Module, Op, V};
use crate::RootType;
use crate::emit::{USER_ZERO, UserData};

struct Edit {
    load: usize,
    add: Option<usize>,
    index: u32,
}

impl Module {
    pub(in crate::emit) fn pack_user_rows(
        &mut self,
        handle: V,
        zero: Option<V>,
        words: &mut [UserData],
    ) -> Option<u32> {
        // Require an actual reduction after 16-byte buffer rounding. Keep
        // order by original register, independent of instruction traversal.
        let size = u32::try_from(words.len()).ok()?;
        let last = words.last()?.index;
        if last >= 64
            || size.next_multiple_of(4) >= (last + 1).next_multiple_of(4)
            || words.windows(2).any(|w| w[0].index >= w[1].index)
        {
            return None;
        }
        let V::Inst(h) = handle else { return None };
        let uses = self.instruction_uses();
        let mut edits = Vec::new();
        let mut seen = 0u64;
        // Prove the complete transformation before changing even one operand.
        // An unrecognized read, shared expression or missing word vetoes it.
        for (i, inst) in self.insts.iter().enumerate() {
            let Op::Call(f, args) = &inst.op else {
                continue;
            };
            if args.get(1) != Some(&handle) {
                continue;
            }
            let [opcode, _, row] = args.as_slice() else {
                return None;
            };
            if self.funcs[*f as usize].name != "dx.op.cbufferLoadLegacy.i32"
                || self.int_value(*opcode) != Some(59)
                || uses[i] != 1
            {
                return None;
            }
            let Op::Extract(value, lane) = self.insts.get(i + 1)?.op else {
                return None;
            };
            if value != V::Inst(i as u32) || lane >= 4 {
                return None;
            }
            let (base, add) = match *row {
                V::Const(_) => (*row, None),
                V::Inst(j) => {
                    let Op::Bin(Bin::Add, base, z) = self.insts[j as usize].op else {
                        return None;
                    };
                    if zero != Some(z) || uses[j as usize] != 1 {
                        return None;
                    }
                    (base, Some(j as usize))
                }
                _ => return None,
            };
            let old = u32::try_from(self.int_value(base)?)
                .ok()?
                .checked_mul(4)?
                .checked_add(lane)?;
            let index = words.binary_search_by_key(&old, |w| w.index).ok()?;
            let is_zero = words[index].root == RootType::Other(USER_ZERO);
            // On NVIDIA graphics only the zero word itself may have a
            // constant row. The other rows must depend on that exact value.
            if is_zero != (zero == Some(V::Inst(i as u32 + 1)))
                || add.is_some() != (zero.is_some() && !is_zero)
            {
                return None;
            }
            seen |= 1 << index;
            edits.push(Edit {
                load: i,
                add,
                index: index as u32,
            });
        }
        if seen.count_ones() != size || uses[h as usize] as usize != edits.len() {
            return None;
        }
        for Edit { load, add, index } in edits {
            let row = self.i32(index / 4);
            if let Some(i) = add {
                let Op::Bin(_, ref mut base, _) = self.insts[i].op else {
                    unreachable!()
                };
                *base = row;
            } else {
                let Op::Call(_, ref mut args) = self.insts[load].op else {
                    unreachable!()
                };
                args[2] = row;
            }
            let Op::Extract(_, ref mut lane) = self.insts[load + 1].op else {
                unreachable!()
            };
            *lane = index % 4;
        }
        for (i, word) in words.iter_mut().enumerate() {
            word.index = i as u32;
        }
        Some(size)
    }
}

#[cfg(test)]
#[path = "user_rows_tests.rs"]
mod tests;
