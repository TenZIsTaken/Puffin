//! Pure one-instant ownership and placement proof for the standard Windows
//! desktop heaps. No assumption that an allocation belongs to geometry
//! merely because its size or alignment matches a geometry chunk.

use super::super::{HEAP, STEP};

pub(super) const MAX_SLOTS: usize = 32;
pub(super) const MAX_INTERVALS: usize = 4096;
// Only the ordinary 4 MiB geometry chunks. Check both the registry and
// physical allocation so changes to the production policy fail closed.
const CHUNK: u64 = 4 << 20;

pub(super) fn same_heap<T: Eq>(slot: Option<T>, owner: T) -> Result<(), &'static str> {
    match slot {
        Some(now) if now == owner => Ok(()),
        Some(_) => Err("heap_identity"),
        None => Err("absent_heap"),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Account {
    pub size: u64,
    pub free: u64,
    pub largest: u64,
}

#[derive(Clone, Copy)]
pub(super) struct Owner {
    pub width: u64,
    pub chunk: u64,
    pub index: u32,
    pub users: u32,
    pub mapped: bool,
    pub pending: bool,
    pub idle: bool,
    pub dead: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Hole,
    Active,
    Pending,
    Idle,
    Dead,
}

#[derive(Clone, Copy)]
pub(super) struct Interval {
    slot: usize,
    at: u64,
    len: u64,
    kind: Kind,
}

impl Interval {
    pub(super) fn hole(slot: usize, at: u64, len: u64) -> Self {
        Self {
            slot,
            at,
            len,
            kind: Kind::Hole,
        }
    }

    pub(super) fn geometry(
        slot: usize,
        at: u64,
        len: u64,
        owner: Owner,
    ) -> Result<Self, &'static str> {
        if len != CHUNK
            || owner.chunk != CHUNK
            || !owner.width.is_multiple_of(CHUNK)
            || u64::from(owner.index) >= owner.width / CHUNK
        {
            return Err("chunk_shape");
        }
        // The registry's mapped flag is a CPU decision. It may precede
        // queue publication. None of these tests certify GPU completion.
        let kind = match (
            owner.mapped,
            owner.pending,
            owner.users > 0,
            owner.idle,
            owner.dead,
        ) {
            (true, false, true, false, false) => Kind::Active,
            (false, true, true, false, false) => Kind::Pending,
            (true, false, false, true, false) => Kind::Idle,
            (true, false, false, true, true) => Kind::Dead,
            _ => return Err("chunk_lifecycle"),
        };
        Ok(Self {
            slot,
            at,
            len,
            kind,
        })
    }
}

pub(super) struct Snapshot {
    pub accounts: [Option<Account>; MAX_SLOTS],
    pub ranges: Vec<Interval>,
}

#[derive(Default, Clone, Copy)]
struct Row {
    end: u64,
    last_hole: bool,
    free: u64,
    largest: u64,
    slots: u64,
    active: u64,
    pending: u64,
    idle: u64,
    dead: u64,
}

impl Row {
    fn add(&mut self, r: Interval) -> Result<(), &'static str> {
        if r.len == 0
            || !r.len.is_multiple_of(STEP)
            || !r.at.is_multiple_of(STEP)
            || r.len > HEAP
            || r.at > HEAP - r.len
            || r.at < self.end
        {
            return Err("range_bounds_or_overlap");
        }
        if r.kind == Kind::Hole {
            if self.last_hole && r.at == self.end {
                return Err("uncoalesced_holes");
            }
            self.free += r.len;
            self.largest = self.largest.max(r.len);
            self.slots += r.len / CHUNK;
        } else {
            if r.len != CHUNK {
                return Err("geometry_length");
            }
            match r.kind {
                Kind::Active => self.active += r.len,
                Kind::Pending => self.pending += r.len,
                Kind::Idle => self.idle += r.len,
                Kind::Dead => self.dead += r.len,
                Kind::Hole => return Err("invalid_kind"),
            }
        }
        self.last_hole = r.kind == Kind::Hole;
        self.end = r.at + r.len;
        Ok(())
    }

    fn exclusive(&self) -> bool {
        self.active > 0 && self.active + self.free == HEAP
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Witness {
    sources: [usize; 2],
    pub bytes: u64,
    pub chunks: u64,
    pub slots: u64,
    pub destinations: u32,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Report {
    pub heaps: usize,
    pub capacity: u64,
    pub free: u64,
    pub active: u64,
    pub pending: u64,
    pub idle: u64,
    pub dead: u64,
    pub unknown: u64,
    pub empty: usize,
    pub exclusive: usize,
    pub idle_only: usize,
    pub pairs: usize,
    pub by_bytes: usize,
    pub feasible: usize,
    pub best: Option<Witness>,
}

impl Snapshot {
    pub(super) fn allocate() -> Result<Self, &'static str> {
        let mut ranges = Vec::new();
        ranges
            .try_reserve_exact(MAX_INTERVALS)
            .map_err(|_| "scratch_unavailable")?;
        Ok(Self {
            accounts: [None; MAX_SLOTS],
            ranges,
        })
    }

    pub(super) fn analyze(&mut self) -> Result<Report, &'static str> {
        if self.ranges.len() > MAX_INTERVALS {
            return Err("interval_limit");
        }
        self.ranges.sort_unstable_by_key(|r| (r.slot, r.at));
        let mut report = Report::default();
        let mut rows = [Row::default(); MAX_SLOTS];
        for &r in &self.ranges {
            if self.accounts.get(r.slot).is_none_or(Option::is_none) {
                return Err("missing_slot");
            }
            rows[r.slot].add(r)?;
        }
        let mut slots = 0;
        for (account, r) in self.accounts.iter().zip(rows.iter()) {
            let Some(account) = account else { continue };
            if account.size != HEAP {
                return Err("unsupported_heap_size");
            }
            if account.free != r.free || account.largest != r.largest {
                return Err("free_map_mismatch");
            }
            // Missing bytes are never inferred to be movable. Placed
            // buffers, unmapping chunks in retirement and lost cuts all
            // prevent a complete source proof even when only one tile.
            report.unknown += HEAP - (r.free + r.active + r.pending + r.idle + r.dead);
            report.heaps += 1;
            report.capacity += HEAP;
            report.free += r.free;
            report.active += r.active;
            report.pending += r.pending;
            report.idle += r.idle;
            report.dead += r.dead;
            report.empty += usize::from(r.free == HEAP);
            report.exclusive += usize::from(r.exclusive());
            report.idle_only += usize::from(r.idle > 0 && r.free + r.idle == HEAP);
            slots += r.slots;
        }
        if report.empty > 1 {
            return Err("multiple_existing_spares");
        }
        // If a spare exists it must be one of the pair. Never consume it
        // as a destination. All cuts have the same length and only need
        // STEP alignment. floor(hole.length / CHUNK) is therefore exact.
        for (a, x) in rows.iter().enumerate() {
            if !x.exclusive() && x.free != HEAP {
                continue;
            }
            for (b, y) in rows.iter().enumerate().skip(a + 1) {
                if (!y.exclusive() && y.free != HEAP)
                    || (report.empty == 1 && x.free != HEAP && y.free != HEAP)
                {
                    continue;
                }
                report.pairs += 1;
                let bytes = x.active + y.active;
                if report.free - x.free - y.free < bytes {
                    continue;
                }
                report.by_bytes += 1;
                let room = slots - x.slots - y.slots;
                let chunks = bytes / CHUNK;
                if room >= chunks {
                    report.feasible += 1;
                    if report.best.is_none_or(|p| bytes < p.bytes) {
                        report.best = Some(Witness {
                            sources: [a, b],
                            bytes,
                            chunks,
                            slots: room,
                            destinations: 0,
                        });
                    }
                }
            }
        }
        if let Some(winner) = &mut report.best {
            winner.destinations = self.place(*winner, |_, _, _| {})?;
        }
        Ok(report)
    }

    // Materialize each cut for the least-copy witness without retaining
    // a plan. Enumerating distinct, aligned subranges of disjoint validated
    // holes proves that no copy would need a second source's freed bytes.
    fn place(
        &self,
        witness: Witness,
        mut cut: impl FnMut(Interval, usize, u64),
    ) -> Result<u32, &'static str> {
        let mut places = self
            .ranges
            .iter()
            .filter(|r| r.kind == Kind::Hole && !witness.sources.contains(&r.slot))
            .flat_map(|r| (0..r.len / CHUNK).map(move |n| (r.slot, r.at + n * CHUNK)));
        let mut destinations = 0u32;
        let mut chunks = 0;
        for &r in &self.ranges {
            if r.kind == Kind::Active && witness.sources.contains(&r.slot) {
                let (dst, at) = places.next().ok_or("incomplete_placement")?;
                cut(r, dst, at);
                chunks += 1;
                destinations |= 1u32 << dst;
            }
        }
        if chunks == 0
            || chunks != witness.chunks
            || chunks + places.count() as u64 != witness.slots
        {
            return Err("placement_count");
        }
        Ok(destinations.count_ones())
    }
}

#[cfg(test)]
mod tests;
