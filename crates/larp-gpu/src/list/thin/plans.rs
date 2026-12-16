//! LARP_THIN_PLANS=1. Compile setter runs on a translation worker while
//! performing the ordinary calls. Each hit specializes adjacent equal-width
//! instructions into a typed loop. All arguments come from this recording.
//! The generated plan stores no handles, addresses, object identities,
//! command pointers or references to a recording. A guard miss continues
//! from the first unhandled header under the original state lock.
//!
//! 32 direct-mapped entries of at most 16 instructions. At most 9 KiB of
//! persistent storage per participating thread. No allocations on hits or
//! misses after worker initialization. Short runs, frequent shape changes
//! and mixed opcodes can cost more in guards and training than they save.
//! Compare real worker time, unsent gaps and uninstrumented gameplay.

use super::{
    COMPUTE_CONSTANTS, Commands, GRAPHICS_CONSTANTS, INDEX_BUFFER, Plain, ROOT_VIEW, TABLE,
    VERTEX_BUFFERS, bind_state, state_bind, state_run,
};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const SLOTS: usize = 32;
const MAX: usize = 16;
const VIEW_C: u64 = Plain::COMPUTE_VIEW as u64;
const VIEW_G: u64 = Plain::GRAPHICS_VIEW as u64;
const WORD_C: u64 = Plain::COMPUTE_CONSTANT as u64;
const WORD_G: u64 = Plain::GRAPHICS_CONSTANT as u64;
const QUAD: u64 = Plain::QUAD_MASK as u64;

fn enabled() -> bool {
    crate::programs::selected().setters
}

// An instruction never holds payload. meta is the packed slot/mode or
// slot/offset word. extra is the block count or single-word offset.
#[derive(Clone, Copy, Default)]
struct Op {
    meta: u64,
    extra: u32,
    width: u16,
    code: u8,
    span: u8,
}

impl Op {
    fn compile(code: u64, args: &[u64]) -> Option<Self> {
        let width = u16::try_from(args.len() + 1).ok()?;
        let (meta, extra) = match code {
            TABLE | ROOT_VIEW if width == 4 => (args[0], 0),
            VIEW_G | VIEW_C if width == 3 => (args[0], 0),
            WORD_G | WORD_C if width == 4 => (args[0], u32::try_from(args[2]).ok()?),
            GRAPHICS_CONSTANTS | COMPUTE_CONSTANTS if width >= 3 => {
                let n = u32::try_from(args[1]).ok()?;
                if args.len() != 2 + (n as usize).div_ceil(2) {
                    return None;
                }
                (args[0], n)
            }
            // Keep the ordinary implementation for input assembler setters
            // and masks, including their null and clear semantics.
            INDEX_BUFFER | VERTEX_BUFFERS | QUAD => (0, 0),
            _ => return None,
        };
        Some(Self {
            meta,
            extra,
            width,
            code: u8::try_from(code).ok()?,
            span: 1,
        })
    }
}

/// Monomorphized to State in production and a typed event log in tests.
pub(super) trait Setters {
    fn original(&mut self, op: u64, args: &[u64]);
    fn view(&mut self, compute: bool, slot: u32, address: u64, size: u64);
    fn table(&mut self, compute: bool, slot: u32, handle: u64, layout: Option<u64>);
    fn constants(&mut self, compute: bool, slot: u32, words: &[u32], offset: u32);
}

impl Setters for crate::draw::State {
    #[inline(always)]
    fn original(&mut self, op: u64, args: &[u64]) {
        bind_state(self, op, args);
    }
    #[inline(always)]
    fn view(&mut self, compute: bool, slot: u32, address: u64, size: u64) {
        self.set_view(compute, slot, address, size);
    }
    #[inline(always)]
    fn table(&mut self, compute: bool, slot: u32, handle: u64, layout: Option<u64>) {
        self.set_table_noted(compute, slot, handle, layout);
    }
    #[inline(always)]
    fn constants(&mut self, compute: bool, slot: u32, words: &[u32], offset: u32) {
        self.set_constants(compute, slot, words, offset);
    }
}

#[derive(Default)]
struct Plan {
    ops: [Op; MAX],
    len: usize,
}

impl Plan {
    fn seal(&mut self, length: usize) {
        self.len = if length < 3 { 0 } else { length };
        // Encode the remaining span at every instruction so replacing a
        // suffix on a miss never leaves a stale jump into that suffix.
        for i in (0..self.len).rev() {
            let op = self.ops[i];
            let more = i + 1 < self.len
                && self.ops[i + 1].code == op.code
                && self.ops[i + 1].width == op.width;
            self.ops[i].span = if more { self.ops[i + 1].span + 1 } else { 1 };
        }
    }

    /// Specialized constant-stride loops. Control is dispatched once per
    /// span. A different header could be a non-setter, or its data could
    /// contain arbitrary opcode-shaped words. Stop before reading it.
    #[inline(always)]
    fn span<const CODE: u64>(
        sink: &mut impl Setters,
        words: &[u64],
        ops: &[Op],
        width: usize,
    ) -> usize {
        let header = CODE | ((width as u64 - 1) << 16);
        let mut n = 0;
        for (cmd, op) in words.chunks_exact(width).zip(ops) {
            if cmd[0] != header {
                break;
            }
            if matches!(CODE, INDEX_BUFFER | VERTEX_BUFFERS | QUAD) {
                sink.original(CODE, &cmd[1..]);
            } else {
                if cmd[1] != op.meta {
                    break;
                }
                let (lo, hi) = (op.meta as u32, (op.meta >> 32) as u32);
                match CODE {
                    ROOT_VIEW => sink.view(lo & 1 != 0, hi, cmd[2], cmd[3]),
                    TABLE => sink.table(lo & 1 != 0, hi, cmd[2], (lo & 2 != 0).then_some(cmd[3])),
                    VIEW_C | VIEW_G => sink.view(CODE == VIEW_C, lo, cmd[2], 0),
                    WORD_C | WORD_G => {
                        if cmd[3] != u64::from(op.extra) {
                            break;
                        }
                        sink.constants(CODE == WORD_C, lo, &[cmd[2] as u32], op.extra);
                    }
                    COMPUTE_CONSTANTS | GRAPHICS_CONSTANTS => {
                        if cmd[2] != u64::from(op.extra) {
                            break;
                        }
                        // SAFETY: the compile-time word count matched the
                        // packed length. Both guards just matched it again.
                        let values = unsafe { cmd[3..].align_to::<u32>() }.1;
                        sink.constants(
                            CODE == COMPUTE_CONSTANTS,
                            lo,
                            &values[..op.extra as usize],
                            hi,
                        );
                    }
                    _ => unreachable!(),
                }
            }
            n += 1;
        }
        n
    }

    fn apply(&self, sink: &mut impl Setters, words: &[u64], budget: usize) -> Progress {
        let mut done = Progress::default();
        let end = self.len.min(budget);
        while done.calls < end {
            let first = self.ops[done.calls];
            let width = first.width as usize;
            let count = (first.span as usize).min(end - done.calls);
            let ops = &self.ops[done.calls..][..count];
            let raw = &words[done.words..];
            let code = first.code as u64;
            let used = match code {
                ROOT_VIEW => Self::span::<ROOT_VIEW>(sink, raw, ops, 4),
                TABLE => Self::span::<TABLE>(sink, raw, ops, 4),
                VIEW_C => Self::span::<VIEW_C>(sink, raw, ops, 3),
                VIEW_G => Self::span::<VIEW_G>(sink, raw, ops, 3),
                WORD_C => Self::span::<WORD_C>(sink, raw, ops, 4),
                WORD_G => Self::span::<WORD_G>(sink, raw, ops, 4),
                COMPUTE_CONSTANTS => Self::span::<COMPUTE_CONSTANTS>(sink, raw, ops, width),
                GRAPHICS_CONSTANTS => Self::span::<GRAPHICS_CONSTANTS>(sink, raw, ops, width),
                INDEX_BUFFER => Self::span::<INDEX_BUFFER>(sink, raw, ops, width),
                VERTEX_BUFFERS => Self::span::<VERTEX_BUFFERS>(sink, raw, ops, width),
                QUAD => Self::span::<QUAD>(sink, raw, ops, width),
                _ => unreachable!(),
            };
            done.calls += used;
            done.words += used * width;
            if used >= 2 && !matches!(code, INDEX_BUFFER | VERTEX_BUFFERS | QUAD) {
                done.fused += used;
            }
            if used < count {
                break;
            }
        }
        done
    }
}

#[derive(Default)]
struct Progress {
    calls: usize,
    words: usize,
    fused: usize,
}

// Counters only in diagnostic runs: setter runs, setters, template setters,
// setters in fused loops, misses inside a plan, plans compiled or replaced.
static TOTAL: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

#[derive(Default)]
struct Cache {
    entries: [Plan; SLOTS],
    counts: [u64; 6],
    measuring: bool,
}

impl Cache {
    fn run<'a>(
        &mut self,
        sink: &mut impl Setters,
        words: &'a [u64],
        first: (u64, &'a [u64]),
        rest: &mut Commands<'a>,
        calls: &mut u64,
    ) {
        let before = *calls;
        // First is already counted. The next poll is at a multiple of 64.
        let budget = 64 - (before & 63) as usize;
        let mut done = Progress::default();
        let mut missed = false;
        let mut trained = false;
        if budget < 3 || !rest.0.first().is_some_and(|h| state_bind(h & 0xffff)) {
            state_run(first, rest, calls, |code, w| sink.original(code, w));
        } else {
            // Prediction only. Exact ordered guards protect collisions.
            let meta = match first.0 {
                QUAD | INDEX_BUFFER | VERTEX_BUFFERS => 0,
                _ => first.1.first().copied().unwrap_or(0),
            };
            let key = first.0.wrapping_mul(13) ^ meta ^ (meta >> 32) ^ rest.0[0].wrapping_mul(7);
            let plan = &mut self.entries[key as usize & (SLOTS - 1)];
            done = plan.apply(sink, words, budget);
            missed = done.calls < plan.len.min(budget);
            let next = if done.calls == 0 {
                Some(first)
            } else {
                *calls += done.calls as u64 - 1;
                rest.0 = &words[done.words..];
                if done.calls < budget && rest.0.first().is_some_and(|h| state_bind(h & 0xffff)) {
                    *calls += 1;
                    rest.next()
                } else {
                    None
                }
            };
            if let Some(next) = next {
                let mut n = done.calls;
                let mut learn = n < MAX;
                state_run(next, rest, calls, |code, w| {
                    if learn {
                        if let Some(op) = Op::compile(code, w) {
                            plan.ops[n] = op;
                            n += 1;
                            learn = n < MAX;
                        } else {
                            learn = false;
                        }
                    }
                    sink.original(code, w);
                });
                if n != done.calls {
                    plan.seal(n);
                    trained = plan.len != 0;
                }
            }
        }
        if self.measuring {
            let values = [
                1,
                *calls - before + 1,
                done.calls as u64,
                done.fused as u64,
                missed as u64,
                trained as u64,
            ];
            for (count, n) in self.counts.iter_mut().zip(values) {
                *count += n;
            }
        }
    }
}

// Acquire once per chunk, outside all state locks. Reentrant translation
// and TLS teardown use the ordinary interpreter without sharing the cache.
enum Local {
    Available(Option<Box<Cache>>),
    Busy,
}

thread_local! {
    static LOCAL: Cell<Local> = const { Cell::new(Local::Available(None)) };
}

pub(super) struct Session(Option<Box<Cache>>);

pub(super) fn acquire() -> Option<Session> {
    if !enabled() {
        return None;
    }
    let Local::Available(slot) = LOCAL.try_with(|cell| cell.replace(Local::Busy)).ok()? else {
        return None;
    };
    let mut cache = slot.unwrap_or_default();
    cache.measuring = crate::submitzones::measuring();
    Some(Session(Some(cache)))
}

impl Session {
    #[inline]
    pub(super) fn run<'a>(
        &mut self,
        s: &mut crate::draw::State,
        words: &'a [u64],
        first: (u64, &'a [u64]),
        rest: &mut Commands<'a>,
        calls: &mut u64,
    ) {
        self.0.as_mut().unwrap().run(s, words, first, rest, calls);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let mut cache = self.0.take().unwrap();
        if cache.measuring && cache.counts[0] > 0 {
            for (total, n) in TOTAL.iter().zip(std::mem::take(&mut cache.counts)) {
                total.fetch_add(n, Relaxed);
            }
        }
        let _ = LOCAL.try_with(|cell| cell.set(Local::Available(Some(cache))));
    }
}

pub(super) fn frame() {
    if !enabled() || !crate::submitzones::measuring() {
        return;
    }
    static FRAMES: AtomicU64 = AtomicU64::new(0);
    if FRAMES.fetch_add(1, Relaxed) % 120 == 119 {
        let [runs, setters, planned, fused, misses, compiled] =
            TOTAL.each_ref().map(|n| n.swap(0, Relaxed));
        tracing::info!(
            runs,
            setters,
            planned,
            fused,
            misses,
            compiled,
            "deferred setter plans over 120 frames (LARP_THIN_PLANS)"
        );
    }
}

#[cfg(all(test, windows))]
pub(super) use tests::Log;

#[cfg(test)]
mod tests {
    use super::super::{BARRIER, CLOSE, HEAPS, RESET, UPLOAD};
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum Event {
        Enter(u64),
        Leave(u64),
        Poll(u64),
        Table(bool, u32, u64, Option<u64>),
        View(bool, u32, u64, u64),
        Constants(bool, u32, Vec<u32>, u32),
        Original(u64, Vec<u64>),
        Skip(u64),
    }

    #[derive(Debug, Default, PartialEq, Eq)]
    pub(in crate::list::thin) struct Log(Vec<Event>);

    impl Setters for Log {
        fn original(&mut self, op: u64, w: &[u64]) {
            // Independent decoding of the live setters. Do not use the
            // template, its widths, or its unpacking implementation here.
            match op {
                TABLE => self.table(
                    w[0] & 1 != 0,
                    (w[0] >> 32) as u32,
                    w[1],
                    if w[0] & 2 != 0 { Some(w[2]) } else { None },
                ),
                ROOT_VIEW => self.view(w[0] & 1 != 0, (w[0] >> 32) as u32, w[1], w[2]),
                VIEW_C | VIEW_G => self.view(op == VIEW_C, w[0] as u32, w[1], 0),
                WORD_C | WORD_G => {
                    self.constants(op == WORD_C, w[0] as u32, &[w[1] as u32], w[2] as u32)
                }
                GRAPHICS_CONSTANTS | COMPUTE_CONSTANTS => {
                    let words: Vec<_> = (0..w[1] as usize)
                        .map(|i| (w[2 + i / 2] >> (32 * (i % 2))) as u32)
                        .collect();
                    self.constants(
                        op == COMPUTE_CONSTANTS,
                        w[0] as u32,
                        &words,
                        (w[0] >> 32) as u32,
                    );
                }
                _ => self.0.push(Event::Original(op, w.to_vec())),
            }
        }
        fn view(&mut self, compute: bool, slot: u32, address: u64, size: u64) {
            self.0.push(Event::View(compute, slot, address, size));
        }
        fn table(&mut self, compute: bool, slot: u32, handle: u64, layout: Option<u64>) {
            self.0.push(Event::Table(compute, slot, handle, layout));
        }
        fn constants(&mut self, compute: bool, slot: u32, words: &[u32], offset: u32) {
            self.0
                .push(Event::Constants(compute, slot, words.to_vec(), offset));
        }
    }

    fn walk(
        words: &[u64],
        mut calls: u64,
        abandon_at: u64,
        mut plans: Option<&mut Cache>,
    ) -> Vec<Event> {
        let mut stream = Commands(words);
        let mut log = Log::default();
        let mut skip = false;
        while let Some((op, w)) = stream.next() {
            calls += 1;
            if calls % 64 == 0 {
                log.0.push(Event::Poll(calls));
                skip = calls >= abandon_at;
            }
            if skip && !matches!(op, UPLOAD | CLOSE | RESET) {
                log.0.push(Event::Skip(op));
            } else if state_bind(op) {
                log.0.push(Event::Enter(calls));
                if let Some(plans) = plans.as_deref_mut() {
                    let start = words.len() - stream.0.len() - w.len() - 1;
                    plans.run(&mut log, &words[start..], (op, w), &mut stream, &mut calls);
                } else {
                    state_run((op, w), &mut stream, &mut calls, |code, w| {
                        log.original(code, w)
                    });
                }
                log.0.push(Event::Leave(calls));
            } else {
                log.original(op, w);
            }
        }
        log.0
    }

    fn put(words: &mut Vec<u64>, op: u64, args: &[u64]) {
        words.push(op | ((args.len() as u64) << 16));
        words.extend_from_slice(args);
    }

    fn setter(out: &mut Vec<u64>, op: u64, shape: u64, value: u64) {
        let slot = shape % 32;
        let offset = (shape / 8) % 16;
        match op {
            ROOT_VIEW | TABLE => put(
                out,
                op,
                &[slot << 32 | shape % 4, value, value.rotate_left(31)],
            ),
            VIEW_G | VIEW_C => put(out, op, &[slot, value]),
            WORD_G | WORD_C => put(out, op, &[slot, value, offset]),
            GRAPHICS_CONSTANTS | COMPUTE_CONSTANTS => {
                let n = shape % 9;
                let mut args = vec![slot | offset << 32, n];
                args.extend((0..n.div_ceil(2)).map(|i| value.rotate_left(i as u32)));
                put(out, op, &args);
            }
            QUAD => put(out, op, &[value]),
            INDEX_BUFFER if shape % 2 == 0 => put(out, op, &[0]),
            INDEX_BUFFER => put(out, op, &[1, value, value.rotate_left(9)]),
            VERTEX_BUFFERS if shape % 2 == 0 => put(out, op, &[slot | 2 << 32, 0]),
            VERTEX_BUFFERS => put(out, op, &[slot | 1 << 32, 1, value, value.rotate_left(11)]),
            _ => unreachable!(),
        }
    }

    fn checked(cache: &mut Cache, words: &[u64], start: u64, abandon: u64) {
        let expected = walk(words, start, abandon, None);
        let actual = walk(words, start, abandon, Some(cache));
        assert_eq!(actual, expected, "from {start}, abandon at {abandon}");
    }

    #[test]
    fn uses_fused_templates_with_fresh_values_and_preserves_polls() {
        assert!(std::mem::size_of::<Cache>() <= 9 * 1024);
        let mut cache = Cache {
            measuring: true,
            ..Default::default()
        };
        for value in [1, 1024] {
            let mut stream = Vec::new();
            for code in [TABLE, ROOT_VIEW, WORD_C, GRAPHICS_CONSTANTS] {
                for i in 0..4 {
                    setter(&mut stream, code, 3, value + i);
                }
            }
            put(&mut stream, CLOSE, &[]);
            checked(&mut cache, &stream, 0, u64::MAX);
        }
        assert_eq!(cache.counts, [2, 32, 16, 16, 0, 1]);
        let mut long = Vec::new();
        for n in 0..155 {
            setter(&mut long, ROOT_VIEW, n % 5, n);
        }
        put(&mut long, UPLOAD, &[CLOSE]);
        put(&mut long, CLOSE, &[]);
        for start in 0..64 {
            for stop in [64, 128, u64::MAX] {
                checked(&mut cache, &long, start, stop);
            }
        }
    }

    #[test]
    fn mismatch_in_the_middle_does_not_replay_prefix_or_consume_the_next_command() {
        let mut cache = Cache {
            measuring: true,
            ..Default::default()
        };
        let mut seed = Vec::new();
        for _ in 0..6 {
            setter(&mut seed, TABLE, 2, 7);
        }
        setter(&mut seed, GRAPHICS_CONSTANTS, 3, 42);
        setter(&mut seed, WORD_G, 2, 123);
        for (index, replacement) in [
            (9, 3),            // compute flag changes
            (13, 0),           // table fill disappears
            (17, 2 | 9 << 32), // slot changes
            (26, 4),           // three to four dwords, unchanged packed length
            (32, 9),           // scalar constant offset changes
        ] {
            let mut changed = seed.clone();
            changed[index] = replacement;
            checked(&mut cache, &seed, 0, u64::MAX);
            checked(&mut cache, &changed, 0, u64::MAX);
        }
        for code in [UPLOAD, RESET, HEAPS, BARRIER, Plain::DRAW as u64, CLOSE] {
            let mut cut = seed[..12].to_vec();
            put(&mut cut, code, &[TABLE, ROOT_VIEW, GRAPHICS_CONSTANTS]);
            cut.extend_from_slice(&seed[16..]);
            checked(&mut cache, &seed, 0, u64::MAX);
            checked(&mut cache, &cut, 0, u64::MAX);
        }
        assert!(cache.counts[4] >= 10);
    }

    #[test]
    fn randomized_training_collision_and_guard_differential() {
        let mut cache = Cache {
            measuring: true,
            ..Default::default()
        };
        let codes = [
            ROOT_VIEW,
            TABLE,
            VIEW_G,
            VIEW_C,
            WORD_C,
            WORD_G,
            GRAPHICS_CONSTANTS,
            COMPUTE_CONSTANTS,
            INDEX_BUFFER,
            VERTEX_BUFFERS,
            QUAD,
        ];
        let mut seed = 0x2ab3_49f9_8871_2aa1u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..2048 {
            let mut original = Vec::new();
            let mut fresh = Vec::new();
            let n = 3 + next() % 38;
            let change = 2 + next() % (n - 2);
            for i in 0..n {
                let code = codes[next() as usize % codes.len()];
                let shape = next();
                setter(&mut original, code, shape, next());
                if i == change && next() % 3 == 0 {
                    put(
                        &mut fresh,
                        Plain::DRAW_INDEXED as u64,
                        &[TABLE, UPLOAD, 0, 0, 1],
                    );
                } else {
                    let shape = if i == change { next() } else { shape };
                    setter(&mut fresh, code, shape, next());
                }
            }
            checked(&mut cache, &original, 0, u64::MAX);
            checked(
                &mut cache,
                &fresh,
                next() % 64,
                if next() % 2 == 0 { 64 } else { u64::MAX },
            );
        }
        assert!(cache.counts[2] > 10_000);
        assert!(cache.counts[3] > 300);
    }
}
