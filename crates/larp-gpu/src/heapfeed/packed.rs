//! Pack disjoint sharded blocks into an existing upload arena. A packet
//! owns one cut and one source reference. Its first copy occupies the
//! ordinary queue entry, its remaining rows refer back to that entry.
//! Nothing here changes a destination span or its visibility boundary.

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_HEAP_PACKED").is_some_and(|s| s == "1"))
}

/// At most 96 KiB of extra row storage per participating submitter on x64.
pub(super) const MAX_TAILS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Run {
    pub count: usize,
    pub bytes: u64,
}

/// Only consume a prefix that fits the current arena. The unchanged
/// one-block path handles arena changes and all allocation retries. Charge
/// the same 16-byte-aligned widths as individual cuts, including the last.
pub(super) fn prefix(
    lengths: impl Iterator<Item = u64>,
    room: u64,
    used_tails: usize,
) -> Option<Run> {
    let limit = MAX_TAILS.checked_sub(used_tails)?;
    if limit == 0 || room < 32 {
        return None;
    }
    let mut bytes = 0u64;
    let mut count = 0;
    for len in lengths.take(limit + 1) {
        if len == 0 || len > room.min(u32::MAX as u64) {
            break;
        }
        let stride = len.next_multiple_of(16);
        if stride > room.min(u32::MAX as u64) - bytes {
            break;
        }
        bytes += stride;
        count += 1;
    }
    (count >= 2).then_some(Run { count, bytes })
}

/// Displacement from the first row's upload offset. No COM pointer or
/// mapped address can outlive its parent this way.
#[derive(Clone, Copy)]
pub(super) struct Tail {
    pub owner: usize,
    pub at: u64,
    pub displacement: u32,
    pub len: u32,
}

/// Reconstruct all ordinary input rows before copy planning, including
/// standalone and dedicated sources interleaved with packet heads.
pub(super) fn expand<'a, Q>(
    queue: &'a [Q],
    tails: &'a [Tail],
    header: impl Fn(&Q) -> (u64, u64, u64) + 'a,
) -> impl ExactSizeIterator<Item = (&'a Q, u64, u64, u64)> + 'a {
    let mut next = 0;
    let mut tails = tails.iter().peekable();
    (0..queue.len() + tails.len()).map(move |_| {
        if let Some(t) = tails.next_if(|t| t.owner < next) {
            debug_assert_eq!(t.owner + 1, next);
            let q = &queue[t.owner];
            let (_, offset, _) = header(q);
            (
                q,
                t.at,
                offset + u64::from(t.displacement),
                u64::from(t.len),
            )
        } else {
            let q = &queue[next];
            next += 1;
            let (at, offset, len) = header(q);
            (q, at, offset, len)
        }
    })
}

#[cfg(test)]
#[path = "packed_tests.rs"]
mod tests;
