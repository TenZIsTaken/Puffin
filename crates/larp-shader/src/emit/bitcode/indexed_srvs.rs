//! Put the physical indices of promoted SRVs in the stage's existing
//! constant block. No change to view selection, addressing or annotation.
//! The original promotion records preserve lookup and shift order across
//! fixed leading tables, indexed words and a possible intact bundle.

mod hot;
mod mesh_bind;

use super::{Attr, Bin, Op, V};
use crate::RootType;
use crate::emit::{
    USER_INDEXED_SRV, USER_ZERO, UserData, bundle_len, promoted_tables_of,
    shader::{INDEXED_KEEP_BUNDLE, Shader, flags},
};

const INDEX: RootType = RootType::Other(USER_INDEXED_SRV);
const ZERO: RootType = RootType::Other(USER_ZERO);

/// Reject partial mappings, any new row beyond the original root cost,
/// and a layout with no existing root constants. A sparse bundle pays
/// for one root parameter even when it spans many registers.
fn fits(first: u32, original: u32, count: usize, bundle: u8) -> bool {
    if first == 0
        || first > original
        || original > 64
        || count == 0
        || count > 64
        || usize::from(bundle) > count
    {
        return false;
    }
    let released = promoted_tables_of(count, bundle, 0, 0);
    (first + count as u32).next_multiple_of(4) <= (original + released).min(64)
}

impl Shader {
    /// Match only the exact producer built by Shader::table_srv_handle.
    /// Its annotation and all uses stay in their original positions.
    fn promoted_binding(&self, reg: u8, encoded: u8) -> Option<usize> {
        let &(_, shape, _, V::Inst(annotated)) = self.table_srvs.iter().find(|e| e.0 == reg)?
        else {
            return None;
        };
        if shape != encoded & 0x7f
            || !matches!(shape, 1 | 2 | 4 | 5 | 6 | 7 | 10 | 11)
            || (shape == 11 && (encoded != 11 || reg >= 16))
        {
            return None;
        }
        let m = &self.m;
        let Op::Call(f, args) = &m.insts.get(annotated as usize)?.op else {
            return None;
        };
        let [op, V::Inst(raw), _] = args.as_slice() else {
            return None;
        };
        if m.funcs[*f as usize].name != "dx.op.annotateHandle" || m.int_value(*op) != Some(216) {
            return None;
        }
        let Op::Call(f, args) = &m.insts.get(*raw as usize)?.op else {
            return None;
        };
        let [op, V::Const(_), slot, uniform] = args.as_slice() else {
            return None;
        };
        if m.funcs[*f as usize].name != "dx.op.createHandleFromBinding"
            || m.int_value(*op) != Some(217)
            || m.int_value(*slot) != Some(i64::from(reg))
            || m.int_value(*uniform) != Some(0)
            || !m.blocks[self.entry].body.contains(raw)
        {
            return None;
        }
        Some(*raw as usize)
    }

    fn index_input(&mut self, h: V, index: u32, zero: Option<V>) -> V {
        let mut row = self.m.i32(index / 4);
        if let Some(z) = zero {
            row = self.m.bin(self.entry, Bin::Add, row, z);
        }
        let load = self.op(
            self.entry,
            "cbufferLoadLegacy.i32",
            Attr::ReadOnly,
            self.t.cbuf_ret,
            59,
            &[h, row],
        );
        self.m.extract(self.entry, load, index % 4)
    }

    pub(in crate::emit) fn index_table_srvs(
        &mut self,
        words: &mut Vec<UserData>,
        tables: &[(u8, u8, u32, u8)],
        bundle: u8,
        original: u32,
        dynamic: bool,
        adaptive: bool,
    ) -> bool {
        self.index_partition(words, tables, bundle, original, dynamic, adaptive, adaptive && hot::enabled())
    }

    fn index_partition(
        &mut self,
        words: &mut Vec<UserData>,
        tables: &[(u8, u8, u32, u8)],
        bundle: u8,
        original: u32,
        dynamic: bool,
        adaptive: bool,
        hot: bool,
    ) -> bool {
        // For a large bundle the indices can exceed the original budget.
        // Keep the entire suffix unchanged and try only the single tables.
        let singles = tables.len() - bundle_len(tables.len(), bundle);
        let (count, kept) = if fits(self.user_data, original, tables.len(), bundle) {
            (tables.len(), 0)
        } else if adaptive && singles < tables.len() && fits(self.user_data, original, singles, 0) {
            (singles, INDEXED_KEEP_BUNDLE)
        } else {
            return false;
        };
        if self.table_srvs.len() != tables.len()
            || usize::from(bundle) > tables.len()
            || tables.windows(2).any(|w| w[0].0 >= w[1].0)
            || words.windows(2).any(|w| w[0].index >= w[1].index)
            || words.last().map(|u| u.index) != Some(self.user_data - 1)
            || words.iter().any(|u| u.root == INDEX)
        {
            return false;
        }
        let mut zero_words = words.iter().filter(|w| w.root == ZERO);
        let zero = zero_words.next().map(|w| w.index);
        if zero.is_some() != dynamic || zero_words.next().is_some() {
            return false;
        }
        let Some(bindings) = tables
            .iter()
            .map(|&(reg, _, _, shape)| self.promoted_binding(reg, shape))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };

        let head = if hot && adaptive {
            let charge = promoted_tables_of(count, if kept == 0 { bundle } else { 0 }, 0, 0);
            self.hot_head(&tables[..singles], count, original + charge)
        } else {
            0
        };
        if head != 0 {
            // These and only these direct handles must retain the projected
            // heap's address model through the original late optimizer.
            self.m.loop_raw_count = head as u8;
        }
        if head == count {
            return false;
        }
        let moved = &tables[head..count];
        let flags = kept | ((head as u32) << crate::emit::shader::INDEXED_HEAD_SHIFT);

        // Some handles precede the original b0 setup. Make the new reads
        // independent of that order and put only these pure instructions at
        // entry. finish fixes both annotations and may CSE equal reads.
        let start = self.m.blocks[self.entry].body.len();
        let h = self.user_data_handle();
        let z = zero.map(|i| self.index_input(h, i, None));
        let no = self.m.bool(false);
        for (&(reg, slot, _, _), &binding) in moved.iter().zip(&bindings[head..count]) {
            let index = self.user_data;
            let value = self.index_input(h, index, z);
            // This value is the shape-checked, live host heap slot itself,
            // never a title address. No title-limit clamp or wave operation.
            let new = self.op(
                self.entry,
                "createHandleFromHeap",
                Attr::ReadNone,
                self.t.handle,
                218,
                &[value, no, no],
            );
            let id = self.m.blocks[self.entry].body.pop().unwrap();
            debug_assert_eq!(new, V::Inst(id));
            debug_assert_eq!(id as usize + 1, self.m.insts.len());
            let replacement = self.m.insts.pop().unwrap();
            self.m.insts[binding] = replacement;
            words.push(UserData {
                index,
                slot,
                root: INDEX,
                dword: u32::from(reg) | flags,
            });
            self.user_data += 1;
        }
        self.m.blocks[self.entry].body.rotate_left(start);
        self.flags |= flags::RESOURCE_HEAP;
        // The raw-buffer declaration flag tracks statically bound resources.
        // A heap handle keeps its raw annotation but supplies no declaration.
        let (first, last) = (tables[head].0, tables[count - 1].0);
        self.table_srvs.retain(|e| e.0 < first || e.0 > last);
        if moved.iter().any(|e| e.3 == 11)
            && !self.table_srvs.iter().any(|e| e.1 == 11)
            && self.root_srvs.is_empty()
            && self.root_uavs.is_empty()
            && !self.table_uavs.iter().any(|e| e.1 == 11)
        {
            self.flags &= !flags::RAW_BUFFERS;
        }
        true
    }
}

#[cfg(test)]
#[path = "indexed_srvs_tests.rs"]
mod tests;
