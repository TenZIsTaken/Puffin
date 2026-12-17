//! Execute adjacent, CPU-only scratch fills at their original submit point.
//! A window shares a readability proof, never the bytes. Even repeated
//! reads and overlapping destinations execute in recording order. No
//! pointer, proof or copy of the data survives a window.

use super::SubmitCopies;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(super) fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        cfg!(all(
            windows,
            feature = "replay",
            not(feature = "diagnostics")
        )) && std::env::var_os("LARP_SUBMIT_COMPACT").is_some_and(|s| s == "1")
            && !super::on_wine()
    })
}

static BYPASSED: AtomicU64 = AtomicU64::new(0);
static SINGLETONS: AtomicU64 = AtomicU64::new(0);
static TOTALS: [AtomicU64; 9] = [const { AtomicU64::new(0) }; 9];

pub(super) fn bypass(compact: bool, copies: &SubmitCopies) -> bool {
    let skip = compact && copies.spans.is_empty() && copies.writes.is_empty();
    if skip && crate::submitzones::measuring() {
        BYPASSED.fetch_add(1, Relaxed);
    }
    skip
}

// A one-item slice cannot share its proof. Only the detached host
// allocation path can benefit, and only with a possible live owner.
#[cfg(not(feature = "diagnostics"))]
pub(super) fn candidate(steps: &[super::Step], uploads: &[Vec<u8>]) -> bool {
    use super::{Step, StepFrom};
    match steps {
        [Step::Fill(_, _, _, StepFrom::FillUpload)] if !uploads.is_empty() => true,
        [Step::Fill(..)] => {
            if crate::submitzones::measuring() {
                SINGLETONS.fetch_add(1, Relaxed);
            }
            false
        }
        [] | [_] => false,
        _ => true,
    }
}

pub(super) fn report(frames: usize) {
    if !enabled() || !crate::submitzones::measuring() {
        return;
    }
    let [
        runs,
        fills,
        bytes,
        owned,
        guards,
        shared,
        faults,
        planned,
        upload_tags,
    ] = TOTALS.each_ref().map(|v| v.swap(0, Relaxed));
    tracing::info!(
        frames,
        runs,
        fills,
        bytes,
        owned,
        guards,
        shared,
        faults,
        planned,
        upload_tags,
        mapped = fills.saturating_sub(owned + shared),
        scalar_singletons = SINGLETONS.swap(0, Relaxed),
        empty_plans = BYPASSED.swap(0, Relaxed),
        "submission scratch fills"
    );
}

#[cfg(not(feature = "diagnostics"))]
pub(super) use executor::run;

#[cfg(not(feature = "diagnostics"))]
mod executor {
    use super::super::{PLANNED, PREPARING, Step, StepFrom, copy_mapped};
    use super::{Relaxed, TOTALS};

    // Limit the time one group can hold back a remap. Holes are never
    // copied. Only merge across one if both sources occupy the same 64 KiB
    // mapping unit and the complete span passes the usual readability test.
    const MAX_FILLS: usize = 64;
    const MAX_BYTES: usize = 64 * 1024;

    #[derive(Default, Debug)]
    struct Counts {
        runs: u64,
        fills: u64,
        bytes: u64,
        owned: u64,
        guards: u64,
        shared: u64,
        faults: u64,
        planned: u64,
        upload_tags: u64,
    }

    impl Counts {
        fn publish(self) {
            if crate::submitzones::measuring() {
                let v = [
                    self.runs,
                    self.fills,
                    self.bytes,
                    self.owned,
                    self.guards,
                    self.shared,
                    self.faults,
                    self.planned,
                    self.upload_tags,
                ];
                for (counter, n) in TOTALS.iter().zip(v) {
                    if n != 0 {
                        counter.fetch_add(n, Relaxed);
                    }
                }
            }
        }
    }

    type Fill = (usize, usize, usize);

    #[inline]
    fn fill(step: &Step) -> Fill {
        let &Step::Fill(dst, src, len, _) = step else {
            unreachable!()
        };
        (dst, src, len)
    }

    // A tag alone is insufficient. Borrow only this occurrence's detached
    // allocations, with no references into their mutable payload. Repeated
    // and sequential block views are cheap. Cap a disordered search and
    // fall back normally for unmatched, padded or earlier split-list inputs.
    fn owns(uploads: &[Vec<u8>], cursor: &mut usize, src: usize, len: usize) -> bool {
        if uploads.is_empty() || len == 0 {
            return false;
        }
        let Some(end) = src.checked_add(len) else {
            return false;
        };
        let mut i = *cursor;
        for _ in 0..uploads.len().min(8) {
            let block = &uploads[i];
            let base = block.as_ptr() as usize;
            if base <= src && end - base <= block.len() {
                *cursor = i;
                return true;
            }
            i += 1;
            if i == uploads.len() {
                i = 0;
            }
        }
        false
    }

    fn window(steps: &[Step]) -> (usize, usize, usize) {
        let mut n = 0;
        let (mut low, mut high, mut remaining) = (usize::MAX, 0, MAX_BYTES);
        for step in steps.iter().take(MAX_FILLS) {
            let &Step::Fill(_, src, len, kind) = step else {
                break;
            };
            if kind == StepFrom::FillUpload || len == 0 || len > remaining {
                break;
            }
            let Some(end) = src.checked_add(len) else {
                break;
            };
            let (a, b) = (low.min(src), high.max(end));
            if b - a > MAX_BYTES
                || (n != 0 && (src > high || end < low) && a >> 16 != (b - 1) >> 16)
            {
                break;
            }
            (low, high) = (a, b);
            remaining -= len;
            n += 1;
        }
        (n.max(1), low, high)
    }

    fn execute<G>(
        mut steps: &[Step],
        uploads: &[Vec<u8>],
        counts: &mut Counts,
        mut readable: impl FnMut(usize, usize) -> Option<G>,
        mut direct: impl FnMut(Fill) -> bool,
        mut mapped: impl FnMut(Fill),
    ) {
        counts.runs += 1;
        counts.fills += steps.len() as u64;
        let mut cursor = 0;
        while let Some(first) = steps.first() {
            if let &Step::Fill(dst, src, len, StepFrom::FillUpload) = first {
                counts.upload_tags += 1;
                counts.bytes += len as u64;
                steps = &steps[1..];
                if owns(uploads, &mut cursor, src, len) {
                    if direct((dst, src, len)) {
                        counts.owned += 1;
                        continue;
                    }
                    counts.faults += 1;
                }
                mapped((dst, src, len));
                continue;
            }
            let (n, low, high) = window(steps);
            let (group, rest) = steps.split_at(n);
            steps = rest;
            let mut done = 0;
            if n > 1
                && let Some(_held) = readable(low, high - low)
            {
                counts.guards += 1;
                for step in group {
                    let item = fill(step);
                    if !direct(item) {
                        counts.faults += 1;
                        break;
                    }
                    counts.bytes += item.2 as u64;
                    done += 1;
                }
                counts.shared += done as u64;
            }
            // Never re-enter the mapping protocol with a guard held. A
            // failed direct copy can leave a prefix written. Retry that
            // entire item, then every later item in its original order.
            for step in &group[done..] {
                let item = fill(step);
                counts.bytes += item.2 as u64;
                mapped(item);
            }
        }
    }

    fn is_fill(step: &Step) -> bool {
        matches!(step, Step::Fill(..))
    }

    // Preserve the original Step addresses. The scheduler keys planned
    // copies, waits and fills by those addresses, including resubmissions.
    fn visit<'a>(
        steps: &'a [Step],
        mut planned: impl FnMut(&[Step]) -> bool,
        mut plain: impl FnMut(&'a [Step]),
        mut fills: impl FnMut(&'a [Step]),
    ) -> u64 {
        let mut excluded = 0;
        for segment in steps.chunk_by(|a, b| is_fill(a) == is_fill(b)) {
            if !is_fill(&segment[0]) {
                plain(segment);
            } else if planned(segment) {
                excluded += segment.len() as u64;
                plain(segment);
            } else {
                fills(segment);
            }
        }
        excluded
    }

    pub(in crate::host) fn run(steps: &[Step], uploads: &[Vec<u8>], plain: impl FnMut(&[Step])) {
        let mut counts = Counts::default();
        let excluded = visit(
            steps,
            |rows| {
                PLANNED.with_borrow(|plan| {
                    !plan.is_empty()
                        && rows
                            .iter()
                            .any(|s| plan.contains_key(&(s as *const Step as usize)))
                })
            },
            plain,
            |rows| {
                let start = std::time::Instant::now();
                let before = counts.bytes;
                execute(
                    rows,
                    uploads,
                    &mut counts,
                    crate::fillclose::readable,
                    |(dst, src, len)| {
                        crate::safecopy::copy_known(src as *const u8, dst as *mut u8, len)
                    },
                    |(dst, src, len)| copy_mapped(dst as *mut u8, src as *const u8, len, false),
                );
                // One timer per accepted segment. Keep prep and byte totals
                // comparable, without rounding every sub-microsecond fill down.
                PREPARING[0].fetch_add(start.elapsed().as_micros() as u64, Relaxed);
                PREPARING[1].fetch_add(counts.bytes - before, Relaxed);
            },
        );
        counts.planned = excluded;
        counts.publish();
    }

    #[cfg(test)]
    mod tests;
}
