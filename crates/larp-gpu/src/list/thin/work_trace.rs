//! Optional, bounded evidence for offline thin-list partitioning.
//!
//! Record only coarse command classes and encoded lengths, never the
//! arguments, command buffers, handles, pointers, thread IDs or guest data.
//! No call here affects readiness, ownership, the cuts or worker selection.
//! A record born outside the requested four-frame cohort stays untracked.

use super::{Plain, Recording};
use crate::frame::capture::Start;
use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 8] = b"PFTW01\0\0";
const FRAMES: u8 = 4;
const DRAIN: u64 = 8;
const SPAN: u64 = FRAMES as u64 + DRAIN;
const EVENTS: usize = 65_536;
const TAGS: usize = 2_097_152;
const SEALED: usize = 1 << (usize::BITS - 1);
const LENGTH: u32 = (1 << 28) - 1;
const BEGIN: u32 = 1;
const PUBLISH: u32 = 2;
const EXECUTE: u32 = 3;
const SUBMIT: u32 = 4;
const EXTERNAL: u32 = 5;

static TRACE: OnceLock<Option<Capture>> = OnceLock::new();
// One relaxed byte load on Recording creation. No diagnostic atomic
// operations on publication/translation/submission of untracked records.
static PHASE: AtomicU8 = AtomicU8::new(0);

#[derive(Default)]
pub(super) struct Record(u32);

#[derive(Default)]
struct Event {
    ns: u64,
    elapsed: u64,
    id: u32,
    ordinal: u32,
    kind: u32,
    flags: u32,
    start: usize,
    count: u32,
}

struct Log {
    epoch: Instant,
    events: Vec<OnceLock<Event>>,
    tags: Vec<AtomicU32>,
    next: AtomicUsize,
    used: AtomicUsize,
}

fn storage<T: Default>(capacity: usize) -> Option<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(capacity).ok()?;
    v.resize_with(capacity, T::default);
    Some(v)
}

impl Log {
    fn new(events: usize, tags: usize) -> Option<Self> {
        Some(Self {
            epoch: Instant::now(),
            events: storage(events)?,
            tags: storage(tags)?,
            next: AtomicUsize::new(0),
            used: AtomicUsize::new(0),
        })
    }

    fn now(&self) -> u64 {
        self.epoch.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64
    }

    // One reservation, one writer, no reader until after seal. An overrun
    // leaves an impossible count. A lost writer leaves an empty slot. Both
    // refuse the entire file. Never block a producer or publisher on I/O.
    fn reserve(&self) -> Option<usize> {
        let n = self.next.fetch_add(1, Relaxed);
        (n < self.events.len()).then_some(n)
    }

    fn seal(&self) -> Option<usize> {
        let count = self.next.fetch_or(SEALED, Relaxed);
        (count != 0 && count <= self.events.len()).then_some(count)
    }

    fn put(&self, index: usize, row: Event) {
        let _ = self.events[index].set(row);
    }

    fn shapes(&self, words: &[u64], count: u64, closed: bool) -> Option<(usize, u32)> {
        let count = usize::try_from(count).ok()?;
        if count == 0 || count > self.tags.len() {
            return None;
        }
        let at = self.used.fetch_add(count, Relaxed);
        let tags = self.tags.get(at..at.checked_add(count)?)?;
        let mut remaining = words;
        for (i, tag) in tags.iter().enumerate() {
            // Fetch only the header. A payload word may itself look like an
            // opcode, an owning Upload pointer, or a valid end-of-list.
            let header = *remaining.first()?;
            let op = header & 0xffff;
            let len = u32::try_from((header >> 16) + 1).ok()?;
            if len > LENGTH || (op == super::CLOSE) != (closed && i + 1 == count) {
                return None;
            }
            remaining = remaining.get(len as usize..)?;
            tag.store(class(op)? << 28 | len, Relaxed);
        }
        remaining.is_empty().then_some((at, count as u32))
    }

    fn encode(&self, count: usize, first: u64, delta: u64, weighted: bool) -> Option<Vec<u8>> {
        let records = self.events.get(..count)?;
        // Read every publication with acquire before reading the relaxed
        // tag count. In-progress workers publish their event only after
        // the final tag. The writer alone can wait for those workers.
        if count == 0 || records.iter().any(|x| x.get().is_none()) {
            return None;
        }
        let used = self.used.load(Relaxed);
        if used == 0 || used > self.tags.len() {
            return None;
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(72 + count * 36 + used * 4 + 32)
            .ok()?;
        bytes.extend(*MAGIC);
        for v in [
            first.checked_sub(delta)?,
            delta,
            first,
            first + u64::from(FRAMES),
            first + SPAN,
        ] {
            bytes.extend(v.to_le_bytes());
        }
        for v in [
            weighted as u32,
            super::CHUNK as u32,
            super::work::MIN as u32,
            super::work::BONUS as u32,
            count as u32,
            used as u32,
        ] {
            bytes.extend(v.to_le_bytes());
        }
        let mut total = 0;
        for cell in records {
            let e = cell.get()?;
            bytes.extend(e.ns.to_le_bytes());
            bytes.extend(e.elapsed.to_le_bytes());
            for v in [e.id, e.ordinal, e.kind, e.flags, e.count] {
                bytes.extend(v.to_le_bytes());
            }
            for tag in self.tags.get(e.start..e.start + e.count as usize)? {
                bytes.extend(tag.load(Relaxed).to_le_bytes());
                total += 1;
            }
        }
        if total != used {
            return None;
        }
        bytes.extend(blake3::hash(&bytes).as_bytes());
        Some(bytes)
    }
}

fn class(op: u64) -> Option<u32> {
    let c = match op {
        super::RESET => 1,
        super::CLOSE => 2,
        n if n == Plain::DRAW as u64 => 3,
        n if n == Plain::DRAW_INDEXED as u64 => 4,
        n if n == Plain::DISPATCH as u64 => 5,
        n if n == Plain::DISPATCH_X as u64 => 6,
        n if n == Plain::DISPATCH_MESH as u64 => 7,
        n if n == Plain::DISPATCH_MESH_X as u64 => 8,
        n if n == Plain::EXECUTE_INDIRECT as u64 => 9,
        super::TABLE => 10,
        n if super::state_bind(n) => 11,
        n if n == Plain::SET_PIPELINE as u64 => 12,
        super::BARRIER | super::BARRIER_GROUPS => 13,
        super::UPLOAD => 14,
        n if n <= super::ROOT_VIEW => 15,
        _ => return None,
    };
    (super::work::costly(op) == (3..=9).contains(&c)).then_some(c)
}

struct Capture {
    when: Start,
    destination: PathBuf,
    log: Log,
    done: AtomicBool,
    // One invocation of frame at each of the four distinct queue ids
    // and one at the drain boundary. Missing anchors refuse publication.
    entered: AtomicU8,
}

fn parse(value: &str) -> Option<(Start, PathBuf)> {
    let (window, path) = value.split_once(',')?;
    let start @ Start::AfterPan(_) = Start::parse(window, SPAN)? else {
        return None;
    };
    let path = PathBuf::from(path);
    (path.is_absolute() && path.extension()?.to_str()? == "twt").then_some((start, path))
}

fn request() -> Option<Capture> {
    let raw = std::env::var_os("LARP_THIN_TRACE")?;
    let Some((when, destination)) = raw.to_str().and_then(parse) else {
        tracing::warn!(
            "thin work trace requires pan+N and an absolute .twt path separated by a comma"
        );
        return None;
    };
    let Some(log) = Log::new(EVENTS, TAGS) else {
        tracing::warn!("thin work trace reservation unavailable");
        return None;
    };
    Some(Capture {
        when,
        destination,
        log,
        done: AtomicBool::new(false),
        entered: AtomicU8::new(0),
    })
}

fn write(trace: &Capture, count: usize, first: u64, delta: u64, weighted: bool) -> Option<()> {
    // Bounded wait on this detached writer only. A failed/incomplete capture
    // must never become a successful partial-prefix comparison.
    let deadline = Instant::now() + Duration::from_secs(2);
    for slot in trace.log.events.get(..count)? {
        while slot.get().is_none() {
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    let data = trace.log.encode(count, first, delta, weighted)?;
    // Exclusive create, no directories, replacement or fallback. A torn file
    // lacks a valid trailer. Analysis additionally requires a pinned SHA-256.
    let mut f = std::fs::File::create_new(&trace.destination).ok()?;
    f.write_all(&data).ok()?;
    f.sync_all().ok()?;
    tracing::info!(
        first,
        weighted,
        events = count,
        bytes = data.len(),
        "thin work trace complete"
    );
    Some(())
}

pub(super) fn frame() {
    let Some(t) = TRACE.get_or_init(request) else {
        return;
    };
    if t.done.load(Relaxed) {
        return;
    }
    let Start::AfterPan(delta) = t.when else {
        return;
    };
    let Some(first) = t.when.first(SPAN) else {
        return;
    };
    let q = crate::queue::presented();
    if q < first {
        return;
    }
    let elapsed = q - first;
    if elapsed <= u64::from(FRAMES) {
        let phase = elapsed as u8;
        if t.entered
            .compare_exchange(phase, phase + 1, Relaxed, Relaxed)
            .is_ok()
        {
            PHASE.store(if phase < FRAMES { phase + 1 } else { 0 }, Relaxed);
        }
    } else if elapsed >= SPAN && !t.done.swap(true, Relaxed) {
        PHASE.store(0, Relaxed);
        let Some(count) = t
            .log
            .seal()
            .filter(|_| t.entered.load(Relaxed) == FRAMES + 1 && elapsed == SPAN)
        else {
            tracing::warn!("thin work trace refused: missing cohort, boundary or event capacity");
            return;
        };
        let weighted = super::work::enabled();
        let thread = std::thread::Builder::new().name("puffin-thin-trace".into());
        if thread.spawn(move || {
            if write(t, count, first, delta, weighted).is_none() {
                tracing::warn!("thin work trace refused: incomplete, invalid, over capacity or publication failed");
            }
        }).is_err() {
            tracing::warn!("thin work trace writer unavailable");
        }
    }
}

#[inline]
fn log() -> Option<&'static Log> {
    Some(&TRACE.get()?.as_ref()?.log)
}

impl Record {
    #[inline]
    pub(super) fn new(_kind: u32) -> Self {
        let phase = PHASE.load(Relaxed);
        if phase == 0 {
            return Self(0);
        }
        let Some(log) = log() else { return Self(0) };
        let Some(index) = log.reserve() else {
            return Self(0);
        };
        let id = index as u32 + 1;
        log.put(
            index,
            Event {
                ns: log.now(),
                id,
                ordinal: u32::from(phase),
                kind: BEGIN,
                ..Default::default()
            },
        );
        Self(id)
    }
}

#[inline(never)]
fn note(rec: &Recording, kind: u32, flags: u32) {
    let Some(log) = log() else { return };
    let Some(index) = log.reserve() else { return };
    let Ok(ordinal) = u32::try_from(rec.handed.load(Acquire)) else {
        return;
    };
    log.put(
        index,
        Event {
            ns: log.now(),
            id: rec.work_trace.0,
            ordinal,
            kind,
            flags,
            ..Default::default()
        },
    );
}

// Recording.inner held by the caller. No system I/O, allocations, command
// inspection, locks or queue traversal here. Handed is one-based.
#[inline]
pub(super) fn publish(rec: &Recording, external: bool, closed: bool) {
    if rec.work_trace.0 != 0 {
        note(
            rec,
            PUBLISH,
            external as u32 | (closed as u32) << 1 | (rec.required.load(Acquire) as u32) << 2,
        );
    }
}

#[inline]
pub(super) fn external(rec: &Recording) {
    if rec.work_trace.0 != 0 {
        // Even an empty flush is a required cut for a different scheduler.
        note(rec, EXTERNAL, 0);
    }
}

#[inline]
pub(super) fn submit(rec: &Recording) {
    if rec.work_trace.0 != 0 {
        note(
            rec,
            SUBMIT,
            rec.done() as u32
                | (rec.required.load(Acquire) as u32) << 1
                | (rec.abandoned.load(Acquire) as u32) << 2,
        );
    }
}

pub(super) struct Sample<'a> {
    recording: &'a Recording,
    log: &'static Log,
    index: usize,
    ordinal: u32,
    flags: u32,
    before: u64,
}

#[inline]
pub(super) fn start(rec: &Recording, slot: Option<usize>) -> Option<Sample<'_>> {
    if rec.work_trace.0 == 0 {
        return None;
    }
    begin(rec, slot)
}

#[inline(never)]
fn begin(rec: &Recording, slot: Option<usize>) -> Option<Sample<'_>> {
    let log = log()?;
    let index = log.reserve()?;
    let ordinal = u32::try_from(rec.translated.load(Acquire))
        .ok()?
        .checked_add(1)?;
    let lane = match slot {
        None => 0,
        Some(s) if s < super::MOST_THREADS => s as u32 + 1,
        _ => return None,
    };
    let flags = (lane << 8)
        | (rec.required.load(Acquire) as u32) << 1
        | (rec.abandoned.load(Acquire) as u32) << 2;
    Some(Sample {
        recording: rec,
        log,
        index,
        ordinal,
        flags,
        before: log.now(),
    })
}

#[inline]
pub(super) fn finish(sample: Option<Sample<'_>>, words: &[u64], calls: u64, closed: bool) {
    if let Some(s) = sample {
        complete(s, words, calls, closed);
    }
}

#[inline(never)]
fn complete(s: Sample<'_>, words: &[u64], calls: u64, closed: bool) {
    let elapsed = s.log.now().saturating_sub(s.before);
    let flags = s.flags | closed as u32 | (s.recording.abandoned.load(Acquire) as u32) << 3;
    let Some((start, count)) = s.log.shapes(words, calls, closed) else {
        return;
    };
    s.log.put(
        s.index,
        Event {
            ns: s.before,
            elapsed,
            id: s.recording.work_trace.0,
            ordinal: s.ordinal,
            kind: EXECUTE,
            flags,
            start,
            count,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_format_matches_independent_python_reader() {
        // The companion test creates these events from its own shape tags.
        // Use real opcodes here, with unrelated payloads and no call into Python.
        use super::super::{CLOSE, RESET, TABLE};
        let log = Log::new(4, 5).unwrap();
        let mut stream = Vec::new();
        for (op, n) in [
            (RESET, 1),
            (TABLE, 3),
            (Plain::QUAD_MASK as u64, 1),
            (Plain::DRAW as u64, 4),
            (CLOSE, 0),
        ] {
            stream.push(op | (n as u64) << 16);
            stream.extend(std::iter::repeat_n(u64::MAX, n));
        }
        let (start, count) = log.shapes(&stream, 5, true).unwrap();
        for (ns, kind, flags) in [
            (1, BEGIN, 0),
            (10, PUBLISH, 2),
            (11, EXECUTE, 1),
            (14, SUBMIT, 1),
        ] {
            let index = log.reserve().unwrap();
            log.put(
                index,
                Event {
                    ns,
                    id: 1,
                    ordinal: 1,
                    kind,
                    flags,
                    elapsed: u64::from(kind == EXECUTE),
                    start,
                    count: if kind == EXECUTE { count } else { 0 },
                },
            );
        }
        let n = log.seal().unwrap();
        for (weighted, digest) in [
            (
                false,
                "4644e9ad00e0ad5e17027798c85bd6e784d9d2a10acdc9eaa5f6f293fe6e84b2",
            ),
            (
                true,
                "fc723a502216825a3db982bac968a4d459de1ce7f37a5fefab5a3e3a88e512ea",
            ),
        ] {
            let bytes = log.encode(n, 1077, 77, weighted).unwrap();
            assert_eq!(bytes.len(), 268);
            assert_eq!(blake3::hash(&bytes).to_hex().as_str(), digest);
        }
    }

    #[test]
    fn only_anchored_bounded_absolute_private_targets() {
        let path = std::env::current_dir().unwrap().join("example.twt");
        let path = path.to_str().unwrap();
        assert!(parse(&format!("pan+1,{path}")).is_some());
        for offset in ["pan+0", "1", "pan+-1", "pan+18446744073709551614"] {
            assert!(parse(&format!("{offset},{path}")).is_none());
        }
        assert!(parse("pan+1,sibling.twt").is_none());
        assert!(parse(&format!("pan+1,{path}.txt")).is_none());
    }

    #[test]
    fn only_header_shape_survives_and_closed_is_terminal() {
        let log = Log::new(1, 9).unwrap();
        let tags = |garbage| {
            let words = [
                super::super::RESET | 1 << 16,
                garbage,
                Plain::DRAW as u64 | 4 << 16,
                garbage,
                garbage,
                garbage,
                garbage,
                super::super::CLOSE,
            ];
            let (at, count) = log.shapes(&words, 3, true).unwrap();
            log.tags[at..at + count as usize]
                .iter()
                .map(|v| v.load(Relaxed))
                .collect::<Vec<_>>()
        };
        let first = tags(super::super::UPLOAD);
        assert_eq!(first, tags(u64::MAX));
        assert_eq!(first, tags(super::super::CLOSE));
        assert_eq!(first, [0x10000002, 0x30000005, 0x20000001]);
        assert!(log.shapes(&[super::super::CLOSE], 1, true).is_none());
        let malformed = Log::new(2, 12).unwrap();
        assert!(
            malformed
                .shapes(&[super::super::CLOSE, 0], 2, true)
                .is_none()
        );
        assert!(malformed.shapes(&[super::super::CLOSE], 1, false).is_none());
        assert!(
            malformed
                .shapes(&[super::super::TABLE | 3 << 16], 1, false)
                .is_none()
        );
        assert!(malformed.shapes(&[u64::MAX], 1, false).is_none());
        assert!(malformed.shapes(&[0, 0], 1, false).is_none());
        assert!(malformed.shapes(&[0], 2, false).is_none());
    }

    #[test]
    fn frozen_slots_require_exact_writers_and_tag_coverage() {
        let log = Log::new(1, 1).unwrap();
        assert_eq!(log.reserve(), Some(0));
        let n = log.seal().unwrap();
        assert!(log.reserve().is_none());
        assert!(log.seal().is_none());
        assert!(log.encode(n, 31, 5, false).is_none());
        let (start, count) = log.shapes(&[super::super::CLOSE], 1, true).unwrap();
        log.put(
            0,
            Event {
                start,
                count,
                kind: EXECUTE,
                ..Default::default()
            },
        );
        let bytes = log.encode(n, 31, 5, false).unwrap();
        assert_eq!(bytes.len(), 72 + 36 + 4 + 32);
        assert_eq!(&bytes[..8], MAGIC);
        assert_eq!(&bytes[112..], blake3::hash(&bytes[..112]).as_bytes());
        let over = Log::new(1, 1).unwrap();
        assert!(over.reserve().is_some());
        assert!(over.reserve().is_none());
        assert!(over.seal().is_none());
    }

    #[test]
    fn all_weighted_sites_match_the_planner_without_inspecting_arguments() {
        let weighted: Vec<_> = (0..=super::super::ROOT_VIEW)
            .filter_map(|op| {
                let c = class(op).unwrap();
                (3..=9).contains(&c).then_some(c)
            })
            .collect();
        assert_eq!(weighted, [3, 4, 5, 6, 7, 8, 9]);
        assert!(class(0xffff).is_none());
    }
}
