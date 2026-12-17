//! Windows replay only. Predict work, never a pipeline's identity. Only the
//! recorder/title or an already interned exact PSO can supply a job. Cache
//! bytes can neither create shader inputs nor serve as evidence of a draw.
//!
//! A profile is immutable for the duration of the process. Save operations
//! merge successful first demands into the *same* starting snapshot, so ten
//! background saves count as one visit rather than ten independent sessions.

use super::{Arc, AtomicBool, Duration, HashMap, HashSet, Mutex, OnceLock, Ordering, Pending};
use std::io::Read;

#[cfg(test)]
mod device;

type Key = u128;
const FILE: &str = "puffin-residency-v1.bin";
const TAG: &[u8; 8] = b"PFRPSO01";
const LIMIT: usize = 4096;
const MAX_EVENTS: usize = 16_384;
const FRONT: usize = 256;
const ROW: usize = 16 + 16 + 2 + 1 + 1;
const MAX_BYTES: usize = TAG.len() + LIMIT * ROW + 32;

fn windows_profile(name: &str) -> bool {
    cfg!(all(
        windows,
        feature = "replay",
        not(feature = "diagnostics")
    )) && !larp_core::host::on_wine()
        && std::env::var_os(name).is_some_and(|v| v == "1")
}

pub(in crate::pipeline) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| windows_profile("LARP_PSO_LOOKAHEAD") && super::background())
}

fn tracks() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| windows_profile("LARP_PSO_RESIDENCY"))
}

/// Recording has already observed a nonempty direct command or a possible
/// indirect draw. Keep the original Mac admission rule. On Windows avoid
/// spending credits on deliberately non-blocking variants or geometry.
#[inline]
pub(in crate::pipeline) fn record(p: &Arc<Pending>) {
    if p.made.get().is_some() || (enabled() && !blocking(p)) {
        return;
    }
    super::lead::offer(p, "record");
}

pub(in crate::pipeline) fn early() -> bool {
    static EARLY: OnceLock<bool> = OnceLock::new();
    *EARLY.get_or_init(|| enabled() && windows_profile("LARP_PSO_EARLY"))
}

/// A retained title bind is earlier than the first nonempty draw. Never
/// count a bind as a draw, and allow a rejected bind to retry on record.
pub(in crate::pipeline) fn bind(p: &Arc<Pending>) {
    if p.made.get().is_none() && !p.computes() && blocking(p) && !p.requested_or_hinted() {
        super::lead::offer(p, "bind");
    }
}

fn blocking_as(p: &Pending, variant: bool) -> bool {
    ((!variant || super::quad_variant_waits() || p.lasting())
        && (super::wait_all_graphics() || !p.is_async_geometry()))
        || p.shaders.iter().any(|shader| shader.cull)
}

fn blocking(p: &Pending) -> bool {
    blocking_as(p, p.base.is_some())
}

// Interning a new quad holds the pending object until process exit. Don't
// manufacture variants when their first-use path won't wait, or while
// speculation is closed. Admission is rechecked under the actual queue lock.
pub(in crate::pipeline) fn consider_quad(p: &Pending, existing: bool) -> bool {
    if !enabled() {
        return true;
    }
    if !blocking_as(p, true) {
        return false;
    }
    if !existing && let Err(reason) = super::hints::can_predict_quad() {
        super::lead::quad_denied(p, reason);
        return false;
    }
    true
}

pub(in crate::pipeline) fn quad_busy(p: &Pending) {
    super::lead::quad_denied(p, super::hints::Outcome::Busy);
}

/// A title-created graphics state arriving outside creation batches is a
/// stronger signal than a shader-family match. This is never called while
/// reading the creation catalogue. Share a small budget with learned hints.
pub(super) fn streamed(p: &Arc<Pending>) {
    if !super::recovering_preloads()
        && !p.computes()
        && p.made.get().is_none()
        && p.preload_tier() != super::TIER_DRAWN
        && blocking(p)
    {
        super::lead::offer(p, "stream");
        // A refused live title creation may be our only early signal.
        // Retry for a blob only, never as a pressure-exempt resident hint.
        if !p.requested_or_hinted() {
            super::forecast::stream(p);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    key: Key,
    before: Key,
    cost_ms: u16,
    visits: u8,
    age: u8,
}

impl Entry {
    // One point per ms of observed first-demand cost, plus repeat visits.
    // Age both signals together. A historical cold compile cannot displace
    // active states forever on a route the player no longer drives.
    fn score(self) -> u32 {
        (u32::from(self.cost_ms) + 32 * u32::from(self.visits.min(16))) >> self.age.min(15)
    }
}

#[derive(Clone, Copy, Debug)]
struct Demand {
    key: Key,
    frame: u64,
    cost_ms: u16,
}

#[derive(Default)]
struct Plan {
    prior: Vec<Entry>,
    front: HashSet<Key>,
    following: HashMap<Key, Vec<String>>,
}

fn key(s: &str) -> Option<Key> {
    if s.len() != 32 {
        return None;
    }
    Key::from_str_radix(s, 16).ok().filter(|k| *k != 0)
}

fn rank(rows: &mut Vec<Entry>) {
    rows.sort_unstable_by_key(|e| (std::cmp::Reverse(e.score()), e.age, e.key));
    rows.truncate(LIMIT);
}

impl Plan {
    fn from_prior(mut prior: Vec<Entry>, drawn: &HashSet<String>) -> Self {
        // A different cache, a cleared history, or a manually removed key
        // can only take jobs away. Never extend the real draw set.
        prior.retain(|e| drawn.contains(&format!("{:032x}", e.key)));
        rank(&mut prior);
        let mut front = HashSet::new();
        let mut following: HashMap<Key, Vec<String>> = HashMap::new();
        for e in prior.iter().take(FRONT) {
            if e.age > 3 || (e.cost_ms < 20 && e.visits < 2) {
                continue;
            }
            front.insert(e.key);
            if e.before != 0 && e.cost_ms >= 20 {
                let targets = following.entry(e.before).or_default();
                if targets.len() < 2 {
                    targets.push(format!("{:032x}", e.key));
                }
            }
        }
        Self {
            prior,
            front,
            following,
        }
    }

    fn learn(&self, mut seen: Vec<Demand>) -> Vec<Entry> {
        let mut rows: HashMap<Key, Entry> = self
            .prior
            .iter()
            .copied()
            .map(|e| {
                (
                    e.key,
                    Entry {
                        age: e.age.saturating_add(1),
                        ..e
                    },
                )
            })
            .collect();
        // Multiple workers can finish the same frame out of order. Use
        // actual request frames, never worker completion order. Select a
        // landmark at least twelve frames earlier, within a bounded horizon.
        seen.sort_unstable_by_key(|d| (d.frame, d.key));
        let mut next = 0;
        let mut landmark = None;
        for event in &seen {
            while next < seen.len() && event.frame.saturating_sub(seen[next].frame) >= 12 {
                landmark = Some(seen[next]);
                next += 1;
            }
            let e = rows.entry(event.key).or_insert(Entry {
                key: event.key,
                before: 0,
                cost_ms: 0,
                visits: 0,
                age: 1,
            });
            // ready() has a once-only compare-exchange. Preserve this
            // invariant even if a duplicate sample slips into the snapshot.
            if e.age == 0 {
                e.cost_ms = e.cost_ms.max(event.cost_ms);
                continue;
            }
            e.age = 0;
            e.visits = e.visits.saturating_add(1);
            e.cost_ms = event.cost_ms.max((u32::from(e.cost_ms) * 7 / 8) as u16);
            if let Some(d) = landmark
                && event.frame.saturating_sub(d.frame) <= 240
                && d.key != event.key
            {
                e.before = d.key;
            }
        }
        let mut result: Vec<_> = rows.into_values().filter(|e| e.age < 8).collect();
        rank(&mut result);
        result
    }
}

fn encode(rows: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(TAG.len() + rows.len() * ROW + 32);
    out.extend_from_slice(TAG);
    for e in rows {
        out.extend(e.key.to_le_bytes());
        out.extend(e.before.to_le_bytes());
        out.extend(e.cost_ms.to_le_bytes());
        out.extend([e.visits, e.age]);
    }
    let digest = blake3::hash(&out);
    out.extend_from_slice(digest.as_bytes());
    out
}

fn decode(buf: &[u8]) -> Option<Vec<Entry>> {
    if !(TAG.len() + 32..=MAX_BYTES).contains(&buf.len()) {
        return None;
    }
    let (body, seal) = buf.split_at(buf.len() - 32);
    let records = body.strip_prefix(TAG)?;
    if !records.len().is_multiple_of(ROW) || blake3::hash(body).as_bytes() != seal {
        return None;
    }
    let mut keys = HashSet::new();
    records
        .chunks_exact(ROW)
        .map(|r| {
            let key = Key::from_le_bytes(r[..16].try_into().ok()?);
            let before = Key::from_le_bytes(r[16..32].try_into().ok()?);
            let cost_ms = u16::from_le_bytes(r[32..34].try_into().ok()?);
            let (visits, age) = (r[34], r[35]);
            if key == 0 || before == key || visits == 0 || age >= 8 || !keys.insert(key) {
                return None;
            }
            Some(Entry {
                key,
                before,
                cost_ms,
                visits,
                age,
            })
        })
        .collect()
}

static PLAN: OnceLock<Plan> = OnceLock::new();
#[derive(Clone, Default)]
struct Session {
    events: Vec<Demand>,
    ready: usize,
    priority: usize,
    priority_ready: usize,
    record: usize,
    bind: usize,
    stream: usize,
    history: usize,
    hinted_ready: usize,
    slow: usize,
}

static SEEN: std::sync::LazyLock<Mutex<Session>> = std::sync::LazyLock::new(Default::default);
static OMITTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DIRTY: AtomicBool = AtomicBool::new(false);

pub(super) fn initialize() {
    super::route_history::initialize();
    if !tracks() {
        return;
    }
    let Some(dir) = super::super::blobs::dir() else {
        return;
    };
    PLAN.get_or_init(|| {
        let mut bytes = Vec::new();
        let prior = std::fs::File::open(dir.join(FILE))
            .ok()
            .and_then(|file| {
                file.take((MAX_BYTES + 1) as u64)
                    .read_to_end(&mut bytes)
                    .ok()
            })
            .and_then(|_| decode(&bytes))
            .unwrap_or_default();
        let plan = if prior.is_empty() {
            Plan::default()
        } else {
            Plan::from_prior(prior, super::prior_draws())
        };
        tracing::info!(
            known = plan.prior.len(),
            priority = plan.front.len(),
            landmarks = plan.following.len(),
            "pipeline residency: exact draw history loaded"
        );
        plan
    });
}

// Queue::push holds the worker lock. Only read immutable RAM here.
pub(super) fn priority(id: &str) -> bool {
    PLAN.get().is_some_and(|plan| {
        !plan.front.is_empty() && key(id).is_some_and(|k| plan.front.contains(&k))
    })
}

pub(super) fn tracking() -> bool {
    PLAN.get().is_some()
}

// None means the PSO was already published when ready() was entered.
// Even a very short cold lookup must not count as a successful prediction.
pub(super) fn first_use(p: &Pending, frame: u64, wait: Option<Duration>) {
    let Some(plan) = PLAN.get() else { return };
    if p.computes() {
        return;
    }
    let Some(id) = key(p.key()) else { return };
    if let Ok(mut seen) = SEEN.try_lock()
        && seen.events.len() < MAX_EVENTS
    {
        let ready = usize::from(wait.is_none());
        seen.ready += ready;
        if plan.front.contains(&id) {
            seen.priority += 1;
            seen.priority_ready += ready;
        }
        if let Some(hint) = p.hint.get().filter(|h| !h.failed.load(Ordering::Relaxed)) {
            match hint.source {
                "record" => seen.record += 1,
                "bind" => seen.bind += 1,
                "stream" => seen.stream += 1,
                "history" => seen.history += 1,
                _ => {}
            }
            seen.hinted_ready += ready;
        }
        let elapsed = wait.unwrap_or_default();
        seen.slow += usize::from(elapsed >= Duration::from_millis(50));
        seen.events.push(Demand {
            key: id,
            frame,
            cost_ms: u16::try_from(elapsed.as_millis()).unwrap_or(u16::MAX),
        });
        DIRTY.store(true, Ordering::Release);
    } else {
        OMITTED.fetch_add(1, Ordering::Relaxed);
    }

    // The next state may have lost its startup preload to memory pressure.
    // Never rebuild it from cache bytes. Look up the exact live Pending and
    // ask the background scheduler for admission under its current budget.
    let Some(targets) = plan.following.get(&id) else {
        return;
    };
    if !enabled() || super::recovering_preloads() {
        return;
    }
    for target in targets {
        let pending = super::SHARED
            .try_lock()
            .ok()
            .and_then(|shared| shared.as_ref()?.get(target).cloned());
        if let Some(p) = pending
            && !p.computes()
            && p.made.get().is_none()
            && blocking(&p)
        {
            super::lead::offer(&p, "history");
        }
    }
}

pub(in crate::pipeline) fn dirty() -> bool {
    DIRTY.load(Ordering::Acquire)
}

/// Called by the existing serialized cache writer, never under the queue
/// lock. File IO and ranking operate on a snapshot. Events arriving while
/// it is written set DIRTY again for the next save.
pub(in crate::pipeline) fn flush() {
    let Some(plan) = PLAN.get() else { return };
    let Some(dir) = super::super::blobs::dir() else {
        return;
    };
    if !DIRTY.swap(false, Ordering::AcqRel) {
        return;
    }
    let observed = SEEN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let count = observed.events.len();
    let rows = plan.learn(observed.events);
    super::lead::summary();
    tracing::info!(
        observed = count,
        ready = observed.ready,
        priority = observed.priority,
        priority_ready = observed.priority_ready,
        record = observed.record,
        bind = observed.bind,
        stream = observed.stream,
        history = observed.history,
        hinted_ready = observed.hinted_ready,
        waited_50ms = observed.slow,
        omitted = OMITTED.load(Ordering::Relaxed),
        "pipeline residency: cumulative first graphics uses"
    );
    if let Err(error) = super::super::manifest::write_whole(&dir.join(FILE), &encode(&rows)) {
        DIRTY.store(true, Ordering::Release);
        tracing::warn!(%error, "pipeline residency: could not save first-use history");
    } else {
        tracing::debug!(
            observed = count,
            saved = rows.len(),
            "pipeline residency: first-use history saved"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn demand(key: Key, frame: u64, cost_ms: u16) -> Demand {
        Demand {
            key,
            frame,
            cost_ms,
        }
    }
    fn roster(keys: impl IntoIterator<Item = Key>) -> HashSet<String> {
        keys.into_iter().map(|id| format!("{id:032x}")).collect()
    }

    #[test]
    fn learns_exact_keys_in_frame_order_without_learning_this_route_during_play() {
        let plan = Plan::default();
        let rows = plan.learn(vec![
            demand(1, 10, 0),
            demand(4, 22, 4),
            demand(3, 22, 630),
            demand(2, 11, 0),
            demand(5, 310, 11000),
            demand(3, 22, 17),
        ]);
        assert_eq!(rows.len(), 5);
        assert!(plan.front.is_empty() && plan.following.is_empty());
        let next = Plan::from_prior(rows.clone(), &roster([1, 2, 3, 4, 5]));
        assert_eq!(next.front, HashSet::from([3, 5]));
        assert_eq!(next.following[&1], [format!("{:032x}", 3)]);
        assert_eq!(next.following.len(), 1);
        assert_eq!(next.prior.iter().find(|r| r.key == 3).unwrap().visits, 1);
        let cleared = Plan::from_prior(rows, &roster([2, 4]));
        assert!(cleared.front.is_empty() && cleared.following.is_empty());
    }

    #[test]
    fn snapshots_are_idempotent_and_a_return_visit_beats_stale_keys() {
        let cycle = vec![demand(1, 0, 0), demand(2, 12, 1000)];
        let baseline = Plan::default();
        let rows = baseline.learn(cycle.clone());
        assert_eq!(baseline.learn(cycle), rows);
        let mut next = Plan::from_prior(rows, &roster([1, 2]));
        for _ in 0..8 {
            let trained = next.learn(vec![demand(1, 3, 1)]);
            next = Plan::from_prior(trained, &roster([1, 2]));
            assert!(next.front.contains(&1));
        }
        assert_eq!(next.prior.len(), 1);
        assert_eq!(next.prior[0].visits, 9);
    }

    #[test]
    fn memory_and_trigger_fanout_stay_bounded() {
        let mut seen = vec![demand(1, 1, 10000)];
        seen.extend((2..=MAX_EVENTS).map(|i| demand(i as Key, 30, 50)));
        let rows = Plan::default().learn(seen);
        assert_eq!(rows.len(), LIMIT);
        assert_eq!(encode(&rows).len(), MAX_BYTES);
        let next = Plan::from_prior(rows, &roster(1..=LIMIT as Key));
        assert_eq!(next.front.len(), FRONT);
        assert_eq!(
            next.following[&1],
            [format!("{:032x}", 2), format!("{:032x}", 3)]
        );
    }

    #[test]
    fn malformed_or_partial_profile_cannot_supply_pipeline_state() {
        let row = Entry {
            key: 4,
            before: 2,
            cost_ms: 250,
            visits: 3,
            age: 0,
        };
        let bytes = encode(&[row]);
        assert_eq!(decode(&bytes), Some(vec![row]));
        for i in 0..bytes.len() {
            assert!(decode(&bytes[..i]).is_none());
            let mut corrupted = bytes.clone();
            corrupted[i] ^= 1;
            assert!(decode(&corrupted).is_none());
        }
        for bad in [
            Entry { key: 0, ..row },
            Entry { before: 4, ..row },
            Entry { visits: 0, ..row },
            Entry { age: 8, ..row },
        ] {
            assert!(decode(&encode(&[bad])).is_none());
        }
        assert!(decode(&encode(&[row, row])).is_none());
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_none());
        assert!(key("abc").is_none());
        assert!(key("00000000000000000000000000000000").is_none());
    }

    #[test]
    #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
    fn two_process_cache_restores_priority_without_mutating_draw_or_quad_history() {
        use super::super::super::blobs;
        use super::super::{Pending, QUEUED, Queue, REQUESTED, TIER_DRAWN};
        use std::fs;
        if let Some(stage) = std::env::var_os("PUFFIN_TEST_RESIDENCY_STAGE") {
            let root = std::env::current_dir().unwrap();
            blobs::use_pipeline_cache(root.clone());
            initialize();
            assert!(tracking());
            let job = |id: Key| {
                let mut p = Pending::new(Vec::new(), None);
                p.key = format!("{id:032x}");
                p.preload_tier.store(TIER_DRAWN, Ordering::Relaxed);
                Arc::new(p)
            };
            let (slow, ordinary, real) = (job(1), job(2), job(3));
            if stage == "first" {
                assert!(!priority(slow.key()));
                first_use(&ordinary, 2, None);
                first_use(&slow, 32, Some(Duration::from_millis(700)));
                let counts = SEEN.lock().unwrap().clone();
                assert_eq!((counts.ready, counts.slow, counts.events.len()), (1, 1, 2));
                assert!(dirty());
                flush();
                assert!(!dirty());
                assert!(!priority(slow.key()));
            } else {
                assert!(priority(slow.key()) && !priority(ordinary.key()));
                let mut q = Queue::new();
                q.push(&ordinary, QUEUED);
                q.push(&slow, QUEUED);
                q.push(&real, REQUESTED);
                for expected in [&real, &slow, &ordinary] {
                    assert!(Arc::ptr_eq(&q.pop(0).unwrap(), expected));
                }
                assert!(!dirty());
            }
            return;
        }
        let root = std::env::temp_dir().join(format!("puffin-residency-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let history = format!("{:032x}\n{:032x}\n", 1, 2);
        fs::write(root.join("drawn-pipelines.txt"), &history).unwrap();
        for stage in ["first", "next"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(&root)
                .env("PUFFIN_TEST_RESIDENCY_STAGE",stage)
                .env("LARP_PSO_RESIDENCY","1")
                .args(["--exact","pipeline::make::lookahead::tests::two_process_cache_restores_priority_without_mutating_draw_or_quad_history"])
                .output().unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                fs::read_to_string(root.join("drawn-pipelines.txt")).unwrap(),
                history
            );
            assert!(!root.join("quad-pipelines.txt").exists());
        }
        fs::remove_file(root.join(FILE)).unwrap();
        fs::remove_file(root.join("drawn-pipelines.txt")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
