//! Optional draw keys from an independent route. The local title supplies
//! every shader, state and stage. A donor file cannot create a pipeline,
//! change a descriptor, attest to a blob or count as a local draw.
use super::{Arc, HashSet, OnceLock, Ordering, Pending, TIER_ROUTE};
use std::io::Read;
use std::sync::atomic::AtomicU64;

const MAX_BYTES: usize = 2 << 20;
const LIMIT: usize = 64;
static ROUTE: OnceLock<HashSet<String>> = OnceLock::new();
static MATCHED: AtomicU64 = AtomicU64::new(0);
static QUEUED: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static READY: AtomicU64 = AtomicU64::new(0);

/// Read a copy of drawn-pipelines.txt in first-observation order. A bad
/// suffix rejects the entire input, even after filling the quota. Refuse
/// oversized or non-file input without retaining a prefix.
fn read(source: impl Read, local: &HashSet<String>) -> Option<HashSet<String>> {
    let mut text = String::new();
    source
        .take((MAX_BYTES + 1) as u64)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > MAX_BYTES {
        return None;
    }
    let mut selected = HashSet::new();
    for k in text.lines() {
        if k.len() != 32
            || !k
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        {
            return None;
        }
        if selected.len() < LIMIT && !local.contains(k) {
            selected.insert(k.to_owned());
        }
    }
    Some(selected)
}

pub(super) fn initialize() {
    if !super::forecast::enabled() {
        return;
    }
    let Some(file) = std::env::var_os("LARP_PSO_ROUTE_HISTORY") else {
        return;
    };
    if file.is_empty() {
        return;
    }
    ROUTE.get_or_init(|| {
        let path = std::path::Path::new(&file);
        let plan = path
            .is_file()
            .then(|| std::fs::File::open(path).ok())
            .flatten()
            .and_then(|file| read(file, super::prior_draws()));
        if let Some(selected) = plan {
            tracing::info!(
                keys = selected.len(),
                "pipeline route: independent keys accepted for matching"
            );
            selected
        } else {
            tracing::warn!("pipeline route: ignored unreadable or invalid key list");
            HashSet::new()
        }
    });
}

pub(super) fn slots() -> usize {
    ROUTE.get().map_or(0, HashSet::len)
}

#[cfg(all(test, windows, feature = "replay", not(feature = "diagnostics")))]
pub(super) fn fixture(bytes: &[u8]) {
    assert!(super::forecast::enabled() && std::env::var_os("LARP_PSO_ROUTE_HISTORY").is_none());
    let keys = read(bytes, super::prior_draws()).unwrap();
    ROUTE.set(keys).expect("fresh isolated fixture");
}

pub(super) fn contains(key: &str) -> bool {
    ROUTE.get().is_some_and(|r| r.contains(key))
}

/// Use the title's *own* early creation batches, even before a local
/// catalogue exists. Deferred forecasts never extend the phase fence.
pub(super) fn created(p: &Arc<Pending>, drawn: bool, variant: bool) {
    if slots() == 0
        || variant
        || p.computes()
        || p.graphics.is_none()
        || p.shaders.is_empty()
        || super::super::skipped_shader(&p.shaders).is_some()
    {
        return;
    }
    if !drawn && contains(p.key()) {
        offer(p);
    }
    if super::quad_variant_waits() && contains(&super::quad_key(p.key())) {
        offer(&super::shared(Pending::quad_of(p)));
    }
}

fn offer(p: &Arc<Pending>) {
    let tier = p.preload_tier();
    if !super::forecast::base_tier(tier)
        || p.made.get().is_some()
        || p.requested_or_hinted()
        || p.preload_tier
            .compare_exchange(tier, TIER_ROUTE, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    MATCHED.fetch_add(1, Ordering::Relaxed);
    // Startup selections go behind known draws. The worker rechecks
    // residency headroom and the ordinary predicted preloads can decline.
    let retain = super::recovering_preloads() && super::mask_preload::room();
    if retain {
        super::queue(p);
        QUEUED.fetch_add(1, Ordering::Relaxed);
    }
    super::forecast::route(p);
    if super::lead::enabled() {
        tracing::info!(key=%p.key(), quad=p.base.is_some(), retain, "pipeline route: title match");
    }
}

pub(super) fn used(p: &Pending, ready: bool) {
    if contains(p.key()) {
        USED.fetch_add(1, Ordering::Relaxed);
        READY.fetch_add(u64::from(ready), Ordering::Relaxed);
        if super::lead::enabled() {
            tracing::info!(key=%p.key(), quad=p.base.is_some(), ready,
                primed=p.preload_tier()==super::TIER_PRIME, warmed=p.warmed.load(Ordering::Relaxed),
                "pipeline route: first local demand");
        }
    }
}

pub(super) fn summary() {
    if slots() > 0 {
        tracing::info!(
            keys = slots(),
            matched = MATCHED.load(Ordering::Relaxed),
            offered = QUEUED.load(Ordering::Relaxed),
            used = USED.load(Ordering::Relaxed),
            ready = READY.load(Ordering::Relaxed),
            "pipeline route: cumulative"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_creation_cannot_requeue_a_parked_route() {
        use super::super::{
            PreloadNoDepthMode, TIER_PREDICTED, preload_floor_for, preload_on_creation,
        };
        assert!(!preload_on_creation(true, false, TIER_ROUTE));
        assert!(!super::super::forecast::base_tier(TIER_ROUTE));
        assert_eq!(
            preload_floor_for(PreloadNoDepthMode::Auto, TIER_ROUTE),
            preload_floor_for(PreloadNoDepthMode::Auto, TIER_PREDICTED)
        );
    }

    #[test]
    fn bounded_route_excludes_drawn_and_preserves_first_distinct_keys() {
        let mut file = format!("{:032x}\r\n", 1);
        for i in 1..=LIMIT + 3 {
            file.push_str(&format!("{i:032x}\n{i:032x}\n"));
        }
        let drawn = HashSet::from([format!("{:032x}", 1)]);
        let selected = read(file.as_bytes(), &drawn).unwrap();
        assert_eq!(
            selected,
            (2..=LIMIT + 1).map(|i| format!("{i:032x}")).collect()
        );
        assert_eq!(drawn.len(), 1);
        file.push_str("bad\n");
        assert!(read(file.as_bytes(), &drawn).is_none());
        assert!(read(&vec![b'a'; MAX_BYTES + 1][..], &drawn).is_none());
        assert!(read("A".repeat(32).as_bytes(), &drawn).is_none());
    }
}
