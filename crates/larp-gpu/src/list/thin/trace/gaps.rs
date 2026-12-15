//! Join immediate title sends to the last recording to finish. No list,
//! driver object, title pointer or resource is kept alive by a sample.
//! Unsent time in thin_submitted is always a suffix of that call. Use its
//! measured length and the local end instant, never the later send time.
use super::{Duration, Instant, RecordingTrace};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    cfg!(feature = "replay") && *ON.get_or_init(|| {
        std::env::var_os("LARP_THIN_GAPS").is_some_and(|v| v == "1") && crate::cardzones::times()
    })
}

#[derive(Clone, Default)]
struct Sample {
    end: Option<Instant>,
    last: Option<Arc<RecordingTrace>>,
}

thread_local! {
    static CALL: RefCell<Sample> = RefCell::new(Sample::default());
}

pub(crate) fn clear() {
    CALL.take();
}

pub(in crate::list::thin) fn capture(last: Option<Arc<RecordingTrace>>) {
    CALL.replace(Sample { end: None, last });
}

pub(crate) fn seal() {
    CALL.with_borrow_mut(|sample| sample.end = Some(Instant::now()));
}

// The join runs after GPU completion, when spans are sorted. Slots can
// wrap on long frames. Always check the full submission ID before use.
const CAPACITY: usize = 4096;
type Slot = Mutex<Option<(u64, Sample)>>;

fn slot(submission: u64) -> &'static Slot {
    static HISTORY: OnceLock<Box<[Slot]>> = OnceLock::new();
    &HISTORY.get_or_init(|| (0..CAPACITY).map(|_| Slot::default()).collect())[submission as usize % CAPACITY]
}

pub(crate) fn sent(submission: u64) {
    CALL.with_borrow(|sample| {
        if sample.end.is_some() {
            let mut entry = slot(submission).lock().unwrap_or_else(|e| e.into_inner());
            *entry = Some((submission, sample.clone()));
        }
    });
}

fn find(entry: &Slot, id: u64) -> Option<Sample> {
    let locked = entry.lock().unwrap_or_else(|e| e.into_inner());
    let (saved, sample) = locked.as_ref()?;
    (*saved == id).then(|| sample.clone())
}

#[derive(Default)]
pub(crate) struct Totals {
    gaps: u64,
    thin: Duration,
    missing: Duration,
    no_late: Duration,
    overflow: Duration,
    translating: Duration,
    inline: Duration,
    closing: Duration,
    before_or_between: Duration,
    after: Duration,
    sampled: Duration,
    below_one: Duration,
    cycles: u64,
    calls: u64,
    sampled_chunks: usize,
}

impl Totals {
    pub(crate) fn add(&mut self, submission: u64, ticks: u64, hz: u64) {
        // Ages::split has already rejected zero frequency and invalid clocks.
        let ns = (u128::from(ticks) * 1_000_000_000 + u128::from(hz / 2)) / u128::from(hz);
        self.observe(Duration::from_nanos(ns as u64), find(slot(submission), submission));
    }

    fn observe(&mut self, elapsed: Duration, sample: Option<Sample>) {
        self.gaps += 1;
        self.thin += elapsed;
        let Some(Sample { end: Some(end), last }) = sample else {
            self.missing += elapsed;
            return;
        };
        let Some(start) = end.checked_sub(elapsed) else {
            self.missing += elapsed;
            return;
        };
        let Some(t) = last else {
            self.no_late += elapsed;
            return;
        };
        let Some(finished) = t.finished.filter(|&f| f <= end) else {
            self.missing += elapsed;
            return;
        };
        let finish = finished.max(start);
        let w = t.window(start, finish);
        self.overflow += w.unknown;
        self.translating += w.translate;
        self.inline += w.inline;
        self.closing += w.close_chunk;
        self.before_or_between += w.leading + w.inter_chunk + w.trailing;
        self.after += end - finish;
        self.sampled += w.sampled;
        self.below_one += w.below_one;
        self.cycles += w.full_cycles;
        self.calls += w.sampled_calls;
        self.sampled_chunks += w.cycle_samples;
    }

    pub(crate) fn report(&self, frames: f64) {
        debug_assert_eq!(self.thin, self.missing + self.no_late + self.overflow + self.translating
            + self.before_or_between + self.after);
        tracing::info!(
            frames = frames as u64, gaps = self.gaps,
            thin_ns = self.thin.as_nanos() as u64,
            missing_ns = self.missing.as_nanos() as u64,
            no_late_ns = self.no_late.as_nanos() as u64,
            overflow_ns = self.overflow.as_nanos() as u64,
            translate_ns = self.translating.as_nanos() as u64,
            inline_ns = self.inline.as_nanos() as u64,
            closing_ns = self.closing.as_nanos() as u64,
            between_ns = self.before_or_between.as_nanos() as u64,
            after_ns = self.after.as_nanos() as u64,
            sampled_ns = self.sampled.as_nanos() as u64,
            below_one_ns = self.below_one.as_nanos() as u64,
            cycles = self.cycles, calls = self.calls, chunks = self.sampled_chunks,
            "unsent overlap with last deferred recording (LARP_THIN_GAPS)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Chunk;

    #[test]
    fn split_send_only_counts_intersection_and_samples_whole_chunks() {
        let base = Instant::now();
        let us = Duration::from_micros;
        let mut trace = RecordingTrace::default();
        for (start, worker, cycles) in [(0, true, 40_000), (12, false, 5_000)] {
            trace.chunk(Chunk {
                start: base + us(start), duration: us(10), calls: 3, closed: !worker,
                worker, tid: 2, cycles: Some(cycles),
            });
        }
        trace.finished = Some(base + us(24));
        let sample = Sample { end: Some(base + us(30)), last: Some(Arc::new(trace)) };
        let mut sums = Totals::default();
        sums.observe(us(25), Some(sample.clone()));
        assert_eq!((sums.translating, sums.inline, sums.closing), (us(15), us(10), us(10)));
        assert_eq!((sums.sampled, sums.below_one, sums.calls, sums.cycles), (us(10), us(10), 3, 5_000));
        assert_eq!((sums.before_or_between, sums.after), (us(4), us(6)));
        sums.observe(us(4), Some(sample));
        assert_eq!((sums.translating, sums.after), (us(15), us(10)));
        sums.report(1.0);
    }

    #[test]
    fn distinguish_lost_join_from_no_late_recording() {
        let slot = Mutex::new(Some((17, Sample { end: Some(Instant::now()), last: None })));
        let mut sums = Totals::default();
        sums.observe(Duration::from_micros(30), find(&slot, 17));
        sums.observe(Duration::from_micros(20), find(&slot, 17 + CAPACITY as u64));
        assert_eq!((sums.no_late.as_micros(), sums.missing.as_micros()), (30, 20));
        sums.report(1.0);
    }
}
