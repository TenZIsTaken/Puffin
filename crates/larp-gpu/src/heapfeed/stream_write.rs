//! Opt-in direct assembly of disjoint snapshot windows. This writes the
//! same staging cut, never the destination heap. The caller retains every
//! reservation, packet row, writer join, queue cut and retirement fence.

use super::{CoalescedBlock, ShardedSmallWrite, shard_bytes, take};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(all(
            windows,
            feature = "replay",
            not(feature = "diagnostics")
        )) && std::env::var_os("LARP_HEAP_STREAM_WRITE").is_some_and(|s| s == "1")
            && !crate::host::on_wine()
    })
}

static COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn note(streamed: bool, padded_bytes: usize) {
    let base = usize::from(streamed) * 2;
    COUNTS[base].fetch_add(1, Relaxed);
    COUNTS[base + 1].fetch_add(padded_bytes as u64, Relaxed);
}

pub(super) fn report() {
    if enabled() && crate::submitzones::measuring() {
        let [ordinary, ordinary_bytes, streamed, streamed_bytes] =
            COUNTS.each_ref().map(|n| n.swap(0, Relaxed));
        tracing::info!(
            ordinary,
            ordinary_bytes,
            streamed,
            streamed_bytes,
            "heap staging cuts including padding"
        );
    }
}

// Avoid many tiny writes to a write-combined destination. Any replay,
// including an overlap chain clipped across chunk boundaries, must use
// ordinary RAM for assembly. Never write a prefix speculatively.
pub(super) fn eligible(chunk: &[CoalescedBlock], bytes: usize) -> bool {
    if bytes < 64 * 1024 {
        return false;
    }
    let mut remaining = bytes / 256;
    for block in chunk {
        if block.has_overlap || block.count > remaining {
            return false;
        }
        remaining -= block.count;
    }
    true
}

// Coalescing already proved every interior gap is CPU-owned and ordered.
// The disjoint case has no clips, so each span is initialized exactly once
// from low to high. No read from the mapping, including alignment holes.
pub(super) fn write(
    block: &CoalescedBlock,
    group: &[ShardedSmallWrite],
    scratches: &[Vec<u8>],
    heap_start: usize,
    out: &mut [MaybeUninit<u8>],
) -> u64 {
    debug_assert!(!block.has_overlap);
    let mut seq = 0;
    let mut cursor = 0;
    for w in group {
        seq = seq.max(w.seq);
        let at = (w.at - block.start) as usize;
        if at > cursor {
            let gap = &mut out[cursor..at];
            take(
                heap_start + block.start as usize + cursor,
                gap.as_mut_ptr().cast(),
                gap.len(),
            );
        }
        let src = shard_bytes(scratches, w);
        cursor = at + src.len();
        out[at..cursor].write_copy_of_slice(src);
    }
    debug_assert_eq!(cursor, out.len());
    seq
}

#[cfg(test)]
mod tests;
