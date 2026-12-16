//! Bypass the copy-span planner when uploads are already disjoint.

/// One upload's surviving destination bytes, `[from, to)`.
#[derive(Clone, Copy)]
pub(super) struct CopySpan {
    pub(super) copy: usize,
    pub(super) from: u64,
    pub(super) to: u64,
}

/// Find the last upload to each destination byte. The input gives the
/// destination buffer, offset and length in upload order. Sources are
/// immutable staging memory and destinations are separate, non-aliasing
/// buffers. The resulting copies write disjoint ranges in destination order.
pub(super) fn copy_spans(places: impl ExactSizeIterator<Item = (usize, u64, u64)>) -> Vec<CopySpan> {
    let mut starts = Vec::with_capacity(places.len());
    starts.extend(places.enumerate().filter_map(|(index, (buffer, at, len))| {
        (len != 0).then_some((buffer, at, index, at + len))
    }));
    starts.sort_unstable();
    let mut spans: Vec<CopySpan> = Vec::with_capacity(starts.len());
    let mut active = std::collections::BinaryHeap::new();
    for buffer in starts.chunk_by(|a, b| a.0 == b.0) {
        let mut next = buffer.iter().peekable();
        let mut at = buffer[0].1;
        loop {
            while let Some(&&(_, from, index, end)) = next.peek() {
                if from > at {
                    break;
                }
                active.push((index, end));
                next.next();
            }
            while active.peek().is_some_and(|&(_, end)| end <= at) {
                active.pop();
            }
            let chosen = active.peek().copied();
            let boundary = next.peek().map(|s| s.1);
            let Some((copy, end)) = chosen else {
                let Some(from) = boundary else { break };
                at = from;
                continue;
            };
            let to = boundary.map_or(end, |from| from.min(end));
            if let Some(last) = spans.last_mut()
                && last.copy == copy && last.to == at
            {
                last.to = to;
            } else {
                spans.push(CopySpan { copy, from: at, to });
            }
            at = to;
        }
    }
    spans
}

#[cfg(feature = "replay")]
mod capture;
#[cfg(feature = "replay")]
pub(super) use capture::{Capture, record};

/// PFCP0002 lists follow one of the two drain orders, possibly omitting
/// empty drains. The caller checks resource roles and destination isolation.
#[cfg_attr(not(feature = "replay"), allow(dead_code))]
pub(super) fn phase_order(batches: &[Vec<Upload>]) -> bool {
    use self::Drain::*;
    fn drain(class: usize) -> Option<Drain> {
        match class {
            0 => Some(Heap),
            1 | 2 => Some(Owned),
            3 => Some(Pieces),
            _ => None,
        }
    }
    if !(1..=3).contains(&batches.len()) {
        return false;
    }
    let mut order = [Heap; 3];
    for (i, batch) in batches.iter().enumerate() {
        let Some(first) = batch.first() else { return false };
        let Some(kind) = drain(first.class) else { return false };
        if batch.iter().any(|c| drain(c.class) != Some(kind) || (kind == Heap && c.to != first.to)) {
            return false;
        }
        order[i] = kind;
    }
    matches!(&order[..batches.len()],
        [_] | [Heap, Pieces] | [Heap, Owned] | [Pieces, Owned] | [Pieces, Heap] | [Owned, Heap]
        | [Heap, Pieces, Owned] | [Pieces, Owned, Heap])
}

#[derive(Clone, Copy, PartialEq)]
enum Drain { Heap, Pieces, Owned }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Upload {
    pub(super) to: usize,
    pub(super) from: usize,
    pub(super) at: u64,
    pub(super) offset: u64,
    pub(super) len: u64,
    pub(super) class: usize,
}

pub(super) enum Plan {
    Direct(usize),
    Spans(Vec<CopySpan>),
}

/// The common case is grouped by destination, with increasing offsets.
fn linear(n: usize, upload: &impl Fn(usize) -> Upload) -> bool {
    let mut previous = None;
    for index in 0..n {
        let c = upload(index);
        let Some(end) = c.at.checked_add(c.len) else { return false };
        if c.len == 0 || previous.is_some_and(|(to, end)| c.to < to || (c.to == to && c.at < end)) {
            return false;
        }
        previous = Some((c.to, end));
    }
    true
}

/// Also accept interleaved uploads when each destination is ordered on its
/// own. Keep the number of comparisons per upload bounded.
fn interleaved(n: usize, upload: &impl Fn(usize) -> Upload) -> bool {
    let mut ends = [(0usize, 0u64); 8];
    let mut used = 0;
    for index in 0..n {
        let c = upload(index);
        let Some(end) = c.at.checked_add(c.len) else { return false };
        if c.len == 0 {
            return false;
        }
        if let Some((_, last)) = ends[..used].iter_mut().find(|(to, _)| *to == c.to) {
            if c.at < *last {
                return false;
            }
            *last = end;
        } else {
            if used == ends.len() {
                return false;
            }
            ends[used] = (c.to, end);
            used += 1;
        }
    }
    true
}

pub(super) fn prepare(n: usize, upload: impl Fn(usize) -> Upload) -> Plan {
    if linear(n, &upload) || (n >= 16 && interleaved(n, &upload)) {
        Plan::Direct(n)
    } else {
        Plan::Spans(copy_spans((0..n).map(|i| {
            let c = upload(i);
            (c.to, c.at, c.len)
        })))
    }
}

impl Plan {
    pub(super) fn is_empty(&self) -> bool {
        match self {
            Self::Direct(n) => *n == 0,
            Self::Spans(spans) => spans.is_empty(),
        }
    }

    /// Emit (upload index, destination offset, source offset, length).
    pub(super) fn emit(
        &self,
        upload: impl Fn(usize) -> Upload,
        copy: impl FnMut(usize, u64, u64, u64),
    ) {
        match self {
            Self::Direct(n) => emit(
                (0..*n).map(|i| (i, upload(i))),
                copy,
            ),
            Self::Spans(spans) => emit(
                spans.iter().map(|span| {
                    let mut c = upload(span.copy);
                    c.offset += span.from - c.at;
                    c.at = span.from;
                    c.len = span.to - span.from;
                    (span.copy, c)
                }),
                copy,
            ),
        }
    }
}

fn emit(
    mut uploads: impl Iterator<Item = (usize, Upload)>,
    mut copy: impl FnMut(usize, u64, u64, u64),
) {
    let Some((mut first, mut current)) = uploads.next() else { return };
    for (index, next) in uploads {
        if (current.to, current.from, current.class) == (next.to, next.from, next.class)
            && current.at.checked_add(current.len) == Some(next.at)
            && current.offset.checked_add(current.len) == Some(next.offset)
            && let Some(length) = current.len.checked_add(next.len)
        {
            current.len = length;
        } else {
            copy(first, current.at, current.offset, current.len);
            first = index;
            current = next;
        }
    }
    copy(first, current.at, current.offset, current.len);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_uploads_fold_only_matching_adjacent_ranges() {
        let info = |index| Upload {
            to: 0,
            from: 1,
            at: (index * 4) as u64,
            offset: (index * 4) as u64,
            len: 4,
            class: usize::from(index == 2),
        };
        let plan = prepare(3, info);
        assert!(matches!(plan, Plan::Direct(3)));
        let mut sent = Vec::new();
        plan.emit(info, |index, at, offset, len| sent.push((index, at, offset, len)));
        assert_eq!(sent, [(0, 0, 0, 8), (2, 8, 8, 4)]);
    }

    #[test]
    fn interleaved_uploads_need_disjoint_preordered_destinations() {
        let info = |index: usize| Upload {
            to: index % 2,
            from: 2,
            at: (index / 2 * 4) as u64,
            offset: (index * 4) as u64,
            len: 4,
            class: 0,
        };
        assert!(matches!(prepare(16, info), Plan::Direct(16)));
        let overlapping = |index| {
            let mut c = info(index);
            if index == 14 {
                c.at -= 2;
            }
            c
        };
        let plan = prepare(16, overlapping);
        assert!(matches!(plan, Plan::Spans(_)));
        let mut sent = Vec::new();
        plan.emit(overlapping, |index, at, offset, len| {
            if index == 12 || index == 14 {
                sent.push((index, at, offset, len));
            }
        });
        assert_eq!(sent, [(12, 24, 48, 2), (14, 26, 56, 4)]);
    }
}
