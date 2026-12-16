//! Opt-in retention of an idle, exact mip suffix through a Weak reference.
//! A finer image must have copied *every* level from this particular older
//! image. Never substitute its descriptor or its Arc for the old one. The
//! only way to avoid an ordinary miss is to find the original Hosted alive.
//!
//! All decisions use the handles lock. No weak entry is a store user and
//! none can keep a texture or GPU allocation alive. Only the compaction
//! worker relinquishes a store hold, outside every lock. The existing
//! descriptor, linger, submission and final COM retirement paths apply.

use super::*;
use std::sync::Weak;

const PENDING: usize = 1024;
const GHOSTS: usize = 2048;
const CHECKS: usize = 64;
const DROPS: usize = 8;
const DROP_BYTES: u64 = 32 << 20;
const EXPIRE: u64 = 120;
const HISTORY: u64 = 600;
static GROWTH_COPIES: AtomicU64 = AtomicU64::new(0);
static PROVED: AtomicU64 = AtomicU64::new(0);

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    cfg!(all(windows, feature = "replay", not(feature = "diagnostics")))
        && *ON.get_or_init(|| {
            std::env::var_os("LARP_WEAK_MIP_SUFFIX").is_some_and(|v| v == "1")
                && !crate::host::on_wine()
                && current_compaction_mode() == CompactionMode::Worker
        })
}

fn ordinary(r: &Record, name: Name) -> bool {
    r.range.kind == Kind::InPlace
        && !r.range.shifted
        && !r.range.cpu_read
        && r.loaded.is_none()
        && r.range.content
            == Some(Content {
                path: name.path,
                index: name.index,
            })
        && r.key == crate::resource::placed_desc_key(&r.range.desc)
        && r.shown_whole
        && r.shown_hashes.is_none()
        && r.changes.is_empty()
}

// Restrict the proof to one non-MSAA color plane, a single slice and
// unambiguous mip numbering. No leading padding levels on either texture.
fn image(shape: &Shape, d: &D3D12_RESOURCE_DESC, first: u32) -> bool {
    let layout = shape.layout();
    let desc = &layout.desc;
    desc.dimension == larp_formats::texture::Dimension::Tex2d
        && desc.samples == 1
        && layout.slices == 1
        && desc.depth == 1
        && first < desc.mips
        && desc.mips <= 16
        && shape.levels() == (first, first)
        && d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.Width == u64::from((desc.width >> first).max(1))
        && d.Height == (desc.height >> first).max(1)
        && d.DepthOrArraySize == 1
        && d.Flags == D3D12_RESOURCE_FLAG_NONE
        && d.SampleDesc.Quality == 0
        && single_plane_subresources(d) == Some(desc.mips - first)
        // DXGI families RGBA8, R8, BC1..5, BC6H and BC7.
        && matches!(d.Format.0, 27..=32 | 60..=64 | 70..=84 | 94..=99)
}

fn copied(
    old: (&Shape, &D3D12_RESOURCE_DESC, u32),
    new: (&Shape, &D3D12_RESOURCE_DESC, u32),
    delta: (u32, u32),
    pairs: &[(u32, u32)],
) -> bool {
    let ((a, from, coarse), (b, into, fine)) = (old, new);
    fine < coarse
        && delta == (fine, coarse)
        && a.layout().desc == b.layout().desc
        && from.Format == into.Format
        && image(a, from, coarse)
        && image(b, into, fine)
        && pairs
            .iter()
            .copied()
            .eq((coarse..a.layout().desc.mips).map(|l| (l - coarse, l - fine)))
}

/// Called only for a complete fresh change, never a store hit. Check the
/// actual ordered source/destination subresources and resource identities.
pub(super) fn proven(
    r: &Record,
    name: Option<Name>,
    first: u32,
    delta: (u32, u32),
    shape: &Shape,
    new: &Arc<Hosted>,
    ops: &[Op],
) -> bool {
    let [
        Op::Copy {
            from,
            into,
            subresources,
        },
    ] = ops
    else {
        return false;
    };
    let Some((coarse, before, old)) = &r.shown else {
        return false;
    };
    if first >= *coarse {
        return false;
    }
    GROWTH_COPIES.fetch_add(1, Relaxed);
    let Some(old_name) = r.shown_name else {
        return false;
    };
    let exact = ordinary(r, old_name)
        && name == Some(Name { first, ..old_name })
        && old_name.first == *coarse
        && r.target == first
        && Arc::ptr_eq(from, old)
        && Arc::ptr_eq(into, new)
        && !Arc::ptr_eq(old, new)
        && old.made().is_some()
        && new.made().is_some()
        && copied(
            (before, old.desc(), *coarse),
            (shape, new.desc(), first),
            delta,
            subresources,
        );
    if exact {
        PROVED.fetch_add(1, Relaxed);
    }
    exact
}

struct Candidate {
    handle: u64,
    key: [u32; 14],
    old: Name,
    new: Name,
    source: Weak<Hosted>,
    destination: Weak<Hosted>,
    since: u64,
    bytes: u64,
    offered: u64,
    wait_for: Option<u64>,
}

// A dead Weak is discarded on observation. Keep the key for one bounded
// first-request check. A hit, replacement or miss closes the entry and
// protects that name against immediate demotion on another growth.
struct Ghost {
    key: [u32; 14],
    held: Option<Weak<Hosted>>,
    bytes: u64,
    frame: u64,
    closed: bool,
}

#[derive(Copy, Clone, Default, Debug)]
struct Counts {
    offered: u64,
    overflow: u64,
    stale: u64,
    demoted: u64,
    demoted_bytes: u64,
    expired_hosted: u64,
    expired_hosted_bytes: u64,
    restored: u64,
    restored_bytes: u64,
    missed_read: u64,
    missed_drop: u64,
    missed_bytes: u64,
    superseded: u64,
    unmade: u64,
    unobserved_live: u64,
    aged: u64,
}

#[derive(Default)]
pub(super) struct Tracker {
    pending: VecDeque<Candidate>,
    ghosts: HashMap<Name, Ghost>,
    order: VecDeque<Name>,
    counts: Counts,
}

pub(super) fn offer(
    store: &mut Store,
    handle: u64,
    old: Name,
    source: &Arc<Hosted>,
    new: Name,
    destination: &Arc<Hosted>,
) {
    let Some(s) = store.by_name.get(&old) else { return };
    if s.users != 0 || !Arc::ptr_eq(source, &s.hosted) || !(65536..=(16 << 20)).contains(&s.bytes) {
        return;
    }
    let t = store.suffixes.get_or_insert_with(Default::default);
    if t.ghosts.contains_key(&old) {
        return;
    }
    if t.pending.len() >= PENDING || t.pending.try_reserve(1).is_err() {
        t.counts.overflow += 1;
        return;
    }
    t.pending.push_back(Candidate {
        handle,
        key: s.key,
        old,
        new,
        source: Arc::downgrade(source),
        destination: Arc::downgrade(destination),
        since: s.since,
        bytes: s.bytes,
        offered: crate::frame::current(),
        wait_for: None,
    });
    t.counts.offered += 1;
}

impl Ghost {
    fn observe(&mut self, counts: &mut Counts) {
        if self.held.as_ref().is_some_and(|w| w.strong_count() == 0) {
            self.held = None;
            counts.expired_hosted += 1;
            counts.expired_hosted_bytes += self.bytes;
        }
    }
}

impl Tracker {
    pub(super) fn superseded(&mut self, name: Name) {
        if let Some(g) = self.ghosts.get_mut(&name).filter(|g| !g.closed) {
            // The replacement must win permanently, even if it subsequently
            // leaves the ordinary cache before the original lease expires.
            g.observe(&mut self.counts);
            self.counts.unobserved_live += u64::from(g.held.take().is_some());
            g.closed = true;
            self.counts.superseded += 1;
        }
    }

    fn age(&mut self, frame: u64) {
        for _ in 0..CHECKS.min(self.order.len()) {
            let Some(name) = self.order.pop_front() else { break };
            let Some(g) = self.ghosts.get_mut(&name) else {
                continue;
            };
            g.observe(&mut self.counts);
            if frame.saturating_sub(g.frame) < HISTORY {
                self.order.push_back(name);
            } else {
                self.counts.aged += 1;
                self.counts.unobserved_live += u64::from(g.held.is_some());
                self.ghosts.remove(&name);
            }
        }
    }
}

/// Restore only the original immutable resource and only for an exact
/// lookup. Give the open change the same hold it gets via Store::find.
/// Never let a stale ghost hide a replacement or correct a key mismatch.
pub(super) fn restore(store: &mut Store, name: Name, key: &[u32; 14], drop_only: bool) -> Option<Arc<Hosted>> {
    let t = store.suffixes.as_mut()?;
    let g = t.ghosts.get_mut(&name)?;
    if g.closed || g.key != *key || store.by_name.contains_key(&name) {
        return None;
    }
    g.closed = true;
    let Some(hosted) = g.held.as_ref().and_then(Weak::upgrade) else {
        g.observe(&mut t.counts);
        t.counts.missed_drop += u64::from(drop_only);
        t.counts.missed_read += u64::from(!drop_only);
        t.counts.missed_bytes += g.bytes;
        return None;
    };
    g.held = None;
    // Preserve Store::find's failure guard even though the original
    // admission required a successful, immutable OnceLock result.
    if hosted.unmade() {
        t.counts.unmade += 1;
        return None;
    }
    t.counts.restored += 1;
    t.counts.restored_bytes += g.bytes;
    store.by_name.insert(
        name,
        Stored {
            hosted: hosted.clone(),
            key: *key,
            users: 1,
            since: 0,
            bytes: 0,
            hashes: None,
        },
    );
    store.insertions = store.insertions.wrapping_add(1);
    Some(hosted)
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Stale,
    Pending,
    Release,
}

impl Candidate {
    fn check(
        &mut self,
        m: &Mips,
        frame: u64,
        settled: impl Fn(&Hosted) -> bool,
        finished: impl Fn() -> u64,
    ) -> Decision {
        let Ok(r) = mip_record_ref(m, self.handle) else {
            return Decision::Stale;
        };
        let Some((first, _, shown)) = &r.shown else {
            return Decision::Stale;
        };
        let Some(s) = m.store.by_name.get(&self.old) else {
            return Decision::Stale;
        };
        let Some(d) = m.store.by_name.get(&self.new) else {
            return Decision::Stale;
        };
        if frame < self.offered
            || frame - self.offered >= EXPIRE
            || self.new.first >= self.old.first
            || self.old.path != self.new.path
            || self.old.index != self.new.index
            || r.key != self.key
            || !ordinary(r, self.new)
            || r.target != self.new.first
            || *first != self.new.first
            || r.shown_name != Some(self.new)
            || !Arc::ptr_eq(shown, &d.hosted)
            || self.destination.as_ptr() != Arc::as_ptr(&d.hosted)
            || self.source.as_ptr() != Arc::as_ptr(&s.hosted)
            || s.key != self.key
            || d.key != self.key
            || s.users != 0
            || d.users == 0
            || s.hosted.unmade()
            || d.hosted.unmade()
            || s.hashes.is_some()
            || d.hashes.is_some()
            || s.since != self.since
            || s.bytes != self.bytes
            || m.store.kept.get(&self.since) != Some(&self.old)
            || m.store.kept_bytes < self.bytes
        {
            return Decision::Stale;
        }
        if !settled(&s.hosted) || !settled(&d.hosted) {
            return Decision::Pending;
        }
        // settled() permits first sent == finished + 1. Sample *after*
        // both checks, then wait for this conservative upper bound on
        // the two first sends. A coalesced prelude is not completion.
        let done = finished();
        if done >= u64::MAX - 1 {
            return Decision::Stale;
        }
        if done < *self.wait_for.get_or_insert(done + 1) {
            return Decision::Pending;
        }
        Decision::Release
    }
}

type Released = SmallVec<[Stored; DROPS]>;

fn poll(
    m: &mut Mips,
    frame: u64,
    settled: impl Fn(&Hosted) -> bool,
    finished: impl Fn() -> u64,
    released: &mut Released,
) {
    let Some(t) = &mut m.store.suffixes else { return };
    t.age(frame);
    let mut budget = DROP_BYTES;
    let checks = CHECKS.min(t.pending.len());
    for _ in 0..checks {
        if released.len() == DROPS {
            break;
        }
        let Some(mut c) = m.store.suffixes.as_mut().and_then(|t| t.pending.pop_front()) else {
            break;
        };
        let decision = c.check(m, frame, &settled, &finished);
        let store = &mut m.store;
        let Some(t) = &mut store.suffixes else { break };
        if decision == Decision::Stale || t.ghosts.contains_key(&c.old) {
            t.counts.stale += 1;
            continue;
        }
        if decision == Decision::Pending || c.bytes > budget {
            t.pending.push_back(c);
            continue;
        }
        if t.ghosts.len() >= GHOSTS || t.ghosts.try_reserve(1).is_err() || t.order.try_reserve(1).is_err() {
            t.counts.overflow += 1;
            continue;
        }
        // Unlink precisely the idle Store hold revalidated above. No
        // Store::going credit: another slot may keep it alive indefinitely.
        let Some(old) = store.by_name.remove(&c.old) else {
            continue;
        };
        released.push(old);
        store.kept.remove(&c.since);
        store.kept_bytes -= c.bytes;
        t.ghosts.insert(
            c.old,
            Ghost {
                key: c.key,
                held: Some(c.source),
                bytes: c.bytes,
                frame,
                closed: false,
            },
        );
        t.order.push_back(c.old);
        t.counts.demoted += 1;
        t.counts.demoted_bytes += c.bytes;
        budget -= c.bytes;
    }
}

static BUSY: AtomicU64 = AtomicU64::new(0);

pub(super) fn maintain(frame: u64) {
    if !enabled() || crate::host::finished() == u64::MAX {
        return;
    }
    let mut released = Released::new();
    {
        let Ok(mut g) = MIPS.try_write() else {
            BUSY.fetch_add(1, Relaxed);
            return;
        };
        let Some(m) = g.as_mut() else { return };
        poll(m, frame, Hosted::settled, crate::host::finished, &mut released);
        sync_kept_bytes(m);
    }
    drop(released);
}

pub(super) fn report() {
    if !enabled() {
        return;
    }
    let (counts, pending, ghosts) = {
        let Ok(g) = MIPS.try_read() else { return };
        g.as_ref()
            .and_then(|m| m.store.suffixes.as_ref())
            .map_or((Counts::default(), 0, 0), |t| {
                (t.counts, t.pending.len(), t.ghosts.len())
            })
    };
    // Hosted expiry means no remaining strong Arc. Final COM releases
    // are recorded separately by the allocator. Misses are first exact
    // lookup opportunities, not actual storage I/O or proven lost hits.
    tracing::info!(
        whole_growth_copies = GROWTH_COPIES.load(Relaxed),
        proved = PROVED.load(Relaxed),
        ?counts,
        pending,
        ghosts,
        busy = BUSY.load(Relaxed),
        "weak mip suffix lifetime totals"
    );
}

#[cfg(test)]
mod tests;
