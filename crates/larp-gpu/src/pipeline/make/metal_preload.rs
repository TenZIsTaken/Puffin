//! Bounded follow-up to exact draw replay. Based on the entry-point
//! and state hints in mathiash98/vodka-macos f1fa732, make/adaptive.rs
//! (GPL-3.0). Hints only rank real title creations, never identify a PSO.
use super::super::created::Listed;
use super::*;

const LIMIT: usize = 512;
const BATCH: usize = 16;
const WINDOW: Duration = Duration::from_secs(25);

fn budget(value: Option<&str>) -> usize {
    value
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(LIMIT)
}

fn room(sample: Option<(u64, u64)>) -> bool {
    sample.is_some_and(|(commit, ram)| commit.min(ram) >= PRELOAD_UNSEEN_FLOOR_BYTES)
}

// Entry point names often end in an eight-digit variation tag. Match
// the full name, operation and tag separately, always within one state.
#[derive(Clone, Copy)]
struct Hints<'a> {
    state: u64,
    name: &'a str,
    family: Option<&'a str>,
    tag: Option<&'a str>,
}

impl<'a> Hints<'a> {
    fn new(state: u64, name: &'a str) -> Option<Self> {
        let name = name.strip_suffix("_Wrapped").filter(|s| !s.is_empty())?;
        let parts = name
            .rsplit_once('_')
            .filter(|(stem, tag)| !stem.is_empty() && tag.len() == 8 && tag.bytes().all(|b| b.is_ascii_hexdigit()));
        Some(Self {
            state,
            name,
            family: parts.map(|v| v.0),
            tag: parts.map(|v| v.1),
        })
    }

    fn keys(self, mask: bool) -> impl Iterator<Item = (u64, usize, &'a str)> {
        // For fading objects, the fraction of previous draws using a mask
        // in this render state is more useful than the variation tag.
        [Some(self.name), self.family, if mask { Some("") } else { self.tag }]
            .into_iter()
            .enumerate()
            .filter_map(move |(i, name)| Some((self.state, i, name?)))
    }
}

#[derive(Default)]
struct History<'a>(HashMap<(u64, usize, &'a str), (u32, u32)>);

impl<'a> History<'a> {
    fn observe(&mut self, hints: Hints<'a>, mask: bool, drawn: bool) {
        for k in hints.keys(mask) {
            let (hits, total) = self.0.entry(k).or_default();
            *hits += u32::from(drawn);
            *total += 1;
        }
    }

    fn score(&self, hints: Hints<'a>, mask: bool) -> u64 {
        hints
            .keys(mask)
            .filter_map(|k| self.0.get(&k))
            .map(|&(hits, total)| (u64::from(hits) << 24) / (u64::from(total) + 4))
            .sum()
    }
}

// One shader pair is often used in multiple passes with different states.
// Conversely, one mesh can be paired with many material permutations, or
// drawn without a pixel shader in a depth-only pass. Use the catalog's
// fraction actually drawn for each signal. No shader identity or state is
// ever changed by these hints.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Signal<'a> {
    State(u64),
    Producer(bool, &'a str),
    ProducerState(bool, &'a str, u64),
    Pixel(&'a str),
    Pair(bool, &'a str, &'a str),
}

#[derive(Clone, Copy)]
struct Stages<'a> {
    state: u64,
    mesh: bool,
    producer: &'a str,
    pixel: Option<&'a str>,
}

impl<'a> Stages<'a> {
    fn of(state: u64, r: &'a Listed) -> Option<Self> {
        let (stage, hash) = r.shaders.iter().find(|s| matches!(s.0, "mesh" | "vertex"))?;
        Some(Self {
            state,
            mesh: *stage == "mesh",
            producer: hash,
            pixel: pixel(r),
        })
    }

    fn signals(self) -> [Option<Signal<'a>>; 5] {
        let Self {
            state,
            mesh,
            producer,
            pixel,
        } = self;
        [
            Some(Signal::State(state)),
            Some(Signal::Producer(mesh, producer)),
            Some(Signal::ProducerState(mesh, producer, state)),
            pixel.map(Signal::Pixel),
            pixel.map(|ps| Signal::Pair(mesh, producer, ps)),
        ]
    }
}

#[derive(Default)]
struct Related<'a>(HashMap<Signal<'a>, (u32, u32)>);

impl<'a> Related<'a> {
    fn observe(&mut self, stages: Stages<'a>, drawn: bool) {
        for signal in stages.signals().into_iter().flatten() {
            let (hits, total) = self.0.entry(signal).or_default();
            *hits += u32::from(drawn);
            *total += 1;
        }
    }

    fn score(&self, stages: Stages<'a>, names: u64) -> u64 {
        let [state, producer, same_state, pixel, pair] = stages.signals().map(|s| {
            let Some(&(hits, total)) = s.and_then(|key| self.0.get(&key)) else {
                return 0;
            };
            (u64::from(hits) << 24) / (u64::from(total) + 4)
        });
        // A frequently drawn state strengthens evidence from the shaders.
        // It cannot nominate an unrelated shader on its own.
        let evidence = names + same_state + pair + (producer + pixel) / 2;
        evidence * ((1 << 22) + state) >> 24
    }
}

fn available(p: &Pending) -> bool {
    p.made.get().is_none()
        && p.queue_state.load(Ordering::Relaxed) == NOT_QUEUED
        && p.asked.load(Ordering::Relaxed) == u64::MAX
        && !p.warmed.load(Ordering::Relaxed)
        && p.preload_tier() != TIER_DRAWN
}

// Interleave a bounded number of masks so they still have a chance
// when memory or the loading window runs out.
fn merge<T>(bases: Vec<T>, masks: Vec<T>, limit: usize, stride: usize) -> Vec<T> {
    let mut base = bases.into_iter();
    let mut mask = masks.into_iter().take(limit / stride);
    (0..limit)
        .map_while(|i| {
            if i % stride == stride - 1
                && let Some(m) = mask.next()
            {
                return Some(m);
            }
            base.next().or_else(|| mask.next())
        })
        .collect()
}

#[derive(Default)]
pub(super) struct Plan {
    pub(super) keys: Vec<(String, bool)>,
}

fn pixel(p: &Listed) -> Option<&str> {
    p.shaders.iter().find(|s| s.0 == "pixel").map(|s| s.1.as_str())
}

/// Filter the cache reader's own list before it resolves bytecode. The
/// second creation batch is too late on a 16 GiB Mac (the scene has
/// already taken most of the memory available during the title screen).
pub(super) fn filter(list: &mut Vec<Listed>, drawn_keys: &HashSet<String>, masks: &HashSet<String>) -> Plan {
    let limit = budget(std::env::var("LARP_MACOS_PRELOAD_EXTRA").ok().as_deref());
    let enabled = limit > 0 && !drawn_keys.is_empty() && larp_core::host::on_macos();
    let names = if enabled && room(avail_memory_headroom()) {
        let needed = list.iter().filter_map(pixel).collect();
        super::super::created::pixel_names(&needed).unwrap_or_default()
    } else {
        HashMap::new()
    };
    if names.is_empty() {
        if enabled {
            tracing::info!("Mac preload: no spare memory or no cached pixel names, replaying known draws only");
        }
        list.retain(|record| {
            !record.shaders.is_empty()
                && !matches!(record.shaders.as_slice(), [only] if only.0 == "compute")
                && drawn_history(&record.key(), drawn_keys, masks).0
        });
        return Plan::default();
    }
    let related = std::env::var("LARP_MACOS_PRELOAD_RANK").as_deref() == Ok("1");
    let (keep, plan) = rank(list, drawn_keys, masks, &names, limit, related);
    let mut keep = keep.into_iter();
    list.retain(|_| keep.next().unwrap_or(false));
    plan
}

pub(super) fn rank(
    list: &[Listed],
    drawn_keys: &HashSet<String>,
    masks: &HashSet<String>,
    names: &HashMap<String, String>,
    limit: usize,
    related: bool,
) -> (Vec<bool>, Plan) {
    rank_ordered(list, drawn_keys, masks, names, limit, related, false)
}

fn rank_ordered(
    list: &[Listed],
    drawn_keys: &HashSet<String>,
    masks: &HashSet<String>,
    names: &HashMap<String, String>,
    limit: usize,
    related: bool,
    by_order: bool,
) -> (Vec<bool>, Plan) {
    let mut known = vec![false; list.len()];
    let mut history = [History::default(), History::default()];
    let mut links = Related::default();
    let mut candidates = Vec::new();
    for (i, r) in list.iter().enumerate() {
        if r.shaders.is_empty() || matches!(r.shaders.as_slice(), [only] if only.0 == "compute") {
            continue;
        }
        let g = r.graphics();
        let key = key_of(r.shaders.iter().map(|(s, h)| (*s, h.as_str())), g.as_deref());
        let (drawn, masked) = drawn_history(&key, drawn_keys, masks);
        known[i] = drawn;
        let Some(g) = g else { continue };
        let hash = blake3::hash(g.describe().as_bytes());
        let state = u64::from_le_bytes(hash.as_bytes()[..8].try_into().unwrap());
        let hints = pixel(r)
            .and_then(|k| names.get(k))
            .and_then(|name| Hints::new(state, name));
        let stages = if related { Stages::of(state, r) } else { None };
        if let Some(stages) = stages {
            links.observe(stages, drawn);
        }
        if let Some(hints) = hints {
            history[0].observe(hints, false, drawn);
        } else if stages.is_none() {
            continue;
        }
        if drawn {
            let Some(hints) = hints else { continue };
            if !r.shaders.iter().any(|s| s.0 == "mesh") {
                continue;
            }
            history[1].observe(hints, true, masked);
            if masked {
                continue;
            }
        }
        candidates.push((i, key, hints, stages, drawn, g.is_depth_tested_geometry()));
    }
    let mut ranked = [Vec::new(), Vec::new()];
    for (index, key, hints, stages, mask, depth) in candidates {
        let i = usize::from(mask);
        let score = hints.map_or(0, |h| history[i].score(h, mask));
        let score = match stages {
            Some(s) if !mask => links.score(s, score),
            _ => score,
        } * if depth && !mask { 2 } else { 1 };
        let score = if by_order && !mask {
            let mut boost = 12;
            for offset in 1..=12 {
                let weight = match offset {
                    1 => 5,
                    2..=4 => 2,
                    _ => 1,
                };
                for neighbor in [index.wrapping_sub(offset), index + offset] {
                    if known.get(neighbor) == Some(&true) {
                        boost += weight;
                    }
                }
            }
            score * boost
        } else {
            score
        };
        if score > 0 {
            ranked[i].push((std::cmp::Reverse(score), key, index));
        }
    }
    let [mut bases, mut variants] = ranked;
    bases.sort_unstable();
    variants.sort_unstable();
    let base = bases.into_iter().take(limit).map(|(_, k, i)| (k, i, false)).collect();
    // Most masks can temporarily use their base while compilation runs.
    let stride = if related { 10 } else { 5 };
    let mask = variants
        .into_iter()
        .take(limit / stride)
        .map(|(_, k, i)| (k, i, true))
        .collect();
    let keys = merge(base, mask, limit, stride)
        .into_iter()
        .map(|(k, i, mask)| {
            known[i] = true;
            (k, mask)
        })
        .collect();
    (known, Plan { keys })
}

impl Plan {
    /// Called by the listing thread, with LISTING still set. The normal
    /// render-phase gate waits for this producer, so never wait on LISTING
    /// here. A missing or mismatched cached record is simply omitted.
    pub(super) fn run(self) {
        if self.keys.is_empty() || WORKERS.load(Ordering::Relaxed) == 0 {
            return;
        }
        let plan: Vec<_> = {
            let shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
            let Some(map) = shared.as_ref() else { return };
            self.keys
                .iter()
                .filter_map(|(key, mask)| Some((Arc::clone(map.get(key)?), *mask)))
                .collect()
        };
        let start = Instant::now();
        let free_mb = avail_memory_headroom().map(|(commit, phys)| commit.min(phys) >> 20);
        let mut submitted = Vec::new();
        let mut masks = 0;
        let mut stop = "complete";
        'loading: for batch in plan.chunks(BATCH) {
            if start.elapsed() >= WINDOW {
                stop = "time";
                break;
            }
            if !room(avail_memory_headroom()) {
                stop = "memory";
                break;
            }
            let first = submitted.len();
            for (base, mask) in batch {
                if super::super::skipped_shader(&base.shaders).is_some() {
                    continue;
                }
                let p = if *mask {
                    shared(Pending::quad_of(base))
                } else {
                    Arc::clone(base)
                };
                if !available(&p) {
                    continue;
                }
                p.preload_tier.store(TIER_METAL_PREDICTED, Ordering::Relaxed);
                queue(&p);
                submitted.push(p);
                masks += usize::from(*mask);
            }
            // Only wait for our own work. At the deadline the normal
            // phase fence still covers any jobs already in the queue.
            while submitted[first..].iter().any(|p| p.pending_state().is_some()) {
                if start.elapsed() >= WINDOW {
                    stop = "time";
                    break 'loading;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let ready = submitted
            .iter()
            .filter(|p| matches!(p.made.get(), Some(Some(_))))
            .count();
        tracing::info!(
            ?free_mb,
            selected = plan.len(),
            queued = submitted.len(),
            masks,
            ready,
            stop,
            ms = start.elapsed().as_millis() as u64,
            "Mac preload: additional graphics pipelines at the loading screen"
        );
    }
}

pub(super) fn hit(mask: bool) {
    static HITS: AtomicU64 = AtomicU64::new(0);
    let used = HITS.fetch_add(1, Ordering::Relaxed) + 1;
    tracing::info!(used, mask, "Mac preload: first draw used a predicted pipeline");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranking_keeps_history_without_names_and_breaks_ties_by_key() {
        use crate::pipeline::created::Listed;
        let make = |i: u64, pixel: &str| {
            Listed::test_graphics(vec![("mesh", format!("{i:016x}")), ("pixel", pixel.to_owned())])
        };
        let names = HashMap::from([("p".to_owned(), "PS_A_00000001_Wrapped".to_owned())]);
        let known = HashSet::from([make(1, "p").key(), make(4, "missing").key()]);
        let expected = make(2, "p").key().min(make(3, "p").key());
        for reverse in [false, true] {
            let mut list = vec![
                make(1, "p"),
                make(2, "p"),
                make(3, "p"),
                make(4, "missing"),
                make(5, "other"),
            ];
            if reverse {
                list.reverse();
            }
            for related in [false, true] {
                let (keep, plan) = rank(&list, &known, &HashSet::new(), &names, 1, related);
                assert_eq!(plan.keys, [(expected.clone(), false)]);
                let kept: HashSet<_> = list.iter().zip(keep).filter_map(|(r, k)| k.then(|| r.key())).collect();
                assert_eq!(kept.len(), 3);
                assert!(known.is_subset(&kept));
                let (keep, cold) = rank(&list, &HashSet::new(), &HashSet::new(), &names, 20, related);
                assert!(cold.keys.is_empty() && !keep.contains(&true));
            }
        }
    }

    #[test]
    fn related_stage_can_reach_a_depth_only_sibling_but_not_an_unrelated_mesh() {
        let list = [
            Listed::test_graphics(vec![("mesh", "a".into()), ("pixel", "p".into())]),
            Listed::test_graphics(vec![("mesh", "a".into())]),
            Listed::test_graphics(vec![("mesh", "b".into())]),
        ];
        let known = HashSet::from([list[0].key()]);
        let predict = |related| {
            rank(&list, &known, &HashSet::new(), &HashMap::new(), 10, related)
                .1
                .keys
        };
        assert!(predict(false).is_empty());
        assert_eq!(predict(true), [(list[1].key(), false)]);
    }

    /// Compare startup predictions with later first requests, not with
    /// draw frequency or milliseconds saved. Use a private copy of the
    /// history and run alone because the cache directory is process-wide.
    /// Each optional split is train:end:catalog in *records*. Use the
    /// catalog size at the start of the interval to exclude later creations.
    #[test]
    #[ignore = "needs private LARP_TEST_PSO_CACHE and LARP_TEST_PSO_HISTORY directories"]
    fn chronological_history() {
        use crate::pipeline::created;
        use std::path::PathBuf;

        let cache = PathBuf::from(std::env::var_os("LARP_TEST_PSO_CACHE").unwrap());
        let history = PathBuf::from(std::env::var_os("LARP_TEST_PSO_HISTORY").unwrap());
        crate::pipeline::use_pipeline_cache(cache);
        let list = created::list();
        assert!(!list.is_empty());
        let needed = list.iter().filter_map(pixel).collect();
        let names = created::pixel_names(&needed).unwrap();
        assert!(!names.is_empty());
        let outputs = metal_prepare::dual_outputs(&list);
        let read = |file: &str| {
            let bytes = std::fs::read(history.join(file)).unwrap();
            let mut seen = HashSet::new();
            bytes
                .split(|&b| b == b'\n')
                .map(|s| s.strip_suffix(b"\r").unwrap_or(s))
                .filter(|s| s.len() == 32 && s.iter().all(u8::is_ascii_hexdigit) && seen.insert(*s))
                .map(|s| String::from_utf8(s.to_vec()).unwrap())
                .collect::<Vec<_>>()
        };
        let draws = read("drawn-pipelines.txt");
        // The two files have independent append positions. Restrict mask
        // knowledge to variants whose own first request is in the prefix.
        let variants: Vec<_> = read("quad-pipelines.txt")
            .into_iter()
            .map(|k| (quad_key(&k), k))
            .collect();
        let count = draws.len();
        let splits = std::env::var("LARP_TEST_PSO_SPLITS")
            .unwrap_or_else(|_| format!("{}:{count}:{}", count * 4 / 5, list.len()));
        for split in splits.split(',') {
            let [start, end, catalog]: [usize; 3] = split
                .split(':')
                .map(|s| s.trim().parse().unwrap())
                .collect::<Vec<_>>()
                .try_into()
                .unwrap();
            assert!(start > 0 && start < end && end <= count && catalog > 0 && catalog <= list.len());
            let prior: HashSet<_> = draws[..start].iter().cloned().collect();
            let future: HashSet<_> = draws[start..end].iter().cloned().collect();
            let masks = variants
                .iter()
                .filter(|(q, _)| prior.contains(q))
                .map(|(_, k)| k.clone())
                .collect();
            let future_masks = variants.iter().filter(|(q, _)| future.contains(q)).count();
            println!(
                "history train={start} end={end} catalog={catalog} future={} masks={future_masks}",
                future.len()
            );
            let dual = metal_prepare::dual_keys(&list[..catalog], &outputs, &prior, &masks);
            let hits: Vec<_> = dual.iter().enumerate()
                .filter_map(|(i,k)| future.contains(k).then_some(i+1)).collect();
            println!("offline dual-source candidates={} future_hits={} ranks={hits:?}", dual.len(), hits.len());
            for (related, nearby) in [(false, false), (true, false), (true, true)] {
                let (_, plan) = rank_ordered(&list[..catalog], &prior, &masks, &names, 8192, related, nearby);
                let mut hits = [0; 2];
                let mut bases = 0;
                let mut fixed = 0;
                let mut results = Vec::new();
                for (i, (key, mask)) in plan.keys.iter().enumerate() {
                    let used = if *mask {
                        future.contains(&quad_key(key))
                    } else {
                        future.contains(key)
                    };
                    hits[usize::from(*mask)] += usize::from(used);
                    bases += usize::from(!mask);
                    if bases == 256 {
                        fixed = hits[0];
                    }
                    if matches!(i + 1, 64 | 128 | 160 | 256 | 320 | 512 | 1024 | 2048 | 4096 | 8192)
                        || i + 1 == plan.keys.len()
                    {
                        results.push(format!("{}={}/{}", i + 1, hits[0], hits[1]));
                    }
                }
                println!(
                    "related={related} nearby={nearby} hits_at_256_bases={fixed} {}",
                    results.join(" ")
                );
            }
        }
    }

    #[test]
    fn missing_limits_and_memory_do_not_schedule_optional_work() {
        for raw in [None, Some(""), Some("-1"), Some("0"), Some("broken")] {
            assert_eq!(budget(raw), 0);
        }
        assert_eq!(budget(Some(" 320 ")), 320);
        assert_eq!(budget(Some("12000")), LIMIT);
        let floor = 4 << 30;
        assert!(!room(None));
        assert!(!room(Some((floor - 1, floor))));
        assert!(!room(Some((floor, floor - 1))));
        assert!(room(Some((floor, floor))));
        assert_eq!(
            preload_floor_for(PreloadNoDepthMode::Drawn, TIER_METAL_PREDICTED),
            Some(floor)
        );
        assert_eq!(preload_floor_for(PreloadNoDepthMode::Off, TIER_METAL_PREDICTED), None);
        assert!(!preload_on_creation(true, false, TIER_METAL_PREDICTED));
    }

    #[test]
    fn adjacent_variants_rank_below_the_exact_name_and_only_in_the_same_state() {
        let hints = |state, name| Hints::new(state, name).unwrap();
        let a = hints(15, "PS_sample_0123abcd_Wrapped");
        let b = hints(15, "PS_sample_0123abce_Wrapped");
        let c = hints(16, "PS_sample_0123abcd_Wrapped");
        let d = hints(15, "PS_unrelated_aaaa0000_Wrapped");
        let mut history = History::default();
        history.observe(a, false, true);
        for unseen in [b, c, d] {
            history.observe(unseen, false, false);
        }
        assert!(history.score(a, false) > history.score(b, false));
        assert!(history.score(b, false) > 0);
        assert_eq!(history.score(c, false), 0);
        assert_eq!(history.score(d, false), 0);
        assert!(Hints::new(1, "_Wrapped").is_none());
        assert!(Hints::new(1, "PS_sample_12345678").is_none());
        assert!(hints(1, "PS_sample_0123abcx_Wrapped").family.is_none());
    }

    #[test]
    fn masks_need_prior_mask_evidence_and_share_the_limit() {
        let mut history = History::default();
        let a = Hints::new(1, "sample_Wrapped").unwrap();
        let b = Hints::new(1, "other_Wrapped").unwrap();
        history.observe(a, true, false);
        assert_eq!(history.score(b, true), 0);
        history.observe(a, true, true);
        assert!(history.score(b, true) > 0);
        assert_eq!(
            merge((0..12).collect(), vec![20, 21, 22], 10, 5),
            [0, 1, 2, 3, 20, 4, 5, 6, 7, 21]
        );
        assert_eq!(
            merge((0..12).collect(), vec![20, 21, 22], 10, 10),
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 20]
        );
        assert_eq!(merge(vec![0, 1], vec![20, 21], 5, 5), [0, 1, 20]);
        assert_eq!(merge(vec![0, 1], vec![], 1, 5), [0]);
    }

    #[test]
    fn do_not_requeue_active_or_retained_work() {
        let p = Pending::new(Vec::new(), None);
        assert!(available(&p));
        for state in [MAKING, QUEUED, REQUESTED] {
            p.queue_state.store(state, Ordering::Relaxed);
            assert!(!available(&p));
        }
        p.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
        p.asked.store(0, Ordering::Relaxed);
        assert!(!available(&p));
        p.asked.store(u64::MAX, Ordering::Relaxed);
        p.warmed.store(true, Ordering::Relaxed);
        assert!(!available(&p));
        p.warmed.store(false, Ordering::Relaxed);
        p.mark_preload_drawn();
        assert!(!available(&p));
        let done = Pending::new(Vec::new(), None);
        let _ = done.made.set(None);
        assert!(!available(&done));
    }
}
