//! LARP_WATER_ELIGIBILITY=1. Post-maintenance observations, without any
//! eviction, movement, queue operation, owner retention or driver call.
//! The allocator snapshot and its revision check each use a try-lock
//! *outside* MIPS. Nothing here updates the normal compactor's index.
//!
//! One physical Page has exactly one occupied range per live Piece. A
//! Piece belongs to one resource made at that range. Match distinct
//! resources, actual heap identity and the full multiset of range sizes.
//! This allows a conservative page census without calling GetPrivateData
//! or holding a reference. It does not authorize a specific range move.
//! Phantom or unsettled owners, e.g. COM retirement after Hosted is gone,
//! leave the page uncovered. Neither settled nor sole Arc ownership proves
//! the final GPU fence or COM release. Only a subsequent absent page serial
//! shows natural disposal, and even that does not establish residency.

use super::*;
use crate::texheap::survey::{self, Census, Page, UNIT};
use std::cell::RefCell;
use std::time::{Duration, Instant};
use windows::core::Interface;

mod filter;
pub(in crate::mips) mod cold_page;
pub(super) use filter::changed;

const INTERVAL: u64 = 60;
const MAX_RECORDS: usize = 65_536;
const MAX_OBSERVATIONS: usize = 8192;
const READ_LIMIT: Duration = Duration::from_millis(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    // since is the unique keep epoch, not the title identity.
    Cold { since: u64, sole: bool },
    Shown { users: u32 },
    Blocked,
}

// Keep the worker's new scratch within the existing row reservation.
// Owner identity is never compressed. A row needs a keep tick OR a
// user count, and the allocator supplies at most 256 pages.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tag {
    Blocked,
    Cold,
    Pinned,
    Shown,
}

#[derive(Clone, Copy)]
struct Observation {
    page: u16,
    hosted: usize,
    resource: usize,
    width: u16,
    tag: Tag,
    value: u64,
}

impl Observation {
    const EMPTY: Self = Self {
        page: 0,
        hosted: 0,
        resource: 0,
        width: 0,
        tag: Tag::Blocked,
        value: 0,
    };

    fn with_role(mut self, role: Role) -> Self {
        (self.tag, self.value) = match role {
            Role::Cold { since, sole: true } => (Tag::Cold, since),
            Role::Cold { since, sole: false } => (Tag::Pinned, since),
            Role::Shown { users } => (Tag::Shown, u64::from(users)),
            Role::Blocked => (Tag::Blocked, 0),
        };
        self
    }
}

// Former Observation was 48 bytes on Windows x64. Includes both filters,
// pending changes and the full retained tick and observation capacities.
const _: () = assert!(
    (size_of::<Observation>() + size_of::<u64>()) * MAX_OBSERVATIONS
        + size_of::<filter::Changes>()
        + size_of::<filter::Filter>()
        + size_of::<filter::Pass>()
        <= 48 * MAX_OBSERVATIONS
);

fn describe(page: usize, h: &Arc<Hosted>, role: Role) -> Observation {
    let bytes = h.bytes().unwrap_or(0);
    let resource = h.made().map_or(0, |r| r.as_raw() as usize);
    let valid =
        resource != 0 && (UNIT..=16 << 20).contains(&bytes) && bytes % UNIT == 0 && h.settled();
    Observation {
        page: page as u16,
        hosted: Arc::as_ptr(h) as usize,
        resource,
        width: if valid { (bytes / UNIT) as u16 } else { 0 },
        ..Observation::EMPTY
    }
    .with_role(if valid { role } else { Role::Blocked })
}

fn shown(r: &Record, store: &Store, first: u32, shape: &Shape, h: &Arc<Hosted>) -> Role {
    let Some(name) = r.shown_name else {
        return Role::Blocked;
    };
    let Some(s) = store.by_name.get(&name) else {
        return Role::Blocked;
    };
    let d = h.desc();
    let ordinary = name.first == first
        && r.target == first
        && r.range.content
            == Some(Content {
                path: name.path,
                index: name.index,
            })
        && !r.range.cpu_read
        && r.loaded.is_none()
        && r.shown_whole
        && r.changes.is_empty()
        && s.key == r.key
        && Arc::ptr_eq(h, &s.hosted)
        && s.users != 0
        && shape.levels() == (first, first)
        && d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D
        && d.DepthOrArraySize == 1
        && d.Flags == D3D12_RESOURCE_FLAG_NONE
        && d.SampleDesc.Count == 1
        && d.SampleDesc.Quality == 0
        && (1..=16).contains(&d.MipLevels)
        && single_plane_subresources(d) == Some(u32::from(d.MipLevels))
        && matches!(d.Format.0, 27..=32 | 60..=64 | 70..=84 | 94..=99);
    if ordinary {
        Role::Shown { users: s.users }
    } else {
        Role::Blocked
    }
}

// All variable scratch is reserved before taking MIPS. Numeric owner
// identities are valid for one sampling attempt only. The worker retains
// allocation capacity but wipes identifiers before releasing its borrow.
#[derive(Default)]
struct Scratch {
    filter: filter::Filter,
    rows: Vec<Observation>,
}

fn observations(census: &Census, scratch: &mut Scratch) -> Result<(), &'static str> {
    let lookup: HashMap<_, _> = census
        .pages
        .iter()
        .enumerate()
        .map(|(i, p)| (p.identity, i))
        .collect();
    let Scratch { filter, rows } = scratch;
    debug_assert!(rows.is_empty());
    rows.try_reserve_exact(MAX_OBSERVATIONS)
        .map_err(|_| "scratch")?;
    let mut pass = filter.begin()?;
    let changes = filter::changes();
    let guard = MIPS.try_read().map_err(|_| "mips_busy")?;
    let start = Instant::now();
    let Some(m) = guard.as_ref() else {
        return Err("no_store");
    };
    if m.slots.len() > MAX_RECORDS || m.store.kept.len() > MAX_RECORDS {
        return Err("record_cap");
    }
    let expired = || start.elapsed() >= READ_LIMIT;
    let scan = filter
        .cold(
            &m.store.kept,
            m.store.tick,
            |since, name| {
                let Some(s) = m.store.by_name.get(name) else {
                    return Err("stale_keep");
                };
                // Make the OnceLock acquire precede reading heap(). Only the
                // exact kept incarnation with a completed placement may ever
                // be excluded. An inconsistent known owner still blocks.
                let made = s.hosted.bytes();
                let exact = s.users == 0 && since != 0 && s.since == since && made == Some(s.bytes);
                let Some(&page) = lookup.get(&s.hosted.heap()) else {
                    return if exact { Ok(false) } else { Err("stale_keep") };
                };
                if rows.len() == MAX_OBSERVATIONS {
                    return Err("owner_cap");
                }
                let role = if exact {
                    Role::Cold {
                        since,
                        sole: Arc::strong_count(&s.hosted) == 1,
                    }
                } else {
                    Role::Blocked
                };
                rows.push(describe(page, &s.hosted, role));
                Ok(true)
            },
            expired,
        )
        .and_then(|()| {
            filter.shown(
                &mut pass,
                changes,
                m.slots.len(),
                |id| {
                    let Some(r) = m.slots[id].record.as_ref() else {
                        return Ok(false);
                    };
                    let Some((first, shape, h)) = &r.shown else {
                        return Ok(false);
                    };
                    // A delayed make can publish a heap without any slot change.
                    // An acquire of the final make result *before* heap() is
                    // necessary. Do not exclude on a transient zero heap.
                    let immutable = h.made().is_some() || h.unmade();
                    let Some(&page) = lookup.get(&h.heap()) else {
                        return Ok(!immutable);
                    };
                    if rows.len() == MAX_OBSERVATIONS {
                        return Err("owner_cap");
                    }
                    rows.push(describe(page, h, shown(r, &m.store, *first, shape, h)));
                    Ok(true)
                },
                expired,
            )
        });
    drop(guard);
    // Verify only after releasing MIPS, even when all we can retain
    // from this pass is a worker-private negative prefix.
    filter.finish(pass, survey::unchanged(census), scan)
}

#[derive(Debug, PartialEq, Eq)]
enum Class {
    Empty,
    Missing,
    Blocked,
    Mixed,
    Pinned,
    Cold(Vec<u64>),
    Shown,
}

fn classify(widths: &[u16], rows: &mut [Observation]) -> Class {
    if rows.is_empty() {
        return if widths.is_empty() {
            Class::Empty
        } else {
            Class::Missing
        };
    }
    rows.sort_unstable_by_key(|r| r.resource);
    let mut seen = Vec::with_capacity(rows.len());
    let mut ticks = Vec::new();
    let mut pinned = false;
    let mut shown = false;
    let mut hosts = HashSet::new();
    for group in rows.chunk_by(|a, b| a.resource == b.resource) {
        let r = group[0];
        if r.resource == 0
            || r.hosted == 0
            || !hosts.insert(r.hosted)
            || group.iter().any(|other| {
                (r.hosted, r.width, r.tag, r.value)
                    != (other.hosted, other.width, other.tag, other.value)
            })
        {
            return Class::Blocked;
        }
        match r.tag {
            Tag::Cold | Tag::Pinned if group.len() == 1 && r.value != 0 => {
                ticks.push(r.value);
                pinned |= r.tag == Tag::Pinned;
            }
            Tag::Shown if r.value == group.len() as u64 => shown = true,
            _ => return Class::Blocked,
        }
        seen.push(r.width);
    }
    seen.sort_unstable_by(|a, b| b.cmp(a));
    if seen != widths {
        return Class::Missing;
    }
    if ticks.is_empty() {
        return Class::Shown;
    }
    if shown {
        return Class::Mixed;
    }
    if pinned {
        return Class::Pinned;
    }
    ticks.sort_unstable();
    if ticks.windows(2).any(|p| p[0] == p[1]) {
        return Class::Blocked;
    }
    Class::Cold(ticks)
}

#[derive(Default)]
struct Sample {
    // Page serials and monotone store ticks only. Never retain resources.
    cold: BTreeMap<u32, Vec<u64>>,
    cold_capacity: u64,
    cold_occupied: u64,
    pinned_capacity: u64,
    partial_pages: usize,
    blocked_pages: usize,
    mixed_pages: usize,
    shown_pages: usize,
    fit_capacity: u64,
    fit_occupied: u64,
    fit_count: usize,
}

fn summarize(census: &Census, mut rows: impl AsMut<[Observation]>) -> Sample {
    let mut sample = Sample::default();
    let rows = rows.as_mut();
    rows.sort_unstable_by_key(|r| r.page);
    let mut remaining = rows;
    let mut candidates = Vec::new();
    for (i, page) in census.pages.iter().enumerate() {
        let at = remaining.partition_point(|r| usize::from(r.page) == i);
        let (now, rest) = remaining.split_at_mut(at);
        remaining = rest;
        match classify(&page.widths, now) {
            Class::Cold(ticks) => {
                sample.cold.insert(page.serial, ticks);
                sample.cold_capacity += u64::from(page.units) * UNIT;
                sample.cold_occupied += u64::from(page.used) * UNIT;
            }
            Class::Pinned => sample.pinned_capacity += u64::from(page.units) * UNIT,
            Class::Missing => sample.partial_pages += 1,
            Class::Blocked => sample.blocked_pages += 1,
            Class::Mixed => sample.mixed_pages += 1,
            Class::Shown => candidates.push(page),
            Class::Empty => {}
        }
    }
    sample.shown_pages = candidates.len();
    candidates.sort_unstable_by_key(|p| (std::cmp::Reverse(p.units), p.used, p.serial));
    if let Some(p) = candidates.into_iter().find(|p| census.fits(p)) {
        sample.fit_capacity = u64::from(p.units) * UNIT;
        sample.fit_occupied = u64::from(p.used) * UNIT;
        sample.fit_count = p.widths.len();
    }
    sample
}

#[derive(Default)]
struct Prior {
    // Any page ever observed cold, until it disappears. It can become hot
    // again before disappearing, so this number is not attributed to a
    // specific eviction policy. Bound by the live page count.
    watched: BTreeMap<u32, u64>,
    cold: BTreeMap<u32, Vec<u64>>,
    started: u64,
    frame: u64,
}

#[derive(Default)]
struct Changes {
    stable: u64,
    emptied: u64,
    changed: u64,
    disposed: u64,
    ever_disposed: u64,
}

impl Prior {
    fn update(
        &mut self,
        pages: &[Page],
        sample: &mut Sample,
        frame: u64,
        started: u64,
        finished: u64,
    ) -> Changes {
        let mut out = Changes::default();
        self.watched.retain(|&serial, size| {
            if pages.binary_search_by_key(&serial, |p| p.serial).is_ok() {
                return true;
            }
            out.ever_disposed += *size;
            if self.cold.contains_key(&serial) {
                out.disposed += *size;
            }
            false
        });
        for p in pages {
            let bytes = u64::from(p.units) * UNIT;
            let current = sample.cold.get(&p.serial);
            if current.is_some() {
                self.watched.insert(p.serial, bytes);
            }
            if let Some(old) = self.cold.get(&p.serial) {
                if p.used == 0 {
                    out.emptied += bytes;
                } else if current != Some(old) {
                    out.changed += bytes;
                } else if finished != u64::MAX && finished >= self.started && frame > self.frame {
                    out.stable += bytes;
                }
            }
        }
        self.cold = std::mem::take(&mut sample.cold);
        self.frame = frame;
        self.started = started;
        out
    }
}

fn sample(frame: u64, prior: &mut Prior, scratch: &mut Scratch) -> Result<(), &'static str> {
    let began = Instant::now();
    let finished = crate::host::finished();
    if finished == u64::MAX {
        return Err("device");
    }
    let census = survey::snapshot().ok_or("allocator")?;
    observations(&census, scratch)?;
    let started = crate::host::started();
    if started == u64::MAX || crate::host::finished() == u64::MAX {
        return Err("device");
    }
    let mut data = summarize(&census, &mut scratch.rows);
    let cold_pages = data.cold.len();
    let previous = prior.frame;
    let diff = prior.update(&census.pages, &mut data, frame, started, finished);
    tracing::info!(
        frame,
        previous,
        pages = census.pages.len(),
        spare = census.spare,
        partial_pages = data.partial_pages,
        blocked_pages = data.blocked_pages,
        mixed_pages = data.mixed_pages,
        pinned_capacity = data.pinned_capacity,
        cold_pages,
        cold_capacity = data.cold_capacity,
        cold_occupied = data.cold_occupied,
        stable_cold_capacity = diff.stable,
        previously_cold_emptied = diff.emptied,
        stable_with_spare = if census.spare { diff.stable } else { 0 },
        previously_cold_changed = diff.changed,
        previously_cold_disposed = diff.disposed,
        ever_cold_disposed = diff.ever_disposed,
        shown_pages = data.shown_pages,
        fit_capacity = data.fit_capacity,
        fit_occupied = data.fit_occupied,
        fit_count = data.fit_count,
        survey_us = began.elapsed().as_micros() as u64,
        "high water eligibility"
    );
    Ok(())
}

pub(super) fn observe(frame: u64) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if !*ENABLED.get_or_init(|| {
        std::env::var_os("LARP_WATER_ELIGIBILITY").is_some_and(|v| v == "1")
            && !crate::host::on_wine()
            && current_compaction_mode() == CompactionMode::Worker
            && std::env::var_os("LARP_STREAM_UNIFIED").is_some_and(|v| v == "high_water")
    }) {
        return;
    }
    // A single worker owns this state. The only writer-side work while
    // active is a dirty bit at an existing placement invalidation.
    thread_local! {
        static LAST: RefCell<(Option<u64>, Prior, Scratch)> =
            RefCell::new((None, Prior::default(), Scratch::default()));
    }
    LAST.with(|state| {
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
        // Ahead catches panics and reuses this thread. An unwind before
        // revision validation must not leave an advanced exclusion cursor
        // or raw owner identities in the next attempt's scratch.
        let mut scratch = std::mem::take(&mut state.2);
        let result = sample(frame, &mut state.1, &mut scratch);
        scratch.rows.fill(Observation::EMPTY);
        scratch.rows.clear();
        state.2 = scratch;
        if let Err(reason) = result {
            tracing::info!(frame, reason, "high water eligibility skipped");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use survey::fixture;

    fn observation(resource: usize, width: u16, role: Role) -> Observation {
        Observation {
            page: 0,
            resource,
            hosted: 100 + resource,
            width,
            ..Observation::EMPTY
        }
        .with_role(role)
    }

    fn idle(since: u64) -> Role {
        Role::Cold { since, sole: true }
    }

    #[test]
    fn entire_cold_page_requires_distinct_settled_sole_owners() {
        let a = observation(21, 4, idle(81));
        let b = observation(22, 6, idle(42));
        let check = |rows: &mut [Observation]| classify(&[6, 4], rows);
        assert_eq!(check(&mut [a, b]), Class::Cold(vec![42, 81]));
        assert_eq!(check(&mut [a]), Class::Missing);
        assert_eq!(check(&mut [a, a]), Class::Blocked);
        assert_eq!(
            check(&mut [
                a,
                Observation {
                    hosted: a.hosted,
                    ..b
                }
            ]),
            Class::Blocked
        );
        assert_eq!(
            check(&mut [a, Observation { resource: 0, ..b }]),
            Class::Blocked
        );
        assert_eq!(check(&mut [a, b.with_role(Role::Blocked)]), Class::Blocked);
        assert_eq!(check(&mut [a, b.with_role(idle(81))]), Class::Blocked);
        assert_eq!(
            check(&mut [
                a,
                b.with_role(Role::Cold {
                    since: 42,
                    sole: false
                })
            ]),
            Class::Pinned
        );
        // Identical occupied totals cannot stand in for exact sizes.
        assert_eq!(classify(&[5, 5], &mut [a, b]), Class::Missing);
        assert_eq!(classify(&[], &mut []), Class::Empty);
    }

    #[test]
    fn active_aliases_are_one_placement_but_every_user_must_be_present() {
        let a = observation(30, 4, Role::Shown { users: 2 });
        let b = observation(31, 6, Role::Shown { users: 1 });
        let check = |rows: &mut [Observation]| classify(&[6, 4], rows);
        assert_eq!(check(&mut [a, b, a]), Class::Shown);
        assert_eq!(check(&mut [a, b]), Class::Blocked);
        assert_eq!(check(&mut [a, b, a, a]), Class::Blocked);
        assert_eq!(
            check(&mut [a, b, Observation { hosted: 7, ..a }]),
            Class::Blocked
        );
        assert_eq!(
            check(&mut [a, b, a.with_role(Role::Blocked)]),
            Class::Blocked
        );
        assert_eq!(check(&mut [a, a, b.with_role(idle(3))]), Class::Mixed);
    }

    #[test]
    fn cold_only_can_be_observed_without_any_dense_receiver_or_spare() {
        let census = Census {
            pages: vec![fixture(4, 16, &[(1, 8), (10, 4)])],
            revision: 21,
            spare: false,
        };
        let mut prior = Prior::default();
        let sample = || {
            summarize(
                &census,
                vec![observation(30, 4, idle(5)), observation(31, 8, idle(9))],
            )
        };
        let mut first = sample();
        assert_eq!(
            (first.cold_capacity, first.cold_occupied, first.fit_capacity),
            (16 * UNIT, 12 * UNIT, 0)
        );
        prior.update(&census.pages, &mut first, 10, 21, 19);
        assert_eq!(
            prior
                .update(&census.pages, &mut sample(), 70, 40, 20)
                .stable,
            0
        );
        assert_eq!(
            prior
                .update(&census.pages, &mut sample(), 130, 53, 40)
                .stable,
            16 * UNIT
        );
        assert_eq!(
            prior
                .update(&census.pages, &mut sample(), 190, 60, u64::MAX)
                .stable,
            0
        );
        let mut changed = summarize(
            &census,
            vec![observation(30, 4, idle(6)), observation(31, 8, idle(9))],
        );
        let diff = prior.update(&census.pages, &mut changed, 250, 77, 63);
        assert_eq!((diff.changed, diff.stable), (16 * UNIT, 0));
    }

    #[test]
    fn spare_reuse_and_intervening_churn_are_never_reported_as_immediate_disposal() {
        let pages = vec![fixture(1, 8, &[(0, 2)]), fixture(2, 16, &[(0, 3)])];
        let mut prior = Prior::default();
        let mut current = Sample::default();
        current.cold.insert(1, vec![1001]);
        current.cold.insert(2, vec![1002]);
        prior.update(&pages, &mut current, 5, 10, 8);
        let later = vec![fixture(1, 8, &[])];
        let diff = prior.update(&later, &mut Sample::default(), 65, 20, 15);
        assert_eq!(
            (diff.emptied, diff.disposed, diff.ever_disposed),
            (8 * UNIT, 16 * UNIT, 16 * UNIT)
        );
        let diff = prior.update(&pages[..1], &mut Sample::default(), 125, 30, 22);
        assert_eq!(diff.ever_disposed, 0);
        let diff = prior.update(&[], &mut Sample::default(), 185, 40, 33);
        assert_eq!((diff.disposed, diff.ever_disposed), (0, 8 * UNIT));
        assert_eq!(
            prior
                .update(&[], &mut Sample::default(), 245, 45, 44)
                .ever_disposed,
            0
        );
    }

    #[test]
    fn fit_requires_complete_active_source_and_an_existing_spare() {
        let census = Census {
            pages: vec![
                fixture(1, 64, &[(0, 5), (20, 3)]),
                fixture(2, 24, &[(0, 16)]),
                fixture(3, 8, &[]),
            ],
            revision: 9,
            spare: true,
        };
        let a = observation(1, 5, Role::Shown { users: 1 });
        let b = observation(2, 3, Role::Shown { users: 1 });
        let sample = summarize(&census, vec![a, b]);
        assert_eq!(
            (sample.fit_capacity, sample.fit_occupied, sample.fit_count),
            (64 * UNIT, 8 * UNIT, 2)
        );
        assert_eq!(summarize(&census, vec![a]).fit_capacity, 0);
        let no_spare = Census {
            spare: false,
            ..census
        };
        assert_eq!(summarize(&no_spare, vec![a, b]).fit_capacity, 0);
    }
}
