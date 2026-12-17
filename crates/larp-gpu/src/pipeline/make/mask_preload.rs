//! Optional lazy startup companions for bases that have previously drawn
//! without a mask. A nearby masked creation with the same graphics state
//! is evidence for scheduling only. Never borrow its shaders or PSO, mark
//! a prediction drawn, or extend the set of containers read from disk.
//!
//! This ranker was selected against historical catalogues. Candidate
//! coverage does not measure next-run demand, startup cost or saved stalls.

use super::{
    Arc, HashMap, HashSet, Ordering, Pending, PreloadNoDepthMode, TIER_DRAWN, TIER_PREDICTED,
};
use std::collections::{BTreeMap, VecDeque, hash_map::Entry};

const RADIUS: usize = 32;
const LIMIT: usize = 96;
type Rank = (usize, usize); // distance, original creation ordinal

pub(super) fn room() -> bool {
    crate::cardmem::pressure_level() == 0
        && super::prediction_room(
            super::avail_memory_headroom(),
            crate::cardmem::fresh_figures(),
        )
}

pub(super) fn enabled(drawn: &HashSet<String>, masks: &HashSet<String>) -> bool {
    super::lookahead::enabled()
        && std::env::var_os("LARP_PSO_MASK_PRELOAD").is_some_and(|v| v == "1")
        && !drawn.is_empty()
        && !masks.is_empty()
        && super::preload_no_depth_mode() == PreloadNoDepthMode::Auto
        && room()
}

struct Row {
    ordinal: usize,
    state: blake3::Hash,
    candidate: Option<String>, // None identifies a historical mask
}

/// The lazy selector already computed the exact key and checked both
/// sources of mask history. It passes only known graphics rows, with
/// their original positions including intervening compute and unknowns.
#[derive(Default)]
pub(super) struct Scan {
    recent: VecDeque<Row>,
    best: BTreeMap<Rank, String>,
}

impl Scan {
    pub(super) fn observe(&mut self, ordinal: usize, key: String, masked: bool, description: &str) {
        while self
            .recent
            .front()
            .is_some_and(|r| ordinal - r.ordinal > RADIUS)
        {
            self.recent.pop_front();
        }
        let row = Row {
            ordinal,
            state: blake3::hash(description.as_bytes()),
            candidate: (!masked).then_some(key),
        };
        // Every eligible pair is visited once when its later row arrives.
        // Both directions are eligible because this is all prior history.
        for earlier in &self.recent {
            if earlier.state != row.state {
                continue;
            }
            let (i, key) = match (&earlier.candidate, &row.candidate) {
                (Some(key), None) => (earlier.ordinal, key),
                (None, Some(key)) => (ordinal, key),
                _ => continue,
            };
            let rank = (ordinal - earlier.ordinal, i);
            if self.best.len() == LIMIT
                && self
                    .best
                    .last_key_value()
                    .is_some_and(|(&last, _)| rank >= last)
            {
                continue;
            }
            if let Some((&prior, _)) = self.best.iter().find(|(_, k)| *k == key) {
                if prior <= rank {
                    continue;
                }
                self.best.remove(&prior);
            }
            self.best.insert(rank, key.clone());
            if self.best.len() > LIMIT {
                self.best.pop_last();
            }
        }
        self.recent.push_back(row);
    }

    pub(super) fn finish(self) -> Plan {
        Plan {
            selected: self
                .best
                .into_iter()
                .map(|(rank, key)| (key, rank))
                .collect(),
            ready: Vec::new(),
        }
    }
}

#[derive(Default)]
pub(super) struct Plan {
    selected: HashMap<String, Rank>,
    ready: Vec<(Rank, Arc<Pending>)>,
}

impl Plan {
    /// Only resolved, stage-validated base records reach this point.
    pub(super) fn resolved(&mut self, p: &Arc<Pending>) {
        if !self.selected.is_empty()
            && let Some(rank) = self.selected.remove(p.key())
        {
            self.ready.push((rank, p.clone()));
        }
    }

    pub(super) fn run(mut self) {
        let selected = self.selected.len() + self.ready.len();
        if selected == 0 {
            return;
        }
        self.ready.sort_unstable_by_key(|(rank, _)| *rank);
        let mut offered = 0;
        let mut pressure = false;
        // An optional independent route gets first claim on the same
        // startup bound. Missing route entries do not grow either batch.
        for (_, base) in self
            .ready
            .into_iter()
            .take(LIMIT.saturating_sub(super::route_history::slots()))
        {
            if !room() {
                pressure = true;
                break;
            }
            if base.preload_tier() != TIER_DRAWN
                || base.computes()
                || base.graphics.is_none()
                || matches!(base.made.get(), Some(None))
                || super::super::skipped_shader(&base.shaders).is_some()
            {
                continue;
            }
            // Never retier an already interned real request. Publish a
            // new prediction before releasing SHARED, then let queue()
            // handle races with first demand in the usual way.
            let candidate = {
                let mut shared = super::SHARED.lock().unwrap_or_else(|e| e.into_inner());
                let Some(table) = shared.as_mut() else { break };
                insert(table, &base)
            };
            if let Some(quad) = candidate {
                // Pending::should_preload_keep checks fresh RAM, commit
                // and card headroom again at execution. If it fails,
                // lazy replay can release an unasked prediction outright.
                super::queue(&quad);
                super::forecast::mask(&quad);
                offered += 1;
            }
        }
        tracing::info!(
            selected,
            unresolved = self.selected.len(),
            offered,
            pressure,
            "pipelines: lazy startup mask predictions"
        );
    }
}

fn insert(table: &mut HashMap<String, Arc<Pending>>, base: &Arc<Pending>) -> Option<Arc<Pending>> {
    let quad = Pending::quad_of(base);
    let Entry::Vacant(slot) = table.entry(quad.key.clone()) else {
        return None;
    };
    quad.preload_tier.store(TIER_PREDICTED, Ordering::Relaxed);
    super::lead::startup_mask(&quad);
    Some(slot.insert(Arc::new(quad)).clone())
}

#[cfg(test)]
mod tests {
    use super::super::{quad_key, select_lazy};
    use super::*;
    use crate::pipeline::{blobs, created};
    use std::time::Instant;

    #[test]
    fn both_mask_histories_preserve_bases_and_original_ordinals() {
        let records = || {
            (0..70)
                .map(|i| {
                    let stage = if matches!(i, 0 | 32..=36 | 69) {
                        "mesh"
                    } else {
                        "compute"
                    };
                    created::Listed::test_graphics(vec![(stage, format!("{i:016x}"))])
                })
                .collect::<Vec<_>>()
        };
        let mut rows = records();
        let key = |i: usize| rows[i].key();
        let expected = [0, 32, 34, 35, 36, 69].map(key);
        let drawn = HashSet::from([key(0), key(34), key(36), key(69), quad_key(&key(35))]);
        let masks = HashSet::from([key(32)]);
        let expected_masks =
            HashMap::from([(key(0), (32, 0)), (key(34), (1, 34)), (key(36), (1, 36))]);
        let select = |rows: &mut Vec<_>, enabled| {
            select_lazy(
                rows,
                Some((&drawn, &masks)),
                &HashSet::new(),
                false,
                enabled,
            )
        };
        let mut ordinary = records();
        assert!(select(&mut ordinary, false).selected.is_empty());
        assert_eq!(select(&mut rows, true).selected, expected_masks);
        for list in [ordinary, rows] {
            assert!(
                list.iter()
                    .map(created::Listed::key)
                    .eq(expected.iter().cloned())
            );
        }
    }

    #[test]
    fn each_base_gets_its_nearest_same_state_anchor_and_stable_ties() {
        let mut scan = Scan::default();
        scan.observe(0, "left".to_owned(), true, "a");
        scan.observe(30, "nearer_right".to_owned(), false, "a");
        scan.observe(31, "different_state".to_owned(), false, "b");
        scan.observe(32, "right".to_owned(), true, "a");
        let result = scan.finish().selected;
        assert_eq!(
            result,
            HashMap::from([("nearer_right".to_owned(), (2, 30))])
        );

        let mut scan = Scan::default();
        for i in 0..LIMIT + 2 {
            scan.observe(2 * i, format!("anchor-{i}"), true, "same");
            scan.observe(2 * i + 1, i.to_string(), false, "same");
        }
        let result = scan.finish().selected;
        assert_eq!(result.len(), LIMIT);
        for i in 0..LIMIT {
            assert_eq!(result[&i.to_string()], (1, 2 * i + 1));
        }
    }

    #[test]
    fn speculative_insert_is_the_exact_quad_and_cannot_retier_real_work() {
        let base = Arc::new(Pending::new(Vec::new(), None));
        base.mark_preload_drawn();
        let mut table = HashMap::new();
        let q = insert(&mut table, &base).unwrap();
        assert_eq!(q.key(), quad_key(base.key()));
        assert!(Arc::ptr_eq(q.base.as_ref().unwrap(), &base));
        assert_eq!(base.preload_tier(), TIER_DRAWN);
        assert_eq!(q.preload_tier(), TIER_PREDICTED);
        assert_eq!(q.asked.load(Ordering::Relaxed), u64::MAX);
        assert!(q.release_if_unasked());
        q.mark_preload_drawn();
        assert!(insert(&mut table, &base).is_none());
        assert_eq!(q.preload_tier(), TIER_DRAWN);
        assert_eq!(table.len(), 1);
    }

    #[test]
    #[ignore = "fresh process, LARP_TEST_PSO_CACHE pointing to a frozen private pipelines directory"]
    fn frozen_mask_selection_matches_unfiltered_oracle() {
        let dir = std::path::PathBuf::from(std::env::var_os("LARP_TEST_PSO_CACHE").unwrap());
        assert!(blobs::dir().is_none());
        for file in [
            "created-pipelines.bin",
            "drawn-pipelines.txt",
            "quad-pipelines.txt",
        ] {
            assert!(dir.join(file).is_file());
        }
        blobs::use_pipeline_cache(dir);
        let mut list = created::list();
        let drawn = created::drawn();
        let masks = created::quads();
        assert!(!list.is_empty() && !drawn.is_empty() && !masks.is_empty());
        // Brute force over original rows and complete descriptions, without
        // the production digest, sliding window, KeyScan or bounded ranker.
        let mut retained = Vec::new();
        let mut anchors = Vec::new();
        let mut candidates = Vec::new();
        for (i, row) in list.iter().enumerate() {
            if row.shaders.is_empty()
                || matches!(row.shaders.as_slice(), [only] if only.0 == "compute")
            {
                continue;
            }
            let key = row.key();
            let masked = masks.contains(&key) || drawn.contains(&quad_key(&key));
            if !masked && !drawn.contains(&key) {
                continue;
            }
            retained.push(key.clone());
            let Some(g) = row.graphics() else { continue };
            let state = g.describe().to_owned();
            if masked {
                anchors.push((i, state));
            } else {
                candidates.push((i, state, key));
            }
        }
        let mut all = Vec::new();
        for (i, state, key) in candidates {
            if let Some(distance) = anchors
                .iter()
                .filter(|(_, g)| g == &state)
                .map(|(j, _)| i.abs_diff(*j))
                .min()
                && distance <= 32
            {
                all.push(((distance, i), key));
            }
        }
        all.sort_unstable();
        let mut unique = HashSet::new();
        all.retain(|(_, key)| unique.insert(key.clone()));
        let eligible = all.len();
        all.truncate(96);
        assert!(!all.is_empty());
        let start = Instant::now();
        let plan = select_lazy(
            &mut list,
            Some((&drawn, &masks)),
            &HashSet::new(),
            false,
            true,
        );
        let elapsed = start.elapsed();
        assert!(list.iter().map(created::Listed::key).eq(retained));
        let mut actual: Vec<_> = plan
            .selected
            .into_iter()
            .map(|(key, rank)| (rank, key))
            .collect();
        actual.sort_unstable();
        assert!(actual == all);
        let mut digest = blake3::Hasher::new();
        for (_, key) in &actual {
            digest.update(quad_key(key).as_bytes());
            digest.update(b"\n");
        }
        eprintln!(
            "mask scan bases={} anchors={} eligible={eligible} selected={} elapsed={elapsed:?} digest={}",
            list.len(),
            anchors.len(),
            actual.len(),
            digest.finalize()
        );
    }
}
