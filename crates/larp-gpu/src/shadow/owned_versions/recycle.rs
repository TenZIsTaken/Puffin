//! Transfer-only captures. A detached submission owns its exact-size image
//! until staging consumes it. Neither producers nor returns take the mirror
//! lock or wait for a producer. The observation Store remains independent.

use super::plan::{LIMIT, Reject, SLOTS};
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

const IDLE: usize = 8 << 20;

// Bytes and slots change together, including on a concurrent return which
// cannot lock the spare queue. Neither half can overflow its 32-bit field.
const _: () = assert!(LIMIT <= u32::MAX as usize && SLOTS <= u32::MAX as usize);

fn charge(len: usize) -> u64 {
    (1u64 << 32) | len as u64
}

fn usage(count: u64) -> (usize, usize) {
    (count as u32 as usize, (count >> 32) as usize)
}

#[derive(Default)]
struct Idle {
    entries: VecDeque<Vec<u8>>,
    bytes: usize,
    high: usize,
    high_slots: usize,
    reuses: u64,
    trims: u64,
}

struct Shared {
    limit: usize,
    slots: usize,
    // New charges only under idle. Drops can only decrease this total.
    charged: AtomicU64,
    idle: Mutex<Idle>,
    fresh: AtomicU64,
}

pub(super) struct Pool<T> {
    shared: Arc<Shared>,
    marker: PhantomData<fn(&Arc<T>)>,
}

/// Always initialized, including after recycling. Every successful admission
/// must overwrite the whole image (or zero on a fault) before use. The caller
/// receives slice access only, because resizing would change its charge.
pub(super) struct Bytes(Vec<u8>);

impl Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl DerefMut for Bytes {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

pub(super) struct Scratch<T> {
    pub(super) data: Bytes,
    key: Weak<T>,
    size: usize,
    shared: Arc<Shared>,
}

impl<T> Scratch<T> {
    pub(super) fn matches(&self, key: &Arc<T>) -> bool {
        std::ptr::eq(self.key.as_ptr(), Arc::as_ptr(key))
    }

    /// Transfer the complete captured image into its private cache slot.
    /// An equally sized old image may take over this scratch reservation.
    /// A donated slot stays conservatively charged until the scratch drops.
    pub(super) fn exchange(&mut self, old: Vec<u8>) -> Vec<u8> {
        self.key = Weak::new();
        let incoming = std::mem::take(&mut self.data.0);
        if old.len() == self.size && old.capacity() == self.size {
            self.data.0 = old;
        }
        incoming
    }
}

impl<T> Drop for Scratch<T> {
    fn drop(&mut self) {
        let data = std::mem::take(&mut self.data.0);
        let size = self.size;
        // Never wait for the producer while holding the submission lock.
        // The metadata allocation is bounded by the charged slot count.
        if data.len() == size
            && data.capacity() == size
            && size <= IDLE
            && let Ok(mut idle) = self.shared.idle.try_lock()
            && idle.bytes <= IDLE - size
            && idle.entries.try_reserve(1).is_ok()
        {
            idle.bytes += size;
            idle.entries.push_back(data);
            return;
        }
        drop(data);
        self.shared.charged.fetch_sub(charge(size), Relaxed);
    }
}

impl<T> Pool<T> {
    pub(super) fn new(limit: usize, slots: usize) -> Self {
        Self {
            shared: Arc::new(Shared {
                limit: limit.min(LIMIT),
                slots: slots.min(SLOTS),
                charged: AtomicU64::new(0),
                idle: Mutex::default(),
                fresh: AtomicU64::new(0),
            }),
            marker: PhantomData,
        }
    }

    /// Active charged bytes/slots, idle bytes/slots, peak combined charged
    /// bytes/slots, spare hits, successful fresh allocations, pressure trims.
    pub(super) fn usage(&self) -> [u64; 9] {
        let idle = self.shared.idle.lock().unwrap_or_else(|e| e.into_inner());
        let (bytes, slots) = usage(self.shared.charged.load(Relaxed));
        [
            (bytes - idle.bytes) as u64,
            (slots - idle.entries.len()) as u64,
            idle.bytes as u64,
            idle.entries.len() as u64,
            idle.high as u64,
            idle.high_slots as u64,
            idle.reuses,
            self.shared.fresh.load(Relaxed),
            idle.trims,
        ]
    }

    /// A miss falls back to the pre-reserved full upload. No cache access,
    /// title read, vector initialization or GPU allocation under idle.
    pub(super) fn admit(&self, key: &Arc<T>, size: usize) -> Result<Scratch<T>, Reject> {
        let shared = &self.shared;
        if size == 0 || size > shared.limit || shared.slots == 0 {
            return Err(Reject::Budget);
        }
        let mut idle = shared.idle.try_lock().map_err(|_| Reject::Busy)?;
        let captured = |data| Scratch {
            data: Bytes(data),
            key: Arc::downgrade(key),
            size,
            shared: shared.clone(),
        };
        if let Some(i) = idle.entries.iter().rposition(|v| v.len() == size) {
            let data = idle.entries.remove(i).ok_or(Reject::Busy)?;
            idle.bytes -= size;
            idle.reuses = idle.reuses.saturating_add(1);
            drop(idle);
            return Ok(captured(data));
        }
        let (bytes, slots) = usage(shared.charged.load(Relaxed));
        if bytes - idle.bytes > shared.limit - size || slots - idle.entries.len() >= shared.slots {
            return Err(Reject::Budget);
        }
        loop {
            let (bytes, slots) = usage(shared.charged.load(Relaxed));
            if bytes <= shared.limit - size && slots < shared.slots {
                break;
            }
            let spare = idle.entries.pop_front().ok_or(Reject::Budget)?;
            let len = spare.len();
            idle.bytes -= len;
            idle.trims = idle.trims.saturating_add(1);
            drop(spare);
            shared.charged.fetch_sub(charge(len), Relaxed);
        }
        let extra = charge(size);
        let now = shared.charged.fetch_add(extra, Relaxed) + extra;
        let (bytes, slots) = usage(now);
        idle.high = idle.high.max(bytes);
        idle.high_slots = idle.high_slots.max(slots);
        drop(idle);
        // Install the reservation in the drop guard before fallible work.
        let mut image = captured(Vec::new());
        let data = &mut image.data.0;
        data.try_reserve_exact(size)
            .map_err(|_| Reject::Allocation)?;
        if data.capacity() != size {
            return Err(Reject::Budget);
        }
        data.resize(size, 0);
        shared.fresh.fetch_add(1, Relaxed);
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_scratch_is_immutable_and_counted_across_other_producers() {
        let key = Arc::new(12);
        let pool = Pool::new(192, 2);
        let mut detached = pool.admit(&key, 96).unwrap();
        detached.data.fill(5);
        let mut spare = pool.admit(&key, 64).unwrap();
        spare.data.fill(8);
        let pointer = spare.data.as_ptr();
        assert!(matches!(pool.admit(&key, 1), Err(Reject::Budget)));
        drop(spare);
        assert_eq!(pool.usage(), [96, 1, 64, 1, 160, 2, 0, 2, 0]);
        // An impossible request must not trim the useful spare.
        assert!(matches!(pool.admit(&key, 97), Err(Reject::Budget)));
        let other = Arc::new(12);
        let mut next = pool.admit(&other, 64).unwrap();
        assert!(next.matches(&other) && !next.matches(&key));
        assert_eq!(next.data.as_ptr(), pointer);
        assert_eq!(&next.data[..], &[8; 64]);
        next.data.fill(2);
        drop(next);
        let latest = pool.admit(&key, 96).unwrap();
        assert_eq!(pool.usage(), [192, 2, 0, 0, 192, 2, 1, 3, 1]);
        assert_eq!(&detached.data[..], &[5; 96]);
        drop((latest, detached));
        assert_eq!(pool.usage(), [0, 0, 192, 2, 192, 2, 1, 3, 1]);
        assert_eq!(Arc::strong_count(&key), 1);
        assert_eq!(Arc::weak_count(&key), 0);
    }

    #[test]
    fn contended_drop_releases_the_charge_without_waiting_for_the_pool() {
        let key = Arc::new(0);
        let pool = Pool::new(32, 1);
        let image = pool.admit(&key, 32).unwrap();
        let guard = pool.shared.idle.lock().unwrap();
        assert!(matches!(pool.admit(&key, 32), Err(Reject::Busy)));
        std::thread::spawn(move || drop(image)).join().unwrap();
        drop(guard);
        assert_eq!(pool.usage(), [0, 0, 0, 0, 32, 1, 0, 1, 0]);
        drop(pool.admit(&key, 32).unwrap());
        assert_eq!(pool.usage(), [0, 0, 32, 1, 32, 1, 0, 2, 0]);
    }

    #[test]
    fn stale_suffix_never_crosses_a_size_change_and_bad_requests_are_inert() {
        let key = Arc::new(());
        let pool = Pool::new(512, 1);
        let mut old = pool.admit(&key, 100).unwrap();
        old.data.fill(0xff);
        drop(old);
        for n in [0, 513, usize::MAX] {
            assert!(matches!(pool.admit(&key, n), Err(Reject::Budget)));
        }
        assert_eq!(pool.usage(), [0, 0, 100, 1, 100, 1, 0, 1, 0]);
        let new = pool.admit(&key, 99).unwrap();
        assert_eq!(&new.data[..], &[0; 99]);
        assert_eq!(pool.usage(), [99, 1, 0, 0, 100, 1, 0, 2, 1]);
        assert!(matches!(
            Pool::new(512, 0).admit(&key, 99),
            Err(Reject::Budget)
        ));
    }
}
