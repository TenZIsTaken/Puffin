//! Opt-in retention of an idle, exact mip suffix through a Weak reference.
//! A finer image must have copied *every* level from this particular older
//! image. Never substitute its descriptor or its Arc for the old one. The
//! only way to avoid an ordinary miss is to find the original Hosted alive.
//!
//! All decisions use the handles lock. No weak entry is a store user and
//! none can keep a texture or GPU allocation alive. Only the compaction
//! worker relinquishes a store hold, outside every lock. The existing
//! descriptor, linger, submission and final COM retirement paths apply.
//!
//! A handle may grow again before the worker runs. Join consecutive
//! complete copies only at the *same* intermediate Hosted. Each edge
//! maps title level L to L in the finer image. The terminal image must
//! still be shown, and every intermediate must still be exactly the idle
//! entry we saw after its own copy. Retire a chain together or leave it.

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
}

// complete() has already popped this FIFO head. Later changes are only
// a reason to defer. They never count as proof until their own complete()
// verifies a fresh, whole copy. A failed or skipped ID breaks the chain.
fn ordered_tail(r: &Record, mut name: Name, id: u64) -> bool {
    let Some(mut next) = id.checked_add(1) else { return false };
    if r.changes.len() > name.first as usize {
        return false;
    }
    for c in &r.changes {
        if c.id != next
            || c.found
            || c.first >= name.first
            || c.new != (c.first, name.first)
            || c.name != Some(Name { first: c.first, ..name })
            || c.shape.is_none()
            || c.hosted.as_ref().is_none_or(|h| h.unmade())
        {
            return false;
        }
        let Some(after) = next.checked_add(1) else { return false };
        next = after;
        name.first = c.first;
    }
    r.next_change == next && r.target == name.first
}

// Restrict the proof to one non-MSAA color plane, a single slice and
// unambiguous mip numbering. No leading padding levels on either texture.
pub(super) fn image(shape: &Shape, d: &D3D12_RESOURCE_DESC, first: u32) -> bool {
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

// No extra strong owner, even between validating the copy and observing
// the result of indexing and trimming the store.
pub(super) struct Proof {
    id: u64,
    key: [u32; 14],
    old: Name,
    new: Name,
    source: Weak<Hosted>,
    destination: Weak<Hosted>,
}

/// Called only for a complete fresh change, never a store hit. Check the
/// actual ordered source/destination subresources and resource identities.
pub(super) fn proven(
    r: &Record,
    id: u64,
    name: Option<Name>,
    first: u32,
    delta: (u32, u32),
    shape: &Shape,
    new: &Arc<Hosted>,
    ops: &[Op],
) -> Option<Proof> {
    let [
        Op::Copy {
            from,
            into,
            subresources,
        },
    ] = ops
    else {
        return None;
    };
    let (coarse, before, old) = r.shown.as_ref()?;
    if first >= *coarse {
        return None;
    }
    GROWTH_COPIES.fetch_add(1, Relaxed);
    let old_name = r.shown_name?;
    let new_name = name?;
    let exact = ordinary(r, old_name)
        && new_name == Name { first, ..old_name }
        && old_name.first == *coarse
        && ordered_tail(r, new_name, id)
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
    if !exact {
        return None;
    }
    PROVED.fetch_add(1, Relaxed);
    Some(Proof {
        id,
        key: r.key,
        old: old_name,
        new: new_name,
        source: Arc::downgrade(old),
        destination: Arc::downgrade(new),
    })
}

struct Idle {
    old: Name,
    source: Weak<Hosted>,
    since: u64,
    bytes: u64,
}

struct Candidate {
    key: [u32; 14],
    idle: SmallVec<[Idle; 1]>,
    bytes: u64,
    id: u64,
    new: Name,
    destination: Weak<Hosted>,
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
    joined: u64,
    discontinuous: u64,
    transitive: u64,
    transitive_bytes: u64,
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
    // One chain per generation-bearing handle, one queue entry per
    // chain. Bound total proof edges across all chains, not just handles.
    pending: HashMap<u64, Candidate>,
    ready: VecDeque<u64>,
    edges: usize,
    ghosts: HashMap<Name, Ghost>,
    order: VecDeque<Name>,
    counts: Counts,
}

pub(super) fn offer(store: &mut Store, handle: u64, p: Proof, frame: u64) {
    let Some(s) = store.by_name.get(&p.old) else { return };
    let Some(d) = store.by_name.get(&p.new) else { return };
    if s.users != 0 || d.users != 1 || d.since != 0
        || s.key != p.key || d.key != p.key
        || p.source.as_ptr() != Arc::as_ptr(&s.hosted)
        || p.destination.as_ptr() != Arc::as_ptr(&d.hosted)
        || p.source.ptr_eq(&p.destination)
        || s.hosted.unmade() || d.hosted.unmade()
        || s.hashes.is_some() || d.hashes.is_some()
        || store.kept.get(&s.since) != Some(&p.old)
        || !(65536..=(16 << 20)).contains(&s.bytes)
    {
        return;
    }
    let t = store.suffixes.get_or_insert_with(Default::default);
    if t.ghosts.contains_key(&p.old) {
        return;
    }
    if t.edges >= PENDING {
        t.counts.overflow += 1;
        return;
    }
    let idle = Idle { old: p.old, source: p.source, since: s.since, bytes: s.bytes };
    if let Some(c) = t.pending.get_mut(&handle) {
        if c.id.checked_add(1) != Some(p.id)
            || c.key != p.key
            || c.new != p.old
            || !c.destination.ptr_eq(&idle.source)
            || c.idle.last().is_none_or(|i| i.since >= idle.since)
            || c.idle.iter().any(|i| i.source.ptr_eq(&p.destination))
            || frame < c.offered || frame - c.offered >= EXPIRE
        {
            // The FIFO id and endpoint checks in poll will reject the
            // broken prefix. Never replace its evidence with a guessed link.
            t.counts.discontinuous += 1;
            return;
        }
        if c.idle.len() >= DROPS || c.bytes + s.bytes > DROP_BYTES || c.idle.try_reserve(1).is_err() {
            t.counts.overflow += 1;
            return;
        }
        c.idle.push(idle);
        c.bytes += s.bytes;
        c.id = p.id;
        c.new = p.new;
        c.destination = p.destination;
        // The previous watermark said nothing about this new copy.
        c.wait_for = None;
        t.counts.joined += 1;
    } else {
        if t.pending.try_reserve(1).is_err() || t.ready.try_reserve(1).is_err() {
            t.counts.overflow += 1;
            return;
        }
        t.pending.insert(handle, Candidate {
            key: p.key,
            idle: SmallVec::from_buf([idle]),
            bytes: s.bytes,
            id: p.id,
            new: p.new,
            destination: p.destination,
            offered: frame,
            wait_for: None,
        });
        t.ready.push_back(handle);
    }
    t.edges += 1;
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
            #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
            rebuildable: false,
            hashes: None,
        },
    );
    store.insertions = store.insertions.wrapping_add(1);
    Some(hosted)
}

#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Stale,
    Pending(Option<u64>),
    Release,
}

impl Candidate {
    fn check(
        &self,
        m: &Mips,
        handle: u64,
        frame: u64,
        settled: impl Fn(&Hosted) -> bool,
        finished: impl Fn() -> u64,
    ) -> Decision {
        let Ok(r) = mip_record_ref(m, handle) else {
            return Decision::Stale;
        };
        let Some((first, _, shown)) = &r.shown else {
            return Decision::Stale;
        };
        let Some(d) = m.store.by_name.get(&self.new) else {
            return Decision::Stale;
        };
        if frame < self.offered
            || frame - self.offered >= EXPIRE
            || r.key != self.key
            || !ordinary(r, self.new)
            || !ordered_tail(r, self.new, self.id)
            || *first != self.new.first
            || r.shown_name != Some(self.new)
            || !Arc::ptr_eq(shown, &d.hosted)
            || self.destination.as_ptr() != Arc::as_ptr(&d.hosted)
            || d.key != self.key
            || d.users == 0
            || d.since != 0
            || d.hosted.unmade()
            || d.hashes.is_some()
            || self.idle.is_empty()
            || m.store.kept_bytes < self.bytes
        {
            return Decision::Stale;
        }
        let mut all_settled = settled(&d.hosted);
        let mut finer = self.new.first;
        for i in self.idle.iter().rev() {
            let Some(s) = m.store.by_name.get(&i.old) else {
                return Decision::Stale;
            };
            if i.old.path != self.new.path
                || i.old.index != self.new.index
                || i.old.first <= finer
                || i.source.as_ptr() != Arc::as_ptr(&s.hosted)
                || s.key != self.key
                || s.users != 0
                || s.hosted.unmade()
                || s.hashes.is_some()
                || s.since != i.since
                || s.bytes != i.bytes
                || m.store.kept.get(&i.since) != Some(&i.old)
            {
                return Decision::Stale;
            }
            finer = i.old.first;
            all_settled &= settled(&s.hosted);
        }
        // A fresh pending copy can move the first safe completion beyond
        // a previous watermark. Sample again once every link is settled.
        if !r.changes.is_empty() || !all_settled {
            return Decision::Pending(None);
        }
        // settled() permits first sent == finished + 1. Sample *after*
        // all checks, then wait for this conservative upper bound on
        // every first send. A coalesced prelude is not completion.
        let done = finished();
        if done >= u64::MAX - 1 {
            return Decision::Stale;
        }
        let watermark = self.wait_for.unwrap_or(done + 1);
        if done < watermark {
            return Decision::Pending(Some(watermark));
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
    let mut left = CHECKS;
    for _ in 0..CHECKS.min(t.ready.len()) {
        let Some(t) = m.store.suffixes.as_ref() else { break };
        let Some(&handle) = t.ready.front() else { break };
        let Some(c) = t.pending.get(&handle) else { break };
        let n = c.idle.len();
        // Leave the whole chain at the front for the next wake. Never
        // spend a later edge's budget after dropping just its prefix.
        if n > left || n + released.len() > DROPS || c.bytes > budget {
            break;
        }
        left -= n;
        let decision = if c.idle.iter().any(|i| t.ghosts.contains_key(&i.old)) {
            Decision::Stale
        } else {
            c.check(m, handle, frame, &settled, &finished)
        };
        let store = &mut m.store;
        let Some(t) = &mut store.suffixes else { break };
        t.ready.pop_front();
        if let Decision::Pending(wait_for) = decision {
            if let Some(c) = t.pending.get_mut(&handle) {
                c.wait_for = wait_for;
                t.ready.push_back(handle);
            }
            continue;
        }
        let Some(c) = t.pending.remove(&handle) else { break };
        t.edges -= n;
        if decision == Decision::Stale {
            t.counts.stale += n as u64;
            continue;
        }
        if t.ghosts.len() + n > GHOSTS || t.ghosts.try_reserve(n).is_err() || t.order.try_reserve(n).is_err() {
            t.counts.overflow += n as u64;
            continue;
        }
        // All entries revalidated under the same write lock. No going
        // credit: another lease may keep each resource alive indefinitely.
        for (index, i) in c.idle.into_iter().enumerate() {
            let Some(old) = store.by_name.remove(&i.old) else { break };
            released.push(old);
            store.kept.remove(&i.since);
            store.kept_bytes -= i.bytes;
            t.ghosts.insert(
                i.old,
                Ghost {
                    key: c.key,
                    held: Some(i.source),
                    bytes: i.bytes,
                    frame,
                    closed: false,
                },
            );
            t.order.push_back(i.old);
            t.counts.demoted += 1;
            t.counts.demoted_bytes += i.bytes;
            // Only the earlier links require the transitive proof.
            if index + 1 < n {
                t.counts.transitive += 1;
                t.counts.transitive_bytes += i.bytes;
            }
        }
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
                (t.counts, t.edges, t.ghosts.len())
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
