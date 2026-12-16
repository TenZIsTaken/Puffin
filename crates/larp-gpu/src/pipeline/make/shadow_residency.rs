//! Retain shadow preloads close to a known use of the same graphics
//! state. This is a residency prediction only. Every candidate still
//! follows the usual priority, compilation, blob and publication paths.

use super::*;
use super::super::manifest;
use std::cell::Cell;

pub(super) fn enabled(lazy: bool, replay_drawn: bool, plan: Predictions) -> bool {
    use std::env::var_os;
    var_os("LARP_SHADOW_RESIDENCY").is_some_and(|v| v == "near128")
        && !lazy && !replay_drawn && !plan.cuts && !plan.siblings
        && !crate::host::on_wine()
        && [
            "LARP_SKIP_PIPELINES", "LARP_KEEP_GRAPHICS_PIPELINES", "LARP_KEEP_MIN_FREE_MB",
            "LARP_CUT_PSO_PRELOAD", "LARP_WARM_SIBLINGS", "LARP_LAZY_DRAWN_REPLAY",
            "LARP_D3D12_GBV", "LARP_D3D12_DEBUG", "LARP_PSO_PREBIND", "LARP_WARP",
            "LARP_PIPELINE_BLOBS", "LARP_SHADER_SAVE", "LARP_PSO_BIND_TRACE_US",
        ].iter().all(|name| var_os(name).is_none())
        && var_os("LARP_LAZY_PIPELINES").is_none_or(|v| v == "0")
        && var_os("LARP_CULL_FIRST").is_none_or(|v| v == "1")
        && var_os("LARP_PRELOAD_NO_DEPTH").is_none_or(|v| v == "auto")
        && var_os("LARP_WARM_MANIFEST").is_none_or(|v| v == "1" || v == "on")
        && manifest::mode() == manifest::Mode::On
        && preload_no_depth_mode() == PreloadNoDepthMode::Auto
        && !prebind::enabled() && wait_all_graphics() && quad_variant_waits()
        && HEARTBEAT.load(Ordering::Relaxed) != 0 && waits_for_all()
}

struct Selection<'a> {
    known: usize,
    near: usize,
    far: Vec<&'a Arc<Pending>>,
}

fn speculative(p: &Pending) -> bool {
    p.base.is_none() && p.preload_tier() == TIER_NO_DEPTH_SHADOW
        && p.graphics.as_ref().is_some_and(|g| {
            g.targets.NumRenderTargets == 0 && !g.is_depth_tested_geometry()
        })
        && !p.shaders.is_empty() && p.shaders.iter().all(|s| {
            matches!(s.stage, "mesh" | "vertex" | "pixel")
                && !s.cull && !crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str())
        })
}

fn select<'a>(
    rows: &'a [Arc<Pending>],
    drawn: &HashSet<String>,
    masks: &HashSet<String>,
) -> Option<Selection<'a>> {
    if drawn.is_empty() || masks.is_empty() {
        return None;
    }
    let mut result = Selection { known: 0, near: 0, far: Vec::new() };
    let mut anchors = HashMap::<&str, Vec<usize>>::new();
    let mut candidates = Vec::new();
    let mut keys = HashSet::new();
    let (mut draws, mut variants) = (0, 0);
    // Preserve absolute ordinals including compute. Both directions are
    // legitimate here because the *entire* list is from the prior launch.
    for (i, p) in rows.iter().enumerate() {
        let key = p.key();
        if p.base.is_some() || !keys.insert(key) || p.computes() != p.graphics.is_none() {
            return None;
        }
        let Some(g) = p.graphics.as_ref() else { continue };
        let base = drawn.contains(key);
        let quad = drawn.contains(&quad_key(key));
        let mask = masks.contains(key);
        draws += usize::from(base) + usize::from(quad);
        variants += usize::from(mask);
        if base || quad || mask {
            anchors.entry(g.describe()).or_default().push(i);
            result.known += 1;
        } else if speculative(p) {
            candidates.push((i, g.describe(), p));
        }
    }
    if draws != drawn.len() || variants != masks.len() {
        return None;
    }
    for (i, state, p) in candidates {
        if anchors.get(state).is_some_and(|positions| {
            let first = positions.partition_point(|&j| j < i.saturating_sub(128));
            positions.get(first).is_some_and(|&j| j <= i.saturating_add(128))
        }) {
            result.near += 1;
        } else {
            result.far.push(p);
        }
    }
    Some(result)
}

// SHARED owns the interned Pending objects for this process. This is a
// bounded startup side table, leaving Pending and every drawing path alone.
static PLAN: OnceLock<HashMap<usize, String>> = OnceLock::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);
static RELEASES: AtomicUsize = AtomicUsize::new(0);

pub(super) fn install(rows: &[Arc<Pending>], drawn: &HashSet<String>, masks: &HashSet<String>) {
    let Some(selected) = select(rows, drawn, masks) else { return };
    if selected.far.is_empty() || selected.far.len() > 8192 {
        return;
    }
    let names: HashMap<_, _> = selected.far.iter().filter_map(|p| {
        let expected = manifest::expected(p.key())?;
        untouched(p, NOT_QUEUED).then_some((Arc::as_ptr(p) as usize, expected))
    }).collect();
    let admitted = names.len();
    if admitted == 0 {
        return;
    }
    // Serialize activation with the end of HOLD. A late reader is inert.
    {
        let Ok(_queue) = QUEUE.lock() else { return };
        if !startup_active() || PLAN.set(names).is_err() {
            return;
        }
        ACTIVE.store(true, Ordering::Release);
    }
    tracing::info!(known = selected.known, near = selected.near, far = selected.far.len(), admitted,
        "pipelines: shadow residency near128");
}

pub(super) fn finish() {
    if ACTIVE.swap(false, Ordering::AcqRel) {
        tracing::info!(released = RELEASES.load(Ordering::Relaxed), "pipelines: shadow residency near128 finished");
    }
}

fn untouched(p: &Pending, state: u8) -> bool {
    p.queue_state.load(Ordering::Relaxed) == state && !p.warmed.load(Ordering::Relaxed)
        && p.made.get().is_none() && !p.requested_or_hinted() && speculative(p)
}

// A matching name alone can also mean a failed cache load followed by
// uncached creation. Observe only the result of the existing driver call.
#[derive(Clone, Copy)]
struct Watch {
    expected: &'static str,
    calls: u8,
    loaded: bool,
}

thread_local! {
    static WATCH: Cell<Option<Watch>> = const { Cell::new(None) };
}

fn update(f: impl FnOnce(&mut Watch)) {
    WATCH.with(|slot| {
        if let Some(mut w) = slot.get() {
            f(&mut w);
            slot.set(Some(w));
        }
    });
}

pub(in crate::pipeline) fn begin_driver() {
    if ACTIVE.load(Ordering::Relaxed) {
        update(|w| w.calls = w.calls.saturating_add(1));
    }
}

pub(in crate::pipeline) fn loaded(name: &str) {
    if ACTIVE.load(Ordering::Relaxed) {
        update(|w| w.loaded = w.expected == name);
    }
}

pub(super) struct Attempt {
    expected: &'static str,
    hit: Cell<bool>,
}

pub(super) fn attempt(p: &Pending, keep: bool, prebind: bool) -> Option<Attempt> {
    if !keep || prebind || !ACTIVE.load(Ordering::Acquire) || WORKER_POOL.get() != Some(&true) {
        return None;
    }
    let expected = PLAN.get()?.get(&(std::ptr::from_ref(p) as usize))?;
    untouched(p, MAKING).then(|| Attempt { expected, hit: Cell::new(false) })
}

impl Attempt {
    pub(super) fn observe<T>(&self, host: impl FnOnce() -> T) -> T {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                WATCH.set(None);
            }
        }
        let _reset = Reset;
        self.hit.set(false);
        // Nested construction invalidates both observations.
        if WATCH.take().is_some() {
            return host();
        }
        WATCH.set(Some(Watch { expected: self.expected, calls: 0, loaded: false }));
        let made = host();
        self.hit.set(matches!(WATCH.take(), Some(Watch { calls: 1, loaded: true, .. })));
        made
    }

    pub(super) fn release(self, p: &Pending, made: Option<&HostPipeline>) -> bool {
        let Some(host) = made else { return false };
        if !self.hit.get() || host.compute || host.quad_stage || host.record.is_some()
            || host.grade.is_some() || host.table_sibling.is_some() || host.bind_trace.is_some()
            || host.stages.len() != p.shaders.len()
            || host.stages.iter().any(|s| s.quad || s.lean || s.fallback)
            || manifest::expected(p.key()).as_deref() != Some(self.expected)
        {
            return false;
        }
        let Ok(queue) = QUEUE.lock() else { return false };
        if startup_active() && release_locked(&queue, p) {
            RELEASES.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        false
    }
}

fn release_locked(queue: &Queue, p: &Pending) -> bool {
    untouched(p, MAKING) && p.release_unasked_locked(queue, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::tests::test_shader;

    fn mesh(n: usize) -> Arc<Pending> {
        Arc::new(Pending::new(
            vec![test_shader("mesh", &format!("{n:016x}"))],
            Some(Arc::new(GraphicsState::default())),
        ))
    }

    #[test]
    fn near128_uses_exact_state_and_original_ordinals_on_both_sides() {
        let mut rows: Vec<_> = (0..259).map(mesh).collect();
        rows[3] = Arc::new(Pending::new(vec![test_shader("compute", "0000000000000003")], None));
        rows[256] = Arc::new(Pending::new(vec![test_shader("compute", "0000000000000100")], None));
        // Same apparent tier, different full graphics state.
        let mut state = GraphicsState::default();
        state.topology.0 += 1;
        rows[130] = Arc::new(Pending::new(rows[130].shaders.clone(), Some(Arc::new(state))));
        let key = rows[129].key();
        let drawn = HashSet::from([quad_key(key)]);
        let masks = HashSet::from([key.to_owned()]);
        let selection = select(&rows, &drawn, &masks).unwrap();
        assert_eq!((selection.known, selection.near), (1, 253));
        assert!(selection.far.iter().map(|p| p.key()).eq([rows[0].key(), rows[130].key(), rows[258].key()]));
        let mut unknown = drawn.clone();
        unknown.insert("unresolved".into());
        assert!(select(&rows, &unknown, &masks).is_none());
        assert!(select(&rows, &drawn, &HashSet::new()).is_none());
        rows.push(rows[0].clone());
        assert!(select(&rows, &drawn, &masks).is_none());
    }

    #[test]
    fn near128_excludes_known_variants_and_speculation_of_other_kinds() {
        let rows: Vec<_> = (0..300).map(mesh).collect();
        let drawn = HashSet::from([rows[0].key().to_owned(), quad_key(rows[1].key())]);
        let masks = HashSet::from([rows[2].key().to_owned()]);
        rows[150].mark_preload_drawn();
        rows[151].preload_tier.store(TIER_PREDICTED, Ordering::Relaxed);
        let s = select(&rows, &drawn, &masks).unwrap();
        assert_eq!((s.known, s.near, s.far.len()), (3, 128, 167));
        assert!(!speculative(&Pending::quad_of(&rows[1])));
        let mut cull = test_shader("vertex", "00000000000000ff");
        Arc::get_mut(&mut cull).unwrap().cull = true;
        for shader in [cull, test_shader("pixel", crate::draw::BAKE_PIXEL_SHADERS[0])] {
            let p = Pending::new(vec![shader], Some(Arc::new(GraphicsState::default())));
            p.preload_tier.store(TIER_NO_DEPTH_SHADOW, Ordering::Relaxed);
            assert!(!speculative(&p));
        }
    }

    #[test]
    fn near128_release_serializes_with_demand_and_hint_on_either_side() {
        for earlier in [false, true] {
            for hint in [false, true] {
                let p = mesh(0);
                let queue = Mutex::new(Queue::new());
                p.queue_state.store(MAKING, Ordering::Relaxed);
                assert!(untouched(&p, MAKING));
                if !earlier {
                    let mut q = queue.lock().unwrap();
                    assert!(release_locked(&q, &p));
                    assert!(p.warmed.load(Ordering::Relaxed));
                    assert_eq!(q.push(&p, QUEUED), None);
                }
                if hint {
                    assert!(hints::test_admit(&p, &queue));
                } else {
                    p.asked.store(0, Ordering::Relaxed);
                    assert_eq!(queue.lock().unwrap().push(&p, REQUESTED), (!earlier).then_some(true));
                }
                let mut q = queue.lock().unwrap();
                if !earlier {
                    assert!(Arc::ptr_eq(&q.pop_requested(0).unwrap(), &p));
                }
                assert!(q.pop_requested(1).is_none());
                assert!(!release_locked(&q, &p));
                assert_eq!(p.queue_state.load(Ordering::Relaxed), MAKING);
            }
        }
        for reason in 0..3 {
            let p = mesh(1);
            p.queue_state.store(MAKING, Ordering::Relaxed);
            match reason {
                0 => p.mark_preload_drawn(),
                1 => assert!(p.made.set(None).is_ok()),
                _ => p.warmed.store(true, Ordering::Relaxed),
            }
            assert!(!release_locked(&Queue::new(), &p));
        }
    }

    #[test]
    fn near128_requires_one_matching_driver_cache_success() {
        let attempt = Attempt { expected: "a", hit: Cell::new(false) };
        let called = || update(|w| w.calls += 1);
        let hit = |name: &str| update(|w| w.loaded = w.expected == name);
        for (calls, name, valid) in [(0, "a", false), (1, "a", true), (1, "", false), (1, "b", false), (2, "a", false)] {
            attempt.observe(|| {
                for _ in 0..calls { called(); }
                if !name.is_empty() { hit(name); }
            });
            assert_eq!(attempt.hit.get(), valid);
        }
        let nested = Attempt { expected: "a", hit: Cell::new(false) };
        attempt.observe(|| {
            called();
            hit("a");
            nested.observe(|| {
                called();
                hit("a");
            });
        });
        assert!(!attempt.hit.get() && !nested.hit.get());
        assert!(WATCH.take().is_none());
    }

    #[test]
    #[ignore = "run alone with LARP_TEST_PSO_CACHE pointing to a private populated pipelines directory"]
    fn shadow_residency_archived_plan() {
        use crate::pipeline::created;
        let dir = std::env::var_os("LARP_TEST_PSO_CACHE").unwrap();
        crate::pipeline::use_pipeline_cache(dir.into());
        let mut trusted = true;
        let list = created::residency::list(&mut trusted);
        assert!(trusted);
        let drawn = created::drawn();
        let masks = created::quads();
        let mut stored = created::residency::containers(&mut trusted, &list, &drawn, &masks);
        assert!(trusted);
        let rows: Vec<_> = list.into_iter().map(|record| {
            let shaders = record.shaders.iter().map(|(stage, hash)| stored.get_mut(hash).unwrap().resolve(stage)).collect();
            let p = Arc::new(Pending::new(shaders, record.graphics()));
            assert!(matches!(listed_quad_key(&record.shaders, &p), Cow::Borrowed(_)));
            p
        }).collect();
        let selected = select(&rows, &drawn, &masks).unwrap();
        let mut keys: Vec<_> = selected.far.iter().map(|p| p.key()).collect();
        keys.sort_unstable();
        let mut digest = blake3::Hasher::new();
        for key in keys {
            digest.update(key.as_bytes()).update(b"\n");
        }
        eprintln!("near128 rows={} known={} near={} far={} blake3={}",
            rows.len(), selected.known, selected.near, selected.far.len(), digest.finalize());
        assert!(!selected.far.is_empty() && selected.near > 0);
    }
}
