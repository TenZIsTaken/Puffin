//! Keep heavily reused raw handles direct while leaving other handles
//! indexed. No new table creation or permutation of logical registers.
use super::super::loops::cyclic_blocks;
use super::*;
use crate::emit::shader::MAX_FIXED_HEAD;

pub(super) fn enabled() -> bool {
    static ACTIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ACTIVE.get_or_init(|| {
        std::env::var("LARP_HOT_TABLES").as_deref() == Ok("loops")
            && std::env::var_os("LARP_MESH_BIND").is_none()
    })
}

impl Shader {
    pub(super) fn hot_head(
        &self,
        singles: &[(u8, u8, u32, u8)],
        indexed: usize,
        budget: u32,
    ) -> usize {
        // Original handle producers have already been verified. Exclude
        // any holes, textures, non-unique aliases and the original bundle.
        let mut handles = [None; MAX_FIXED_HEAD];
        let mut n = 0;
        for (i, &(reg, slot, entry, shape)) in singles.iter().take(MAX_FIXED_HEAD).enumerate() {
            if usize::from(reg) != i
                || shape != 11
                || singles[..i]
                    .iter()
                    .any(|&(_, s, e, _)| (s, e) == (slot, entry))
            {
                break;
            }
            let Some(h) = self.table_srvs.iter().find(|t| t.0 == reg).map(|t| t.3) else {
                return 0;
            };
            if handles[..i].contains(&Some(h)) {
                return 0;
            }
            handles[i] = Some(h);
            n += 1;
        }
        if n == 0 || n > indexed {
            return 0;
        }
        let mut uses = [0usize; MAX_FIXED_HEAD];
        for (block, inside) in self.m.blocks.iter().zip(cyclic_blocks(&self.m)) {
            if !inside {
                continue;
            }
            for &id in &block.body {
                let Op::Call(f, args) = &self.m.insts[id as usize].op else {
                    continue;
                };
                let [op, h, _, _, _, _] = args.as_slice() else {
                    continue;
                };
                if matches!(
                    self.m.funcs[*f as usize].name.as_str(),
                    "dx.op.rawBufferLoad.i32" | "dx.op.rawBufferLoad.f32"
                ) && self.m.int_value(*op) == Some(139)
                    && let Some(i) = handles[..n].iter().position(|v| *v == Some(*h))
                {
                    uses[i] += 1;
                }
            }
        }
        choose(self.user_data, indexed, budget, &uses[..n])
    }
}

// Require repeated static sites in reachable cyclic blocks. Never spend
// more than the original undensified root and the tables it paid for.
// The unchanged stage cost and any retained bundle cancel on both sides.
fn choose(first: u32, indexed: usize, budget: u32, uses: &[usize]) -> usize {
    (1..=uses.len())
        .rev()
        .find(|&n| {
            uses[..n].iter().all(|&u| u >= 4)
                && uses[..n].iter().sum::<usize>() >= 12
                && (first + (indexed - n) as u32).next_multiple_of(4) + n as u32 <= budget.min(64)
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_prefix_respects_individual_reuse_and_the_original_root_budget() {
        assert!(crate::SWITCHES.contains(&"LARP_HOT_TABLES"));
        assert_eq!(choose(3, 21, 25, &[75, 28, 2, 3]), 1);
        assert_eq!(choose(3, 21, 29, &[75, 28, 2, 3]), 2);
        assert_eq!(choose(3, 21, 24, &[75, 28, 2, 3]), 0);
        assert_eq!(choose(4, 4, 8, &[12, 8, 5, 6]), 4);
        assert_eq!(choose(4, 4, 8, &[12, 8, 5, 0]), 0);
        assert_eq!(choose(4, 4, 12, &[1, 12, 13, 14]), 0);
        assert_eq!(choose(4, 4, 12, &[7, 4, 0, 2]), 0);
        assert_eq!(choose(4, 4, 12, &[8, 4, 0, 2]), 2);
    }
}
