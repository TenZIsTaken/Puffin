//! Execute one verified dense program. Only structural slot instructions
//! are shared. Record reads, view lifetimes and deferred work are live.

use crate::descriptor::{self, DecodedRecord, host::HostHeap};
use crate::tablefill::{self, N, program::Program};
use larp_shader::ResourceType;

use super::{
    Built, Counts, Entry, HostList, Lasts, OWED, Own, Reads, State, bytes_word_from_record, walked,
};

struct Resolved {
    entry: Entry,
    bytes: bool,
}

/// The only interface between the bookkeeping kernel and descriptor state.
/// No references from it are stored in the program or used after this fill.
trait Source {
    fn record(&self, slot: u32) -> [u64; 4];

    fn resolve(
        &mut self,
        slot: u32,
        kind: ResourceType,
        read: bool,
        previous: Option<(Own, u32)>,
        record: [u64; 4],
    ) -> Option<Resolved>;

    #[cfg(feature = "diagnostics")]
    fn check(&mut self, _slot: u32, _old: u32, _word: u32, _bytes: bool) {}
}

struct Live<'a> {
    state: &'a mut State,
    list: &'a HostList,
    host: &'a HostHeap,
    heap_key: usize,
    staged_here: bool,
    table: u64,
    first: u32,
}

impl Source for Live<'_> {
    #[inline]
    fn record(&self, slot: u32) -> [u64; 4] {
        // Selection proved the whole run fits the bound heap. Use the
        // original per-record seqlock, including its writer wait path.
        descriptor::record_words(self.table + u64::from(slot) * 32)
    }

    #[inline]
    fn resolve(
        &mut self,
        slot: u32,
        kind: ResourceType,
        read: bool,
        previous: Option<(Own, u32)>,
        record: [u64; 4],
    ) -> Option<Resolved> {
        let decoded = descriptor::record_from_words(record);
        if let Some(DecodedRecord::Staged(ref staged)) = decoded
            && let Some(word) =
                bytes_word_from_record(self.list, self.host, &mut self.state.fed_held, Some(staged))
        {
            return Some(Resolved {
                entry: Entry {
                    word,
                    owed: false,
                    lasts: Lasts::List,
                    own: Own::Place,
                },
                bytes: true,
            });
        }
        let entry = self.state.list_entry(
            self.list,
            Some(self.first + slot),
            self.host,
            self.heap_key,
            self.staged_here,
            kind,
            read,
            previous,
            decoded,
        )?;
        Some(Resolved {
            entry,
            bytes: false,
        })
    }

    #[cfg(feature = "diagnostics")]
    fn check(&mut self, slot: u32, old: u32, word: u32, bytes: bool) {
        self.state.carry_checked(
            self.list,
            Some(self.first + slot),
            self.host,
            self.heap_key,
            self.staged_here,
            self.table + u64::from(slot) * 32,
            old,
            word,
            bytes,
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Outcome {
    pub changed: bool,
    pub carried: u64,
    pub carried_owed: bool,
    pub found: u64,
}

impl State {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_table_program(
        &mut self,
        program: Program,
        prior: bool,
        list: &HostList,
        host: &HostHeap,
        heap_key: usize,
        staged_here: bool,
        table: u64,
        first: u32,
        now: Counts,
        reads: Reads<'_>,
        built: &mut Built,
    ) -> Option<Outcome> {
        let mut source = Live {
            state: self,
            list,
            host,
            heap_key,
            staged_here,
            table,
            first,
        };
        let result = if prior {
            execute::<true>(program, built, now, reads.low_mask(), &mut source)
        } else {
            execute::<false>(program, built, now, reads.low_mask(), &mut source)
        }?;
        tablefill::add(N::ProgramBuild, 1);
        tablefill::add(N::ProgramPrior, u64::from(prior));
        tablefill::add(N::ProgramEntries, u64::from(program.count()));
        Some(result)
    }
}

/// Fresh and prior fills use the same instructions with different kernels.
/// Each slot occurs exactly once, so an overwrite cannot affect a later
/// comparison. Dirty obligations and work done fit in two local masks.
/// State::stand keeps ownership of placement and the final owed-work pass.
fn execute<const PRIOR: bool>(
    program: Program,
    built: &mut Built,
    now: Counts,
    reads: u64,
    source: &mut impl Source,
) -> Option<Outcome> {
    let n = program.count() as usize;
    if !PRIOR {
        // Reuse initialized capacity. Every live word is overwritten below
        // before the new list is placed. Failure leaves built.made false.
        built.words.resize(n, 0);
        built.entries.resize(n, 0);
        built.records.resize(n, [0; 4]);
        built.at.clear();
        built.at.extend_from_slice(program.reverse());
    }
    built.found.clear();
    let old_bytes = if PRIOR {
        built.before_bytes.iter().fold(0u64, |m, k| m | (1u64 << k))
    } else {
        0
    };
    let dirty = built.counts.dirty_mask(now) & built.lasts_mask;
    let mut changed = !PRIOR;
    let (mut carried, mut found, mut owing) = (0u64, 0u64, 0u64);
    let mut lasts_mask = 0u8;
    for i in 0..n {
        let slot = i as u32;
        let op = program.op(i);
        let record = source.record(slot);
        let mut previous = None;
        if PRIOR && record != [0; 4] && record == built.records[i] {
            let old = built.entries[i];
            let own = Own::of(old);
            let word = built.words[i];
            let bytes = old_bytes & op.bit != 0;
            if own == Own::None
                || (own == Own::Place
                    && (bytes || word & larp_shader::emit::CONSTANTS_IN_HEAP != 0))
            {
                #[cfg(feature = "diagnostics")]
                source.check(slot, old, word, bytes);
                let lasts = 1 << Lasts::of(old) as u8;
                lasts_mask |= lasts;
                if dirty & lasts != 0 {
                    built.entries[i] = old | OWED;
                }
                if dirty & lasts != 0 || old & OWED != 0 {
                    owing |= op.bit;
                }
                if bytes {
                    built.bytes.push(slot);
                }
                carried |= op.bit;
                continue;
            }
            if own != Own::Place {
                previous = Some((own, word));
            }
        }
        // Even for a stable layout, never carry a scratch constant or
        // fabricate a dynamic descriptor. All fresh work goes through bind.
        let Resolved { entry, bytes } =
            source.resolve(slot, op.kind, reads & op.bit != 0, previous, record)?;
        if bytes {
            built.bytes.push(slot);
        }
        if PRIOR {
            found |= op.bit;
            // The same fed span may name a different view. Force a fresh
            // placement for the stage's own-table cache in that case.
            changed |= bytes || built.words[i] != entry.word;
        }
        built.records[i] = record;
        built.words[i] = entry.word;
        built.entries[i] = walked(op.entry, &entry);
        lasts_mask |= 1 << entry.lasts as u8;
        if entry.owed {
            owing |= op.bit;
        }
    }
    built.owing.clear();
    built.owing.push(owing);
    built.owed = owing.count_ones();
    built.lasts_mask = lasts_mask;
    Some(Outcome {
        changed,
        carried: u64::from(carried.count_ones()),
        carried_owed: carried & owing != 0,
        found,
    })
}

#[cfg(test)]
mod tests;
