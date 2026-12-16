//! LARP_COLD_PAGE_RETIRE=1 is a passive forecast only. Reconstructible
//! provenance of today's complete image cannot promise tomorrow's reads,
//! detiling, upload allocation or source content. In particular, the
//! ordinary first 2D miss may publish a partial fallback. Never remove a
//! Store entry or change what a hit returns on the strength of this proof.

use super::*;

const MAX_MEMBERS: usize = 48;
const MAX_BYTES: u64 = 16 << 20;
const MAX_HISTORY: usize = 1024;
const HISTORY: u64 = 1200;
const WRITE_LIMIT: Duration = Duration::from_micros(500);

pub(in crate::mips) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_COLD_PAGE_RETIRE").is_some_and(|v| v == "1")
            && std::env::var_os("LARP_STREAM_UNIFIED").is_some_and(|v| v == "high_water")
            && !crate::host::on_wine()
            && current_compaction_mode() == CompactionMode::Worker
            && !weak_suffix::enabled()
    })
}

// Called only after complete() proved all newly read pieces present. The
// full suffix is either those pieces alone, or those pieces followed by
// an ordered copy from an already proven image of the very same content.
// Do not assume a loaded texture, a CPU image, or a partial initial
// fallback can be rebuilt on an ordinary Store miss.
pub(in crate::mips) fn proven(
    store: &Store,
    r: &Record,
    name: Name,
    new: (u32, u32),
    shape: &Shape,
    h: &Arc<Hosted>,
    ops: &[Op],
) -> bool {
    let end = shape.layout().desc.mips;
    if r.loaded.is_some()
        || r.range.cpu_read
        || r.range.shifted
        || r.range.content
            != Some(Content {
                path: name.path,
                index: name.index,
            })
        || r.key != crate::resource::placed_desc_key(&r.range.desc)
        || new.0 != name.first
        || new.1 < new.0
        || new.1 > end
        || !weak_suffix::image(shape, h.desc(), name.first)
    {
        return false;
    }
    if new.1 == end {
        return ops.is_empty();
    }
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
    let Some((first, before, old)) = &r.shown else {
        return false;
    };
    let prior = Name {
        first: *first,
        ..name
    };
    r.range.kind == Kind::InPlace
        && *first <= new.1
        && r.shown_whole
        && r.shown_name == Some(prior)
        && Arc::ptr_eq(old, from)
        && Arc::ptr_eq(h, into)
        && !Arc::ptr_eq(h, old)
        && before.layout().desc == shape.layout().desc
        && weak_suffix::image(before, old.desc(), *first)
        && old.desc().Format == h.desc().Format
        && store.by_name.get(&prior).is_some_and(|s| {
            s.rebuildable && s.users > 0 && s.key == r.key && Arc::ptr_eq(old, &s.hosted)
        })
        && copied_tail(*first, new, end, subresources)
}

fn copied_tail(source: u32, new: (u32, u32), end: u32, pairs: &[(u32, u32)]) -> bool {
    source <= new.1
        && new.0 <= new.1
        && new.1 < end
        && pairs
            .iter()
            .copied()
            .eq((new.1..end).map(|l| (l - source, l - new.0)))
}

// No guest pointers, COM objects, strong/weak references or texture data.
// Track genuine hits on the precise keep epoch separately from demand
// after ordinary removal. A subsequent whole reindex may come from a
// different or already outstanding change.
struct Ghost {
    key: [u32; 14],
    bytes: u64,
    frame: u64,
    since: u64,
    hit: bool,
    requested: bool,
    indexed: bool,
}

impl Ghost {
    fn active(&self, frame: u64) -> bool {
        frame.saturating_sub(self.frame) < HISTORY
    }
}

#[derive(Default, Clone, Copy)]
struct Counts {
    forecast: u64,
    bytes: u64,
    hits: u64,
    hit_bytes: u64,
    repeated_hits: u64,
    read_requests: u64,
    drop_requests: u64,
    requested_bytes: u64,
    rebuilt: u64,
    rebuilt_bytes: u64,
    already_open: u64,
    unrelated: u64,
    expired: u64,
}

#[derive(Default)]
pub(in crate::mips) struct History {
    ghosts: HashMap<Name, Ghost>,
    counts: Counts,
}

impl History {
    fn allocate() -> Result<Box<Self>, &'static str> {
        let mut h = Self::default();
        h.ghosts
            .try_reserve(MAX_HISTORY)
            .map_err(|_| "history_alloc")?;
        Ok(Box::new(h))
    }

    fn prune(&mut self, frame: u64) {
        let was = self.ghosts.len();
        self.ghosts.retain(|_, g| g.active(frame));
        self.counts.expired += (was - self.ghosts.len()) as u64;
    }

    pub(in crate::mips) fn hit(&mut self, name: Name, key: &[u32; 14], since: u64) {
        let Some(g) = self.ghosts.get_mut(&name) else {
            return;
        };
        if g.indexed
            || g.requested
            || g.key != *key
            || g.since != since
            || !g.active(crate::frame::current())
        {
            return;
        }
        // Store::find retains the epoch until the last user lets go.
        // Only the first lookup consumed this particular kept entry.
        if g.hit {
            self.counts.repeated_hits += 1;
        } else {
            g.hit = true;
            self.counts.hits += 1;
            self.counts.hit_bytes += g.bytes;
        }
    }

    pub(in crate::mips) fn request(&mut self, name: Name, key: &[u32; 14], read: bool) {
        let Some(g) = self.ghosts.get_mut(&name) else {
            return;
        };
        if g.indexed || g.hit || g.requested || g.key != *key || !g.active(crate::frame::current())
        {
            return;
        }
        g.requested = true;
        self.counts.read_requests += u64::from(read);
        self.counts.drop_requests += u64::from(!read);
        self.counts.requested_bytes += g.bytes;
    }

    pub(in crate::mips) fn indexed(&mut self, name: Name, key: &[u32; 14]) {
        let Some(g) = self.ghosts.get_mut(&name) else {
            return;
        };
        if g.indexed || !g.active(crate::frame::current()) {
            return;
        }
        g.indexed = true;
        if g.hit {
            return;
        }
        if g.key != *key {
            self.counts.unrelated += 1;
        } else if !g.requested {
            self.counts.already_open += 1;
        } else {
            self.counts.rebuilt += 1;
            self.counts.rebuilt_bytes += g.bytes;
        }
    }
}

// Keep ticks identify immutable Store incarnations globally. The only
// replacement of a live Hosted is compaction of shown users. Releasing it
// into the kept index always creates a new tick. Neither raw resource nor
// heap pointers may survive a survey.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Owner {
    serial: u32,
    width: std::cmp::Reverse<u16>,
    since: u64,
}

#[derive(Clone, Copy)]
struct Row {
    owner: Owner,
    resource: usize,
}

#[derive(Default)]
struct Worker {
    filter: filter::Filter,
    previous: Vec<Owner>,
    current: Vec<Owner>,
    clock: Option<Clock>,
    // At most one forecast per physical serial while it remains live.
    watched: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Clock {
    frame: u64,
    started: u64,
    tick: u64,
    revision: u64,
}

impl Clock {
    fn covers(&self, next: Clock, finished: u64) -> bool {
        self.started != 0
            && self.started <= finished
            && finished != u64::MAX
            && finished <= next.started
            && next.started != u64::MAX
            && next.tick >= self.tick
            && next.tick != u64::MAX
            && next.revision >= self.revision
            && next.revision != u64::MAX
            && (INTERVAL..=2 * INTERVAL).contains(&next.frame.saturating_sub(self.frame))
    }
}

fn cold(s: &Stored, since: u64) -> bool {
    s.since == since
        && since != 0
        && s.users == 0
        && s.rebuildable
        && s.hashes.is_none()
        && (UNIT..=MAX_BYTES).contains(&s.bytes)
        && s.bytes % UNIT == 0
}

fn actual(h: &Hosted, heap: u64, bytes: u64) -> Option<usize> {
    if h.bytes()? != bytes || h.heap() != heap || !h.settled() {
        return None;
    }
    Some(h.made()?.as_raw() as usize)
}

// No shown traversal. A missing eligible owner, including a delayed
// make or a Piece held by COM after Hosted is gone, fails page closure.
fn collect(
    filter: &mut filter::Filter,
    census: &Census,
    frame: u64,
    rows: &mut Vec<Row>,
) -> Result<(u64, bool), &'static str> {
    let lookup: HashMap<_, _> = census
        .pages
        .iter()
        .map(|p| (p.identity, p.serial))
        .collect();
    rows.try_reserve_exact(MAX_OBSERVATIONS)
        .map_err(|_| "scratch")?;
    let pass = filter.begin()?;
    let guard = MIPS.try_read().map_err(|_| "read_busy")?;
    let start = Instant::now();
    let store = &guard.as_ref().ok_or("no_store")?.store;
    if store.kept.len() > MAX_RECORDS {
        return Err("record_cap");
    }
    let tick = store.tick;
    let needs_history = store.cold_pages.is_none();
    let scan = filter.cold(
        &store.kept,
        tick,
        |since, name| {
            let s = store.by_name.get(name).ok_or("stale_keep")?;
            if s.users != 0 || s.since != since || s.hosted.bytes() != Some(s.bytes) {
                return Err("stale_keep");
            }
            let heap = s.hosted.heap();
            let Some(&serial) = lookup.get(&heap) else {
                return Ok(false);
            };
            if cold(s, since)
                && Arc::strong_count(&s.hosted) == 1
                && Arc::weak_count(&s.hosted) == 0
                && !store
                    .cold_pages
                    .as_ref()
                    .and_then(|h| h.ghosts.get(name))
                    .is_some_and(|g| g.active(frame))
                && let Some(resource) = actual(&s.hosted, heap, s.bytes)
            {
                if rows.len() == MAX_OBSERVATIONS {
                    return Err("owner_cap");
                }
                let width = std::cmp::Reverse((s.bytes / UNIT) as u16);
                rows.push(Row {
                    owner: Owner {
                        serial,
                        width,
                        since,
                    },
                    resource,
                });
            }
            Ok(true)
        },
        || start.elapsed() >= READ_LIMIT,
    );
    drop(guard);
    filter.finish(pass, survey::unchanged(census), scan)?;
    Ok((tick, needs_history))
}

fn closed(page: &Page, rows: &[Row]) -> bool {
    page.used != 0
        && page.used * 2 <= page.units
        && u64::from(page.used) * UNIT <= MAX_BYTES
        && !rows.is_empty()
        && rows.len() <= MAX_MEMBERS
        && rows.len() == page.widths.len()
        && rows.iter().enumerate().all(|(i, r)| {
            r.owner.serial == page.serial
                && r.owner.width.0 == page.widths[i]
                && r.owner.since != 0
                && r.resource != 0
                && !rows[..i]
                    .iter()
                    .any(|x| x.owner.since == r.owner.since || x.resource == r.resource)
        })
}

fn on_page(owners: &[Owner], serial: u32) -> &[Owner] {
    let start = owners.partition_point(|o| o.serial < serial);
    let end = owners.partition_point(|o| o.serial <= serial);
    &owners[start..end]
}

// Prefer the most stranded free bytes. Never count them as released.
fn choose<'a>(
    census: &'a Census,
    rows: &mut [Row],
    previous: &[Owner],
    current: &mut Vec<Owner>,
) -> Option<&'a Page> {
    current.clear();
    if !census.spare {
        return None;
    }
    rows.sort_unstable_by_key(|r| r.owner);
    let mut rows = &*rows;
    let mut best = None;
    for p in &census.pages {
        let n = rows.partition_point(|r| r.owner.serial <= p.serial);
        let (now, rest) = rows.split_at(n);
        rows = rest;
        if !closed(p, now) {
            continue;
        }
        current.extend(now.iter().map(|r| r.owner));
        if on_page(previous, p.serial)
            .iter()
            .copied()
            .eq(now.iter().map(|r| r.owner))
        {
            let score = |q: &Page| (q.units - q.used, std::cmp::Reverse(q.used));
            if best.is_none_or(|other| score(p) > score(other)) {
                best = Some(p);
            }
        }
    }
    best
}

// Validate the entire page under exclusive MIPS. The only mutable access
// to any cache entry is a uniqueness check. Arc::get_mut rejects *all*
// strong and weak leases including a concurrent upgrade. This identifies
// a current opportunity, without authority to change a future lookup.
fn forecast(
    store: &mut Store,
    page: &Page,
    owners: &[Owner],
    frame: u64,
    inspect: impl Fn(&Hosted, u64, u64) -> Option<usize>,
    admit: impl FnOnce() -> bool,
) -> Result<(), &'static str> {
    if owners.is_empty()
        || owners.len() != page.widths.len()
        || owners.len() > MAX_MEMBERS
        || store.tick == u64::MAX
        || store.kept_bytes < u64::from(page.used) * UNIT
    {
        return Err("incomplete");
    }
    let history = store.cold_pages.as_mut().ok_or("history_missing")?;
    history.prune(frame);
    if history.ghosts.len() + owners.len() > MAX_HISTORY.min(history.ghosts.capacity()) {
        return Err("history_full");
    }
    let mut names = [Name {
        path: 0,
        index: 0,
        first: 0,
    }; MAX_MEMBERS];
    let mut rows = [Row {
        owner: owners[0],
        resource: 0,
    }; MAX_MEMBERS];
    let mut bytes = 0;
    for (i, &owner) in owners.iter().enumerate() {
        let name = *store.kept.get(&owner.since).ok_or("lost_keep")?;
        let s = store.by_name.get_mut(&name).ok_or("lost_entry")?;
        if !cold(s, owner.since)
            || owner.since > store.tick
            || s.bytes != u64::from(owner.width.0) * UNIT
            || history.ghosts.contains_key(&name)
        {
            return Err("changed");
        }
        let unique = Arc::get_mut(&mut s.hosted).ok_or("leased")?;
        let resource = inspect(unique, page.identity, s.bytes).ok_or("unsettled")?;
        rows[i] = Row { owner, resource };
        names[i] = name;
        bytes += s.bytes;
    }
    if bytes != u64::from(page.used) * UNIT || !closed(page, &rows[..owners.len()]) {
        return Err("uncovered");
    }
    // The allocator's nonblocking watch validates the exact revision,
    // page and spare under its lock. Log natural page outcomes from that
    // instant. A further claim cancels the natural-disposal observation.
    if !admit() {
        return Err("final_guard");
    }
    for (&name, owner) in names.iter().zip(owners) {
        // No removal, extra reference or change to either cache index.
        let s = &store.by_name[&name];
        history.ghosts.insert(
            name,
            Ghost {
                key: s.key,
                bytes: s.bytes,
                frame,
                since: owner.since,
                hit: false,
                requested: false,
                indexed: false,
            },
        );
    }
    history.counts.forecast += owners.len() as u64;
    history.counts.bytes += bytes;
    Ok(())
}

fn watch_page(
    census: &Census,
    page: &Page,
    owners: &[Owner],
    clock: Clock,
    needs_history: bool,
) -> Result<(), &'static str> {
    let history = if needs_history {
        Some(History::allocate()?)
    } else {
        None
    };
    {
        let mut guard = MIPS.try_write().map_err(|_| "write_busy")?;
        let start = Instant::now();
        let m = guard.as_mut().ok_or("no_store")?;
        if m.store.tick < clock.tick || needs_history != m.store.cold_pages.is_none() {
            return Err("store_changed");
        }
        if needs_history {
            m.store.cold_pages = history;
        }
        forecast(&mut m.store, page, owners, clock.frame, actual, || {
            start.elapsed() < WRITE_LIMIT
                && crate::frame::current() == clock.frame
                && crate::host::started() != u64::MAX
                && crate::host::finished() != u64::MAX
                && survey::watch(census, page)
        })?;
    }
    Ok(())
}

fn attempt(worker: &mut Worker, frame: u64) -> Result<&'static str, &'static str> {
    let finished = crate::host::finished();
    if finished == u64::MAX {
        return Err("device");
    }
    let census = survey::snapshot().ok_or("allocator")?;
    if !census.spare {
        return Err("no_spare");
    }
    let mut rows = Vec::new();
    let (tick, needs_history) = collect(&mut worker.filter, &census, frame, &mut rows)?;
    worker
        .watched
        .retain(|id| census.pages.binary_search_by_key(id, |p| p.serial).is_ok());
    rows.retain(|r| worker.watched.binary_search(&r.owner.serial).is_err());
    let clock = Clock {
        frame,
        started: crate::host::started(),
        tick,
        revision: census.revision,
    };
    if clock.started == 0 || clock.started == u64::MAX || crate::host::finished() == u64::MAX {
        return Err("device");
    }
    worker.current.clear();
    worker
        .current
        .try_reserve_exact(rows.len())
        .map_err(|_| "scratch")?;
    let page = choose(&census, &mut rows, &worker.previous, &mut worker.current);
    let status = if let Some(page) = page
        && worker.clock.is_some_and(|old| old.covers(clock, finished))
    {
        worker.watched.try_reserve(1).map_err(|_| "scratch")?;
        watch_page(
            &census,
            page,
            on_page(&worker.current, page.serial),
            clock,
            needs_history,
        )?;
        let at = worker.watched.partition_point(|&id| id < page.serial);
        worker.watched.insert(at, page.serial);
        "forecast"
    } else {
        "observed"
    };
    std::mem::swap(&mut worker.previous, &mut worker.current);
    worker.clock = Some(clock);
    Ok(status)
}

fn report(frame: u64, result: &'static str, owners: usize) {
    let counts = MIPS.try_read().ok().map(|guard| {
        guard
            .as_ref()
            .and_then(|m| m.store.cold_pages.as_ref())
            .map_or(Counts::default(), |h| h.counts)
    });
    let Some(c) = counts else {
        tracing::info!(frame, result, owners, "cold page counters busy");
        return;
    };
    let Some(
        [
            pages,
            capacity,
            reused,
            reused_bytes,
            spared,
            spared_bytes,
            disposed,
            disposed_bytes,
        ],
    ) = survey::outcomes()
    else {
        tracing::info!(frame, result, owners, "cold page allocator busy");
        return;
    };
    tracing::info!(
        frame,
        result,
        owners,
        pages,
        capacity,
        reused,
        reused_bytes,
        spared,
        spared_bytes,
        disposed,
        disposed_bytes,
        forecast_members = c.forecast,
        forecast_bytes = c.bytes,
        hits = c.hits,
        hit_bytes = c.hit_bytes,
        repeated_hits = c.repeated_hits,
        read_requests = c.read_requests,
        drop_requests = c.drop_requests,
        requested_bytes = c.requested_bytes,
        rebuilt = c.rebuilt,
        rebuilt_bytes = c.rebuilt_bytes,
        already_open = c.already_open,
        unrelated = c.unrelated,
        expired = c.expired,
        "cold page forecast (passive)"
    );
}

pub(in crate::mips::maintenance) fn maintain(frame: u64) {
    if !enabled() {
        return;
    }
    thread_local! {
        static STATE: RefCell<(Option<u64>, Worker)> = RefCell::new((None, Worker::default()));
    }
    STATE.with(|state| {
        let Ok(mut state) = state.try_borrow_mut() else {
            return;
        };
        if state
            .0
            .is_some_and(|last| frame.saturating_sub(last) < INTERVAL)
        {
            return;
        }
        state.0 = Some(frame);
        // The worker can recover from an unwind. Lose all proof state on
        // unwind, and break consecutiveness on every unsuccessful pass.
        let mut worker = std::mem::take(&mut state.1);
        let result = attempt(&mut worker, frame).unwrap_or_else(|reason| {
            worker.clock = None;
            worker.previous.clear();
            reason
        });
        report(frame, result, worker.previous.len());
        state.1 = worker;
    });
}

#[cfg(test)]
mod tests;
