//! Negative index only. An entry means "the present allocation cannot be
//! on an explicit page". There is no cached ownership, width or decision.
//! Every possible owner is looked up and checked again in the current
//! MIPS read section. In particular a failed survey cannot supply evidence
//! to the next one. It can only eliminate irrelevant work.
//
//! Store::release assigns an increasing keep tick *after* Hosted::bytes
//! succeeds. Made is a OnceLock and includes the final immutable placement.
//! Removal for reuse, replacement, trim or weak retirement consumes the
//! tick. A later release of even that same object gets a new tick. The
//! compactor can only replace objects with active shown handles. Thus a
//! negative tick can be forgotten until the end of the process. Store and
//! MIPS are process singletons. Reject zero, reversed and exhausted clocks.
//!
//! A shown slot has no such unique tick. Every shown assignment, release,
//! compactor rewrite and insertion of an already shown handle goes through
//! Sources::changed under exclusive MIPS. Take that invalidation before
//! trusting a negative. Pending placements have no invalidation on making
//! and can NEVER go negative until made has been observed. Both kinds of
//! negative require a complete census spanning the MIPS read. Heaps cannot
//! switch between explicit pages and ordinary allocations in place.

use super::{MAX_OBSERVATIONS, MAX_RECORDS};
use std::collections::BTreeMap;
use std::ops::Bound::{Excluded, Unbounded};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

const WORDS: usize = MAX_RECORDS.div_ceil(64);
const STRIDE: usize = 32;

#[derive(Clone, Copy)]
pub(super) struct Mask([u64; WORDS]);

impl Default for Mask {
    fn default() -> Self {
        Self([0; WORDS])
    }
}

// One process worker consumes this diagnostic only under MIPS.try_read.
// All marks come from MIPS writers, so the lock publishes the bits. A
// mark while the worker checks revision (outside MIPS) survives until the
// next read, even if this sample commits an exclusion for that slot.
pub(super) struct Changes([AtomicU64; WORDS]);

impl Default for Changes {
    fn default() -> Self {
        Self([const { AtomicU64::new(0) }; WORDS])
    }
}

impl Changes {
    fn mark(&self, slot: usize) {
        if let Some(word) = self.0.get(slot / 64) {
            word.fetch_or(1 << (slot % 64), Relaxed);
        }
    }
}

static CHANGES: OnceLock<Changes> = OnceLock::new();

pub(in crate::mips::maintenance) fn changed(slot: u32) {
    if let Some(changes) = CHANGES.get() {
        changes.mark(slot as usize);
    }
}

pub(super) fn changes() -> &'static Changes {
    CHANGES.get_or_init(Changes::default)
}

#[derive(Default)]
pub(super) struct Filter {
    // All still-live ticks through this frontier were outside explicit
    // pages at their immutable placement, except these possible owners.
    through: u64,
    possible: Vec<u64>,
    outside: Mask,
}

pub(super) struct Pass {
    through: u64,
    outside: Mask,
}

impl Filter {
    pub(super) fn begin(&mut self) -> Result<Pass, &'static str> {
        self.possible.retain(|&id| id != 0);
        self.possible
            .try_reserve_exact(MAX_OBSERVATIONS - self.possible.len())
            .map_err(|_| "scratch")?;
        Ok(Pass {
            through: self.through,
            outside: Mask::default(),
        })
    }

    // visit must return false only for a definite outside placement.
    pub(super) fn cold<T>(
        &mut self,
        kept: &BTreeMap<u64, T>,
        tick: u64,
        mut visit: impl FnMut(u64, &T) -> Result<bool, &'static str>,
        mut expired: impl FnMut() -> bool,
    ) -> Result<(), &'static str> {
        if tick < self.through
            || tick == u64::MAX
            || kept.first_key_value().is_some_and(|(&t, _)| t == 0)
            || kept.last_key_value().is_some_and(|(&t, _)| t > tick)
        {
            return Err("stale_keep");
        }
        for (i, id) in self.possible.iter_mut().enumerate() {
            if i % STRIDE == 0 && expired() {
                return Err("cold_deadline");
            }
            if let Some(name) = kept.get(&*id) {
                if !visit(*id, name)? {
                    // A confirmed explicit placement cannot move while
                    // kept. Discard the index on inconsistent evidence.
                    return Err("stale_keep");
                }
            } else {
                // Safe even if revision races. Removal is proved by the
                // store, independently of the allocator or the new rows.
                *id = 0;
            }
        }
        for (i, (&since, name)) in kept.range((Excluded(self.through), Unbounded)).enumerate() {
            if i % STRIDE == 0 && expired() {
                return Err("cold_deadline");
            }
            if visit(since, name)? {
                // A whole cohort may have been evicted since the last
                // pass. Recover its space without growing the reservation.
                if self.possible.len() == MAX_OBSERVATIONS {
                    self.possible.retain(|&id| id != 0);
                }
                if self.possible.len() == MAX_OBSERVATIONS {
                    return Err("owner_cap");
                }
                self.possible.push(since);
            }
            self.through = since;
        }
        self.through = tick;
        if expired() {
            return Err("cold_deadline");
        }
        Ok(())
    }

    pub(super) fn shown(
        &mut self,
        pass: &mut Pass,
        changes: &Changes,
        len: usize,
        mut visit: impl FnMut(usize) -> Result<bool, &'static str>,
        mut expired: impl FnMut() -> bool,
    ) -> Result<(), &'static str> {
        if len > MAX_RECORDS {
            return Err("record_cap");
        }
        let mut visited = 0usize;
        for word in 0..len.div_ceil(64) {
            if word % 32 == 0 && expired() {
                return Err("shown_deadline");
            }
            // Clear stale negatives immediately, on abort as on success.
            self.outside.0[word] &= !changes.0[word].swap(0, Relaxed);
            let left = (len - word * 64).min(64);
            let mut todo = !self.outside.0[word] & (u64::MAX >> (64 - left));
            while todo != 0 {
                if visited % STRIDE == 0 && expired() {
                    return Err("shown_deadline");
                }
                let bit = todo.trailing_zeros();
                todo &= todo - 1;
                if !visit(word * 64 + bit as usize)? {
                    pass.outside.0[word] |= 1 << bit;
                }
                visited += 1;
            }
        }
        if expired() {
            return Err("shown_deadline");
        }
        Ok(())
    }

    // Only census-confirmed negative observations survive, including a
    // prefix stopped at a deadline. The caller must separately require
    // complete traversal for any actual sample or Prior update.
    pub(super) fn finish(
        &mut self,
        pass: Pass,
        unchanged: bool,
        scan: Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if scan == Err("stale_keep") {
            self.through = 0;
            self.possible.clear();
        } else if unchanged && matches!(scan, Ok(()) | Err("cold_deadline" | "shown_deadline")) {
            for (out, add) in self.outside.0.iter_mut().zip(pass.outside.0) {
                *out |= add;
            }
        } else {
            self.through = pass.through;
            self.possible.retain(|&id| id != 0 && id <= pass.through);
        }
        scan?;
        if !unchanged {
            return Err("allocator_race");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
