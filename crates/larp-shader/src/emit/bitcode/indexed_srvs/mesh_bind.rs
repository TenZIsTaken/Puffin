//! Keep uniform raw SRVs as actual tables when several feed natural
//! loops. The three physical layouts use identical promotions and shifts.
use super::*;
use super::super::loops::cyclic_blocks;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Layout { Singles, Bundle }

fn requested() -> Option<Layout> {
    static MODE: std::sync::OnceLock<Option<Layout>> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_MESH_BIND").as_deref() {
        Ok("singles") => Some(Layout::Singles),
        Ok("bundle") => Some(Layout::Bundle),
        _ => None,
    })
}

impl Shader {
    /// Mesh programs under adaptive indexing only. None keeps all the
    /// ordinary index pass decisions, including its fallback behavior.
    pub(in crate::emit) fn loop_raw_tables(
        &self, words: &[UserData], tables: &[(u8, u8, u32, u8)],
        bundle: u8, original: u32, dynamic: bool,
    ) -> Option<u8> {
        self.select_loop_tables(requested()?, words, tables, bundle, original, dynamic)
    }

    fn select_loop_tables(
        &self, layout: Layout, words: &[UserData], tables: &[(u8, u8, u32, u8)],
        bundle: u8, original: u32, dynamic: bool,
    ) -> Option<u8> {
        let count = tables.len();
        // Compare only against a complete adaptive projection. Do not
        // increase its root cost or regroup a pre-existing range.
        if bundle != 0 || !(2..=8).contains(&count)
            || !fits(self.user_data, original, count, bundle)
            || self.user_data.next_multiple_of(4) + count as u32
                > (self.user_data + count as u32).next_multiple_of(4)
            || self.table_srvs.len() != count
            || words.windows(2).any(|w| w[0].index >= w[1].index)
            || words.last()?.index != self.user_data - 1
            || words.iter().any(|w| w.root == INDEX)
            || words.iter().filter(|w| w.root == ZERO).count() != usize::from(dynamic)
        {
            return None;
        }
        let mut handles = Vec::with_capacity(count);
        for (i, &(reg, slot, entry, shape)) in tables.iter().enumerate() {
            if shape != 11 || usize::from(reg) != i
                || tables[..i].iter().any(|&(_, s, k, _)| (s, k) == (slot, entry))
            {
                return None;
            }
            self.promoted_binding(reg, shape)?;
            let h = self.table_srvs.iter().find(|e| e.0 == reg)?.3;
            if handles.contains(&h) {
                return None;
            }
            handles.push(h);
        }
        let mut sites = [0usize; 8];
        let cyclic = cyclic_blocks(&self.m);
        for (block, inside) in self.m.blocks.iter().zip(cyclic) {
            if !inside { continue }
            for &id in &block.body {
                let Op::Call(f, args) = &self.m.insts.get(id as usize)?.op else { continue };
                let [opcode, h, _, _, _, _] = args.as_slice() else { continue };
                if matches!(self.m.funcs.get(*f as usize)?.name.as_str(),
                    "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32")
                    && self.m.int_value(*opcode) == Some(139)
                    && let Some(i) = handles.iter().position(|v| v == h)
                {
                    sites[i] += 1;
                }
            }
        }
        // Heuristic on static sites. Require repeated use of each view.
        if sites[..count].iter().any(|&n| n < 2) || sites.iter().sum::<usize>() < 12 {
            return None;
        }
        Some(match layout {
            Layout::Singles => 0,
            Layout::Bundle => count as u8,
        })
    }
}

#[cfg(test)]
mod tests;
