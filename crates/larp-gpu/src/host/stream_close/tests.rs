use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

const LIMIT: Duration = Duration::from_secs(5);

struct List {
    owner: std::thread::ThreadId,
    calls: AtomicUsize,
    returned: AtomicBool,
    releases: AtomicUsize,
}

enum Action {
    Run,
    Error,
    Panic,
}

struct Native {
    list: Arc<List>,
    action: Action,
    block: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
}

fn recording(action: Action) -> (Arc<List>, Native) {
    let list = Arc::new(List {
        owner: std::thread::current().id(),
        calls: AtomicUsize::new(0),
        returned: AtomicBool::new(false),
        releases: AtomicUsize::new(0),
    });
    (
        list.clone(),
        Native {
            list,
            action,
            block: None,
        },
    )
}

fn gate(native: &mut Native) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (start, started) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    native.block = Some((start, resumed));
    (started, resume)
}

fn close(native: Native) -> Result<(), usize> {
    assert_eq!(native.list.calls.fetch_add(1, SeqCst), 0);
    if let Some((start, resume)) = native.block {
        start.send(()).unwrap();
        resume.recv_timeout(LIMIT).unwrap();
    }
    native.list.returned.store(true, SeqCst);
    match native.action {
        Action::Run => Ok(()),
        Action::Error => Err(37),
        Action::Panic => panic!("native close"),
    }
}

fn release(list: &List) {
    assert_eq!(std::thread::current().id(), list.owner);
    assert!(list.returned.load(SeqCst));
    assert_eq!(list.releases.fetch_add(1, SeqCst), 0);
}

fn failed(code: usize) -> ! {
    std::panic::panic_any(code);
}

fn check(list: &Arc<List>) {
    assert_eq!(list.calls.load(SeqCst), 1);
    assert_eq!(list.releases.load(SeqCst), 1);
    assert_eq!(Arc::strong_count(list), 1);
}

#[test]
fn busy_worker_falls_back_inline_while_the_first_list_remains_leased() {
    let worker = Worker::start(|| {}, close).unwrap();
    let (first, mut a) = recording(Action::Run);
    let (next, b) = recording(Action::Run);
    let (started, resume) = gate(&mut a);
    let mut stream = Stream::new(&worker, release, failed, true);
    stream.push(&first, a);
    started.recv_timeout(LIMIT).unwrap();
    stream.push(&next, b);
    check(&next);
    assert_eq!(first.releases.load(SeqCst), 0);
    resume.send(()).unwrap();
    let stats = stream.join();
    assert_eq!((stats.worker, stats.declined, stats.reclaimed), (1, 1, 0));
    check(&first);
}

#[test]
fn preempted_before_claim_loses_to_join_without_retaining_a_native_reference() {
    let (wake, pending) = mpsc::sync_channel(1);
    let worker = Worker { wake, close };
    let (list, native) = recording(Action::Run);
    let mut stream = Stream::new(&worker, release, failed, false);
    stream.push(&list, native);
    // Even a worker holding a strong job reference may be descheduled.
    let delayed = pending.recv_timeout(LIMIT).unwrap().upgrade().unwrap();
    let stats = stream.join();
    assert_eq!((stats.worker, stats.reclaimed), (0, 1));
    check(&list);
    assert!(!delayed.run(close));
    check(&list);
}

#[test]
fn full_channel_disconnect_and_early_return_leave_no_jobs() {
    let (wake, pending) = mpsc::sync_channel(1);
    let worker = Worker { wake, close };
    let (a, first) = recording(Action::Run);
    let (b, second) = recording(Action::Run);
    let (c, third) = recording(Action::Run);
    let mut earlier = Stream::new(&worker, release, failed, false);
    earlier.push(&a, first);
    let mut later = Stream::new(&worker, release, failed, false);
    later.push(&b, second);
    check(&b);
    drop(earlier);
    check(&a);
    assert!(pending.recv_timeout(LIMIT).unwrap().upgrade().is_none());
    drop(pending);
    later.push(&c, third);
    check(&c);
    assert_eq!(later.join().declined, 2);
}

#[test]
#[cfg(panic = "unwind")]
fn panic_and_driver_errors_propagate_after_all_holds_are_released() {
    let worker = Worker::start(|| {}, close).unwrap();
    for (first_action, other_action, was_panic) in [
        (Action::Error, Action::Run, false),
        (Action::Run, Action::Error, false),
        (Action::Panic, Action::Error, true),
        (Action::Error, Action::Panic, true),
    ] {
        let (first, mut a) = recording(first_action);
        let (other, b) = recording(other_action);
        let (started, resume) = gate(&mut a);
        let reported = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut stream = Stream::new(&worker, release, failed, false);
            stream.push(&first, a);
            started.recv_timeout(LIMIT).unwrap();
            stream.push(&other, b);
            check(&other);
            assert_eq!(first.releases.load(SeqCst), 0);
            resume.send(()).unwrap();
            stream.join();
        }))
        .unwrap_err();
        if was_panic {
            assert_eq!(reported.downcast_ref::<&str>(), Some(&"native close"));
        } else {
            assert_eq!(reported.downcast_ref::<usize>(), Some(&37));
        }
        check(&first);
        check(&other);
    }
}

#[test]
#[cfg(panic = "unwind")]
fn caller_unwind_drains_even_when_close_itself_fails() {
    let (wake, pending) = mpsc::sync_channel(1);
    let worker = Worker { wake, close };
    let (list, native) = recording(Action::Error);
    let reported = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut stream = Stream::new(&worker, release, failed, false);
        stream.push(&list, native);
        panic!("subsequent preparation");
    }))
    .unwrap_err();
    assert_eq!(
        reported.downcast_ref::<&str>(),
        Some(&"subsequent preparation")
    );
    assert!(pending.recv_timeout(LIMIT).unwrap().upgrade().is_none());
    check(&list);
}

#[test]
fn concurrent_producers_account_for_each_job_once() {
    let worker = Worker::start(|| {}, close).unwrap();
    std::thread::scope(|threads| {
        for _ in 0..4 {
            threads.spawn(|| {
                for _ in 0..16 {
                    let (holds, jobs): (Vec<_>, Vec<_>) =
                        (0..64).map(|_| recording(Action::Run)).unzip();
                    let mut stream = Stream::new(&worker, release, failed, false);
                    for (list, job) in holds.iter().zip(jobs) {
                        stream.push(list, job);
                        std::thread::yield_now();
                    }
                    let stats = stream.join();
                    assert_eq!(stats.worker + stats.declined + stats.reclaimed, 64);
                    for list in &holds {
                        check(list);
                    }
                }
            });
        }
    });
}
