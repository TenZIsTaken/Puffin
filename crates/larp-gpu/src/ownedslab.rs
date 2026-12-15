//! Host copies of memory the GPU owns outside the title's alias pool
//! (`crate::shadow`'s owned copies), placed in heaps shared by many.
//!
//! Each such copy was a committed buffer of its own. Making one is a call
//! into the kernel, 1 to 3 ms on an RTX 5060, on the title's render thread
//! that binds the view asking for it. A frame reset made about 210 of them
//! in one frame (190 to 370 ms of the reset's stall), and the world's entry
//! 2,320 (640 ms). Placing a buffer in a heap made already takes
//! microseconds.
//!
//! Each class places copies at the next free offset of its last heap. A
//! range is never placed twice. A heap is zeroed when it is made, so a copy
//! starts with zeroed bytes, as a committed buffer did. When a copy does not
//! fit, a new heap is made and the last one is let go here: each placed copy
//! holds its heap (`crate::poolheap::hold`), so a heap goes with the last
//! copy in it, after the card is done with that copy. A copy larger than
//! [`LARGEST`] is committed as before, and so is one whose heap or placement
//! the host refuses.
//!
//! **What heaps keep.** A copy that lives on keeps its whole heap, with the
//! ranges of copies gone before it. So the bytes of the copies alive
//! (`Counts::live`) and of the heaps they keep (`Counts::kept`) are
//! counted, and a heap is made only while the heaps kept, with it, stay
//! within twice the copies alive and [`SLACK`] ([`may_grow`]). Past that a
//! copy is committed on its own until copies are let go. So the heaps
//! kept never pass twice the most bytes of copies alive at once, the slack
//! and the heaps being filled. Owned memory and uploaded buffer objects
//! retire independently. Keeping them in separate heaps lets a burst of
//! uploads retire without an unrelated owned buffer pinning each heap.
//! On native Windows, small objects with a guaranteed full first upload
//! prefer recyclable card heaps (`crate::heaps::uploaded_object`).

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};

use windows::Win32::Graphics::Direct3D12::{
    D3D12_HEAP_DESC, D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, ID3D12Heap,
};

/// An infrequently used copy can pin a whole heap. On a unified-memory
/// Mac, optionally trade more heap creations for fewer bytes pinned.
const HEAP: u64 = 16 << 20;
const SMALL_HEAP: u64 = 4 << 20;
/// Keep the same buffers eligible for placement at either heap size.
const LARGEST: u64 = 1 << 20;
/// A buffer's placement alignment.
const ALIGN: u64 = 1 << 16;
/// What the heaps kept may hold past twice the copies alive.
const SLACK: u64 = 64 << 20;

static CAPACITY: LazyLock<u64> = LazyLock::new(|| {
    if larp_core::host::on_macos() && std::env::var("LARP_MACOS_SMALL_SLABS").as_deref() == Ok("1") {
        tracing::info!("Mac buffer copies: 4 MiB slab heaps");
        SMALL_HEAP
    } else {
        HEAP
    }
});

/// The bytes of copies placed and alive, and of the heaps that hold them
/// (with the one placed in now).
#[derive(Default)]
struct Counts {
    live: AtomicU64,
    kept: AtomicU64,
}

static COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};
static UPLOAD_COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};

impl Counts {
    fn usage(&self) -> [u64; 2] {
        [self.live.load(Relaxed), self.kept.load(Relaxed)]
    }
}

/// A heap's share of `Counts::kept`, given back when the last copy in it
/// and the heap's turn as the one placed in are over.
struct Book {
    counts: &'static Counts,
    capacity: u64,
}

impl Drop for Book {
    fn drop(&mut self) {
        self.counts.kept.fetch_sub(self.capacity, Relaxed);
    }
}

/// A copy's place: kept with the copy, it counts the copy's bytes as alive
/// and its heap as kept until the copy is let go.
pub(crate) struct Placed {
    book: Arc<Book>,
    bytes: u64,
}

impl Drop for Placed {
    fn drop(&mut self) {
        self.book.counts.live.fetch_sub(self.bytes, Relaxed);
    }
}

/// Where in a heap whose next free offset is `next` a buffer of `size`
/// bytes goes (the offset, and the next free one after it); `None` if it
/// does not fit.
fn fit(next: u64, size: u64, capacity: u64) -> Option<(u64, u64)> {
    let at = next.checked_next_multiple_of(ALIGN)?;
    let end = at.checked_add(size.checked_next_multiple_of(ALIGN)?)?;
    (end <= capacity).then_some((at, end))
}

/// Whether one more heap may be made for a copy of `size` bytes, with
/// `live` bytes of copies alive and `kept` bytes of heaps kept.
fn may_grow(live: u64, kept: u64, size: u64, capacity: u64) -> bool {
    kept.saturating_add(capacity)
        <= live
            .saturating_add(size)
            .saturating_mul(2)
            .saturating_add(SLACK)
}

/// The heap placed in now, and its next free offset.
struct Now<H> {
    heap: H,
    next: u64,
    /// Live in this class just before this heap opened.
    live_before: u64,
    book: Arc<Book>,
}

struct Frontier<H> {
    counts: &'static Counts,
    now: Option<Now<H>>,
}

/// One lock and growth budget for both kinds of device-local buffer.
/// The separate CPU-visible heap family needs just one frontier.
struct Slabs<H> {
    capacity: u64,
    primary: Frontier<H>,
    uploads: Option<Frontier<H>>,
}

#[derive(Clone, Copy)]
enum Kind {
    Primary,
    Upload,
}

/// Adapted from VODKA #1644 (larpcity/larp #6276, VictoryX-dev/Revive #110).
/// The old heap may call into the driver on final release, even if growth failed.
struct Placing<H> {
    placed: Option<(H, u64, Placed)>,
    gone: Option<H>,
    idle: Option<H>,
}

impl<H: Clone> Slabs<H> {
    fn new(counts: &'static Counts, capacity: u64) -> Self {
        Self { capacity, primary: Frontier { counts, now: None }, uploads: None }
    }

    fn device(owned: &'static Counts, uploaded: &'static Counts, capacity: u64) -> Self {
        Self {
            uploads: Some(Frontier { counts: uploaded, now: None }),
            ..Self::new(owned, capacity)
        }
    }

    #[cfg(test)]
    fn place(&mut self, size: u64, make: impl FnOnce(u64) -> Option<H>) -> Option<(H, u64, Placed)> {
        self.place_with_gone(Kind::Primary, size, make).placed
    }

    /// A heap and an offset in it, never placed before, for a buffer of
    /// `size` bytes, made by `make` if the last does not hold it; `None`
    /// for a copy to commit on its own.
    fn place_with_gone(&mut self, kind: Kind, size: u64, make: impl FnOnce(u64) -> Option<H>) -> Placing<H> {
        let mut out = Placing { placed: None, gone: None, idle: None };
        if size == 0 || size > LARGEST {
            return out;
        }
        let bytes = size.next_multiple_of(ALIGN);
        let (front, other) = match kind {
            Kind::Primary => (&mut self.primary, self.uploads.as_mut()),
            Kind::Upload => {
                let Some(uploads) = self.uploads.as_mut() else { return out };
                (uploads, Some(&mut self.primary))
            }
        };
        let counts = front.counts;
        if let Some(n) = front.now.as_mut()
            && let Some((at, end)) = fit(n.next, bytes, n.book.capacity)
        {
            n.next = end;
            counts.live.fetch_add(bytes, Relaxed);
            let placed = Placed {
                book: n.book.clone(),
                bytes,
            };
            out.placed = Some((n.heap.clone(), at, placed));
            return out;
        }
        // Release the book before checking the budget. The last placed
        // copy, if any, still keeps its share of the accounting alive.
        let previous = front.now.as_ref().map(|n| (n.live_before, n.book.capacity));
        out.gone = front.now.take().map(|n| n.heap);
        let [live, kept] = counts.usage();
        let [other_live, other_kept] = other.as_ref().map_or([0; 2], |o| o.counts.usage());
        // Start small so two lightly used classes don't pin two full heaps.
        // Complete the first 16 MiB in two steps (4 + 12), keeping the
        // usual bulk path for dense loads. Once holes in a class
        // exceed both the slack and a quarter of live bytes, smaller heaps
        // bound what each isolated survivor can pin in future allocations.
        let holes = kept.saturating_sub(live);
        // A dense burst should quickly return to bulk growth even when
        // older slabs are sparse. Older retirements only lower this estimate.
        let dense = previous.is_some_and(|(before, cap)| live.saturating_sub(before) >= cap * 3 / 4);
        let mut capacity = if other.is_none() || self.capacity != HEAP {
            self.capacity
        } else if (out.gone.is_none() && kept == 0) || (!dense && holes > SLACK.max(live / 4)) {
            SMALL_HEAP
        } else if kept == SMALL_HEAP {
            HEAP - SMALL_HEAP
        } else {
            HEAP
        };
        let allowed = |cap, other_bytes| may_grow(live + other_live, kept + other_bytes, bytes, cap);
        let mut other_bytes = other_kept;
        if !allowed(capacity, other_bytes) && let Some(other) = other {
            // A dormant class must not force one committed allocation per
            // copy. Retire only a frontier with no placements, releasing the
            // actual driver object outside the lock. Never reopen its ranges.
            if other.now.as_ref().is_some_and(|n| Arc::strong_count(&n.book) == 1) {
                out.idle = other.now.take().map(|n| n.heap);
                other_bytes = other.counts.kept.load(Relaxed);
            }
            if !allowed(capacity, other_bytes) {
                capacity = capacity.min(SMALL_HEAP);
            }
        }
        if !allowed(capacity, other_bytes) {
            return out;
        }
        let Some((at, end)) = fit(0, bytes, capacity) else { return out };
        let Some(heap) = make(capacity) else { return out };
        counts.kept.fetch_add(capacity, Relaxed);
        let book = Arc::new(Book { counts, capacity });
        counts.live.fetch_add(bytes, Relaxed);
        let placed = Placed {
            book: book.clone(),
            bytes,
        };
        front.now = Some(Now {
            heap: heap.clone(),
            next: end,
            live_before: live,
            book,
        });
        out.placed = Some((heap, at, placed));
        out
    }
}

// The two heap types have different budgets and mapping requirements.
// Do not let system memory occupancy prevent a VRAM allocation or vice
// versa. A slab never reuses a range, so a partial copy still starts zeroed.
static SHARED_COUNTS: Counts = Counts {
    live: AtomicU64::new(0),
    kept: AtomicU64::new(0),
};
static SLABS: LazyLock<Mutex<Slabs<ID3D12Heap>>> = LazyLock::new(|| Mutex::new(Slabs::device(&COUNTS, &UPLOAD_COUNTS, *CAPACITY)));
static SHARED: LazyLock<Mutex<Slabs<ID3D12Heap>>> = LazyLock::new(|| Mutex::new(Slabs::new(&SHARED_COUNTS, *CAPACITY)));

/// Logical bytes of live placed copies and the slab capacity they retain.
/// Other references (e.g. descriptors) may outlive this accounting.
pub(crate) fn usage() -> [[u64; 2]; 2] {
    let [[live, kept], [upload_live, upload_kept], shared] = class_usage();
    [[live + upload_live, kept + upload_kept], shared]
}

/// Live placed bytes and retained capacity for owned, uploaded and shared copies.
pub(crate) fn class_usage() -> [[u64; 2]; 3] {
    [&COUNTS, &UPLOAD_COUNTS, &SHARED_COUNTS].map(Counts::usage)
}

/// Owned-copy slab placement defaults on (VGLALALA, vodka#1634).
fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    crate::perf_flags::env_bool(&ON, "LARP_COPY_SLAB", "owned-copy slab heaps")
}

/// A fresh range for an owned copy, or None to commit on its own.
pub(crate) fn place(size: u64) -> Option<(ID3D12Heap, u64, Placed)> {
    place_kind(&SLABS, Kind::Primary, size, enabled(), |capacity| make(false, capacity))
}

fn place_kind<H: Clone>(
    slabs: &Mutex<Slabs<H>>,
    kind: Kind,
    size: u64,
    enabled: bool,
    make: impl FnOnce(u64) -> Option<H>,
) -> Option<(H, u64, Placed)> {
    if !enabled {
        return None;
    }
    let out = slabs.lock().unwrap_or_else(|e| e.into_inner()).place_with_gone(kind, size, make);
    drop((out.gone, out.idle));
    out.placed
}

fn shadow_enabled(size: u64) -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    size != 0 && size <= LARGEST && crate::perf_flags::env_bool(&ON, "LARP_SHADOW_SLABS", "pool small shadow buffers")
}

/// Only eligible for full first uploads, never shared, owned or readback
/// copies. A true flag means the last tile may contain a previous object's
/// bytes, so the first upload must clear any padding beyond the title data.
pub(crate) fn upload_buffer(size: u64) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, bool)> {
    if !shadow_enabled(size) || !enabled() || larp_core::host::on_wine() {
        return None;
    }
    let (buffer, recycled) = crate::heaps::uploaded_object(&crate::host::host()?.device, size)?;
    crate::host::note_buffer("unordered access", &buffer, size);
    Some((buffer, recycled))
}

/// Adapted from larpcity/larp#5400. Retain the heap on the resource
/// itself before publishing it, including when it is a staging buffer
/// whose lifetime can extend past the shadow's.
pub(crate) fn shadow_buffer(size: u64, shared: bool) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, Placed)> {
    if !shadow_enabled(size) {
        return None;
    }
    let (heap, offset, placed) = if shared {
        place_kind(&SHARED, Kind::Primary, size, true, |capacity| make(true, capacity))?
    } else {
        place_kind(&SLABS, Kind::Upload, size, enabled(), |capacity| make(false, capacity))?
    };
    let buffer = crate::host::host()?.uav_buffer_from(&heap, offset, size)?;
    if !crate::poolheap::hold(&buffer, &heap) {
        return None;
    }
    crate::host::note_buffer(if shared { "shared" } else { "unordered access" }, &buffer, size);
    Some((buffer, placed))
}

fn properties(shared: bool) -> D3D12_HEAP_PROPERTIES {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_CPU_PAGE_PROPERTY_WRITE_BACK, D3D12_HEAP_TYPE_CUSTOM, D3D12_MEMORY_POOL_L0,
    };
    if shared {
        D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        }
    } else {
        D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() }
    }
}

static DEVICE_GROWS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn device_grows() -> u64 {
    DEVICE_GROWS.load(Relaxed)
}

fn make(shared: bool, capacity: u64) -> Option<ID3D12Heap> {
    let host = crate::host::host()?;
    let desc = D3D12_HEAP_DESC {
        SizeInBytes: capacity,
        Properties: properties(shared),
        Alignment: 0,
        Flags: D3D12_HEAP_FLAG_ALLOW_ONLY_BUFFERS,
    };
    let mut heap: Option<ID3D12Heap> = None;
    // SAFETY: plain creation.
    let made = unsafe { host.device.CreateHeap(&desc, &mut heap) };
    let Some(heap) = made.as_ref().ok().and(heap) else {
        static SAID: [std::sync::Once; 2] = [const { std::sync::Once::new() }; 2];
        SAID[usize::from(shared)].call_once(|| {
            tracing::warn!(error = ?made.err(), shared, "host copies: no heap to place them in: each is made on its own (said once)")
        });
        return None;
    };
    if !shared {
        DEVICE_GROWS.fetch_add(1, Relaxed);
    }
    crate::hostmem::heap(crate::hostmem::Pool::Copies, &heap);
    crate::host::name(&heap, || if shared { "shared buffer copies".to_owned() } else { "GPU buffer copies".to_owned() });
    let [live, kept] = usage()[usize::from(shared)];
    tracing::debug!(
        shared,
        live_mb = live >> 20,
        kept_mb = (kept + capacity) >> 20,
        "host copies: a heap made for buffer copies"
    );
    Some(heap)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts() -> &'static Counts {
        Box::leak(Box::default())
    }

    fn place_owned<H: Clone>(
        slabs: &Mutex<Slabs<H>>,
        size: u64,
        enabled: bool,
        make: impl FnOnce(u64) -> Option<H>,
    ) -> Option<(H, u64, Placed)> {
        place_kind(slabs, Kind::Primary, size, enabled, make)
    }

    #[test]
    fn sparse_device_classes_start_small_and_do_not_reuse_spent_ranges() {
        let (owned, uploads) = (counts(), counts());
        let mut slabs = Slabs::device(owned, uploads, HEAP);
        let a = slabs.place(1, |capacity| Some((1, capacity))).unwrap();
        let b = slabs.place_with_gone(Kind::Upload, 1, |capacity| Some((2, capacity))).placed.unwrap();
        assert_eq!((a.0, b.0), ((1, SMALL_HEAP), (2, SMALL_HEAP)));
        assert_eq!((a.1, b.1), (0, 0));
        drop(b);
        assert_eq!(owned.usage(), [ALIGN, SMALL_HEAP]);
        assert_eq!(uploads.usage(), [0, SMALL_HEAP]);
        let c = slabs.place_with_gone(Kind::Upload, 1, |_| unreachable!()).placed.unwrap();
        assert_eq!((c.0, c.1), ((2, SMALL_HEAP), ALIGN));
        drop(slabs);
        assert_eq!(uploads.usage(), [ALIGN, SMALL_HEAP]);
        drop((a, c));
        assert_eq!((owned.usage(), uploads.usage()), ([0, 0], [0, 0]));
    }

    #[test]
    fn upload_and_owned_growth_share_one_slack_allowance() {
        for kind in [Kind::Primary, Kind::Upload] {
            let (owned, uploads) = (counts(), counts());
            let mut slabs = Slabs::device(owned, uploads, HEAP);
            let other = match kind {
                Kind::Primary => uploads,
                Kind::Upload => owned,
            };
            other.kept.store(SLACK, Relaxed);
            assert!(slabs.place_with_gone(kind, ALIGN, |_| unreachable!()).placed.is_none());
            other.kept.store(0, Relaxed);
            assert!(slabs.place_with_gone(kind, ALIGN, Some).placed.is_some());
        }
    }

    #[test]
    fn dense_classes_complete_the_first_heap_size_then_use_bulk_heaps() {
        let (owned, uploads) = (counts(), counts());
        let mut slabs = Slabs::device(owned, uploads, HEAP);
        let mut alive = Vec::new();
        let mut made = Vec::new();
        for n in 1..=32 {
            for kind in [Kind::Primary, Kind::Upload] {
                let p = slabs.place_with_gone(kind, LARGEST, |bytes| {
                    made.push(bytes);
                    Some(made.len())
                });
                alive.push(p.placed.unwrap());
            }
            let expected = match n {
                1..=4 => SMALL_HEAP,
                5..=16 => HEAP,
                _ => 2 * HEAP,
            };
            for class in [owned, uploads] {
                assert_eq!(class.usage(), [n * LARGEST, expected]);
            }
        }
        assert_eq!(made, [SMALL_HEAP, SMALL_HEAP, HEAP - SMALL_HEAP, HEAP - SMALL_HEAP, HEAP, HEAP]);
    }

    #[test]
    fn an_idle_or_pinned_second_frontier_does_not_force_per_copy_commits() {
        for pinned in [false, true] {
            let (owned, uploads) = (counts(), counts());
            let mut slabs = Slabs::device(owned, uploads, HEAP);
            let mut survivors = Vec::new();
            for _ in 0..48 {
                let copy = slabs.place(LARGEST, Some).unwrap();
                if copy.1 == 0 {
                    survivors.push(copy);
                }
            }
            assert_eq!(owned.usage(), [4 * LARGEST, 3 * HEAP]);
            let mut burst: Vec<_> = (0..17)
                .map(|_| slabs.place_with_gone(Kind::Upload, LARGEST, Some).placed.unwrap()).collect();
            let _pin = pinned.then(|| burst.pop().unwrap());
            drop(burst);
            assert_eq!(uploads.usage()[1], HEAP);
            let next = slabs.place_with_gone(Kind::Primary, LARGEST, Some);
            assert_eq!(next.idle, (!pinned).then_some(HEAP));
            assert_eq!(next.placed.unwrap().0, if pinned { SMALL_HEAP } else { HEAP });
            assert_eq!(uploads.usage()[1], if pinned { HEAP } else { 0 });
        }
    }

    #[test]
    fn sparse_survivors_reduce_only_the_fragmented_class_heap_size() {
        let (owned, uploads) = (counts(), counts());
        let mut slabs = Slabs::device(owned, uploads, HEAP);
        // Other live copies can leave budget available even after a series
        // of mostly dead upload heaps. A new upload must use a smaller heap.
        let _live: Vec<_> = (0..80).map(|_| slabs.place(LARGEST, Some).unwrap()).collect();
        let mut pinned = Vec::new();
        for capacity in [SMALL_HEAP, HEAP - SMALL_HEAP, HEAP, HEAP, HEAP] {
            let first = slabs.place_with_gone(Kind::Upload, LARGEST, Some).placed.unwrap();
            assert_eq!((first.0, first.1), (capacity, 0));
            pinned.push(first);
            for _ in 1..capacity / LARGEST {
                drop(slabs.place_with_gone(Kind::Upload, LARGEST, |_| unreachable!()).placed.unwrap());
            }
        }
        // 64 MiB retained and 5 MiB live, still just below the cutoff.
        let sixth = slabs.place_with_gone(Kind::Upload, LARGEST, Some).placed.unwrap();
        assert_eq!(sixth.0, HEAP);
        for _ in 1..HEAP / LARGEST {
            drop(slabs.place_with_gone(Kind::Upload, LARGEST, |_| unreachable!()).placed.unwrap());
        }
        let compact = slabs.place_with_gone(Kind::Upload, LARGEST, Some).placed.unwrap();
        assert_eq!((compact.0, compact.1), (SMALL_HEAP, 0));
        assert_eq!(slabs.place(LARGEST, Some).unwrap().0, HEAP);
        // The original survivors remain. Fill the rest of this new slab
        // densely, then verify we do not stay on 4 MiB heaps indefinitely.
        let _dense: Vec<_> = (1..SMALL_HEAP / LARGEST)
            .map(|_| slabs.place_with_gone(Kind::Upload, LARGEST, |_| unreachable!()).placed.unwrap()).collect();
        assert_eq!(slabs.place_with_gone(Kind::Upload, LARGEST, Some).placed.unwrap().0, HEAP);
    }

    #[test]
    fn interleaved_owned_copies_do_not_pin_retired_upload_bursts() {
        // Same size and lifetime trace against the original single cursor
        // and the two classes. Count heap creations as well as retention.
        let replay = |split| {
            let (owned, uploads) = (counts(), counts());
            let mut slabs = if split { Slabs::device(owned, uploads, HEAP) } else { Slabs::new(owned, HEAP) };
            let mut made = 0;
            let mut make = |_| {
                made += 1;
                Some(made)
            };
            let mut persistent: Vec<_> = (0..256).map(|_| slabs.place(LARGEST, &mut make).unwrap()).collect();
            let kind = if split { Kind::Upload } else { Kind::Primary };
            for _ in 0..20 {
                persistent.push(slabs.place(LARGEST, &mut make).unwrap());
                let burst: Vec<_> = (0..15).map(|_| slabs.place_with_gone(kind, LARGEST, &mut make).placed.unwrap()).collect();
                drop(burst);
            }
            let [ol, ok] = owned.usage();
            let [ul, uk] = uploads.usage();
            ((ol + ul) >> 20, (ok + uk) >> 20, made)
        };
        assert_eq!(replay(false), (276, 576, 36));
        assert_eq!(replay(true), (276, 304, 39));
    }

    #[test]
    fn replaced_heap_releases_after_unlock_even_when_growth_fails() {
        use std::sync::Weak;

        struct Probe(Weak<Mutex<Slabs<Arc<Probe>>>>, Arc<AtomicU64>);
        impl Drop for Probe {
            fn drop(&mut self) {
                if let Some(slabs) = self.0.upgrade() {
                    assert!(slabs.try_lock().is_ok(), "heap released under the placement lock");
                    self.1.fetch_add(1, Relaxed);
                }
            }
        }

        for grow in [true, false] {
            let c = counts();
            let slabs = Arc::new(Mutex::new(Slabs::new(c, HEAP)));
            let released = Arc::new(AtomicU64::new(0));
            let make = || Arc::new(Probe(Arc::downgrade(&slabs), released.clone()));
            drop(place_owned(&slabs, ALIGN, true, |_| Some(make())).unwrap());
            slabs.lock().unwrap().primary.now.as_mut().unwrap().next = HEAP;
            let next = place_owned(&slabs, ALIGN, true, |_| grow.then(make));
            assert_eq!(released.load(Relaxed), 1);
            assert_eq!(next.is_some(), grow);
            assert_eq!(slabs.lock().unwrap().primary.now.is_some(), grow);
            assert_eq!(c.kept.load(Relaxed), if grow { HEAP } else { 0 });
            assert_eq!(c.live.load(Relaxed), if grow { ALIGN } else { 0 });
        }
    }

    #[test]
    fn failed_growth_preserves_outstanding_placements_and_allows_retry() {
        let c = counts();
        let slabs = Mutex::new(Slabs::new(c, HEAP));
        let old = place_owned(&slabs, ALIGN, true, |_| Some(1)).unwrap();
        slabs.lock().unwrap().primary.now.as_mut().unwrap().next = HEAP;
        assert!(place_owned(&slabs, ALIGN, true, |_| None).is_none());
        assert_eq!((c.kept.load(Relaxed), c.live.load(Relaxed)), (HEAP, ALIGN));
        let new = place_owned(&slabs, ALIGN, true, |_| Some(2)).unwrap();
        assert_eq!((new.0, new.1), (2, 0));
        assert_eq!(c.kept.load(Relaxed), 2 * HEAP);
        drop(old);
        assert_eq!((c.kept.load(Relaxed), c.live.load(Relaxed)), (HEAP, ALIGN));
    }

    #[test]
    fn disabled_copy_slabs_fall_back_without_allocating_or_consuming_a_range() {
        for capacity in [HEAP, SMALL_HEAP] {
            let c = counts();
            let slabs = Mutex::new(Slabs::new(c, capacity));
            assert!(place_owned(&slabs, ALIGN, false, |_| unreachable!()).is_none());
            assert!(place_owned(&slabs, ALIGN, true, |_| None).is_none());
            let a = place_owned(&slabs, ALIGN, true, |_| Some(1u32)).unwrap();
            assert!(place_owned(&slabs, ALIGN, false, |_| unreachable!()).is_none());
            let b = place_owned(&slabs, ALIGN, true, |_| unreachable!()).unwrap();
            assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
            assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed)), (2 * ALIGN, capacity));
        }
    }

    #[test]
    fn shared_placements_match_the_committed_buffer_mapping_and_have_their_own_budget() {
        use windows::Win32::Graphics::Direct3D12::*;
        let shared = properties(true);
        assert_eq!(shared.Type, D3D12_HEAP_TYPE_CUSTOM);
        assert_eq!(shared.CPUPageProperty, D3D12_CPU_PAGE_PROPERTY_WRITE_BACK);
        assert_eq!(shared.MemoryPoolPreference, D3D12_MEMORY_POOL_L0);
        assert_eq!(properties(false).Type, D3D12_HEAP_TYPE_DEFAULT);
        assert!(!std::ptr::eq(&COUNTS, &SHARED_COUNTS));
        assert!(shadow_buffer(0, true).is_none());
        assert!(shadow_buffer(LARGEST + 1, false).is_none());
    }

    #[test]
    fn copies_are_placed_one_after_another_on_64_kib() {
        for capacity in [HEAP, SMALL_HEAP] {
            assert_eq!(fit(0, 1, capacity), Some((0, ALIGN)));
            assert_eq!(fit(ALIGN, 3 * ALIGN, capacity), Some((ALIGN, 4 * ALIGN)));
            assert_eq!(fit(ALIGN + 1, ALIGN, capacity), Some((2 * ALIGN, 3 * ALIGN)));
        }
    }

    #[test]
    fn a_copy_that_does_not_fit_asks_for_a_new_heap() {
        for capacity in [HEAP, SMALL_HEAP] {
            assert_eq!(fit(capacity - ALIGN, ALIGN, capacity), Some((capacity - ALIGN, capacity)));
            assert_eq!(fit(capacity - ALIGN, ALIGN + 1, capacity), None);
            assert_eq!(fit(capacity, 1, capacity), None);
            assert_eq!(fit(u64::MAX - 1, ALIGN, capacity), None);
        }
    }

    #[test]
    fn the_largest_copy_fits_a_fresh_heap_many_times() {
        for (capacity, copies) in [(HEAP, 16u64), (SMALL_HEAP, 4)] {
            let c = counts();
            let mut slabs = Slabs::new(c, capacity);
            let mut made = 0u64;
            for i in 0..=copies {
                // Drop each copy immediately. Its offset must stay spent.
                let (heap, offset, _) = slabs.place(LARGEST, |bytes| {
                    assert_eq!(bytes, capacity);
                    made += 1;
                    Some(made)
                }).unwrap();
                assert_eq!((heap, offset), (1 + i / copies, i % copies * LARGEST));
                assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed)), (0, capacity));
            }
        }
    }

    #[test]
    fn copies_and_heaps_are_counted_until_let_go() {
        for capacity in [HEAP, SMALL_HEAP] {
            let c = counts();
            let mut slabs = Slabs::<u32>::new(c, capacity);
            let a = slabs.place(1, |_| Some(1)).unwrap();
            let b = slabs.place(ALIGN + 1, |_| unreachable!()).unwrap();
            assert_eq!((a.0, a.1, b.0, b.1), (1, 0, 1, ALIGN));
            assert_eq!((c.live.load(Relaxed), c.kept.load(Relaxed)), (3 * ALIGN, capacity));
            assert!(slabs.place(LARGEST + 1, |_| unreachable!()).is_none());
            drop((a, b));
            assert_eq!(c.live.load(Relaxed), 0);
            // The heap placed in now is still kept.
            assert_eq!(c.kept.load(Relaxed), capacity);
            slabs.primary.now = None;
            assert_eq!(c.kept.load(Relaxed), 0);
        }
    }

    /// Places 200,000 copies of 64 KiB, the `n`th let go `life(n)` copies
    /// later (never for `None`), and checks after each that the heaps kept
    /// stay within twice the most copies alive so far, the slack and the
    /// heap being filled. Returns the copies placed, those left to commit,
    /// and the bytes of copies alive and of heaps kept at the end.
    fn churn(capacity: u64, life: impl Fn(u32) -> Option<u32>) -> (u32, u32, u64, u64) {
        let c = counts();
        let mut slabs = Slabs::<u32>::new(c, capacity);
        let mut alive: std::collections::BTreeMap<u32, Vec<Placed>> = Default::default();
        let mut forever = Vec::new();
        let (mut placed, mut committed, mut most) = (0, 0, 0);
        for n in 0..200_000u32 {
            alive.remove(&n);
            match slabs.place(ALIGN, |_| Some(n)) {
                Some((_, _, p)) => {
                    placed += 1;
                    match life(n) {
                        Some(l) => alive.entry(n + l.max(1)).or_default().push(p),
                        None => forever.push(p),
                    }
                }
                None => committed += 1,
            }
            let (live, kept) = (c.live.load(Relaxed), c.kept.load(Relaxed));
            most = most.max(live);
            assert!(
                kept <= 2 * most + SLACK + capacity,
                "kept {kept} most alive {most} at {n}"
            );
        }
        (
            placed,
            committed,
            c.live.load(Relaxed),
            c.kept.load(Relaxed),
        )
    }

    /// Copies let go after a few hundred others, as a frame's are: all are
    /// placed.
    #[test]
    fn short_lived_copies_are_all_placed() {
        for capacity in [HEAP, SMALL_HEAP] {
            let (placed, committed, _, kept) = churn(capacity, |n| Some(200 + n % 300));
            assert_eq!((placed, committed), (200_000, 0));
            // At most the last 500 copies, starting partway through a heap.
            assert!(kept <= (500 * ALIGN).next_multiple_of(capacity) + capacity, "kept {kept}");
        }
    }

    /// Lifetimes from one copy to about 100,000, spread: the heaps kept stay
    /// within the bound, and every copy is placed or committed.
    #[test]
    fn staggered_lifetimes_stay_within_the_bound() {
        for capacity in [HEAP, SMALL_HEAP] {
            let (placed, committed, _, _) = churn(capacity, |n| Some(n.wrapping_mul(2_654_435_761) % 100_000));
            assert_eq!(placed + committed, 200_000);
        }
    }

    /// One copy in seven kept for good pins every heap: past the bound the
    /// rest are committed on their own, and the heaps kept stay within it.
    #[test]
    fn copies_kept_for_good_fall_back_to_their_own_buffers() {
        for capacity in [HEAP, SMALL_HEAP] {
            let (placed, committed, _, _) = churn(capacity, |n| (n % 7 != 0).then_some(300));
            assert!(placed > 0 && committed > 0, "placed {placed} committed {committed}");
        }
    }
}
