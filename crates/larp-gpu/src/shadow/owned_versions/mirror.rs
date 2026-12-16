//! CPU image of a private, submission-ordered GPU copy arena.
//!
//! Cache state is speculative until the caller has enqueued every patch and
//! full mirror-to-object copy in order. On abandonment clear the entire cache
//! under the same submission lock. An ordinary full upload which bypasses
//! this cache leaves the private arena untouched. Never infer anything about
//! current destination contents from a hit, even when patches is empty.

use super::plan::{LIMIT, Plan, QUANTUM, SLOTS};
use super::recycle::Scratch;
use std::ops::Range;
use std::sync::{Arc, Weak};

const MIN_BYTES: usize = 64 << 10;
// A cold admission should not displace an entire collection of smaller
// images. Under heavier fragmentation the existing full-upload path wins.
const MAX_VICTIMS: usize = 4;

pub(crate) struct Placement {
    pub offset: u64,
    /// Half-open image-relative byte ranges. Padding is never read or sent.
    pub patches: Vec<Range<usize>>,
}

struct Entry<T> {
    key: Weak<T>,
    offset: usize,
    image: Vec<u8>,
    last: u64,
    reused: bool,
}

impl<T> Entry<T> {
    fn end(&self) -> usize {
        self.offset + self.image.len().next_multiple_of(QUANTUM)
    }

    fn protected(&self, batch: u64) -> bool {
        // Only a second exact-size use earns protection. Give large recurrent
        // images extra time to survive an intervening batch of cold requests.
        let grace = if self.image.len() >= 1 << 20 { 4 } else { 2 };
        self.last == batch || (self.reused && batch - self.last <= grace)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Loss {
    recurrent: usize,
    count: usize,
    bytes: usize,
    newest: u64,
}

impl Loss {
    fn add<T>(mut self, entry: &Entry<T>) -> Self {
        self.recurrent += usize::from(entry.reused);
        self.count += 1;
        self.bytes += entry.image.len();
        self.newest = self.newest.max(entry.last);
        self
    }
}

struct Room {
    offset: usize,
    victims: Range<usize>,
    // A resized identity must leave even if its replacement goes elsewhere.
    // A free gap can also require one eviction solely for the metadata limit.
    extra: Option<usize>,
}

pub(crate) struct Cache<T> {
    limit: usize,
    slots: usize,
    batch: u64,
    active: bool,
    evictions: u64,
    // Sorted disjoint 4 KiB-rounded extents. CPU capacities fit individually
    // inside their extents, so both total memory budgets hold independently.
    entries: Vec<Entry<T>>,
}

impl<T> Cache<T> {
    pub(crate) fn new(limit: usize, slots: usize) -> Self {
        Self {
            limit: limit.min(LIMIT) / QUANTUM * QUANTUM,
            slots: slots.min(SLOTS),
            batch: 0,
            active: false,
            evictions: 0,
            entries: Vec::new(),
        }
    }

    /// Only after the preceding submission's full copies are ordered before
    /// this batch's patches on the same queue, or after abandoning via clear.
    pub(crate) fn begin(&mut self) {
        let Some(next) = self.batch.checked_add(1) else {
            // Fail closed forever rather than aliasing a generation.
            self.clear();
            return;
        };
        self.batch = next;
        self.active = true;
        // The old queue commands use the private arena independently of the
        // key. Reap expired identities only at a batch boundary.
        self.entries.retain(|e| e.key.strong_count() != 0);
    }

    pub(crate) fn clear(&mut self) {
        self.active = false;
        self.entries.clear();
    }

    /// Exact image bytes, CPU vector capacities, occupied slots, cumulative
    /// forced evictions (including resize, excluding expired keys and clear).
    pub(crate) fn usage(&self) -> [u64; 4] {
        [
            self.entries.iter().map(|e| e.image.len() as u64).sum(),
            self.entries.iter().map(|e| e.image.capacity() as u64).sum(),
            self.entries.len() as u64,
            self.evictions,
        ]
    }

    /// On success the capture is consumed. Stage from the returned resident
    /// slice before the next adoption. A refusal leaves the snapshot intact
    /// for a full ordinary upload. The destination always receives all bytes.
    pub(super) fn adopt<'a>(
        &'a mut self,
        key: &Arc<T>,
        capture: &mut Scratch<T>,
    ) -> Option<(Placement, &'a [u8])> {
        let len = capture.data.len();
        if !self.active
            || self.slots == 0
            || !(MIN_BYTES..=self.limit).contains(&len)
            || !capture.matches(key)
        {
            return None;
        }
        let same = self
            .entries
            .iter()
            .position(|e| std::ptr::eq(e.key.as_ptr(), Arc::as_ptr(key)));
        let mut patches = Vec::new();
        if let Some(i) = same {
            let e = &self.entries[i];
            if e.last == self.batch {
                return None;
            }
            if e.image.len() == len {
                let plan = Plan::compare(&e.image, &capture.data)?;
                patches.try_reserve_exact(plan.spans().count()).ok()?;
                for (a, b) in plan.spans() {
                    patches.push(a..b);
                }
                // Swap even on an exact match. The previous image is still
                // initialized and ready for the next complete producer read.
                let e = &mut self.entries[i];
                let prior = std::mem::take(&mut e.image);
                e.image = capture.exchange(prior);
                e.last = self.batch;
                e.reused = true;
                return Some((
                    Placement {
                        offset: e.offset as u64,
                        patches,
                    },
                    &e.image,
                ));
            }
        }

        let width = len.next_multiple_of(QUANTUM);
        let room = self.room(width, same)?;
        patches.try_reserve_exact(1).ok()?;
        patches.push(0..len);
        if self.entries.capacity() < self.slots {
            self.entries
                .try_reserve_exact(self.slots - self.entries.len())
                .ok()?;
        }
        // No fallible work after changing the baseline. A new slot simply
        // inherits the exact-size vector already allocated by the producer.
        let image = capture.exchange(self.vacate(&room, len));
        let i = self.entries.partition_point(|e| e.offset < room.offset);
        self.entries.insert(
            i,
            Entry {
                key: Arc::downgrade(key),
                offset: room.offset,
                image,
                last: self.batch,
                reused: false,
            },
        );
        Some((
            Placement {
                offset: room.offset as u64,
                patches,
            },
            &self.entries[i].image,
        ))
    }

    /// Try each possible left edge of a hole, then at most four adjacent
    /// victims. Never move a surviving entry, even between batches.
    fn room(&self, width: usize, resize: Option<usize>) -> Option<Room> {
        let entries = &self.entries;
        let n = entries.len();
        let extra = if resize.is_some() || n < self.slots {
            resize
        } else {
            // No free metadata slot. A disjoint victim is only needed when
            // the requested bytes already fit inside a free gap.
            Some(
                entries
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| !e.protected(self.batch))
                    .min_by_key(|(_, e)| Loss::default().add(e))?
                    .0,
            )
        };
        let mut best = None;
        for left in 0..=n {
            let offset = if left == 0 {
                0
            } else {
                entries[left - 1].end()
            };
            if offset + width > self.limit {
                break;
            }
            let mut loss = Loss::default();
            for right in left..=n.min(left + MAX_VICTIMS) {
                let end = entries.get(right).map_or(self.limit, |e| e.offset);
                if offset + width <= end {
                    let victims = left..right;
                    let extra = if victims.is_empty() {
                        extra
                    } else {
                        resize.filter(|i| !victims.contains(i))
                    };
                    if let Some(i) = extra {
                        loss = loss.add(&entries[i]);
                    }
                    if loss.count <= MAX_VICTIMS {
                        let score = (loss, end - offset, offset);
                        let room = Room {
                            offset,
                            victims,
                            extra,
                        };
                        if best.as_ref().is_none_or(|(prior, _)| score < *prior) {
                            best = Some((score, room));
                        }
                    }
                    break;
                }
                let Some(e) = entries.get(right) else { break };
                // Even a resize can never replace a range used this batch.
                if e.last == self.batch || (resize != Some(right) && e.protected(self.batch)) {
                    break;
                }
                loss = loss.add(e);
            }
        }
        best.map(|(_, room)| room)
    }

    fn vacate(&mut self, room: &Room, len: usize) -> Vec<u8> {
        let mut image = Vec::new();
        let removed = room.victims.len();
        let mut recycle = |e: Entry<T>| {
            if image.is_empty() && e.image.len() == len {
                image = e.image;
            }
        };
        for e in self.entries.drain(room.victims.clone()) {
            recycle(e);
        }
        if let Some(i) = room.extra {
            let i = if i < room.victims.start {
                i
            } else {
                i - removed
            };
            recycle(self.entries.remove(i));
        }
        let count = removed + usize::from(room.extra.is_some());
        self.evictions = self.evictions.saturating_add(count as u64);
        image
    }
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
