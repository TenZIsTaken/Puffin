//! Offline only. A single-target pass sometimes switches to dual-source
//! blending during gameplay. Learn the switch from other shader pairs
//! without inventing descriptors or drawing with an inferred PSO.

use super::{HashMap, HashSet, Listed, Selection};
use std::cmp::Reverse;

const MIN_PAIRS: usize = 4;

#[derive(Default)]
struct Pass<'a> {
    regular: Option<&'a Listed>,
    dual: Option<&'a Listed>,
    ambiguous: bool,
}

impl<'a> Pass<'a> {
    fn add(&mut self, record: &'a Listed, dual: bool) {
        let slot = if dual {
            &mut self.dual
        } else {
            &mut self.regular
        };
        if let Some(other) = slot {
            if other.split_blend() != record.split_blend() {
                self.ambiguous = true;
            }
        } else {
            *slot = Some(record);
        }
    }
}

#[derive(Default)]
struct Evidence<'a> {
    template: Option<&'a Listed>,
    count: usize,
    conflicted: bool,
}

impl<'a> Evidence<'a> {
    fn observe(&mut self, target: &'a Listed) {
        if let Some(prev) = self.template {
            self.conflicted |= prev.split_blend() != target.split_blend();
        }
        self.template = Some(target);
        self.count += 1;
    }

    fn supported(&self) -> Option<&'a Listed> {
        self.template
            .filter(|_| !self.conflicted && self.count >= MIN_PAIRS)
    }
}

pub(super) fn select(
    list: &[Listed],
    outputs: &HashSet<String>,
    drawn: &HashSet<String>,
    masks: &HashSet<String>,
    limit: usize,
) -> Vec<Selection> {
    let mut passes = HashMap::new();
    for r in list {
        let [("mesh", _), ("pixel", pixel)] = r.shaders.as_slice() else {
            continue;
        };
        if !outputs.contains(pixel) {
            continue;
        }
        let Some((_, rest)) = r.split_blend() else {
            continue;
        };
        let Some(dual) = r.graphics().and_then(|g| g.dual_source_pass()) else {
            continue;
        };
        passes
            .entry((rest, &r.shaders))
            .or_insert_with(Pass::default)
            .add(r, dual);
    }

    // A pair counts only once for a given pass. Demand the same
    // destination blend every time this source state is observed to switch.
    let mut transitions = HashMap::new();
    for pass in passes.values().filter(|p| !p.ambiguous) {
        if let (Some(src), Some(dst)) = (pass.regular, pass.dual) {
            transitions
                .entry(src.split_blend().unwrap())
                .or_insert_with(Evidence::default)
                .observe(dst);
        }
    }
    let mut candidates = Vec::new();
    for pass in passes.values().filter(|p| !p.ambiguous && p.dual.is_none()) {
        let Some(source) = pass.regular else { continue };
        let Some(evidence) = transitions.get(&source.split_blend().unwrap()) else {
            continue;
        };
        let Some(record) = evidence
            .supported()
            .and_then(|t| source.offline_blend_variant(t))
        else {
            continue;
        };
        let key = record.key();
        if !drawn.contains(&key) && !masks.contains(&key) {
            candidates.push((
                Reverse(evidence.count),
                Selection {
                    key,
                    record,
                    mask: false,
                },
            ));
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    // The persistent key ignores padding. A different raw stream may
    // already describe the same PSO, in which case use normal preparation.
    let mut known: HashSet<_> = list.iter().map(Listed::key).collect();
    candidates.sort_unstable_by(|(a, x), (b, y)| a.cmp(b).then_with(|| x.key.cmp(&y.key)));
    candidates
        .into_iter()
        .filter_map(|(_, c)| known.insert(c.key.clone()).then_some(c))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pass(pair: usize, dst: u32, format: u32) -> Listed {
        let mut data = Vec::new();
        let mut append = |kind: u32, words: &[u32]| {
            data.extend(kind.to_le_bytes());
            data.extend((words.len() as u32 * 4).to_le_bytes());
            data.extend(words.iter().flat_map(|w| w.to_le_bytes()));
        };
        let mut blend = [0; 82];
        blend[2] = 1;
        blend[5] = dst;
        append(8, &blend);
        append(15, &[format, 0, 0, 0, 0, 0, 0, 0, 1]);
        append(16, &[20]);
        Listed::test_stream(
            vec![("mesh", pair.to_string()), ("pixel", "ps".to_owned())],
            &data,
        )
    }

    #[test]
    fn dual_source_requires_distinct_pairs_and_an_unambiguous_pass() {
        let empty = HashSet::new();
        let outputs = HashSet::from(["ps".to_owned()]);
        let mut list = vec![pass(0, 6, 10), pass(0, 6, 26)];
        for i in [1, 2, 3, 1] {
            list.extend([pass(i, 6, 10), pass(i, 16, 10)]);
        }
        let predict = |list: &[Listed]| select(list, &outputs, &empty, &empty, 100);
        assert!(predict(&list).is_empty());
        list.extend([pass(4, 6, 10), pass(4, 16, 10)]);
        let expected = pass(0, 16, 10).key();
        let guesses = predict(&list);
        assert_eq!(guesses.len(), 1);
        assert_eq!(guesses[0].key, expected);
        assert!(!guesses[0].mask);
        assert!(select(&list, &empty, &empty, &empty, 100).is_empty());
        assert!(select(&list, &outputs, &HashSet::from([expected]), &empty, 100).is_empty());
        assert!(select(&list, &outputs, &empty, &empty, 0).is_empty());
        list.extend([pass(5, 6, 10), pass(5, 17, 10)]);
        assert!(predict(&list).is_empty());
        list.truncate(list.len() - 2);
        list.push(pass(0, 16, 10));
        assert!(predict(&list).is_empty());
    }
}
