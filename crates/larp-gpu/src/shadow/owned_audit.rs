//! Metadata for staged object and taken uploads with LARP_SUBMIT_TIMINGS.
//! One batch is accumulated under the existing send lock. Publish it only
//! after dropping that lock. Neither the title nor the mapping is read here.

use super::Upload;
use std::sync::Mutex;

#[derive(Clone, Copy, Default)]
pub(super) struct Class {
    // First and subsequent count/bytes, padding, dedicated count/bytes,
    // elapsed snapshot nanoseconds. Payloads exclude padding throughout.
    totals: [u64; 8],
    sizes: [u64; 4],
}

impl Class {
    const EMPTY: Class = Class { totals: [0; 8], sizes: [0; 4] };

    pub(super) fn record(
        &mut self,
        why: Upload,
        payload: u64,
        reserved: u64,
        dedicated: bool,
        ns: u64,
    ) {
        let i = match why {
            Upload::First => 0,
            Upload::Written => 2,
            Upload::Readback => return,
        };
        self.totals[i] += 1;
        self.totals[i + 1] += payload;
        self.totals[4] += reserved - payload;
        if dedicated {
            self.totals[5] += 1;
            self.totals[6] += payload;
        }
        self.totals[7] += ns;
        let size = [64 << 10, 256 << 10, 1 << 20].partition_point(|&limit| limit < payload);
        self.sizes[size] += payload;
    }

    fn merge(&mut self, other: Self) {
        for (total, n) in self.totals.iter_mut().zip(other.totals) {
            *total += n;
        }
        for (total, n) in self.sizes.iter_mut().zip(other.sizes) {
            *total += n;
        }
    }
}

#[derive(Default)]
pub(super) struct Batch {
    pub(super) object: Class,
    pub(super) taken: Class,
}

impl Batch {
    pub(super) const EMPTY: Batch = Batch { object: Class::EMPTY, taken: Class::EMPTY };
}

struct Window {
    batch: Batch,
    sources: [u64; 6],
}

impl Window {
    fn publish(&mut self, batch: Batch) {
        self.batch.object.merge(batch.object);
        self.batch.taken.merge(batch.taken);
    }

    fn take(&mut self, sources: [u64; 6]) -> (Batch, [u64; 6]) {
        let previous = std::mem::replace(&mut self.sources, sources);
        let delta = std::array::from_fn(|i| sources[i].wrapping_sub(previous[i]));
        (std::mem::take(&mut self.batch), delta)
    }
}

static WINDOW: Mutex<Window> = Mutex::new(Window { batch: Batch::EMPTY, sources: [0; 6] });

pub(super) fn publish(batch: Batch) {
    WINDOW.lock().unwrap_or_else(|e| e.into_inner()).publish(batch);
}

pub(super) fn line(frames: f64) {
    if !crate::submitzones::measuring() {
        return;
    }
    let (batch, sources) = WINDOW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take(crate::bufobj::upload_totals());
    tracing::info!(
        frames = frames as u64,
        object = ?batch.object.totals,
        object_sizes = ?batch.object.sizes,
        taken = ?batch.taken.totals,
        taken_sizes = ?batch.taken.sizes,
        object_sources = ?sources,
        "owned staging totals before copy planning (LARP_SUBMIT_TIMINGS)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_buckets_exclude_padding_and_readbacks() {
        let mut c = Class::default();
        c.record(Upload::First, 123, 65536, false, 50);
        let mut total = 0;
        for limit in [64 << 10, 256 << 10, 1 << 20] {
            for payload in [limit, limit + 1] {
                c.record(Upload::Written, payload, payload, false, 10);
                total += payload;
            }
        }
        c.record(Upload::Readback, 1 << 24, 1 << 24, true, 9000);
        assert_eq!(c.totals, [1, 123, 6, total, 65536 - 123, 0, 0, 110]);
        assert_eq!(c.sizes, [65659, 327681, 1310721, 1048577]);
        assert_eq!(c.sizes.iter().sum::<u64>(), total + 123);
    }

    #[test]
    fn report_merges_drains_and_moves_each_counter_once() {
        let mut w = Window { batch: Batch::EMPTY, sources: [0; 6] };
        let big = 5 << 20;
        for _ in 0..2 {
            let mut b = Batch::default();
            b.object.record(Upload::Written, big, big, true, 300);
            b.taken.record(Upload::First, 32, 32, false, 7);
            w.publish(b);
        }
        let sources = [1, 15, 3, 2 * big + 20, 1, 20];
        let (b, delta) = w.take(sources);
        assert_eq!(b.object.totals, [0, 0, 2, 2 * big, 0, 2, 2 * big, 600]);
        assert_eq!(b.object.sizes, [0, 0, 0, 2 * big]);
        assert_eq!(b.taken.totals, [2, 64, 0, 0, 0, 0, 0, 14]);
        assert_eq!(b.taken.sizes, [64, 0, 0, 0]);
        assert_eq!(delta, sources);
        let (empty, delta) = w.take([1, 15, 4, 2 * big + 60, 2, 60]);
        assert_eq!(empty.object.totals, [0; 8]);
        assert_eq!(empty.taken.sizes, [0; 4]);
        assert_eq!(delta, [0, 0, 1, 40, 1, 40]);
    }
}
