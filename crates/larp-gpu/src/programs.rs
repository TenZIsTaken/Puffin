//! One opt-in for the complete translation experiment. A lane override of
//! "0" removes just that lane. Never let a test build silently change the
//! default path, shader identity, enabled graphics features or worker count.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Selection {
    pub bind: bool,
    pub setters: bool,
    pub tables: bool,
    pub dependencies: bool,
}

#[cfg(any(test, all(feature = "replay", not(feature = "diagnostics"))))]
impl Selection {
    fn read(read: impl Fn(&str) -> Option<String>, fine: bool) -> Self {
        let all = read("LARP_FRAME_PROGRAM").as_deref() == Some("1");
        let lane = |key| read(key).map_or(all, |v| v == "1");
        let deferred = read("LARP_DEFER_LISTS").unwrap_or_default();
        Self {
            bind: lane("LARP_BIND_PROGRAM"),
            setters: lane("LARP_THIN_PLANS")
                && !matches!(
                    deferred.trim().to_ascii_lowercase().as_str(),
                    "0" | "false" | "off" | "no"
                ),
            tables: lane("LARP_REPLAY_TABLE_PROGRAM")
                && read("LARP_TABLE_REPLAY_CAPTURE").is_none()
                && read("LARP_REPLAY_TABLE_REUSE").as_deref() != Some("1")
                && matches!(
                    read("LARP_REPLAY_TABLE_DECODER").as_deref(),
                    None | Some("production")
                ),
            dependencies: lane("LARP_DEPENDENCY_PLAN") && !fine,
        }
    }

    fn mask(self) -> u8 {
        self.bind as u8
            | (self.setters as u8) << 1
            | (self.tables as u8) << 2
            | (self.dependencies as u8) << 3
    }
}

#[inline]
pub(crate) fn selected() -> Selection {
    #[cfg(all(feature = "replay", not(feature = "diagnostics")))]
    {
        static SELECTED: std::sync::OnceLock<Selection> = std::sync::OnceLock::new();
        *SELECTED.get_or_init(|| {
            let programs = Selection::read(
                |key| std::env::var_os(key).map(|v| v.to_string_lossy().into_owned()),
                larp_tracy::fine(),
            );
            if programs.mask() != 0 || std::env::var_os("LARP_FRAME_PROGRAM").is_some() {
                tracing::info!(mask = programs.mask(), "frame program selection");
            }
            programs
        })
    }
    #[cfg(not(all(feature = "replay", not(feature = "diagnostics"))))]
    Selection::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(values: &[(&str, &str)], fine: bool) -> u8 {
        Selection::read(
            |key| values.iter().find(|e| e.0 == key).map(|e| e.1.to_string()),
            fine,
        )
        .mask()
    }

    #[test]
    fn programs_are_opt_in_with_exact_ablations() {
        let all = ("LARP_FRAME_PROGRAM", "1");
        assert_eq!(mask(&[], false), 0);
        assert_eq!(mask(&[("LARP_FRAME_PROGRAM", "on")], false), 0);
        assert_eq!(mask(&[all], false), 15);
        for (index, key) in [
            "LARP_BIND_PROGRAM",
            "LARP_THIN_PLANS",
            "LARP_REPLAY_TABLE_PROGRAM",
            "LARP_DEPENDENCY_PLAN",
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(mask(&[(key, "1")], false), 1 << index);
            for off in ["0", "on", "1 ", ""] {
                assert_eq!(mask(&[all, (key, off)], false), 15 ^ (1 << index));
            }
        }
    }

    #[test]
    fn conflicting_experiments_and_inactive_workers_cannot_claim_full_selection() {
        let all = ("LARP_FRAME_PROGRAM", "1");
        assert_eq!(mask(&[all], true), 7);
        assert_eq!(mask(&[all, ("LARP_DEFER_LISTS", " Off ")], false), 13);
        for conflict in [
            ("LARP_TABLE_REPLAY_CAPTURE", ""),
            ("LARP_REPLAY_TABLE_REUSE", "1"),
            ("LARP_REPLAY_TABLE_DECODER", "blocks"),
            ("LARP_REPLAY_TABLE_DECODER", "invalid"),
        ] {
            assert_eq!(mask(&[all, conflict], false), 11);
        }
    }
}
