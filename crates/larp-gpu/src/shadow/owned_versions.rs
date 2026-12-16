//! Replay-only Object upload experiments. Exact CPU equality describes
//! snapshot contents only. It does not certify absence of GPU writers.
//! The observational mode always issues ordinary uploads. The separate
//! mirror mode keeps the same writes to all public destinations.

mod mirror;
mod plan;
mod recycle;
pub(crate) mod transfer;

use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Instant;

use super::{OwnedSend, Shadow};
use crate::bufobj::{Object, Sent};
use plan::{Coverage, Image, LIMIT, Plan, Reject, SLOTS, Store};

pub(super) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LARP_OBJECT_DELTAS").is_some_and(|s| s == "1"))
}

static STORE: LazyLock<Mutex<Store<Shadow>>> =
    LazyLock::new(|| Mutex::new(Store::new(LIMIT, SLOTS)));
static WINDOW: LazyLock<Mutex<Totals>> = LazyLock::new(Default::default);
const CHANNELS: usize = 3;

fn store() -> std::sync::MutexGuard<'static, Store<Shadow>> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

fn add<const N: usize>(sum: &mut [u64; N], input: [u64; N]) {
    for (n, value) in sum.iter_mut().zip(input) {
        *n += value;
    }
}

#[derive(Default)]
struct Totals {
    // Drains, real late pairs, paired-product risks under the guarded and
    // expanded projections, enclosed producer and post-send nanoseconds.
    batches: [u64; 6],
    // Rows, bytes, admitted rows, admitted bytes, padding, open rows and
    // bytes, read failures in admitted rows, missed baseline invalidations.
    input: [u64; 9],
    // Byte counts by Reject, at capture and after the real copy.
    skipped: [u64; 8],
    rejected: [u64; 8],
    // Accepted groups, final bytes, same-drain overwritten bytes, groups
    // seeding a version and seed bytes. Includes directory candidates.
    coverage: [u64; 5],
    // Pairs, bytes, identical pairs and bytes, open-lock bytes, identical
    // open-lock bytes. Separate potentially directory-writable Objects.
    matched: [[u64; 6]; CHANNELS],
    plans: [[u64; 6]; CHANNELS],
    // Matched bytes and eight-copy bytes by payload size.
    sizes: [[u64; 8]; CHANNELS],
}

impl Totals {
    fn merge(&mut self, next: Self) {
        add(&mut self.batches, next.batches);
        add(&mut self.input, next.input);
        add(&mut self.skipped, next.skipped);
        add(&mut self.rejected, next.rejected);
        add(&mut self.coverage, next.coverage);
        for i in 0..CHANNELS {
            add(&mut self.matched[i], next.matched[i]);
            add(&mut self.plans[i], next.plans[i]);
            add(&mut self.sizes[i], next.sizes[i]);
        }
    }

    fn consistent(&self) -> bool {
        let [groups, bytes, overwritten, seeds, seed_bytes] = self.coverage;
        self.input[1] == self.input[3] + self.skipped.iter().sum::<u64>()
            && self.input[3] == bytes + overwritten + self.rejected.iter().sum::<u64>()
            && groups == seeds + self.matched.iter().map(|m| m[0]).sum::<u64>()
            && bytes == seed_bytes + self.matched.iter().map(|m| m[1]).sum::<u64>()
            && (0..CHANNELS).all(|i| {
                let [count, payload, same, same_bytes, open, open_same] = self.matched[i];
                let [single, one, bounded, copies, dirty, islands] = self.plans[i];
                same + one == count
                    && open_same <= same_bytes
                    && open_same <= open
                    && single + same_bytes <= payload
                    && dirty <= bounded
                    && bounded <= single
                    && one <= copies
                    && copies <= islands
                    && self.sizes[i].iter().step_by(2).sum::<u64>() == payload
                    && self.sizes[i].iter().skip(1).step_by(2).sum::<u64>() == bounded
            })
    }

    fn compare(&mut self, index: usize, captured: &Coverage, plan: Plan) -> usize {
        let bytes = captured.longest;
        let same = plan.dirty == 0;
        let open = if captured.open { bytes } else { 0 };
        add(
            &mut self.matched[index],
            [
                1,
                bytes,
                u64::from(same),
                if same { bytes } else { 0 },
                open,
                if same { open } else { 0 },
            ],
        );
        let projections = plan.totals();
        add(&mut self.plans[index], projections);
        let size = [64 << 10, 256 << 10, 1 << 20].partition_point(|&limit| limit < bytes);
        self.sizes[index][size * 2] += bytes;
        self.sizes[index][size * 2 + 1] += projections[2];
        projections[3] as usize
    }
}

/// No registration lookup under OWNED_SENDS. First use takes the locks
/// in the opposite order. All checks here touch retained objects only.
fn shape(shadow: &Shadow, object: &Object) -> Result<(), Reject> {
    if !shadow.owned
        || shadow.taken
        || shadow.pieces
        || shadow.fed
        || shadow.window
        || shadow.object_direct.is_some()
        || shadow.mapped
        || !shadow.data.is_null()
        || shadow.card.is_some()
        || shadow.readback.is_some()
        || shadow.lines.is_some()
        || object.start as u64 != shadow.start
        || object.len as u64 != shadow.len
        || object.len == 0
        || shadow.start.checked_add(shadow.len).is_none()
    {
        return Err(Reject::Shape);
    }
    if !object.in_class() {
        return Err(Reject::Class);
    }
    Ok(())
}

/// Called only after dropping OWNED_SENDS and with no store guard held.
/// Exercise both live registries. A lock race or ambiguous registration
/// discards the observation. These point checks are not writer exclusion.
fn registered(shadow: &Arc<Shadow>) -> Result<(), Reject> {
    let object = shadow.uploaded.as_ref().ok_or(Reject::Shape)?;
    shape(shadow, object)?;
    if !crate::bufobj::at(object.start).is_some_and(|o| Arc::ptr_eq(&o, object)) {
        return Err(Reject::Registry);
    }
    let map = super::BUFFERS.try_read().map_err(|_| Reject::Busy)?;
    let end = shadow.start + shadow.len;
    let mut entries = map.range((shadow.start, 0)..(end, 0));
    let Some((&(start, _), entry)) = entries.next() else {
        return Err(Reject::Registry);
    };
    if start != shadow.start
        || entry.end != end
        || entry.taken
        || entries.next().is_some()
        || !entry
            .object
            .as_ref()
            .is_some_and(|o| Arc::ptr_eq(o, object))
        || !entry
            .shadow
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, shadow))
    {
        return Err(Reject::Registry);
    }
    Ok(())
}

struct Sample {
    image: Image<Shadow>,
    captured: Coverage,
    drained: Coverage,
    index: usize,
}

#[derive(Default)]
pub(crate) struct Batch {
    pending: Vec<Sample>,
    totals: Totals,
}

impl Batch {
    fn slot(&mut self, key: &Arc<Shadow>, len: usize, first: bool) -> Result<usize, Reject> {
        if let Some(i) = self.pending.iter().position(|p| p.image.matches(key)) {
            // Only a recycled first use can require a longer suffix.
            if first || len > self.pending[i].image.data.len() {
                return Err(Reject::Incomplete);
            }
            return Ok(i);
        }
        let image = store().admit(key, len)?;
        self.pending.push(Sample {
            image,
            captured: Coverage::default(),
            drained: Coverage::default(),
            index: 0,
        });
        Ok(self.pending.len() - 1)
    }

    /// One title read at the normal instant, with the ordinary zero-on-fault
    /// rule. Only admitted snapshots take a detour through cached CPU RAM.
    /// The caller has already cleared the real recycled suffix.
    pub(super) fn capture(
        &mut self,
        key: &Arc<Shadow>,
        object: &Object,
        why: Sent,
        into: &mut [u8],
        len: u64,
    ) {
        let start = Instant::now();
        let first = matches!(why, Sent::First);
        let open = object.lock_open();
        let slot = shape(key, object).and_then(|()| self.slot(key, len as usize, first));
        let mut counts = [
            1,
            len,
            0,
            0,
            len - key.len,
            u64::from(open),
            if open { len } else { 0 },
            0,
            0,
        ];
        match slot {
            Ok(i) => {
                let sample = &mut self.pending[i];
                let data = &mut sample.image.data[..into.len()];
                let read = super::read_object(object, data);
                into.copy_from_slice(data);
                crate::bufobj::sent(object, why, data);
                sample.captured.record(len, first, open, !read);
                counts[2] = 1;
                counts[3] = len;
                counts[7] = u64::from(!read);
            }
            Err(reason) => {
                self.totals.skipped[reason as usize] += len;
                super::write_object(object, why, into);
            }
        }
        add(&mut self.totals.input, counts);
        self.totals.batches[4] += start.elapsed().as_nanos() as u64;
    }

    /// After Host::copy_send/copy_batches and before the destination holds
    /// are dropped. Real sends always used the unmodified full images.
    pub(crate) fn published(mut self: Box<Self>, sends: &[OwnedSend], paired_rows: usize) {
        let started = Instant::now();
        self.totals.batches[0] = 1;
        self.totals.batches[1] = u64::from(paired_rows > 0);
        for (i, send) in sends.iter().enumerate() {
            if !send.copy.uploaded() {
                continue;
            }
            if let Some(p) = self
                .pending
                .iter_mut()
                .find(|p| p.image.matches(&send.copy))
            {
                p.drained.record(send.len, false, false, false);
                p.index = i;
            } else {
                // A skipped upload also changes the baseline. Never compare a
                // future snapshot with a version from before this drain.
                self.totals.input[8] += u64::from(store().take(&send.copy).is_some());
            }
        }
        let mut rows = [sends.len(); 2];
        for sample in self.pending {
            let Sample {
                image,
                captured,
                drained,
                index,
            } = sample;
            let size = image.data.len();
            let Some(key) = sends
                .get(index)
                .map(|s| &s.copy)
                .filter(|k| image.matches(k))
            else {
                store().discard(&image);
                self.totals.rejected[Reject::Incomplete as usize] += captured.bytes;
                continue;
            };
            let prior = store().take(key);
            let check = captured
                .check(&drained, size)
                .and_then(|()| registered(key));
            if let Err(reason) = check {
                self.totals.rejected[reason as usize] += captured.bytes;
                continue;
            }
            let plan = prior
                .as_ref()
                .filter(|_| !captured.first)
                .and_then(|old| Plan::compare(&old.data, &image.data));
            if let Err(reason) = registered(key) {
                self.totals.rejected[reason as usize] += captured.bytes;
                continue;
            }
            let bytes = size as u64;
            add(
                &mut self.totals.coverage,
                [1, bytes, captured.bytes - bytes, 0, 0],
            );
            let channel = if key
                .object_directory_seen
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                2
            } else {
                usize::from(plan::directory_possible(key.start, key.len))
            };
            let pieces = match plan {
                Some(plan) => self.totals.compare(channel, &captured, plan),
                None => {
                    self.totals.coverage[3] += 1;
                    self.totals.coverage[4] += bytes;
                    1
                }
            };
            // Grouping the same destination within this drain still leaves
            // one full copy for a potential directory writer.
            rows[0] = rows[0] - captured.events + if channel == 0 { pieces } else { 1 };
            rows[1] = rows[1] - captured.events + pieces;
            drop(prior);
            store().retain(image);
        }
        for (i, n) in rows.into_iter().enumerate() {
            self.totals.batches[2 + i] = u64::from(n.saturating_mul(paired_rows) > 4096);
        }
        self.totals.batches[5] = started.elapsed().as_nanos() as u64;
        WINDOW
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .merge(self.totals);
    }
}

pub(super) fn line(frames: f64) {
    if !enabled() {
        return;
    }
    let window = std::mem::take(&mut *WINDOW.lock().unwrap_or_else(|e| e.into_inner()));
    let cache = store().usage();
    tracing::info!(
        frames = frames as u64, consistent = window.consistent(),
        limits = ?[LIMIT, SLOTS, plan::QUANTUM], cache = ?cache,
        batches = ?window.batches, input = ?window.input, skipped = ?window.skipped,
        rejected = ?window.rejected, coverage = ?window.coverage, matched = ?window.matched,
        plans = ?window.plans, sizes = ?window.sizes,
        "Object snapshot delta projections after real sends (LARP_OBJECT_DELTAS)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consistency_detects_lost_or_double_charged_uploads() {
        let mut window = Totals::default();
        for i in 0..CHANNELS {
            let mut part = Totals::default();
            part.input[1] = 40;
            part.input[3] = 36;
            part.skipped[Reject::Budget as usize] = 4;
            part.rejected[Reject::Registry as usize] = 8;
            part.coverage = [3, 24, 4, 1, 8];
            let mut seen = Coverage::default();
            seen.record(8, false, true, false);
            part.compare(i, &seen, Plan::compare(&[1; 8], &[1; 8]).unwrap());
            part.compare(i, &seen, Plan::compare(&[1; 8], &[2; 8]).unwrap());
            assert!(part.consistent());
            window.merge(part);
        }
        assert!(window.consistent());
        window.coverage[2] += 4;
        assert!(!window.consistent());
        window.coverage[2] -= 4;
        window.sizes[2][0] -= 8;
        assert!(!window.consistent());
    }
}
