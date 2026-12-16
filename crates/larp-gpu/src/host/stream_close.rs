//! One native Close in flight while the submitter records subsequent work.
//! The worker owns only a reference to the object being closed. The
//! submitter releases the recording lock after that Close completes.
//! The flight still owns the allocator lease through retirement.

use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::Instant;

type Close<T, E> = fn(T) -> Result<(), E>;
type Outcome<E> = std::thread::Result<Result<(), E>>;

fn attempt<T, E>(value: T, close: Close<T, E>, timed: bool) -> (Outcome<E>, u64) {
    let start = timed.then(Instant::now);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| close(value)));
    (result, start.map_or(0, |s| s.elapsed().as_nanos() as u64))
}

struct Job<T, E> {
    // Empty before publication of the result, including on panic. A stale
    // wake cannot retain a list or close it a second time.
    value: Mutex<Option<T>>,
    result: OnceLock<Mutex<Option<(Outcome<E>, u64)>>>,
    timed: bool,
}

impl<T, E> Job<T, E> {
    /// At join, take any job whose worker has yet to start. A worker
    /// already inside Close must finish before the lease can be returned.
    fn run(&self, close: Close<T, E>) -> bool {
        let mut claimed = false;
        self.result.get_or_init(|| {
            claimed = true;
            let value = self.value.lock().unwrap().take().unwrap();
            Mutex::new(Some(attempt(value, close, self.timed)))
        });
        claimed
    }
}

pub(crate) struct Worker<T, E> {
    wake: mpsc::SyncSender<Weak<Job<T, E>>>,
    close: Close<T, E>,
}

impl<T: Send + 'static, E: Send + 'static> Worker<T, E> {
    pub(crate) fn start(init: fn(), close: Close<T, E>) -> Option<Self> {
        let (wake, jobs) = mpsc::sync_channel::<Weak<Job<T, E>>>(1);
        std::thread::Builder::new()
            .name("larp-close".into())
            .spawn(move || {
                init();
                for pending in jobs {
                    if let Some(job) = pending.upgrade() {
                        job.run(close);
                    }
                }
            })
            .ok()?;
        Some(Self { wake, close })
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Stats {
    pub worker: u64,
    pub worker_ns: u64,
    pub declined: u64,
    pub reclaimed: u64,
    pub inline_ns: u64,
    pub wait_ns: u64,
}

pub(crate) struct Stream<'w, H, T, E> {
    worker: &'w Worker<T, E>,
    release: fn(H),
    failed: fn(E) -> !,
    pending: Option<(H, Arc<Job<T, E>>)>,
    failure: Option<Outcome<E>>,
    timed: bool,
    stats: Stats,
}

impl<'w, H, T, E> Stream<'w, H, T, E> {
    pub(crate) fn new(
        worker: &'w Worker<T, E>,
        release: fn(H),
        failed: fn(E) -> !,
        timed: bool,
    ) -> Self {
        Self {
            worker,
            release,
            failed,
            pending: None,
            failure: None,
            timed,
            stats: Stats::default(),
        }
    }

    /// No wait for queue space or completion here. If the worker is
    /// behind, close the next independent recording on the caller.
    pub(crate) fn push(&mut self, hold: H, value: T) {
        if let Some((_, job)) = &self.pending {
            if job.result.get().is_none() {
                self.stats.declined += 1;
                let (outcome, ns) = attempt(value, self.worker.close, self.timed);
                self.stats.inline_ns += ns;
                self.complete(hold, outcome);
                return;
            }
            self.drain(false);
        }
        let job = Arc::new(Job {
            value: Mutex::new(Some(value)),
            result: OnceLock::new(),
            timed: self.timed,
        });
        let wake = Arc::downgrade(&job);
        self.pending = Some((hold, job));
        if self.worker.wake.try_send(wake).is_err() {
            self.stats.declined += 1;
            self.drain(true);
        }
    }

    fn drain(&mut self, refused: bool) {
        let Some((hold, job)) = self.pending.take() else {
            return;
        };
        let start = (self.timed && job.result.get().is_none()).then(Instant::now);
        let ours = job.run(self.worker.close);
        let (outcome, ns) = job.result.get().unwrap().lock().unwrap().take().unwrap();
        if ours {
            self.stats.reclaimed += u64::from(!refused);
            self.stats.inline_ns += ns;
        } else {
            self.stats.worker += 1;
            self.stats.worker_ns += ns;
            self.stats.wait_ns += start.map_or(0, |s| s.elapsed().as_nanos() as u64);
        }
        self.complete(hold, outcome);
    }

    fn complete(&mut self, hold: H, outcome: Outcome<E>) {
        (self.release)(hold);
        // Always join a previous outstanding call before reporting failure.
        // Prefer a panic to a driver error, as in dispatch_title_closes.
        if outcome.is_err() || (self.failure.is_none() && !matches!(outcome, Ok(Ok(())))) {
            self.failure = Some(outcome);
        }
    }

    fn finish(&mut self) {
        self.drain(false);
        if !std::thread::panicking() {
            match self.failure.take() {
                Some(Err(panic)) => std::panic::resume_unwind(panic),
                Some(Ok(Err(e))) => (self.failed)(e),
                _ => {}
            }
        }
    }

    pub(crate) fn join(mut self) -> Stats {
        self.finish();
        self.stats
    }
}

impl<H, T, E> Drop for Stream<'_, H, T, E> {
    fn drop(&mut self) {
        // An unwind or early return during subsequent recording must
        // neither leave work live nor allow the same list to close again.
        self.finish();
    }
}

#[cfg(test)]
#[path = "stream_close/tests.rs"]
mod tests;
