//! Resolve promoted SRVs in their original order. One immutable program
//! per physical stage, four bounded list-local lines. A line contains no
//! COM references and grants no right to sample, write or extend a lifetime.
//! The host still performs the ordinary readiness work for every entry
//! without a current positive proof.
use super::*;
use crate::descriptor::{Heap, host::HostHeap, stage};
use crate::pipeline::host::{BundlePlan, SrvTarget, Stage};
use std::mem::{size_of, size_of_val};
use std::sync::{OnceLock, atomic::Ordering::Relaxed};

const LIMIT: usize = 64;
const TABLES: usize = 8;
const WAYS: usize = 4;

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_PROMOTED_PROGRAM").as_deref() == Ok("1") && !crate::host::on_wine()
    })
}

// A fresh serial ties the dynamic line to the complete immutable program,
// even after PSO eviction and allocator address reuse. Refuse overflow.
static SERIAL: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);

fn retain(bytes: usize) {
    let live = LIVE.fetch_add(bytes as u64, Relaxed) + bytes as u64;
    PEAK.fetch_max(live, Relaxed);
}

pub(super) fn report(r: [f64; 8]) {
    tracing::info!(
        "promoted SRV projection per frame stages={:.2} fallback={:.2} failed={:.2} rows={:.2} \
         fed={:.2} staged={:.2} bundles={:.2} reused={:.2} compiled_total={} live_bytes={} peak_bytes={}",
        r[0],
        r[1],
        r[2],
        r[3],
        r[4],
        r[5],
        r[6],
        r[7],
        SERIAL.load(Relaxed),
        LIVE.load(Relaxed),
        PEAK.load(Relaxed)
    );
}

#[derive(Default)]
struct Counts([u64; 8]);

impl Counts {
    fn flush(&self) {
        if crate::cardzones::draws_by_pipeline() {
            for (counter, value) in my_counter_shard().projection.iter().zip(self.0) {
                if value != 0 {
                    counter.fetch_add(value, Relaxed);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Input {
    slot: u8,
    last: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Table(u32),
    Word(u8),
    Member(u8),
}

#[derive(Clone, Copy)]
struct Read {
    group: u8,
    entry: u32,
    shape: u8,
    shift: u8,
    target: Target,
}

pub(crate) struct Program {
    serial: u64,
    inputs: Box<[Input]>,
    reads: Box<[Read]>,
    bundle: Option<(u32, u8)>,
}

impl Drop for Program {
    fn drop(&mut self) {
        LIVE.fetch_sub(self.bytes() as u64, Relaxed);
    }
}

impl Program {
    fn bytes(&self) -> usize {
        size_of::<Self>() + size_of_val(&*self.inputs) + size_of_val(&*self.reads)
    }

    fn compile(
        singles: &[(u8, u8, u32, u8, SrvTarget)],
        bundle: Option<&BundlePlan>,
    ) -> Option<Box<Self>> {
        let n = singles
            .len()
            .checked_add(bundle.map_or(0, |b| b.entries.len()))?;
        if !(4..=LIMIT).contains(&n) {
            return None;
        }
        let mut inputs: Vec<Input> = Vec::new();
        let mut reads = Vec::with_capacity(n);
        let mut append = |shift, slot, entry, shape, target| {
            if shift != 0xff && shift >= 16 {
                return None;
            }
            let group = match inputs.iter().position(|i| i.slot == slot) {
                Some(i) => {
                    inputs[i].last = inputs[i].last.max(entry);
                    i
                }
                None if inputs.len() < TABLES => {
                    inputs.push(Input { slot, last: entry });
                    inputs.len() - 1
                }
                None => return None,
            };
            reads.push(Read {
                group: group as u8,
                entry,
                shape,
                shift,
                target,
            });
            Some(())
        };
        for &(shift, slot, entry, shape, dst) in singles {
            let target = match dst {
                SrvTarget::Table(param) if param < LIMIT as u32 => Target::Table(param),
                SrvTarget::Word(index) if usize::from(index) < LIMIT => Target::Word(index),
                _ => return None,
            };
            append(shift, slot, entry, shape, target)?;
        }
        if let Some(b) = bundle {
            if b.count == 0
                || usize::from(b.count) > LIMIT
                || b.param >= LIMIT as u32
                || b.entries.is_empty()
            {
                return None;
            }
            let mut occupied = 0u64;
            for &(at, shift, slot, entry, shape) in &b.entries {
                if at >= b.count || occupied & (1 << at) != 0 {
                    return None;
                }
                occupied |= 1 << at;
                append(shift, slot, entry, shape, Target::Member(at))?;
            }
        }
        let serial = SERIAL
            .fetch_update(Relaxed, Relaxed, |n| n.checked_add(1))
            .ok()?
            + 1;
        let p = Box::new(Self {
            serial,
            inputs: inputs.into_boxed_slice(),
            reads: reads.into_boxed_slice(),
            bundle: bundle.map(|b| (b.param, b.count)),
        });
        retain(p.bytes());
        Some(p)
    }

    /// All preflight guards precede any descriptor read or command.
    /// The general path permits certain raw reads past the heap end.
    /// Decline the whole projection in those cases.
    fn bases(&self, roots: &[Root], extent: impl Fn(u64) -> Option<u32>) -> Option<[u64; TABLES]> {
        let mut bases = [0; TABLES];
        for (i, input) in self.inputs.iter().enumerate() {
            let Root::Table(base) = *roots.get(usize::from(input.slot))? else {
                return None;
            };
            if input.last >= extent(base)? {
                return None;
            }
            bases[i] = base;
        }
        Some(bases)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Scope {
    program: u64,
    part: u64,
    list: u64,
    live: u64,
    heap: usize,
    object: usize,
    compute: bool,
    staged_here: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Source {
    #[default]
    Retry,
    /// An entry inserted in fed_table_srv_cache. Append-only until the same
    /// boundaries that clear this cache. No placement or refresh on a hit.
    Fed,
    /// Verified by the ordinary staged path. Only the shape and bias
    /// survive while live. Recheck the mapping and readiness every time.
    Staged,
}

#[derive(Clone, Copy, Default)]
struct Row {
    words: [u64; 4],
    source: Source,
    slot: u32,
    bias: u32,
}

#[derive(Default)]
struct Line {
    scope: Scope,
    rows: Vec<Row>,
    slots: Vec<u32>,
    first: Option<u32>,
}

impl Line {
    fn bytes(&self) -> usize {
        self.rows.capacity() * size_of::<Row>() + self.slots.capacity() * size_of::<u32>()
    }

    fn reset(&mut self, program: &Program, scope: Scope) {
        let before = self.bytes();
        self.scope = scope;
        self.first = None;
        self.rows.clear();
        self.rows.reserve_exact(program.reads.len());
        self.rows.resize(program.reads.len(), Row::default());
        self.slots.clear();
        if let Some((_, width)) = program.bundle {
            self.slots.reserve_exact(usize::from(width) + 2);
            self.slots.resize(usize::from(width), u32::MAX);
        }
        let extra = self.bytes() - before;
        if extra != 0 {
            retain(extra);
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        LIVE.fetch_sub(self.bytes() as u64, Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Cache(Option<Box<[Line; WAYS]>>);

impl Cache {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn line(&mut self, program: &Program, scope: Scope) -> &mut Line {
        let lines = self.0.get_or_insert_with(|| {
            retain(size_of::<[Line; WAYS]>());
            Box::default()
        });
        let line = &mut lines[program.serial as usize % WAYS];
        if line.scope != scope {
            line.reset(program, scope);
        }
        line
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        if self.0.is_some() {
            LIVE.fetch_sub(size_of::<[Line; WAYS]>() as u64, Relaxed);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Failure {
    Single,
    Bundle,
}

/// The oracle supplies its own model of the same effects. All operations
/// are ordered, including reads of sources used by more than one output.
trait Binder {
    fn words(&self, handle: u64) -> [u64; 4];
    fn ready(&self, words: [u64; 4], slot: u32) -> bool;
    fn resolve(&mut self, words: [u64; 4], shape: u8, source: &mut Source) -> Option<(u32, u32)>;
    fn hit(&mut self, counter: usize);
    fn table(&mut self, param: u32, slot: u32);
    fn publish(&mut self, slots: &mut Vec<u32>) -> Option<(u32, bool)>;
    fn bundle_hit(&mut self);
}

impl Program {
    #[allow(clippy::too_many_arguments)]
    fn execute(
        &self,
        line: &mut Line,
        bases: [u64; TABLES],
        binder: &mut impl Binder,
        values: &mut [u32; LIMIT],
        shifts: &mut u32,
        counts: &mut Counts,
    ) -> Result<(), Failure> {
        // Invalidate publication first. A partially repaired vector may
        // never be paired with the first slot of the previous vector.
        let mut previous = line.first.take();
        for (read, row) in self.reads.iter().zip(&mut line.rows) {
            let handle = bases[usize::from(read.group)].wrapping_add(u64::from(read.entry) * 32);
            let words = binder.words(handle);
            counts.0[3] += 1;
            let source = if row.words == words {
                row.source
            } else {
                Source::Retry
            };
            match source {
                Source::Fed => {
                    counts.0[4] += 1;
                    binder.hit(0);
                }
                Source::Staged if binder.ready(words, row.slot) => {
                    counts.0[5] += 1;
                    binder.hit(if read.shape & 0x3f == 11 { 2 } else { 4 });
                }
                _ => {
                    let mut source = Source::Retry;
                    let Some((slot, bias)) = binder.resolve(words, read.shape, &mut source) else {
                        return Err(if matches!(read.target, Target::Member(_)) {
                            Failure::Bundle
                        } else {
                            Failure::Single
                        });
                    };
                    *row = Row {
                        words: if source == Source::Retry {
                            [0; 4]
                        } else {
                            words
                        },
                        source,
                        slot,
                        bias,
                    };
                }
            }
            if read.shift != 0xff {
                *shifts |= ((row.bias >> 2) & 3) << (2 * u32::from(read.shift));
            }
            match read.target {
                Target::Word(i) => values[usize::from(i)] = row.slot,
                Target::Table(param) => binder.table(param, row.slot),
                Target::Member(at) => {
                    let at = usize::from(at);
                    if line.slots[at] != row.slot {
                        previous = None;
                        line.slots[at] = row.slot;
                    }
                }
            }
        }
        if let Some((param, width)) = self.bundle {
            counts.0[6] += 1;
            let first = if let Some(first) = previous {
                counts.0[7] += 1;
                binder.bundle_hit();
                line.first = Some(first);
                first
            } else {
                // The ordinary planner may append a heap and kind tag.
                line.slots.truncate(usize::from(width));
                let (first, stable) = binder.publish(&mut line.slots).ok_or(Failure::Bundle)?;
                line.first = stable.then_some(first);
                first
            };
            binder.table(param, first);
        }
        Ok(())
    }
}

struct Host<'a> {
    state: &'a mut State,
    list: &'a HostList,
    heap: &'a HostHeap,
    title: &'a Heap,
    scope: Scope,
}

/// Exact no-mutation subset of Seen::ready for a staged SRV. An expired
/// epoch must take the ordinary path, which also updates the bit sets.
/// objects_now runs at the original boundary, once before the first row.
#[inline]
fn still_ready(
    seen: &Seen,
    n: usize,
    texture: bool,
    texture_writes: impl FnOnce() -> u64,
    refresh: impl FnOnce() -> u64,
) -> bool {
    seen.named.test(n)
        && if texture {
            seen.textures == texture_writes() && seen.texture.test(n)
        } else {
            seen.owned_read.test(n)
                || seen.object_read.test(n)
                || (seen.refresh == refresh() && seen.read.test(n))
        }
}

impl Binder for Host<'_> {
    #[inline]
    fn words(&self, handle: u64) -> [u64; 4] {
        crate::descriptor::record_words(handle)
    }

    #[inline]
    fn ready(&self, words: [u64; 4], slot: u32) -> bool {
        let Some(DecodedRecord::Staged(r)) = crate::descriptor::record_from_words(words) else {
            return false;
        };
        // No inferred generation from a global counter. In particular a
        // set can relinquish a carried slot without incrementing MOVED.
        let Some(q) = stage::quick(&r) else {
            return false;
        };
        q.index == slot
            && stage::numbered(slot).is_some_and(|n| {
                still_ready(
                    &self.state.seen,
                    n,
                    q.texture,
                    || self.list.texture_writes(),
                    || self.list.refresh_key().1,
                )
            })
    }

    fn resolve(&mut self, words: [u64; 4], shape: u8, source: &mut Source) -> Option<(u32, u32)> {
        let mut steady = true;
        let binding = self.state.promoted_table_record(
            self.list,
            self.heap,
            self.scope.heap,
            self.scope.staged_here,
            words,
            shape,
            ResourceType::Srv,
            &mut steady,
            Some(source),
        );
        if !steady {
            *source = Source::Retry;
        }
        binding
    }

    #[inline]
    fn hit(&mut self, counter: usize) {
        inc_promoted_table_srv(counter);
    }

    #[inline]
    fn table(&mut self, param: u32, slot: u32) {
        // SAFETY: The stage's finalized PSO supplies the parameter. Every
        // slot is resolved for this live list and heap before the setter.
        unsafe {
            self.state.sent.set(
                self.list,
                self.scope.compute,
                param,
                Arg::Table,
                self.heap.gpu_handle(slot).ptr,
            )
        };
    }

    fn publish(&mut self, slots: &mut Vec<u32>) -> Option<(u32, bool)> {
        self.state.finish_promoted_bundle(
            self.heap,
            self.scope.heap,
            ResourceType::Srv,
            slots.len(),
            slots,
            true,
            (self.list, self.title),
        )
    }

    fn bundle_hit(&mut self) {
        inc_promoted_more(BUNDLE_HIT, 1);
    }
}

/// None always precedes effects. After the first read, an error is the
/// original failed bind and must never replay a prefix a second time.
#[allow(clippy::too_many_arguments)]
pub(super) fn bind(
    stage: &Stage,
    state: &mut State,
    list: &HostList,
    host: &HostHeap,
    heap: &Heap,
    heap_key: usize,
    staged_here: bool,
    compute: bool,
    values: &mut [u32; LIMIT],
    shifts: &mut u32,
) -> Option<Result<(), Failure>> {
    if !enabled() || (stage.promoted_bundle.is_none() && stage.promoted_table_srvs.is_empty()) {
        return None;
    }
    let program = stage.plan.promoted_program.get_or_init(|| {
        Program::compile(&stage.promoted_table_srvs, stage.promoted_bundle.as_ref())
    });
    let mut counts = Counts::default();
    let prepared = program.as_deref().and_then(|p| {
        let bases = p.bases(state.roots_ref(compute), |base| {
            heap.index(base).map(|_| entries_in(heap, base))
        })?;
        let scope = Scope {
            program: p.serial,
            part: state.part,
            list: list.id(),
            live: state.live.serial(),
            heap: heap_key,
            object: host.heap.as_raw() as usize,
            compute,
            staged_here,
        };
        (scope.live != 0 && state.seen.live == scope.live && state.seen.list == scope.list)
            .then_some((p, scope, bases))
    });
    let Some((program, scope, bases)) = prepared else {
        counts.0[1] = 1;
        counts.flush();
        return None;
    };
    let mut cache = std::mem::take(&mut state.projections);
    let mut binder = Host {
        state: &mut *state,
        list,
        heap: host,
        title: heap,
        scope,
    };
    let line = cache.line(program, scope);
    let result = program.execute(line, bases, &mut binder, values, shifts, &mut counts);
    if result.is_err() {
        // Conservative full invalidation on any partial bind.
        line.scope = Scope::default();
        counts.0[2] = 1;
    }
    state.projections = cache;
    counts.0[0] = 1;
    counts.flush();
    Some(result)
}

#[cfg(test)]
mod tests;
