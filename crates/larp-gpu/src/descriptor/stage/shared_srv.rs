//! Physical publication generations for immutable promoted SRVs.
//!
//! A generation does not confer ownership. The draw must first name this
//! exact staged slot for its own live recording, including all readability
//! and synchronization work. No generation is derived from MOVED or SEQ.

use super::{Live, View, heap};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("LARP_SHARED_SRV_BUNDLES").as_deref() == Ok("1")
            && !crate::host::on_wine()
            && crate::host::late()
    })
}

// Only the physical slot owner writes. A fresh staged descriptor first
// acquires a free slot, finishes both copies and metadata, then publishes
// before the table entry, map or frame owner can yield it to readers.
// Retirement waits for all older Live records before overwriting anything.
// Even numbers are vacant, odd are visible, MAX is permanently disabled.
// Any second publication without an intervening retirement fails closed.
#[derive(Default)]
struct Version(AtomicU32);

impl Version {
    fn publish(&self, eligible: bool) {
        let old = self.0.load(Ordering::Relaxed);
        let next = if old & 1 != 0 {
            u32::MAX
        } else if eligible {
            old.saturating_add(1)
        } else {
            old
        };
        self.0.store(next, Ordering::Release);
    }

    fn get(&self) -> Option<u32> {
        let word = self.0.load(Ordering::Acquire);
        (word & 1 != 0 && word != u32::MAX).then_some(word)
    }

    fn retire(&self) {
        let old = self.0.load(Ordering::Relaxed);
        self.0.store(old.saturating_add(old & 1), Ordering::Release);
    }
}

pub(super) struct Versions(Vec<Version>);

impl Versions {
    pub(super) fn new(slots: u32) -> Option<Self> {
        if !enabled() {
            return None;
        }
        let mut words = Vec::new();
        words.try_reserve_exact(slots as usize).ok()?;
        words.resize_with(slots as usize, Version::default);
        Some(Self(words))
    }

    pub(super) fn publish(&self, slot: u32, view: &View, backed: bool) {
        if let Some(version) = self.0.get(slot as usize) {
            version.publish(backed && matches!(view, View::Shader(..) | View::Placed(false, ..)));
        }
    }

    pub(super) fn retire(&self, slot: u32) {
        if let Some(version) = self.0.get(slot as usize) {
            version.retire();
        }
    }
}

/// Return physical slot and generation in one word. The caller checks
/// region_in on the actual bound heap and Seen::named at this same n.
#[inline]
pub(crate) fn stamp(index: u32, n: usize, live: &Live) -> Option<u64> {
    let heap = heap()?;
    if live.serial() == 0 || index.checked_sub(heap.base)? as usize != n {
        return None;
    }
    let generation = heap.shared_srv.as_ref()?.0.get(n)?.get()?;
    Some(u64::from(index) | u64::from(generation) << 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_srv_generation_never_wraps_or_republishes_a_stale_value() {
        let v = Version::default();
        assert_eq!(v.get(), None);
        v.publish(true);
        let first = v.get().unwrap();
        v.retire();
        assert_eq!(v.get(), None);
        v.publish(false);
        assert_eq!(v.get(), None);
        v.retire();
        v.publish(true);
        assert_ne!(first, v.get().unwrap());
        v.publish(true);
        assert_eq!(v.get(), None);
        let v = Version(AtomicU32::new(u32::MAX - 3));
        v.publish(true);
        assert_eq!(v.get(), Some(u32::MAX - 2));
        for _ in 0..4 {
            v.retire();
            v.publish(true);
            assert_eq!(v.get(), None);
        }
    }

    #[test]
    fn shared_srv_never_stamps_an_unbacked_or_non_srv_slot() {
        let versions = Versions(vec![Version::default(), Version::default()]);
        let publisher = |view, backed| {
            versions.publish(0, &view, backed);
            let version = versions.0[0].get();
            versions.retire(0);
            version
        };
        assert!(publisher(View::Shader(1, None), true).is_some());
        assert!(publisher(View::Shader(0, None), false).is_none());
        assert!(publisher(View::Unordered(1, 0, None), true).is_none());
        assert!(publisher(View::Constant(64, 256), true).is_none());
        assert!(publisher(View::Placed(true, [0; 14], [0; 16]), true).is_none());
        assert!(publisher(View::Placed(false, [0; 14], [0; 16]), true).is_some());
        assert!(versions.0[1].get().is_none());
    }
}
