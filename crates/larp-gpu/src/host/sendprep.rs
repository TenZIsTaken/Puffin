//! Split a large immediate title submission at dependency-closed list
//! boundaries so the GPU can run one group while the CPU prepares the next.
//! Each group uses the normal late flight path. The title queue and host
//! submission locks keep the groups ordered across concurrent calls.
//!
//! A cut must keep unknown title writes and setup syncs in the first group.
//! Later preparations must neither change what an earlier preparation
//! reads nor consume writes produced by an earlier group's flight. Duplicate
//! title lists use the original batch so they share their detached recording.
//!
//! `LARP_SEND_AS_PREPARED` defaults to live. Set it to `0` or `off` to disable
//! splitting, or `report` to time proposed cuts in a single submission.
//! `LARP_SEND_AS_PREPARED_PARTS` allows two or three groups. Two groups target
//! halves, three target a quarter, a quarter and a half of the batch's weight.
//! On Windows, `LARP_SEND_AS_PREPARED_BACKLOG=1` can keep a moderate two-part
//! call together when the graphics queue already has several signals pending.

pub(crate) mod prefix;

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::object::This;

const OFF: u8 = 0;
const REPORT: u8 = 1;
const LIVE: u8 = 2;

/// A call below this weight (steps and 64 KiB units of bytes) is not split.
/// Defaults to 512 on <=16T CPUs to avoid over-splitting into 10-12 submits/frame
/// while CPU-bound, and 256 on larger CPUs (`LARP_SEND_AS_PREPARED_MIN_WEIGHT`).
fn min_weight() -> u64 {
    static MIN: OnceLock<u64> = OnceLock::new();
    *MIN.get_or_init(|| {
        std::env::var("LARP_SEND_AS_PREPARED_MIN_WEIGHT")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or_else(|| {
                let logical = crate::host::effective_frame_threads();
                if logical <= 16 { 512 } else { 256 }
            })
    })
}

/// Boundaries looked at and found not closed, at most, in one call.
const MAX_TRIES: usize = 4;

/// The switch's value, read once.
fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let m = match std::env::var("LARP_SEND_AS_PREPARED").unwrap_or_default().trim().to_ascii_lowercase().as_str() {
            "0" | "off" => OFF,
            "report" => REPORT,
            _ => LIVE,
        };
        if m != OFF {
            FIRST_FRAME.store(crate::frame::current(), Relaxed);
            tracing::info!(
                mode = name(m),
                parts = parts(),
                min_weight = min_weight(),
                backlog = backlog_enabled(),
                "send as prepared: {}",
                if m == REPORT {
                    "groups planned and timed, behaviour unchanged"
                } else {
                    "each group of a submission goes to the queue once prepared"
                }
            );
        }
        m
    })
}

fn name(m: u8) -> &'static str {
    match m {
        REPORT => "report",
        LIVE => "1",
        _ => "off",
    }
}

/// `LARP_SEND_AS_PREPARED_PARTS`: the most groups a call is split into.
/// Defaults to 2 on <=12T CPUs (cuts extra ExecuteCommandLists overhead while
/// still overlapping GPU work) and 3 on >12T CPUs.
fn parts() -> usize {
    static PARTS: OnceLock<usize> = OnceLock::new();
    *PARTS.get_or_init(|| {
        let default = if crate::host::effective_frame_threads() <= 12 {
            2usize
        } else {
            3usize
        };
        std::env::var("LARP_SEND_AS_PREPARED_PARTS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(default)
            .clamp(2, 3)
    })
}

/// Let explicit scheduling choices keep their semantics.
fn backlog_requested(value: Option<&str>, set: impl Fn(&str) -> bool) -> bool {
    value == Some("1") && ![
        "LARP_SEND_AS_PREPARED",
        "LARP_SEND_AS_PREPARED_PARTS",
        "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
        "LARP_SUBMIT_AHEAD",
        "LARP_PARALLEL_CLOSE",
        "LARP_COALESCE_SENDS",
    ].into_iter().any(set)
}

fn backlog_enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        cfg!(windows) && backlog_requested(
            std::env::var("LARP_SEND_AS_PREPARED_BACKLOG").ok().as_deref(),
            |key| std::env::var_os(key).is_some(),
        )
    })
}

// The counters, since the start.
const CALLS: usize = 0;
const SMALL: usize = 1;
const SPLIT: usize = 2;
const GROUPS: usize = 3;
const EARLY: usize = 4;
const ADVANCE_US: usize = 5;
const SUBMITS: usize = 6;
const OUTSIDE_US: usize = 7;
const PLAN_US: usize = 8;
// Cut-offs: a boundary where a cut was due and could not be made, by the
// first reason found (in this order).
const CUT_TWICE: usize = 9;
const CUT_RUN: usize = 10;
const CUT_TITLE_WRITE: usize = 11;
const CUT_READ_REFRESH: usize = 12;
const CUT_READ_FILL: usize = 13;
const CUT_READ_HOST: usize = 14;
const CUT_READ_COPY: usize = 15;
const MISSED: usize = 16;
const LATER_BLOCKED: usize = 17;
const UNMATCHED: usize = 18;
const ORDER_BAD: usize = 19;
const DEP_UNSENT: usize = 20;
/// Otherwise splittable calls kept whole for a texture readback.
const CUT_READBACK: usize = 21;
// Only counted when submission timings are enabled.
const QUARTER_PROBES: usize = 22;
const QUARTER_DRAINED: usize = 23;
const QUARTER_SENT: usize = 24;
const BACKLOG_PROBES: usize = 25;
const BACKLOG_SKIPS: usize = 26;
const N: usize = 27;

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static FIRST_FRAME: AtomicU64 = AtomicU64::new(0);

fn add(i: usize, n: u64) {
    TOTAL[i].fetch_add(n, Relaxed);
}

/// Says a must-be-zero event, the first few times.
fn said(counter: &str, what: std::fmt::Arguments) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 40 {
        tracing::warn!("send as prepared (LARP_SEND_AS_PREPARED={}): {counter}: {what}", name(mode()));
    }
}

fn reason_name(r: usize) -> &'static str {
    match r {
        CUT_TWICE => "a list named twice",
        CUT_RUN => "a later list may write unknown title memory or order the submission across queues",
        CUT_TITLE_WRITE => "a later preparation writes what an earlier list reads",
        CUT_READ_REFRESH => "a later refresh of another copy over what an earlier list's shaders write",
        CUT_READ_FILL => "a later fill reads what an earlier list writes",
        CUT_READ_HOST => "a later read on the CPU of what an earlier list writes",
        CUT_READ_COPY => "a later title buffer copy touches what an earlier list writes",
        _ => "?",
    }
}

// Read kinds of a list's steps.
const K_REFRESH: u8 = 0;
const K_FILL: u8 = 1;
const K_HOST: u8 = 2;
const K_COPY: u8 = 3;

/// What a title list's host lists do at submission, as the checks need it.
#[derive(Default)]
struct Summary {
    weight: u64,
    /// A step that may write title memory anywhere.
    run: bool,
    /// What its steps read: (copy for a refresh, else 0; from; to; kind).
    reads: Vec<(usize, usize, usize, u8)>,
    /// What it writes for later preparation to see: shaders' declared
    /// writes, read-backs, card copies (owner, from, to; owner 0 matches
    /// every copy).
    writes: Vec<(usize, usize, usize)>,
    /// Title memory its buffer copies write (from, to).
    title_writes: Vec<(usize, usize)>,
}

impl Summary {
    /// The refresh already overlaps a flight. Find aliases and collect their
    /// writes in one scan. A write of this copy alone needs no title update.
    fn refresh_writes(&mut self, by: &[(usize, usize, usize)], mine: usize, from: usize, to: usize) {
        let before = self.writes.len();
        for &(o, a, b) in by {
            if o != mine && a < to && from < b {
                self.writes.push((o, a.max(from), b.min(to)));
            }
        }
        if self.writes.len() != before {
            self.title_writes.push((from, to));
        }
    }
}

/// Resource keys only, collected across all title lists in the call.
type TextureWrites = smallvec::SmallVec<[usize; 32]>;

/// The summary of `hosts` (one title list's host lists). With `line` (the
/// flights' writes in the air, joined, and by copy), what planning may take
/// to the card is counted among the writes: copies that meet the flights'
/// writes, and the bytes other copies' flights write under a refresh (a
/// refresh followed by card copies closes them as that copy's writes).
fn summary<'a>(
    hosts: impl Iterator<Item = &'a super::HostList>,
    line: Option<(&[(usize, usize)], &[(usize, usize, usize)])>,
    textures: &mut TextureWrites,
) -> Summary {
    use super::Step;
    let mut s = Summary::default();
    for h in hosts {
        let d = h.deferred();
        // HostList::wrote would lock again and clone every host texture.
        textures.extend(d.wrote.keys().copied());
        s.weight += 1;
        for step in &d.copies {
            s.weight += 1;
            match step {
                &Step::Copy(dst, src, len, _) => {
                    s.weight += (len >> 16) as u64;
                    s.reads.push((0, src, src + len, K_COPY));
                    s.reads.push((0, dst, dst + len, K_COPY));
                    s.title_writes.push((dst, dst + len));
                    // A copy may move to the card when it meets a flight.
                    s.writes.push((0, dst, dst + len));
                }
                &Step::Fill(_, src, len, _) => {
                    s.weight += (len >> 16) as u64;
                    s.reads.push((0, src, src + len, K_FILL));
                }
                &Step::HostRead(src, len, _) => s.reads.push((0, src, src + len, K_HOST)),
                Step::Refresh(copy, address, len, _) | Step::Exact(copy, address, len, _) => {
                    let (from, to) = (*address, *address + *len);
                    let mine = std::sync::Arc::as_ptr(copy) as usize;
                    s.reads.push((mine, from, to, K_REFRESH));
                    if matches!(step, Step::Refresh(..))
                        && let Some((w, by)) = line
                        && super::touches(w, from, to)
                    {
                        s.refresh_writes(by, mine, from, to);
                    }
                }
                Step::GpuWrite(copy, address, len) => {
                    s.writes.push((std::sync::Arc::as_ptr(copy) as usize, *address, *address + *len));
                }
                Step::Run(_) => s.run = true,
                Step::Host(_) => {}
            }
        }
        s.writes.extend(d.writes.iter().map(|&(at, _, len)| (0, at, at.saturating_add(len))));
        for &(_, at, [row, rows, pitch]) in d.backs.iter() {
            if row > 0 && rows > 0 {
                let span = rows.saturating_sub(1).saturating_mul(pitch).saturating_add(row);
                s.writes.push((0, at, at.saturating_add(span)));
            }
        }
    }
    s
}

/// The prefix's writes and reads, joined, for the checks of what follows.
#[derive(Default)]
struct Prefix {
    written: Vec<(usize, usize)>,
    by_copy: Vec<(usize, usize, usize)>,
    read: Vec<(usize, usize)>,
}

impl Prefix {
    fn take(&mut self, summaries: &[Summary], rest: &[Summary]) {
        let writes = || summaries.iter().flat_map(|s| s.writes.iter().copied());
        super::join_ranges(&mut self.written, writes().map(|(_, a, b)| (a, b)));
        super::join_copy_ranges(&mut self.by_copy, writes());
        // Only later title writes query the prefix's reads. Candidate
        // boundaries move forward, so once none remain, no subsequent
        // check can need the omitted reads either.
        if rest.iter().any(|s| !s.title_writes.is_empty()) {
            super::join_ranges(
                &mut self.read,
                summaries.iter().flat_map(|s| s.reads.iter().map(|&(_, a, b, _)| (a, b))),
            );
        }
    }
}

/// Whether `copy`'s refresh of `[from, to)` meets a write of another copy
/// (owner 0, a read-back or a card copy of unknown copy, is another to every
/// copy: a copy is never at address 0).
fn meets_other(p: &Prefix, copy: usize, from: usize, to: usize) -> bool {
    super::touches_other(&p.written, &p.by_copy, copy, from, to)
}

/// Why `rest` is not closed against the prefix `p`, if it is not.
fn rest_reason(p: &Prefix, rest: &[Summary]) -> Option<usize> {
    if rest.iter().any(|s| s.run) {
        return Some(CUT_RUN);
    }
    if rest.iter().flat_map(|s| s.title_writes.iter()).any(|&(a, b)| super::touches(&p.read, a, b)) {
        return Some(CUT_TITLE_WRITE);
    }
    if p.written.is_empty() {
        return None;
    }
    for s in rest {
        for &(copy, a, b, kind) in &s.reads {
            let hit = match kind {
                K_REFRESH => meets_other(p, copy, a, b),
                _ => super::touches(&p.written, a, b),
            };
            if hit {
                return Some(match kind {
                    K_REFRESH => CUT_READ_REFRESH,
                    K_FILL => CUT_READ_FILL,
                    K_HOST => CUT_READ_HOST,
                    _ => CUT_READ_COPY,
                });
            }
        }
    }
    None
}

#[derive(Debug, PartialEq, Eq)]
enum Cuts {
    /// No usable cut. Leave the original submission path alone.
    Fallback,
    /// Submit once under the planning lock (readback or graphics backlog).
    Whole,
    /// Title-list boundaries [0, .., n].
    Split(Vec<usize>),
}

struct Plan {
    cuts: Cuts,
    quarter: bool,
    hosts: Vec<usize>,
    summaries: Vec<Summary>,
}

#[derive(Default)]
struct PlanScratch {
    seen: super::FastSet<This>,
    written: Vec<(usize, usize)>,
    by_copy: Vec<(usize, usize, usize)>,
}

impl PlanScratch {
    fn clear(&mut self) {
        use super::Reuse;
        self.seen.reuse();
        self.written.reuse();
        self.by_copy.reuse();
    }
}

/// Fast zero-allocation lower-bound weight estimate for `lists` so small
/// submissions (~85%+ of calls) skip `FastSet`, `line()` locking/cloning,
/// and per-list `Summary` heap allocations completely.
fn quick_weight(lists: &[This], threshold: u64) -> u64 {
    use super::Step;
    let mut total = 0u64;
    for &l in lists {
        let hosts = crate::list::PlanningHosts::snapshot(l);
        for h in hosts.iter() {
            let d = h.deferred();
            total += 1 + d.copies.len() as u64;
            if total >= threshold {
                return total;
            }
            for step in &d.copies {
                match step {
                    &Step::Copy(_, _, len, _) | &Step::Fill(_, _, len, _) => {
                        total += (len >> 16) as u64;
                        if total >= threshold {
                            return total;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    total
}

/// Plans the cuts of `lists` (the call's lists that run at once).
#[cfg(test)]
fn plan(lists: &[This]) -> Plan {
    plan_with(lists, min_weight(), || false)
}

fn plan_with(lists: &[This], threshold: u64, drained: impl FnOnce() -> bool) -> Plan {
    thread_local! {
        static SCRATCH: RefCell<PlanScratch> = RefCell::new(PlanScratch::default());
    }
    let mut scratch = SCRATCH.take();
    let plan = plan_in(lists, threshold, drained, &mut scratch);
    scratch.clear();
    SCRATCH.set(scratch);
    plan
}

fn plan_in(
    lists: &[This],
    threshold: u64,
    drained: impl FnOnce() -> bool,
    scratch: &mut PlanScratch,
) -> Plan {
    let PlanScratch { seen, written, by_copy } = scratch;
    if lists.iter().copied().filter(|list| !list.is_null()).any(|list| !seen.insert(list)) {
        add(CUT_TWICE, 1);
        return Plan { cuts: Cuts::Fallback, quarter: false, hosts: Vec::new(), summaries: Vec::new() };
    }
    let mut counts = Vec::with_capacity(lists.len());
    {
        let line = super::line();
        written.extend_from_slice(&line.written);
        by_copy.extend_from_slice(&line.by_copy);
    }
    let mut textures = TextureWrites::new();
    let sums: Vec<Summary> = lists.iter().map(|&list| {
        let hosts = crate::list::PlanningHosts::snapshot(list);
        counts.push(hosts.iter().len());
        let mut summary = summary(hosts.iter(), Some((written, by_copy)), &mut textures);
        // Keep setup syncs in the first group because they order the whole
        // submission behind earlier work on the other queue.
        summary.run |= hosts.setup_sync;
        summary
    }).collect();
    // Check at the last planning step under host.submitted, after releasing
    // line and every deferred lock. Never hold the registry across submit.
    let (cuts, quarter) = cut_for_queue(&sums, parts(), threshold, drained, || {
        crate::copyback::buffers::will_copy(&textures)
    });
    Plan { cuts, quarter, hosts: counts, summaries: sums }
}

#[cfg(test)]
fn cut_bounds(sums: &[Summary], groups: usize) -> Vec<usize> {
    match cut_bounds_with(sums, groups, 256, || false) {
        Cuts::Split(bounds) => bounds,
        Cuts::Fallback => vec![0, sums.len()],
        Cuts::Whole => unreachable!(),
    }
}

#[cfg(test)]
fn cut_bounds_with(
    sums: &[Summary],
    groups: usize,
    threshold: u64,
    will_copy: impl FnOnce() -> bool,
) -> Cuts {
    cut_for_queue(sums, groups, threshold, || false, will_copy).0
}

/// Keep the usual half cut unless an earlier whole-list boundary can hide
/// more preparation behind the GPU. Require at least the weight of the
/// smallest normal first half, and a heavy second group. A quarter check
/// has its own prefix: the later half passing does not prove this cut safe.
fn quarter_cut(
    sums: &[Summary],
    half: usize,
    total: u64,
    threshold: u64,
    drained: impl FnOnce() -> bool,
) -> Option<usize> {
    if half < 2 || threshold == 0 || total < 4 || total / 2 < threshold {
        return None;
    }
    let mut first = 0;
    let j = sums[..half - 1].iter().position(|s| {
        first += s.weight;
        first >= total / 4
    })? + 1;
    if first >= total / 2 || total - first < threshold || !drained() {
        return None;
    }
    let mut prefix = Prefix::default();
    prefix.take(&sums[..j], &sums[j..]);
    rest_reason(&prefix, &sums[j..]).is_none().then_some(j)
}

fn cut_for_queue(
    sums: &[Summary],
    groups: usize,
    threshold: u64,
    drained: impl FnOnce() -> bool,
    will_copy: impl FnOnce() -> bool,
) -> (Cuts, bool) {
    let n = sums.len();
    let total: u64 = sums.iter().map(|s| s.weight).sum();
    if total < threshold {
        add(SMALL, 1);
        return (Cuts::Fallback, false);
    }
    // The remaining cut count is also the shift for the next target:
    // one quarter then one half for three groups, just half for two.
    let mut remaining = groups - 1;
    let mut bounds = Vec::with_capacity(groups + 1);
    bounds.push(0);
    let mut weight = 0u64;
    let mut prefix = Prefix::default();
    let mut covered = 0;
    let mut tries = 0;
    for j in 1..n {
        weight += sums[j - 1].weight;
        if remaining == 0 {
            break;
        }
        if weight < total >> remaining {
            continue;
        }
        prefix.take(&sums[covered..j], &sums[j..]);
        covered = j;
        match rest_reason(&prefix, &sums[j..]) {
            None => {
                bounds.push(j);
                while remaining != 0 && weight >= total >> remaining {
                    remaining -= 1;
                }
            }
            Some(why) => {
                add(why, 1);
                // Each look scans what follows: a few, then the rest goes
                // as one group.
                tries += 1;
                if tries >= MAX_TRIES {
                    break;
                }
            }
        }
    }
    add(MISSED, remaining as u64);
    if bounds.len() == 1 {
        return (Cuts::Fallback, false);
    }
    // Only advance an existing two-group cut. Keep the same upper bound
    // on checks, including the successful half cut, and never add a send.
    let mut quarter = false;
    if groups == 2 && tries + 1 < MAX_TRIES
        && let Some(at) = quarter_cut(sums, bounds[1], total, threshold, drained)
    {
        bounds[1] = at;
        quarter = true;
    }
    // CUWF #1048: the title reads exposure targets without waiting. Keep
    // their copies behind the whole call, as with send-as-prepared off.
    if will_copy() {
        add(CUT_READBACK, 1);
        return (Cuts::Whole, false);
    }
    bounds.push(n);
    (Cuts::Split(bounds), quarter)
}

/// The planner always checks each proposed cut. Our benchmark reports also
/// require independent verification after preparation adds actual card copies.
fn verify_dependencies() -> bool {
    cfg!(feature = "diagnostics") || super::close_timings() || crate::cardzones::times()
}

/// The call this thread is sending, for the hooks in `Host::submit`.
struct Call {
    prefix: Option<Box<prefix::Trial>>,
    mode: u8,
    /// Only timing and diagnostic runs retain the data for a second check.
    verify: Option<(Vec<usize>, Vec<Summary>)>,
    /// Report: where each group's runs end in the one submission.
    run_ends: Vec<usize>,
    /// Live: the group being submitted.
    group: usize,
    /// The last group sent, and the fence value behind it.
    last_sent: Option<(usize, u64)>,
    /// Live: when each group was sent.
    sends: Vec<Instant>,
    /// The submission under way: its start, and each run's preparation's end.
    begun: Option<Instant>,
    prepared: Vec<Instant>,
}

thread_local! {
    static CALL: RefCell<Option<Call>> = const { RefCell::new(None) };
}

/// Clears this thread's call when the send is over, however it ends.
struct Clear;
impl Drop for Clear {
    fn drop(&mut self) {
        CALL.with(|c| *c.borrow_mut() = None);
    }
}

/// Sample the graphics fence only for a viable early boundary. Require
/// an actual preceding signal and reject the device-removed sentinel.
fn caught_up(queue: usize, latest: u64, completed: impl FnOnce() -> u64) -> bool {
    queue == crate::queues::GRAPHICS && latest != 0 && latest != u64::MAX && completed() == latest
}

/// Try to save one round of preparation, upload drains and submission when
/// there are at least three outstanding signals. These can include empty
/// submissions. Their count is a scheduling hint, never a proof of ordering
/// or completion. Keep the early send for large jobs and near-empty queues.
/// None means that no sample was needed.
fn keep_together(
    plan: &mut Plan,
    threshold: u64,
    queue: usize,
    latest: u64,
    completed: impl FnOnce() -> u64,
) -> Option<bool> {
    const PENDING: u64 = 3;
    if queue != crate::queues::GRAPHICS || latest < PENDING || latest == u64::MAX
        || threshold == 0 || plan.quarter
        || !matches!(&plan.cuts, Cuts::Split(bounds) if bounds.len() == 3)
        || plan.summaries.iter().map(|s| s.weight).sum::<u64>() > threshold.saturating_mul(4)
    {
        return None;
    }
    // Saturation rejects both impossible future completions and the
    // device-removed sentinel. A stale sample can only cancel an extra cut.
    let skip = latest.saturating_sub(completed()) >= PENDING;
    if skip {
        plan.cuts = Cuts::Whole;
    }
    Some(skip)
}

/// From `crate::queue`'s `submit_cut`, for the lists of a call that run at
/// once, sent ahead ([`super::late`]): `false` with the switch off (the
/// caller sends them as before), else they are sent here.
pub(crate) fn execute(host: &super::Host, lists: &[This], queue: usize, readiness: Option<prefix::Drain>) -> bool {
    let m = mode();
    if m == OFF {
        return false;
    }
    line_due();
    add(CALLS, 1);
    if lists.len() < 2 {
        add(SMALL, 1);
        return false;
    }
    let threshold = min_weight();
    if quick_weight(lists, threshold) < threshold {
        add(SMALL, 1);
        return false;
    }
    let planning = Instant::now();
    let submitted = host.submitted.lock().unwrap_or_else(|e| e.into_inner());
    let may_sample = || {
        m == LIVE && cfg!(windows) && !super::on_wine() && !host.sends_made.load(Relaxed)
            && crate::dlssfg::running().is_none() && !crate::xefg::presents() && !crate::framewarp::active()
    };
    let mut sample = None;
    let mut completed = || *sample.get_or_insert_with(|| {
        // SAFETY: one non-blocking query of the host graphics fence, reused
        // if both scheduling decisions need the same observation.
        unsafe { host.fences[crate::queues::GRAPHICS].GetCompletedValue() }
    });
    let latest = submitted[crate::queues::GRAPHICS];
    let mut plan = plan_with(lists, threshold, || {
        // Last signalled graphics work, under the lock also held across both
        // sends. Private presentation fences and unsignalled layer sends
        // are outside this measurement. Never use this hint for ordering.
        if !may_sample() {
            return false;
        }
        caught_up(queue, latest, || {
            let done = completed();
            if super::close_timings() {
                add(QUARTER_PROBES, 1);
                add(QUARTER_DRAINED, u64::from(done == latest));
            }
            done
        })
    });
    if backlog_enabled() && parts() == 2 && may_sample() && !super::dred_hw_on() {
        let skipped = keep_together(&mut plan, threshold, queue, latest, completed);
        if let Some(skipped) = skipped && super::close_timings() {
            add(BACKLOG_PROBES, 1);
            add(BACKLOG_SKIPS, u64::from(skipped));
        }
    }
    let quarter = plan.quarter;
    let mut submitted = Some(submitted);
    add(PLAN_US, planning.elapsed().as_micros() as u64);
    let bounds = match plan.cuts {
        Cuts::Fallback => return false,
        Cuts::Whole => {
            // Returning false here would release both ordering locks. A
            // signal could pass us or another call could take the owed copy.
            let (taken, order) = crate::list::detach(lists);
            drop(host.execute_late_group(taken, order, queue, [0; 2], submitted));
            return true;
        }
        Cuts::Split(bounds) => bounds,
    };
    let groups = bounds.len() - 1;
    let _clear = Clear;
    if m == REPORT {
        let (taken, order) = crate::list::detach(lists);
        let mut run_ends = Vec::with_capacity(groups);
        let mut at = 0;
        for g in 0..groups {
            at += plan.hosts[bounds[g]..bounds[g + 1]].iter().sum::<usize>();
            run_ends.push(at);
        }
        if at == order.len() && order.iter().enumerate().all(|(i, &o)| i == o) {
            CALL.with(|c| {
                *c.borrow_mut() = Some(Call {
                    prefix: None,
                    mode: m,
                    verify: None,
                    run_ends,
                    group: 0,
                    last_sent: None,
                    sends: Vec::new(),
                    begun: None,
                    prepared: Vec::new(),
                })
            });
        } else {
            add(UNMATCHED, 1);
        }
        drop(host.execute_late_group(taken, order, queue, [0; 2], submitted));
        return true;
    }
    CALL.with(|c| {
        let prefix = prefix::plan(queue, readiness, &bounds);
        let verify = verify_dependencies().then(|| (bounds.clone(), plan.summaries));
        *c.borrow_mut() = Some(Call {
            prefix,
            mode: m,
            verify,
            run_ends: Vec::new(),
            group: 0,
            last_sent: None,
            sends: Vec::new(),
            begun: None,
            prepared: Vec::new(),
        })
    });
    for g in 0..groups {
        CALL.with(|c| {
            if let Some(call) = c.borrow_mut().as_mut() {
                call.group = g;
            }
        });
        let (taken, order) = crate::list::detach(&lists[bounds[g]..bounds[g + 1]]);
        submitted = host.execute_late_group(taken, order, queue, [0; 2], submitted);
    }
    drop(submitted);
    let (sends, trial) = CALL.with(|c| {
        c.borrow_mut().as_mut().map(|call| (std::mem::take(&mut call.sends), call.prefix.take()))
    }).unwrap_or_default();
    if let Some(trial) = trial {
        prefix::commit(trial);
    }
    add(GROUPS, sends.len() as u64);
    if sends.len() > 1 {
        if quarter && super::close_timings() {
            add(QUARTER_SENT, 1);
        }
        add(SPLIT, 1);
        add(EARLY, (sends.len() - 1) as u64);
        let last = sends[sends.len() - 1];
        let advance: u64 = sends[..sends.len() - 1].iter().map(|&t| last.duration_since(t).as_micros() as u64).sum();
        add(ADVANCE_US, advance);
    }
    true
}

/// `Host::submit`, on entry.
pub(super) fn begin() {
    if mode() == OFF {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut() {
            call.begun = Some(Instant::now());
            if let Some(trial) = call.prefix.as_mut() {
                trial.begin(call.group);
            }
            call.prepared.clear();
        }
    });
}

/// `Host::submit`: a run's steps have run.
pub(super) fn prepared() {
    if mode() == OFF {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut() {
            call.prepared.push(Instant::now());
        }
    });
}

/// `Host::submit`: the submission's preparing waits for flights or settles
/// them (a read of what they write, a step that may write title memory, a
/// stale refresh under their writes, a fill's wait, the card's compare
/// results low). Counted for the later groups of a split call: the cost the
/// checks did not foresee.
pub(super) fn blocked() {
    if mode() != LIVE {
        return;
    }
    CALL.with(|c| {
        if let Some(call) = c.borrow_mut().as_mut() {
            if let Some(trial) = call.prefix.as_mut() {
                trial.blocked(call.group);
            }
            if call.group > 0 {
                add(LATER_BLOCKED, 1);
            }
        }
    });
}

/// `Host::submit`: the group was sent with its fence signalled behind it.
pub(super) fn sent(sent: &super::Sent, runs: usize) {
    if mode() == OFF {
        return;
    }
    let super::Sent { queue, fence, .. } = sent;
    CALL.with(|c| {
        let mut c = c.borrow_mut();
        let Some(call) = c.as_mut() else { return };
        let now = Instant::now();
        if let Some(begun) = call.begun.take() {
            let outside = match (call.prepared.first(), call.prepared.last()) {
                (Some(&first), Some(&last)) => first.duration_since(begun) + now.duration_since(last),
                _ => now.duration_since(begun),
            };
            add(SUBMITS, 1);
            add(OUTSIDE_US, outside.as_micros() as u64);
        }
        if call.mode == REPORT {
            let groups = call.run_ends.len();
            add(GROUPS, groups as u64);
            if groups > 1 {
                add(SPLIT, 1);
                add(EARLY, (groups - 1) as u64);
            }
            if call.prepared.len() != runs || call.run_ends.last() != Some(&runs) {
                add(UNMATCHED, 1);
                return;
            }
            let advance: u64 = call.run_ends[..groups - 1]
                .iter()
                .filter(|&&end| end > 0)
                .map(|&end| now.duration_since(call.prepared[end - 1]).as_micros() as u64)
                .sum();
            add(ADVANCE_US, advance);
            return;
        }
        // Live: in order, above the group before.
        let g = call.group;
        if let Some(trial) = call.prefix.as_mut() {
            trial.finish(g, *fence, *queue);
        }
        if let Some((before, value)) = call.last_sent
            && (g <= before || *fence <= value)
        {
            add(ORDER_BAD, 1);
            said(
                "order_violations",
                format_args!("group {g} sent after group {before} (fence {fence} after {value}) on host queue {queue}"),
            );
        }
        call.last_sent = Some((g, *fence));
        call.sends.push(now);
        if let Some((bounds, sums)) = &call.verify {
            check_sent(g, bounds, sums, call.prefix.as_deref_mut(), sent, now);
        }
    });
}

/// Check the cut against actual writes, including card copies added during preparation.
fn check_sent(
    g: usize,
    bounds: &[usize],
    summaries: &[Summary],
    trial: Option<&mut prefix::Trial>,
    sent: &super::Sent,
    now: Instant,
) {
    let end = bounds[g + 1];
    let rest = &summaries[end..];
    if rest.is_empty() {
        return;
    }
    let mut p = Prefix::default();
    p.take(&summaries[bounds[g]..end], rest);
    let more: Vec<(usize, usize, usize)> = sent.back
        .iter()
        .flat_map(|(s, r)| {
            let o = std::sync::Arc::as_ptr(s) as usize;
            r.iter().map(move |&(a, b)| (o, a, b))
        })
        .chain(sent.backs.iter().map(|&(a, b)| (0, a, b)))
        .chain(super::closed_in_line(&sent.closed))
        .collect();
    super::join_ranges(&mut p.written, more.iter().map(|&(_, a, b)| (a, b)));
    super::join_copy_ranges(&mut p.by_copy, more);
    if let Some(why) = rest_reason(&p, rest) {
        if let Some(trial) = trial {
            trial.failed = true;
        }
        add(DEP_UNSENT, 1);
        said("sent_with_unsent_dependency", format_args!("group {g} of {}: {}", bounds.len() - 1, reason_name(why)));
    }
    add(PLAN_US, now.elapsed().as_micros() as u64);
}

/// The interval's line every 5 s; called at each call with the switch on.
fn line_due() {
    static LINE_MS: AtomicU64 = AtomicU64::new(0);
    static SHOWN: Mutex<([u64; N], u64, u64)> = Mutex::new(([0; N], 0, 0));
    let now = super::now_ms();
    let last = LINE_MS.load(Relaxed);
    if now < last + 5_000 || LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let frame = crate::frame::current();
    let (d, frames, secs) = {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let d: [u64; N] = std::array::from_fn(|i| total[i].saturating_sub(shown.0[i]));
        let since = if shown.2 == 0 { FIRST_FRAME.load(Relaxed) } else { shown.1 };
        let secs = (if shown.2 == 0 { 0 } else { now.saturating_sub(shown.2) }) as f64 / 1e3;
        *shown = (total, frame, now.max(1));
        (d, frame.saturating_sub(since).max(1) as f64, secs)
    };
    say(&d, frames, &format!("last {secs:.0} s"));
}

fn say(d: &[u64; N], frames: f64, when: &str) {
    let per = |n: u64| n as f64 / frames;
    let ms = |us: u64| us as f64 / 1e3 / frames;
    let outside = if d[SUBMITS] == 0 { 0.0 } else { d[OUTSIDE_US] as f64 / 1e3 / d[SUBMITS] as f64 };
    tracing::info!(
        "send as prepared (LARP_SEND_AS_PREPARED={}) {when}: frames={frames:.0} calls={} split_calls={} small_calls={} \
         groups_per_frame={:.2} sent_early_per_frame={:.2} ms_gained_per_frame={:.2} ({}) \
         outside_steps_ms_per_submission={outside:.3} submissions={} plan_check_ms_per_frame={:.3} \
         later_groups_waited_for_flights={} unmatched={}; cut-offs: named_twice={} run={} title_write={} read_refresh={} \
         read_fill={} read_host={} read_copy={} targets_missed={} readback={}; must be zero: order_violations={} \
         sent_with_unsent_dependency={}",
        name(mode()),
        d[CALLS],
        d[SPLIT],
        d[SMALL],
        per(d[GROUPS]),
        per(d[EARLY]),
        ms(d[ADVANCE_US]),
        if mode() == REPORT {
            "upper bound: planned groups' last list prepared to the send"
        } else {
            "early groups on the queue ahead of their call's last"
        },
        d[SUBMITS],
        ms(d[PLAN_US]),
        d[LATER_BLOCKED],
        d[UNMATCHED],
        d[CUT_TWICE],
        d[CUT_RUN],
        d[CUT_TITLE_WRITE],
        d[CUT_READ_REFRESH],
        d[CUT_READ_FILL],
        d[CUT_READ_HOST],
        d[CUT_READ_COPY],
        d[MISSED],
        d[CUT_READBACK],
        d[ORDER_BAD],
        if verify_dependencies() { d[DEP_UNSENT].to_string() } else { "unchecked".to_owned() },
    );
    if super::close_timings() {
        tracing::info!(
            frames, probes = d[QUARTER_PROBES], drained = d[QUARTER_DRAINED],
            quarter_cuts = d[QUARTER_SENT], backlog_probes = d[BACKLOG_PROBES],
            backlog_skips = d[BACKLOG_SKIPS], "graphics queue early split totals"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backlog_requires_opt_in_and_no_explicit_scheduling_overrides() {
        for value in [None, Some("0"), Some("on"), Some("unknown")] {
            assert!(!backlog_requested(value, |_| unreachable!()));
        }
        assert!(backlog_requested(Some("1"), |_| false));
        for name in ["LARP_SEND_AS_PREPARED", "LARP_SEND_AS_PREPARED_PARTS", "LARP_SEND_AS_PREPARED_MIN_WEIGHT",
                     "LARP_SUBMIT_AHEAD", "LARP_PARALLEL_CLOSE", "LARP_COALESCE_SENDS"] {
            assert!(!backlog_requested(Some("1"), |key| key == name));
        }
    }

    fn backlog_plan(groups: usize, drained: bool, readback: bool) -> Plan {
        let summaries: Vec<_> = (0..4).map(|_| Summary { weight: 256, ..Summary::default() }).collect();
        let (cuts, quarter) = cut_for_queue(&summaries, groups, 256, || drained, || readback);
        Plan { cuts, quarter, hosts: vec![1; 4], summaries }
    }

    #[test]
    fn backlog_cancels_a_half_cut_only_with_three_outstanding_graphics_signals() {
        use crate::queues::{COMPUTE, GRAPHICS};
        let mut plan = backlog_plan(2, false, false);
        assert_eq!(keep_together(&mut plan, 256, COMPUTE, 10, || unreachable!()), None);
        for latest in [0, 1, 2, u64::MAX] {
            assert_eq!(keep_together(&mut plan, 256, GRAPHICS, latest, || unreachable!()), None);
        }
        for done in [8, 9, 10, 11, u64::MAX] {
            assert_eq!(keep_together(&mut plan, 256, GRAPHICS, 10, || done), Some(false));
            assert_eq!(plan.cuts, Cuts::Split(vec![0, 2, 4]));
        }
        assert_eq!(keep_together(&mut plan, 256, GRAPHICS, 10, || 7), Some(true));
        assert_eq!(plan.cuts, Cuts::Whole);
        assert!(!plan.quarter);
    }

    #[test]
    fn backlog_preserves_existing_vetoes_early_sends_and_large_jobs_without_sampling() {
        use crate::queues::GRAPHICS;
        let check = |mut plan: Plan, expected| {
            assert_eq!(keep_together(&mut plan, 256, GRAPHICS, 10, || unreachable!()), None);
            assert_eq!(plan.cuts, expected);
        };
        check(backlog_plan(2, false, true), Cuts::Whole);
        check(backlog_plan(2, true, false), Cuts::Split(vec![0, 1, 4]));
        check(backlog_plan(3, false, false), Cuts::Split(vec![0, 1, 2, 4]));
        let mut large = backlog_plan(2, false, false);
        large.summaries[0].weight += 1;
        check(large, Cuts::Split(vec![0, 2, 4]));
        let mut fallback = backlog_plan(2, false, false);
        fallback.cuts = Cuts::Fallback;
        check(fallback, Cuts::Fallback);
    }

    #[test]
    fn quarter_fence_requires_previous_graphics_signal_and_exact_completion() {
        use crate::queues::{COMPUTE, GRAPHICS};
        assert!(!caught_up(COMPUTE, 9, || unreachable!()));
        assert!(!caught_up(GRAPHICS, 0, || unreachable!()));
        assert!(!caught_up(GRAPHICS, u64::MAX, || unreachable!()));
        for done in [8, 10, u64::MAX] {
            assert!(!caught_up(GRAPHICS, 9, || done));
        }
        assert!(caught_up(GRAPHICS, 9, || 9));
    }

    #[test]
    fn quarter_advances_only_a_heavy_existing_two_group_cut() {
        let lists = [128, 128, 128, 128].map(|weight| Summary { weight, ..Summary::default() });
        let normal = (Cuts::Split(vec![0, 2, 4]), false);
        assert_eq!(cut_for_queue(&lists, 2, 256, || true, || false), (Cuts::Split(vec![0, 1, 4]), true));
        assert_eq!(cut_for_queue(&lists, 2, 256, || false, || false), normal);
        assert_eq!(cut_for_queue(&lists, 2, 257, || unreachable!(), || false), normal);
        assert_eq!(cut_for_queue(&lists, 2, 256, || true, || true), (Cuts::Whole, false));
        assert_eq!(cut_for_queue(&lists, 3, 256, || unreachable!(), || false), (Cuts::Split(vec![0, 1, 2, 4]), false));
        let same = [256, 256].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_for_queue(&same, 2, 256, || unreachable!(), || false), (Cuts::Split(vec![0, 1, 2]), false));
        let no_half = [128, 384].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_for_queue(&no_half, 2, 256, || unreachable!(), || unreachable!()), (Cuts::Fallback, false));
    }

    #[test]
    fn quarter_rechecks_dependencies_inside_the_old_first_half() {
        let mut lists = [128, 128, 128, 128].map(|weight| Summary { weight, ..Summary::default() });
        let normal = (Cuts::Split(vec![0, 2, 4]), false);
        lists[1].run = true;
        assert_eq!(cut_for_queue(&lists, 2, 256, || true, || false), normal);
        lists[1].run = false;
        lists[0].reads.push((0, 4, 8, K_HOST));
        lists[1].title_writes.push((6, 9));
        assert_eq!(cut_for_queue(&lists, 2, 256, || true, || false), normal);
        lists[1].title_writes.clear();
        lists[0].writes.push((1, 30, 36));
        lists[1].reads.push((2, 32, 40, K_REFRESH));
        assert_eq!(cut_for_queue(&lists, 2, 256, || true, || false), normal);
        lists[1].reads.clear();
        lists[1].reads.push((0, 32, 40, K_FILL));
        assert_eq!(cut_for_queue(&lists, 2, 256, || true, || false), normal);
    }

    #[test]
    fn only_heavy_batches_are_split_at_title_list_boundaries() {
        let mut lists = [63, 64, 128].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_bounds(&lists, 3), [0, 3]);
        lists[0].weight += 1;
        assert_eq!(cut_bounds(&lists, 3), [0, 1, 2, 3]);
        assert_eq!(cut_bounds(&lists, 2), [0, 2, 3]);
    }

    #[test]
    fn readback_cancels_every_cut_but_only_checks_splittable_calls() {
        let lists = [64, 64, 128].map(|weight| Summary { weight, ..Summary::default() });
        for groups in [2, 3] {
            assert_eq!(cut_bounds_with(&lists, groups, 256, || true), Cuts::Whole);
            assert_eq!(cut_bounds_with(&lists, groups, 512, || unreachable!()), Cuts::Fallback);
        }
        let blocked = [128, 128].map(|weight| Summary { weight, run: true, ..Summary::default() });
        assert_eq!(cut_bounds_with(&blocked, 2, 256, || unreachable!()), Cuts::Fallback);
    }

    #[test]
    fn readback_veto_retains_the_submission_instead_of_returning_it_to_the_caller() {
        let lists = [128, 128].map(|weight| Summary { weight, ..Summary::default() });
        assert_eq!(cut_bounds_with(&lists, 2, 256, || false), Cuts::Split(vec![0, 1, 2]));
        assert_eq!(cut_bounds_with(&lists, 2, 256, || true), Cuts::Whole);
        assert_eq!(cut_bounds_with(&lists, 2, 257, || unreachable!()), Cuts::Fallback);
    }

    #[test]
    fn delayed_cut_consumes_all_targets_already_reached() {
        let mut lists = [65, 64, 64, 66].map(|weight| Summary {
            weight,
            ..Summary::default()
        });
        // The first boundary reaches the quarter but a setup sync blocks it.
        // The next reaches half (rounded down), satisfying both targets.
        lists[1].run = true;
        assert_eq!(cut_bounds(&lists, 3), [0, 2, 4]);
        assert_eq!(cut_bounds(&lists, 2), [0, 2, 4]);
        lists[1].run = false;
        assert_eq!(cut_bounds(&lists, 3), [0, 1, 2, 4]);
    }

    #[test]
    fn duplicate_title_lists_keep_their_single_submission() {
        // The duplicate guard returns before the title lists are inspected.
        let list: This = std::ptr::dangling();
        assert_eq!(plan(&[list, list]).cuts, Cuts::Fallback);
    }

    #[test]
    fn null_lists_have_no_hosts_in_either_planning_pass() {
        let lists = [std::ptr::null(); 2];
        assert_eq!(quick_weight(&lists, 256), 0);
        let plan = plan_with(&lists, 256, || unreachable!());
        assert_eq!(plan.cuts, Cuts::Fallback);
        assert_eq!(plan.hosts, [0, 0]);
    }

    #[test]
    fn refreshes_only_declare_the_intersections_of_other_owners() {
        let mut s = Summary::default();
        let by = [(0, 8, 12), (1, 10, 30), (2, 18, 24)];
        s.refresh_writes(&by, 1, 10, 20);
        assert_eq!(s.writes, [(0, 10, 12), (2, 18, 20)]);
        assert_eq!(s.title_writes, [(10, 20)]);
        s.refresh_writes(&by, 1, 12, 18);
        assert_eq!(s.writes.len(), 2);
        assert_eq!(s.title_writes.len(), 1);
    }

    #[test]
    fn prefix_reads_are_only_indexed_while_a_later_title_write_can_need_them() {
        let mut lists = std::array::from_fn::<_, 5, _>(|_| Summary::default());
        lists[0].reads.push((1, 10, 30, K_REFRESH));
        lists[1].reads.push((0, 50, 60, K_FILL));
        lists[2].title_writes.push((29, 40));
        lists[2].reads.push((0, 70, 80, K_HOST));
        lists[3].writes.push((1, 90, 100));
        lists[4].reads.push((2, 90, 100, K_REFRESH));
        let mut prefix = Prefix::default();
        for end in 1..lists.len() {
            let rest = &lists[end..];
            prefix.take(&lists[end - 1..end], rest);
            let expected = match end {
                1 | 2 => Some(CUT_TITLE_WRITE),
                3 => None,
                _ => Some(CUT_READ_REFRESH),
            };
            assert_eq!(rest_reason(&prefix, rest), expected);
        }
        assert_eq!(prefix.read, [(10, 30), (50, 60)]);
        let mut read_free = Prefix::default();
        read_free.take(&lists[..4], &lists[4..]);
        assert_eq!(read_free.read.capacity(), 0);
        assert_eq!(rest_reason(&read_free, &lists[4..]), Some(CUT_READ_REFRESH));
    }

    #[test]
    fn planner_reuses_storage_without_carrying_lists_or_flight_ranges() {
        let mut scratch = PlanScratch::default();
        let list: This = std::ptr::dangling();
        assert_eq!(plan_in(&[list, list], 512, || unreachable!(), &mut scratch).cuts, Cuts::Fallback);
        scratch.written.push((10, 20));
        scratch.by_copy.push((1, 10, 20));
        let capacities = (scratch.seen.capacity(), scratch.written.capacity(), scratch.by_copy.capacity());
        scratch.clear();
        assert!(scratch.seen.is_empty() && scratch.written.is_empty() && scratch.by_copy.is_empty());
        assert_eq!(capacities, (scratch.seen.capacity(), scratch.written.capacity(), scratch.by_copy.capacity()));
        assert!(scratch.seen.insert(list));
    }

    #[test]
    fn rejects_a_cut_with_a_dependency_in_either_direction() {
        let mut prefix = Prefix::default();
        let write = Summary { title_writes: vec![(19, 22)], ..Summary::default() };
        prefix.take(
            &[Summary {
                reads: vec![(1, 10, 20, K_REFRESH)],
                writes: vec![(1, 30, 40)],
                ..Summary::default()
            }],
            std::slice::from_ref(&write),
        );
        assert_eq!(rest_reason(&prefix, &[Summary { run: true, ..Summary::default() }]), Some(CUT_RUN));
        assert_eq!(rest_reason(&prefix, &[write]), Some(CUT_TITLE_WRITE));
        for (kind, reason) in [(K_REFRESH, CUT_READ_REFRESH), (K_FILL, CUT_READ_FILL), (K_HOST, CUT_READ_HOST), (K_COPY, CUT_READ_COPY)] {
            let read = Summary { reads: vec![(2, 35, 45, kind)], ..Summary::default() };
            assert_eq!(rest_reason(&prefix, &[read]), Some(reason));
        }
        let read = Summary { reads: vec![(1, 35, 45, K_REFRESH), (0, 40, 50, K_HOST)], ..Summary::default() };
        assert_eq!(rest_reason(&prefix, &[read]), None);
    }
}

