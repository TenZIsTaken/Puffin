//! Passive timing for **existing** graphics-queue splits. A ready prefix
//! is not permission to send it. Only the ordinary planner, with both
//! ordering locks and the full batch, establishes the recorded cuts.
//! Never store guest pointers, wait on the device or request a new stamp.

use crate::host::now_us;
use crate::list::{ThinReady, ThinReadyKind};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, Ordering::Relaxed},
};

const GROUPS: usize = 3;
const CAP: usize = 128;
const MAX_AGE: usize = 3;
const COUNT: usize = 10;
// Live graphics splits, sampled, incomplete inputs, broken send attachments,
// ring contention, full ring, duplicate IDs, unmatched expiry, matches,
// unavailable span scan. Cumulative so a dropped report is detectable.
static COUNTERS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];
fn count(i: usize) {
    COUNTERS[i].fetch_add(1, Relaxed);
}

pub(crate) struct Drain {
    pub(crate) entry: u64,
    pub(crate) finished: u64,
    pub(crate) slots: Option<Vec<ThinReady>>,
}

#[derive(Default, Clone, Copy, Debug)]
struct Group {
    end: usize,
    ready: u64,
    sources: [u64; 4],
    start: u64,
    send: u64,
    submitted: u64,
    blocked: bool,
    id: u64,
    fence: u64,
    clock: u64,
    waits: u8,
    before: u64,
    // First landed reporting window only. A span is not a fence.
    reach: u64,
    first: u64,
    last: u64,
    spans: u64,
}

#[derive(Default, Clone, Copy)]
pub(super) struct Trial {
    sequence: u64,
    frame: u64,
    entered: u64,
    drained: u64,
    proof: u64,
    hz: u64,
    len: usize,
    groups: [Group; GROUPS],
    pub(super) failed: bool,
    age: usize,
}

// A stable, nonperiodic sample independent of measured latency.
fn sample(i: u64) -> bool {
    let h = (i ^ (i >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    let h = (h ^ (h >> 27)).wrapping_mul(0x94d049bb133111eb);
    (h ^ (h >> 31)) & 63 == 0
}

pub(super) fn plan(queue: usize, drain: Option<Drain>, bounds: &[usize]) -> Option<Box<Trial>> {
    if queue != crate::queues::GRAPHICS || !crate::list::prefix_times_enabled() {
        return None;
    }
    let sequence = COUNTERS[0].fetch_add(1, Relaxed).wrapping_add(1);
    if !sample(sequence) {
        return None;
    }
    count(1);
    // This instant follows all legal-cut and backlog checks. No earlier
    // timestamp here is a witness for independence from a pending suffix.
    let trial = drain
        .and_then(|data| Trial::new(sequence, crate::queue::presented(), now_us(), data, bounds));
    if trial.is_none() {
        count(2);
    }
    trial.map(Box::new)
}

impl Trial {
    fn new(sequence: u64, frame: u64, proof: u64, drain: Drain, bounds: &[usize]) -> Option<Self> {
        let slots = drain.slots?;
        if !(3..=4).contains(&bounds.len())
            || bounds[0] != 0
            || bounds.last() != Some(&slots.len())
            || slots.len() > 256
            || drain.entry > drain.finished
            || drain.finished > proof
            || bounds.windows(2).any(|p| p[0] >= p[1])
            || slots
                .iter()
                .enumerate()
                .any(|(i, x)| x.index != i || x.at_us > drain.finished)
        {
            return None;
        }
        let mut out = Self {
            sequence,
            frame,
            entered: drain.entry,
            drained: drain.finished,
            proof,
            len: bounds.len() - 1,
            ..Self::default()
        };
        for (g, pair) in bounds.windows(2).enumerate() {
            let group = &mut out.groups[g];
            group.end = pair[1];
            for s in &slots[pair[0]..pair[1]] {
                group.ready = group.ready.max(s.at_us);
                group.sources[match s.kind {
                    ThinReadyKind::Worker => 0,
                    ThinReadyKind::Inline => 1,
                    ThinReadyKind::Direct => 2,
                    ThinReadyKind::UpperBound => 3,
                }] += 1;
            }
        }
        Some(out)
    }

    pub(super) fn begin(&mut self, g: usize) {
        if g >= self.len || self.groups[g].start != 0 {
            self.failed = true;
            return;
        }
        self.groups[g].start = now_us();
    }

    pub(super) fn blocked(&mut self, g: usize) {
        if g < self.len {
            self.groups[g].blocked = true;
        }
    }

    fn stamp(&mut self, g: usize, id: u64, clock: u64, hz: u64, waits: u8, bracket: (u64, u64)) {
        if g >= self.len || self.groups[g].id != 0 || self.hz != 0 && self.hz != hz {
            self.failed = true;
            return;
        }
        self.hz = hz;
        let group = &mut self.groups[g];
        group.id = id;
        group.clock = clock;
        group.waits = waits;
        (group.before, group.send) = bracket;
    }

    pub(super) fn finish(&mut self, g: usize, fence: u64, queue: usize) {
        if g >= self.len || queue != crate::queues::GRAPHICS || self.groups[g].submitted != 0 {
            self.failed = true;
            return;
        }
        self.groups[g].submitted = now_us();
        self.groups[g].fence = fence;
    }

    fn valid(&self) -> bool {
        let mut last = self.proof;
        let mut id = 0;
        let mut fence = 0;
        let mut clock = 0;
        !self.failed
            && self.hz != 0
            && (2..=GROUPS).contains(&self.len)
            && self.groups[..self.len].iter().all(|g| {
                let ok = last <= g.start
                    && g.start <= g.before
                    && g.before <= g.send
                    && g.send <= g.submitted
                    && g.id > id
                    && g.fence > fence
                    && g.clock != 0
                    && g.clock >= clock;
                (last, id, fence, clock) = (g.submitted, g.id, g.fence, g.clock);
                ok
            })
    }

    fn report(self) {
        let mut rows = [[0u64; 18]; GROUPS];
        for (g, row) in self.groups[..self.len].iter().zip(&mut rows) {
            *row = [
                g.end as u64,
                g.ready,
                g.sources[0],
                g.sources[1],
                g.sources[2],
                g.sources[3],
                g.start,
                g.send,
                g.submitted,
                g.id,
                g.fence,
                g.clock,
                u64::from(g.waits),
                u64::from(g.blocked),
                g.reach,
                g.first,
                g.last,
                g.before,
            ];
        }
        let head = [
            self.sequence,
            self.frame,
            self.entered,
            self.drained,
            self.proof,
            self.hz,
        ];
        tracing::info!(head=?head,groups=?&rows[..self.len],"graphics split readiness v1");
    }
}

pub(crate) fn sending(id: u64, clock: u64, hz: u64, waits: u8, before: u64, after: u64) {
    super::CALL.with(|c| {
        if let Ok(mut cell) = c.try_borrow_mut()
            && let Some(call) = cell.as_mut()
            && let Some(trial) = call.prefix.as_mut()
        {
            trial.stamp(call.group, id, clock, hz, waits, (before, after));
        }
    });
}

struct Ring {
    // Fixed maximum of 384 full-ID lookups. Keys never alias by low bits.
    calls: Vec<Trial>,
    by_id: std::collections::HashMap<u64, (usize, usize)>,
}
impl Ring {
    fn new() -> Self {
        Self {
            calls: Vec::with_capacity(CAP),
            by_id: std::collections::HashMap::with_capacity(CAP * GROUPS),
        }
    }
    fn index(&mut self) {
        self.by_id.clear();
        for (i, t) in self.calls.iter().enumerate() {
            for (j, g) in t.groups[..t.len].iter().enumerate() {
                self.by_id.insert(g.id, (i, j));
            }
        }
    }
    fn add(&mut self, t: Trial) -> Result<(), usize> {
        if !t.valid() {
            return Err(3);
        }
        if self.calls.len() >= CAP {
            return Err(5);
        }
        let active = &t.groups[..t.len];
        if active.iter().any(|g| self.by_id.contains_key(&g.id)) {
            return Err(6);
        }
        for (j, g) in active.iter().enumerate() {
            self.by_id.insert(g.id, (self.calls.len(), j));
        }
        self.calls.push(t);
        Ok(())
    }
    fn land(&mut self, id: u64, clock: u64, hz: u64, reach: u64, first: u64, end: u64) {
        let Some(&(i, j)) = self.by_id.get(&id) else {
            return;
        };
        let trial = &mut self.calls[i];
        let group = &mut trial.groups[j];
        if group.id != id
            || group.clock != clock
            || hz != trial.hz
            || first == 0
            || end < first
            || (group.spans > 0 && first < group.first)
        {
            trial.failed = true;
            return;
        }
        if group.spans == 0 {
            group.reach = reach;
            group.first = first;
        }
        group.last = group.last.max(end);
        group.spans += 1;
    }

    fn drain(&mut self, matched: &mut Vec<Trial>) -> (usize, usize) {
        let (mut bad, mut expired) = (0, 0);
        self.calls.retain_mut(|t| {
            t.age += 1;
            if t.failed {
                bad += 1;
                return false;
            }
            let groups = &t.groups[..t.len];
            if groups.iter().all(|g| g.spans > 0) {
                if groups.windows(2).any(|p| p[0].last > p[1].first) {
                    bad += 1;
                } else {
                    matched.push(*t);
                }
                return false;
            }
            if t.age >= MAX_AGE {
                expired += 1;
                return false;
            }
            true
        });
        self.index();
        (bad, expired)
    }
}

static RING: OnceLock<Mutex<Ring>> = OnceLock::new();

pub(super) fn commit(trial: Box<Trial>) {
    let Ok(mut ring) = RING.get_or_init(|| Mutex::new(Ring::new())).try_lock() else {
        count(4);
        return;
    };
    if let Err(reason) = ring.add(*trial) {
        count(reason);
    }
}

// Consume already landed spans only. The caller holds the ordinary span
// lock. Never acquire it from the submission side or emit a log under it.
pub(crate) fn observe(hz: u64, spans: impl Iterator<Item = (u64, u64, u64, u64, u64)>) {
    let Some(ring) = RING.get() else {
        return;
    };
    let Ok(mut ring) = ring.try_lock() else {
        count(9);
        return;
    };
    for (id, clock, reach, first, end) in spans {
        ring.land(id, clock, hz, reach, first, end);
    }
}

pub(crate) fn report() {
    if !crate::list::prefix_times_enabled() {
        return;
    }
    let mut complete = Vec::new();
    let mut pending = 0;
    if let Some(ring) = RING.get() {
        let Ok(mut ring) = ring.try_lock() else {
            count(9);
            return;
        };
        complete.reserve(ring.calls.len());
        let (bad, expired) = ring.drain(&mut complete);
        COUNTERS[3].fetch_add(bad as u64, Relaxed);
        COUNTERS[7].fetch_add(expired as u64, Relaxed);
        pending = ring.calls.len();
    }
    COUNTERS[8].fetch_add(complete.len() as u64, Relaxed);
    for trial in complete {
        trial.report();
    }
    let totals = COUNTERS.each_ref().map(|n| n.load(Relaxed));
    tracing::info!(totals=?totals,pending,"graphics split coverage v1");
}

#[cfg(test)]
mod tests;
