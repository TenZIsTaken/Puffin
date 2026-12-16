//! Index shown handles by their immutable placement. The existing MIPS
//! lock protects both the records and dirty bits. The extra mutex is only
//! between scans under a shared guard. A writer never waits for it.

use super::*;
use std::sync::MutexGuard;

#[derive(Default)]
pub(crate) struct Sources(OnceLock<Mutex<Index>>);

impl Sources {
    pub(crate) fn changed(&mut self, slot: u32) {
        // This deliberately precedes the lazy compactor index. A worker
        // survey can run even when no sparse source has been requested.
        #[cfg(all(windows, feature = "replay", not(feature = "diagnostics")))]
        super::eligibility::changed(slot);
        if let Some(index) = self.0.get_mut() {
            let index = index.get_mut().unwrap_or_else(|e| e.into_inner());
            let slot = slot as usize;
            // Newly appended slots are included on the next refresh.
            if slot < index.locations.len() {
                index.dirty[slot / 64] |= 1 << (slot % 64);
            }
        }
    }

    pub(crate) fn replaced(&mut self, handle: u64) {
        if let Some((slot, _)) = parts(handle) {
            self.changed(slot);
        }
    }

    pub(super) fn get(&self, slots: &[Slot]) -> Option<MutexGuard<'_, Index>> {
        let mut index = self.0.get_or_init(Default::default).try_lock().ok()?;
        index.refresh(slots.len(), |id| {
            let Some((_, _, h)) = slots[id].record.as_ref().and_then(|r| r.shown.as_ref()) else {
                return Some(0);
            };
            // Loaded handles can be shown before the allocation completes.
            // Retry until the heap is known or the final result (dedicated
            // allocation or failure) proves this texture cannot be relocated.
            let heap = h.heap();
            if heap != 0 {
                Some(heap)
            } else if h.made().is_some() || h.unmade() {
                Some(h.heap())
            } else {
                None
            }
        });
        Some(index)
    }
}

#[derive(Default, Clone, Copy)]
struct Location {
    heap: u64,
    offset: u32,
}

#[derive(Default)]
pub(super) struct Index {
    // Numeric IDs only. This index cannot prolong a texture's lifetime.
    heaps: HashMap<u64, Vec<u32>>,
    locations: Vec<Location>,
    dirty: Vec<u64>,
    pub(super) refreshed: usize,
}

impl Index {
    fn refresh(&mut self, len: usize, mut placement: impl FnMut(usize) -> Option<u64>) {
        let start = self.locations.len();
        debug_assert!(start <= len);
        if start < len {
            self.locations.resize(len, Location::default());
            self.dirty.resize(len.div_ceil(64), 0);
            for i in start..len {
                self.dirty[i / 64] |= 1 << (i % 64);
            }
        }
        self.refreshed = 0;
        for (word, dirty) in self.dirty.iter_mut().enumerate() {
            let mut bits = std::mem::take(dirty);
            self.refreshed += bits.count_ones() as usize;
            while bits != 0 {
                let bit = bits.trailing_zeros();
                bits &= bits - 1;
                let id = word * 64 + bit as usize;
                let heap = placement(id).unwrap_or_else(|| {
                    *dirty |= 1 << bit;
                    0
                });
                let old = self.locations[id];
                if old.heap == heap {
                    continue;
                }
                if old.heap != 0 {
                    let group = self.heaps.get_mut(&old.heap).unwrap();
                    let removed = group.swap_remove(old.offset as usize);
                    debug_assert_eq!(removed as usize, id);
                    if let Some(&other) = group.get(old.offset as usize) {
                        self.locations[other as usize].offset = old.offset;
                    }
                    if group.is_empty() {
                        self.heaps.remove(&old.heap);
                    }
                }
                let offset = if heap == 0 {
                    0
                } else {
                    let group = self.heaps.entry(heap).or_default();
                    group.push(id as u32);
                    (group.len() - 1) as u32
                };
                self.locations[id] = Location { heap, offset };
            }
        }
    }

    pub(super) fn members<'a>(&'a self, sparse: &'a [u64]) -> impl Iterator<Item = (usize, u32)> + 'a {
        sparse.iter().enumerate().flat_map(|(rank, heap)| {
            self.heaps.get(heap).into_iter().flatten().map(move |&slot| (rank, slot))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_passes_visit_only_changed_slots_and_sparse_members() {
        let mut sources = Sources::default();
        let slots = 16_384;
        sources.0.get_or_init(Default::default).lock().unwrap()
            .refresh(slots, |id| Some((id / 64 + 1) as u64));
        let mut refreshed = 0;
        let mut examined = 0;
        for pass in 0..100 {
            for change in 0..32 {
                sources.changed((pass * 32 + change) as u32);
            }
            let mut index = sources.0.get().unwrap().lock().unwrap();
            index.refresh(slots, |id| Some((id / 64 + 1) as u64));
            refreshed += index.refreshed;
            examined += index.members(&[1, 8, 13, 129]).count();
        }
        assert_eq!((refreshed, examined), (3_200, 25_600));
        assert_eq!(slots * 100, 1_638_400);
    }

    #[test]
    fn sparse_lookup_tracks_changes_reused_slots_and_late_placements() {
        let mut sources = Sources::default();
        let mut slots = vec![Some(0); 65];
        let mut seed = 7u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as usize
        };
        for _ in 0..200 {
            for _ in 0..32 {
                let i = next() % slots.len();
                slots[i] = Some((next() % 11) as u64);
                sources.changed(i as u32);
            }
            let pending = next() % slots.len();
            slots[pending] = None;
            sources.changed(pending as u32);
            slots.push(Some(7));
            for pass in 0..3 {
                if pass == 1 {
                    slots[pending] = Some(9); // no change notification
                }
                let mut index = sources.0.get_or_init(Default::default).lock().unwrap();
                let mut probes = 0;
                index.refresh(slots.len(), |i| { probes += 1; slots[i] });
                if pass != 0 {
                    assert_eq!(probes, usize::from(pass == 1));
                }
                let sparse = [7, 1, 9, 11, 4];
                let mut actual: Vec<_> = index.members(&sparse).collect();
                actual.sort_unstable();
                let mut expected = Vec::new();
                for (rank, &heap) in sparse.iter().enumerate() {
                    for (i, &slot) in slots.iter().enumerate() {
                        if slot == Some(heap) {
                            expected.push((rank, i as u32));
                        }
                    }
                }
                assert_eq!(actual, expected);
                assert!(!index.heaps.contains_key(&0));
            }
        }
    }
}
