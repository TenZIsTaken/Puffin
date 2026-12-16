//! Physical checks for copying an immutable staged SRV vector.
//! The ordinary binder remains responsible for resolving and naming every
//! member. The public shape masks off BUFFER_CONFIRMED, so inspect the
//! private publication metadata before permitting reuse across recordings.

use super::{HostHeap, SINGLES, STAGED, buffer_shape, host};
use crate::descriptor::stage;
use std::sync::atomic::Ordering::Relaxed;
use windows::core::Interface;

fn valid_metadata(shape: u8, shift: u8) -> bool {
    match shape {
        1 | 2 | 4 | 5 | 6 | 7 => shift == 0,
        s if s == buffer_shape(10, true) => shift == 0,
        s if s == buffer_shape(11, true) => matches!(shift, 0 | 4 | 8 | 12),
        _ => false,
    }
}

impl HostHeap {
    pub(crate) fn shareable_srvs(&self, bound: usize, slots: &[u32]) -> bool {
        let Some(shadow) = &self.shadow else {
            return false;
        };
        let Some((_, shifts)) = &self.shifts else {
            return false;
        };
        let start = self.dynamic_base + SINGLES;
        !self.sampler
            && bound != 0
            && bound == self.heap.as_raw() as usize
            && stage::region_in(&self.heap)
            && self.dynamic == SINGLES
            && self.gpu != 0
            && self.cpu != 0
            && self.step != 0
            && shadow.step == self.step as usize
            && shadow.first == self.dynamic_base
            && shadow.cpu != 0
            && shadow._heap.as_raw() != self.heap.as_raw()
            && host().is_some()
            && slots.iter().all(|&slot| {
                let i = slot as usize;
                (start..start + STAGED).contains(&slot)
                    && shadow.get(slot).is_some()
                    && shifts
                        .shape
                        .get(i)
                        .zip(shifts.held.get(i))
                        .is_some_and(|(s, b)| valid_metadata(s.load(Relaxed), b.load(Relaxed)))
            })
    }

    /// Speculative exact-size claim. Decline below half reported headroom.
    /// An ordinary reservation can still be decrementing free after it
    /// unlocked. The locked bitset always decides actual availability.
    /// Never borrow another list's batch or report a declined optimization
    /// as a failed ordinary descriptor allocation.
    pub(crate) fn try_shared_run(&self, count: u32) -> Option<u32> {
        let mut slots = self.next.try_lock().ok()?;
        let free = self.free.load(Relaxed);
        if self.sampler
            || count == 0
            || free.checked_sub(count)? < self.dynamic / 2
            || count >= self.too_long.load(Relaxed)
        {
            return None;
        }
        let offset = slots.take(count as usize)?;
        self.free.fetch_sub(count, Relaxed);
        Some(self.dynamic_base + offset as u32)
    }
}

#[cfg(test)]
#[test]
fn shared_srv_uses_positive_buffer_proof_and_exact_shift_metadata() {
    for shape in u8::MIN..=u8::MAX {
        for shift in [0, 1, 4, 8, 12, 16, 255] {
            let expected = match shape {
                1 | 2 | 4 | 5 | 6 | 7 | 0x2a => shift == 0,
                0x2b => matches!(shift, 0 | 4 | 8 | 12),
                _ => false,
            };
            assert_eq!(valid_metadata(shape, shift), expected);
        }
    }
}
