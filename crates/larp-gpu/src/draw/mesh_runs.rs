//! LARP_MESH_BATCH_CENSUS=1. Compile candidate contiguous mesh runs from
//! the *ordinary* physical commands. Never suppress a draw, change state,
//! or publish an address. This prices opportunity only. Equal root handles
//! are not a proof of pointee immutability or renderer equivalence.
use super::{HostList, HostPipeline, State, root_replay::mesh::Roots};
use crate::descriptor::stage;
use std::cell::RefCell;
use std::sync::{
    Mutex, OnceLock,
    atomic::{
        AtomicBool, AtomicU64,
        Ordering::{Acquire, Relaxed},
    },
};

#[cfg_attr(any(not(windows), feature = "diagnostics"), allow(dead_code))]
pub(super) mod indirect;
mod plan;
#[cfg(test)]
mod tests;
pub(crate) use plan::Cut;
use plan::{Pair, Run, Totals};

static ARMED: AtomicBool = AtomicBool::new(false);
static TOTAL: Mutex<Option<Totals>> = Mutex::new(None);

fn enabled() -> bool {
    static ENABLE: OnceLock<bool> = OnceLock::new();
    *ENABLE.get_or_init(|| {
        let on = cfg!(all(windows, not(feature = "diagnostics")))
            && std::env::var("LARP_MESH_BATCH_CENSUS").as_deref() == Ok("1")
            && std::env::var_os("LARP_MESH_BATCH").is_some()
            && std::env::var_os("LARP_ROOT_REPLAY_CAPTURE").is_none()
            && std::env::var_os("LARP_ROOT_PACKET_CAPTURE").is_none()
            && !larp_core::host::on_wine();
        ARMED.store(on, Relaxed);
        on
    })
}

// A single atomic transfer per reporting window would split the totals
// of different counters across frames. Swap the whole aggregate instead.
pub(crate) fn frame() {
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    if !enabled() {
        return;
    }
    let end = FRAMES.fetch_add(1, Relaxed) + 1;
    if end % 120 != 0 {
        return;
    }
    let all = TOTAL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .unwrap_or_default();
    tracing::info!(end, calls=all.calls, accepted=all.accepted,
        other_ops=all.other_ops, indirect_ops=all.indirect_ops, profiles=all.families.len(),
        groups=all.groups, discarded=?all.discarded,
        ended=?all.ended, "mesh dispatch census");
    all.indirect.report(end, all.indirect_ops);
    for (Pair(ms, ps), p) in all.families {
        tracing::info!(end, ms=std::str::from_utf8(&ms).unwrap_or("?"),
            ps=std::str::from_utf8(&ps).unwrap_or("?"), rows=p.rows, groups=p.groups,
            attempts=p.attempts, setters=p.setters, changed=p.changed, singles=p.singles,
            packets=?p.packets, words=p.words, longest=p.longest, runs=?p.runs,
            weighted=?p.weighted, tails=?p.tails, "mesh dispatch runs");
    }
}

fn stamp() -> [u64; 4] {
    [
        crate::frame::current(),
        stage::seq(),
        stage::moved(),
        crate::bufobj::opened(),
    ]
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Identity {
    id: u64,
    part: u64,
    title: usize,
    host: usize,
    root: usize,
    heaps: [usize; 2],
    targets: u64,
    depth: u32,
}

impl Identity {
    fn read(s: &State, l: &HostList) -> Self {
        Self {
            id: l.id(),
            part: s.part,
            title: s.pipeline,
            host: s.host_pipeline,
            root: s.host_roots[0],
            heaps: s.host_heaps,
            targets: s.targets_key,
            depth: s.depth_state,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Hazard {
    global: [u64; 4],
    live: u64,
    refresh: (u64, u64),
    uses: (u64, u64),
    writes: u64,
}

impl Hazard {
    fn read(s: &State, l: &HostList) -> Self {
        Self {
            global: stamp(),
            live: s.live.serial(),
            refresh: l.refresh_key(),
            uses: l.uses_key(),
            writes: l.texture_writes(),
        }
    }
}

struct Row {
    id: Identity,
    hazard: Hazard,
    pair: Pair,
    x: u32,
    epoch: u64,
    roots: Roots,
}

impl Row {
    fn gap(&self, prev: &Row) -> Option<Cut> {
        if prev.id != self.id || prev.pair != self.pair {
            return Some(Cut::Identity);
        }
        if prev.hazard != self.hazard || prev.epoch.checked_add(1) != Some(self.epoch) {
            return Some(Cut::Hazard);
        }
        if self.x != prev.x {
            return Some(Cut::Extent);
        }
        match self.roots.non_ms_difference(&prev.roots) {
            None => None,
            Some(1) => Some(Cut::View),
            Some(2) => Some(Cut::Constants),
            Some(3) => Some(Cut::Table),
            _ => Some(Cut::Layout),
        }
    }
}

struct Pending {
    stamp: [u64; 4],
    x: u32,
    binding: bool,
    drawn: bool,
    invalid: bool,
    work: usize,
    row: Result<Row, Cut>,
    // Zero X is never a direct census step. It denotes an opaque indirect
    // command, not an observed group count. No such row enters Run.
    physical: Option<indirect::Physical>,
}

thread_local! {
    static COMMAND: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

#[inline]
pub(super) fn recording() -> bool {
    ARMED.load(Relaxed)
        && COMMAND.with_borrow_mut(|slot| {
            let Some(p) = slot else { return false };
            if p.x == 0 && !p.physical.as_ref().is_some_and(indirect::Physical::needs_roots) {
                return false;
            }
            if p.binding || p.drawn {
                p.invalid = true;
                return false;
            }
            p.binding = true;
            true
        })
}

#[inline]
pub(super) fn work() {
    if ARMED.load(Relaxed) {
        COMMAND.with_borrow_mut(|slot| {
            if let Some(p) = slot {
                p.work = p.work.saturating_add(1);
                p.invalid |= p.drawn;
            }
        });
    }
}

#[cfg(all(windows, not(feature = "diagnostics")))]
fn matched(p: &HostPipeline) -> bool {
    p.batch.is_some()
}

#[cfg(not(all(windows, not(feature = "diagnostics"))))]
fn matched(_: &HostPipeline) -> bool {
    false
}

pub(super) fn bound(s: &State, list: &HostList, pipeline: &HostPipeline, roots: Option<Roots>) {
    COMMAND.with_borrow_mut(|slot| {
        let Some(p) = slot else { return };
        if !p.binding || p.drawn || !matches!(p.row, Err(Cut::Missing)) {
            p.invalid = true;
            return;
        }
        p.row = (|| {
            if !matched(pipeline) {
                return Err(Cut::NoBatch);
            }
            let roots = roots.ok_or(Cut::Unresolved)?;
            if list.queries().open() {
                return Err(Cut::Query);
            }
            if !pipeline.mesh
                || pipeline.compute
                || pipeline.slots != 0
                || s.pending_replay
                || s.dirty_targets
                || s.quad_mask.is_some()
                || s.host_heaps != s.heaps
            {
                return Err(Cut::Fixed);
            }
            let [ms, ps] = pipeline.stages.as_slice() else {
                return Err(Cut::Layout);
            };
            let key = |v: &str| <[u8; 16]>::try_from(v.as_bytes()).map_err(|_| Cut::Layout);
            Ok(Row {
                id: Identity::read(s, list),
                pair: Pair(key(&ms.shader.hash)?, key(&ps.shader.hash)?),
                hazard: Hazard::read(s, list),
                epoch: list.indirect_epoch(),
                roots,
                x: p.x,
            })
        })();
    });
}

pub(super) fn drawn(s: &State, list: &HostList, x: u32) {
    if !ARMED.load(Relaxed) {
        return;
    }
    COMMAND.with_borrow_mut(|slot| {
        let Some(p) = slot else { return };
        p.invalid |= p.drawn || p.work == 0 || p.x != x;
        p.drawn = true;
        let Ok(row) = &p.row else { return };
        let depth = if s.depth == 0 { 0 } else { s.depth_state };
        if list.queries().open() {
            p.row = Err(Cut::Query);
        } else if row.id != Identity::read(s, list)
            || s.sent.args[0].generation != row.roots.generation
            || s.pending_replay
            || s.dirty_targets
            || s.host_heaps != s.heaps
        {
            p.row = Err(Cut::Identity);
        } else if row.hazard.global != p.stamp
            || row.hazard != Hazard::read(s, list)
            || row.epoch.checked_add(1) != Some(list.indirect_epoch())
        {
            p.row = Err(Cut::Hazard);
        } else if !s.targets_set
            || s.targets.len() > 8
            || s.targets.len() != s.target_views.len()
            || s.targets.len() != s.target_handles.len()
            || (s.depth != 0) != s.depth_view.is_some()
            || (s.depth_handle != 0) != s.depth_view.is_some()
            || s.targets_noted != Some((list.uses_key(), depth))
        {
            p.row = Err(Cut::Fixed);
        }
    });
}

#[derive(Default)]
pub(crate) struct Chunk {
    open: Option<(Row, Run)>,
    previous_indirect: Option<indirect::Previous>,
    totals: Totals,
}

pub(crate) fn chunk() -> Option<Box<Chunk>> {
    enabled().then(Box::default)
}

impl Chunk {
    pub(crate) fn cut(&mut self, reason: Cut) {
        if reason != Cut::Indirect {
            self.previous_indirect = None;
        }
        // Count the thin opcode even if it never reaches ExecuteIndirect.
        // The independent signature census never changes this cut.
        match reason {
            Cut::Other => self.totals.other_ops += 1,
            Cut::Indirect => self.totals.indirect_ops += 1,
            _ => {}
        }
        if let Some((last, run)) = self.open.take() {
            run.close(self.totals.profile(last.pair));
            self.totals.ended[reason as usize] += 1;
        }
    }

    pub(crate) fn refuse(&mut self, reason: Cut) {
        self.totals.calls += 1;
        self.totals.discarded[reason as usize] += 1;
        self.cut(reason);
    }

    fn append(&mut self, row: Row, preparation: bool) {
        if preparation {
            self.cut(Cut::Preparation);
        } else if let Some((prev, _)) = &self.open
            && let Some(reason) = row.gap(prev)
        {
            self.cut(reason);
        }
        let mut run = match self.open.take() {
            Some((prev, run)) => {
                if prev.roots.ms_words() != row.roots.ms_words() {
                    self.totals.profile(row.pair).changed += 1;
                }
                run
            }
            None => {
                let Some(run) = Run::new(row.roots.width as usize, row.roots.capacity as usize)
                else {
                    return self.refuse(Cut::Layout);
                };
                run
            }
        };
        self.totals.calls += 1;
        self.totals.accepted += 1;
        self.totals.groups += u64::from(row.x);
        let profile = self.totals.profile(row.pair);
        profile.rows += 1;
        profile.groups += u64::from(row.x);
        profile.attempts += u64::from(row.roots.attempts);
        profile.setters += u64::from(row.roots.setters);
        run.push(row.roots.ms_words(), profile);
        self.open = Some((row, run));
    }

    pub(crate) fn indirect<'a>(&'a mut self, abandoned: &'a AtomicBool) -> Option<Step<'a>> {
        self.cut(Cut::Indirect);
        self.start(0, abandoned)
    }

    pub(crate) fn begin<'a>(&'a mut self, x: u32, abandoned: &'a AtomicBool) -> Option<Step<'a>> {
        self.previous_indirect = None;
        self.start(x, abandoned)
    }

    fn start<'a>(&'a mut self, x: u32, abandoned: &'a AtomicBool) -> Option<Step<'a>> {
        let nested = COMMAND.with_borrow_mut(|slot| {
            if let Some(outer) = slot {
                outer.invalid = true;
                return true;
            }
            *slot = Some(Pending {
                stamp: stamp(),
                x,
                binding: false,
                drawn: false,
                invalid: false,
                work: 0,
                row: Err(Cut::Missing),
                physical: None,
            });
            false
        });
        if nested {
            if x == 0 {
                indirect::finish(self, None, false);
            } else {
                self.refuse(Cut::Missing);
            }
            return None;
        }
        Some(Step {
            chunk: self,
            abandoned,
            indirect: x == 0,
        })
    }
}

pub(crate) struct Step<'a> {
    chunk: &'a mut Chunk,
    abandoned: &'a AtomicBool,
    indirect: bool,
}

impl Drop for Step<'_> {
    fn drop(&mut self) {
        if self.indirect {
            // Leave the large inline root storage in TLS for ordinary
            // indirect draws, dispatches and unselected mesh families.
            COMMAND.with_borrow_mut(|slot| {
                indirect::finish(self.chunk, slot.as_mut(), self.abandoned.load(Acquire));
                *slot = None;
            });
            return;
        }
        let Some(p) = COMMAND.take() else {
            return self.chunk.refuse(Cut::Missing);
        };
        if self.abandoned.load(Acquire) {
            self.chunk.refuse(Cut::Abandoned);
        } else if !p.drawn || p.invalid {
            self.chunk.refuse(Cut::Missing);
        } else {
            match p.row {
                Ok(row) if row.hazard.global != stamp() => self.chunk.refuse(Cut::Hazard),
                Ok(row) => self.chunk.append(row, p.work != 1),
                Err(reason) => self.chunk.refuse(reason),
            }
        }
    }
}

impl Drop for Chunk {
    fn drop(&mut self) {
        self.cut(Cut::Chunk);
        if self.totals.calls != 0 || self.totals.other_ops != 0 || self.totals.indirect_ops != 0 {
            TOTAL
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_or_insert_default()
                .merge(&self.totals);
        }
    }
}
