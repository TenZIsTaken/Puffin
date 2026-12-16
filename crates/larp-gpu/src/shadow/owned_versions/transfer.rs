//! Private device-local upload source. The queue only ever reads the private
//! buffer after its updates, never reads back the real object for comparison,
//! and performs every surviving byte of the original destination writes.

use super::mirror::Cache;
use super::plan::{LIMIT, SLOTS};
use super::recycle::{Pool as CapturePool, Scratch};
use super::{OwnedSend, Shadow, shape};
use crate::bufobj::{Object, Sent};
use crate::host::{CopyClass, CopyUp, Host};
use crate::hostmem::Pool;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};
use std::time::Instant;
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;
use windows::core::Interface;

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(all(windows, not(feature = "diagnostics")))
            && std::env::var_os("LARP_OBJECT_MIRROR").is_some_and(|s| s == "1")
            && !super::enabled()
            && !crate::host::on_wine()
            && !crate::bufobj::direct_wanted()
            // The original capture format assumes disjoint staging sources
            // and destinations. It cannot express a private intermediate.
            && std::env::var_os("LARP_COPY_REPLAY_CAPTURE").is_none()
    })
}

static CAPTURE: LazyLock<CapturePool<Shadow>> = LazyLock::new(|| CapturePool::new(LIMIT, SLOTS));

pub(crate) struct Deferred {
    image: Scratch<Shadow>,
    destination: *mut u8,
    len: usize,
}

// SAFETY: an exclusive cut of a mapped upload resource travels with its
// OwnedSend, exactly once from the producer to the submission thread. No
// other writer or reader accesses the cut before the send is materialized.
unsafe impl Send for Deferred {}

/// SAFETY: into must be the unique payload of the still-mapped piece owned
/// by this send. Its mapping and reservation must last through submission.
pub(in crate::shadow) unsafe fn capture(
    key: &Arc<Shadow>,
    object: &Object,
    why: Sent,
    into: &mut [u8],
    len: u64,
) -> Option<Box<Deferred>> {
    let size = into.len();
    if size < 65536 || size as u64 != len || shape(key, object).is_err() {
        super::super::write_object(object, why, into);
        return None;
    }
    let Ok(mut image) = CAPTURE.admit(key, size) else {
        super::super::write_object(object, why, into);
        return None;
    };
    // Same single title read and event accounting, even on a fault.
    let read = super::super::read_object(object, &mut image.data);
    crate::bufobj::sent(object, why, &image.data);
    if !read {
        into.copy_from_slice(&image.data);
        return None;
    }
    Some(Box::new(Deferred {
        image,
        destination: into.as_mut_ptr(),
        len: size,
    }))
}

impl Deferred {
    fn write(&self, source: &[u8], range: std::ops::Range<usize>) {
        assert_eq!(source.len(), self.len);
        let bytes = &source[range.clone()];
        // SAFETY: range is within the original image, which has the exact
        // length of this cut. The send still holds its upload and its arena
        // cannot be reused ahead of this submission. Never read WC memory.
        unsafe {
            std::ptr::copy_nonoverlapping(
                bytes.as_ptr(),
                self.destination.add(range.start),
                bytes.len(),
            );
        }
    }

    fn full(self: Box<Self>) {
        self.write(&self.image.data, 0..self.len);
    }
}

pub(crate) fn materialize(sends: &mut [OwnedSend]) {
    for send in sends {
        if let Some(snapshot) = send.deferred.take() {
            snapshot.full();
        }
    }
}

/// Lives on one Host for its entire lifetime. Never an Object, never mapped,
/// no guest VA, heap alias, descriptor or exposure to a shader.
pub(crate) struct Arena {
    buffer: ID3D12Resource,
    cache: Mutex<Cache<Shadow>>,
}

#[derive(Default)]
struct Totals {
    // batches, mirrored objects, bytes, patch commands, patch bytes,
    // exact repeats, ordinary deferred fallbacks, CPU preparation ns
    work: [u64; 8],
    cache: [u64; 4],
}

static TOTALS: Mutex<Totals> = Mutex::new(Totals {
    work: [0; 8],
    cache: [0; 4],
});

pub(in crate::shadow) fn line() {
    if !enabled() {
        return;
    }
    let t = std::mem::take(&mut *TOTALS.lock().unwrap_or_else(|e| e.into_inner()));
    if t.work[0] != 0 {
        let capture = CAPTURE.usage();
        tracing::info!(work = ?t.work, cache = ?t.cache, capture = ?capture, arena = LIMIT,
            "private Object copy source totals (LARP_OBJECT_MIRROR)");
    }
}

pub(crate) struct Prepared<'a> {
    arena: &'a ID3D12Resource,
    cache: MutexGuard<'a, Cache<Shadow>>,
    offsets: Vec<Option<u64>>,
    work: [u64; 8],
    published: bool,
}

impl Drop for Prepared<'_> {
    fn drop(&mut self) {
        if !self.published {
            self.cache.clear();
        }
    }
}

impl Prepared<'_> {
    pub(crate) fn source(&self, i: usize) -> Option<(&ID3D12Resource, u64)> {
        self.offsets[i].map(|at| (self.arena, at))
    }

    pub(crate) fn publish(mut self) {
        self.published = true;
        let mut totals = TOTALS.lock().unwrap_or_else(|e| e.into_inner());
        super::add(&mut totals.work, self.work);
        totals.cache = self.cache.usage();
    }
}

/// Under the submission lock, after the owned cut, before any application
/// destination writes. Separate executions on the same copy queue order
/// patch writes before reads and prior reads before reuse. Buffers decay
/// between executions. No new fence, host wait or foreign queue dependency.
pub(crate) fn prepare<'a>(
    host: &'a Host,
    number: u64,
    sends: &mut [OwnedSend],
) -> Option<Prepared<'a>> {
    if !enabled() || !sends.iter().any(|s| s.deferred.is_some()) {
        return None;
    }
    let start = Instant::now();
    let Some(arena) = host.object_mirror.get_or_init(|| {
        let buffer = host.uav_buffer(Pool::Copies, LIMIT as u64)?;
        Some(Arena {
            buffer,
            cache: Mutex::new(Cache::new(LIMIT, SLOTS)),
        })
    }) else {
        materialize(sends);
        return None;
    };
    let mut offsets = Vec::new();
    let mut commands = Vec::new();
    let mut patches = Vec::new();
    let count = sends
        .iter()
        .filter(|s| s.deferred.is_some())
        .count()
        .min(SLOTS)
        * 8;
    // A plan has at most eight spans. Reserve before altering any send.
    if offsets.try_reserve_exact(sends.len()).is_err()
        || patches.try_reserve(count).is_err()
        || commands.try_reserve(count).is_err()
    {
        materialize(sends);
        return None;
    }
    offsets.resize(sends.len(), None);
    let mut cache = arena.cache.lock().unwrap_or_else(|e| {
        let mut cache = e.into_inner();
        cache.clear();
        cache
    });
    cache.begin();
    let mut plan = Prepared {
        arena: &arena.buffer,
        cache,
        offsets,
        work: [1, 0, 0, 0, 0, 0, 0, 0],
        published: false,
    };
    for i in 0..sends.len() {
        let Some(mut snapshot) = sends[i].deferred.take() else {
            continue;
        };
        let send = &sends[i];
        let key = &send.copy;
        // Even two different views of the same resource are ineligible.
        // No reliance on the contents of any destination, even if another
        // writer has modified it since the last drain.
        let unique = sends
            .iter()
            .enumerate()
            .all(|(j, s)| i == j || s.copy.buffer.as_raw() != key.buffer.as_raw());
        let placement = (unique
            && snapshot.image.matches(key)
            && key.len == send.len
            && send.len == snapshot.image.data.len() as u64
            && key.uploaded.as_ref().is_some_and(|o| shape(key, o).is_ok()))
        .then(|| plan.cache.adopt(key, &mut snapshot.image))
        .flatten();
        let Some((where_, resident)) = placement else {
            snapshot.full();
            plan.work[6] += 1;
            continue;
        };
        plan.offsets[i] = Some(where_.offset);
        plan.work[1] += 1;
        plan.work[2] += send.len;
        plan.work[3] += where_.patches.len() as u64;
        plan.work[5] += u64::from(where_.patches.is_empty());
        for span in where_.patches {
            let rel = span.start as u64;
            let len = span.len() as u64;
            snapshot.write(resident, span);
            plan.work[4] += len;
            patches.push((i, rel, where_.offset + rel, len));
        }
    }
    commands.extend(patches.into_iter().map(|(i, rel, at, len)| CopyUp {
        class: CopyClass::Object,
        from: &sends[i].upload,
        offset: sends[i].offset + rel,
        to: &arena.buffer,
        at,
        len,
    }));
    plan.work[7] = start.elapsed().as_nanos() as u64;
    host.copy_send(number, &commands);
    Some(plan)
}

#[cfg(all(test, windows))]
impl Host {
    /// Single-threaded fixture. Count submitted Object bytes after overlap
    /// resolution. Private restores are unique, full and disjoint.
    pub(crate) fn test_object_send(&self) -> (u64, u64) {
        assert!(enabled() && crate::shadow::owned_sends_waiting());
        let before = crate::host::test_object_bytes();
        let local = || TOTALS.lock().unwrap().work[2];
        let start = local();
        let number = crate::host::finished();
        let list = self.new_list().unwrap();
        list.note_gpu_work();
        list.close();
        self.execute(&[&list]);
        list.release();
        assert_eq!(crate::host::finished(), number + 1);
        assert!(!crate::shadow::owned_sends_waiting());
        let d2d = local() - start;
        (crate::host::test_object_bytes() - before - d2d, d2d)
    }
}
