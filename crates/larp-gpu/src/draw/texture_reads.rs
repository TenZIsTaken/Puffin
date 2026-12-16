//! Remember only successful texture reads on this physical command list.
//! The ordinary texture bit remains the fast path. After a global write,
//! recover an individual bit only if its own backing has seen no write.
//! Staged slot lifetime and current descriptor checks still belong to Seen.
use crate::{descriptor::stage::Taken, host::HostList};
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};

const BUCKETS: usize = 256;
const SLOTS: usize = 512;

pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_TEXTURE_READS").as_deref() == Ok("1") && !crate::host::on_wine()
    })
}

// The pointer is only hashed. It is never dereferenced or retained.
// All views of one physical copy address the same bucket. A collision
// with a different copy causes an extra slow read. Counters saturate.
#[derive(Default)]
pub(crate) struct Writes(OnceLock<Box<[AtomicU64; BUCKETS]>>);

#[derive(Clone, Copy, Default)]
struct Receipt {
    epoch: u64,
    slot: u32,
    bucket: u8,
    valid: bool,
}

fn bucket(identity: usize) -> usize {
    ((identity as u64).wrapping_mul(0x9e3779b97f4a7c15) >> 56) as usize
}

impl Writes {
    #[inline]
    pub(crate) fn touch(&self, identity: usize) {
        if let Some(epochs) = self.0.get() {
            let _ = epochs[bucket(identity)].fetch_update(
                Ordering::Release,
                Ordering::Relaxed,
                |old| old.checked_add(1),
            );
        }
    }

    fn record(&self, slot: u32, identity: usize) -> Receipt {
        let b = bucket(identity);
        let epochs = self
            .0
            .get_or_init(|| Box::new([const { AtomicU64::new(0) }; BUCKETS]));
        let epoch = epochs[b].load(Ordering::Acquire);
        Receipt {
            slot,
            bucket: b as u8,
            epoch,
            valid: epoch != u64::MAX,
        }
    }

    fn current(&self, r: Receipt) -> bool {
        r.valid
            && self.0.get().is_some_and(|epochs| {
                epochs[usize::from(r.bucket)].load(Ordering::Acquire) == r.epoch
            })
    }
}

#[derive(Default)]
pub(super) struct Readers(Option<Box<[Receipt; SLOTS]>>, u64);

#[inline]
fn count(index: usize) {
    if crate::cardzones::draws_by_pipeline() {
        super::my_counter_shard().texture_reads[index].fetch_add(1, Ordering::Relaxed);
    }
}

impl Readers {
    pub(super) fn begin(&mut self, frame: u64) {
        // A new ordinary stage::take may update the sweep age on another
        // frame. Never let recovery stand in for that touch across presents.
        if self.1 != frame {
            self.clear();
            self.1 = frame;
        }
    }

    pub(super) fn active(&self) -> bool {
        self.0.is_some()
    }

    pub(super) fn clear(&mut self) {
        // Scope is the same (live serial, list id) as the ordinary bit.
        self.0 = None;
    }

    fn insert(&mut self, writes: &Writes, slot: u32, identity: usize) {
        let entries = self
            .0
            .get_or_insert_with(|| Box::new([Receipt::default(); SLOTS]));
        entries[slot as usize % SLOTS] = writes.record(slot, identity);
    }

    fn lookup(&self, slot: u32) -> Option<Receipt> {
        let r = self.0.as_ref()?[slot as usize % SLOTS];
        (r.valid && r.slot == slot).then_some(r)
    }

    /// Only called immediately after ordinary readable() returned
    /// Steady::Texture on the same recording thread. A named slot cannot
    /// change ownership before the reader's live scope is discarded.
    pub(super) fn remember(&mut self, list: &HostList, n: usize, taken: &Taken) {
        use windows::core::Interface;
        if !enabled() || self.1 != crate::frame::current() {
            return;
        }
        let Ok(slot) = u32::try_from(n) else { return };
        if let Some(entries) = &mut self.0 {
            let old = &mut entries[n % SLOTS];
            if old.slot == slot {
                old.valid = false;
            }
        }
        count(0);
        let Some(kept) = taken.texture() else { return };
        let side = &kept.side;
        let Some(copy) = &side.copy else { return };
        // Restrict to ordinary title textures. Preserve all special handling
        // for placements, casts, twins, alias copies and application-owned
        // textures that HostList::uses would move from a resting state.
        if !taken.is_texture()
            || crate::descriptor::stage::numbered(taken.index()) != Some(n)
            || kept.placed.is_some()
            || side.cast
            || side.alias.is_some()
            || side.twin.is_some()
            || copy.flags() & (2 | 8) != 0
            || copy.rest().is_some()
        {
            return;
        }
        self.insert(&list.texture_marks, slot, copy.texture.as_raw() as usize);
        count(1);
    }

    pub(super) fn restore(&self, list: &HostList, n: usize) -> bool {
        let Ok(slot) = u32::try_from(n) else {
            return false;
        };
        let Some(receipt) = self.lookup(slot) else {
            return false;
        };
        if self.1 != crate::frame::current() || !list.texture_marks.current(receipt) {
            count(2);
            return false;
        }
        // Preserve the ordinary shader-read boundary, including any pending
        // barrier flush and packet cut. No writer could have changed the
        // retained Named entry's read class or cleared its shader-read bits.
        list.note_gpu_commands(|| true);
        count(3);
        true
    }
}

pub(super) fn report(r: [f64; 4]) {
    tracing::info!(
        "texture reads per frame steady={:.2} retained={:.2} invalidated={:.2} restored={:.2}",
        r[0],
        r[1],
        r[2],
        r[3],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(readers: &Readers, writes: &Writes, n: u32) -> bool {
        readers.lookup(n).is_some_and(|r| writes.current(r))
    }

    #[test]
    fn same_owner_views_invalidate_together_without_global_loss() {
        let writes = Writes::default();
        let mut readers = Readers::default();
        let a = 0x1000;
        let b = 0x2000;
        assert_ne!(bucket(a), bucket(b));
        for (n, owner) in [(0, a), (1, a), (2, b)] {
            readers.insert(&writes, n, owner);
        }
        writes.touch(a);
        assert!(!hit(&readers, &writes, 0) && !hit(&readers, &writes, 1));
        assert!(hit(&readers, &writes, 2));
        readers.insert(&writes, 1, a);
        assert!(hit(&readers, &writes, 1) && !hit(&readers, &writes, 0));
        readers.clear();
        assert!(!hit(&readers, &writes, 1) && !hit(&readers, &writes, 2));
    }

    #[test]
    fn collisions_eviction_and_saturation_never_prove_a_read() {
        let writes = Writes::default();
        let mut readers = Readers::default();
        readers.insert(&writes, 0, 1);
        readers.insert(&writes, SLOTS as u32, 1);
        assert!(!hit(&readers, &writes, 0));
        writes.touch((2..10000).find(|&n| bucket(n) == bucket(1)).unwrap());
        assert!(!hit(&readers, &writes, SLOTS as u32));
        writes.0.get().unwrap()[bucket(1)].store(u64::MAX - 1, Ordering::Release);
        readers.insert(&writes, 7, 1);
        writes.touch(1);
        writes.touch(1);
        assert!(!hit(&readers, &writes, 7));
        readers.insert(&writes, 7, 1);
        assert!(!hit(&readers, &writes, 7));
    }

    #[test]
    fn sparse_history_only_recovers_prior_reads_in_the_same_frame_and_scope() {
        let writes = Writes::default();
        let mut readers = Readers::default();
        let mut truth = std::collections::HashMap::new();
        let mut rng = 0x2bc5_8832_f10d_1eedu64;
        let mut hits = 0;
        for i in 0..65536 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let n = (rng % 1536) as u32;
            let owner = 65536 + ((n % 47) as usize) * 256;
            let frame = i / 397;
            readers.begin(frame);
            if i % 397 == 0 || i % 1229 == 0 {
                if i % 1229 == 0 {
                    readers.clear();
                }
                assert!(!readers.active());
                truth.clear();
            }
            match (rng >> 26) % 8 {
                0 | 1 => {
                    writes.touch(owner);
                    truth.retain(|_, p| *p != owner);
                }
                2..=5 => {
                    readers.insert(&writes, n, owner);
                    truth.insert(n, owner);
                }
                _ if hit(&readers, &writes, n) => {
                    assert_eq!(truth.get(&n), Some(&owner));
                    hits += 1;
                }
                _ => {}
            }
        }
        assert!(hits > 100);
    }
}

#[cfg(test)]
mod device;
