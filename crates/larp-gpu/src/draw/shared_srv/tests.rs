use super::*;
use std::sync::Barrier;

#[test]
fn shared_srv_requires_whole_ordered_generation_vector_and_same_heap() {
    let a = 1;
    let b = 1;
    let slots = [4, 7, 4, 11];
    let mut scratch = [0; MAX];
    let mut seen = Vec::new();
    let got = collect(&slots, &mut scratch, |s| {
        seen.push(s);
        Some(3 << 32 | u64::from(s))
    })
    .unwrap();
    let original = got.to_vec();
    assert_eq!(seen, slots);
    assert!(matches(&a, &a, &original, got));
    assert!(!matches(&b, &a, &original, got));
    assert!(!matches(&a, &a, &original, &got[1..]));
    let mut words = original.clone();
    words.swap(1, 2);
    assert!(!matches(&a, &a, &original, &words));
    for i in 0..slots.len() {
        let mut words = original.clone();
        words[i] += 2 << 32;
        assert!(!matches(&a, &a, &original, &words));
        let mut n = 0;
        assert!(
            collect(&slots, &mut scratch, |s| {
                n += 1;
                (n != i + 1).then_some(u64::from(s))
            })
            .is_none()
        );
        assert_eq!(n, i + 1);
    }
    for size in [0, 1, 3, MAX + 1] {
        assert!(collect(&vec![0; size], &mut scratch, |_| panic!()).is_none());
    }
}

#[test]
fn shared_srv_directory_is_weak_nonblocking_and_never_overwrites_a_live_run() {
    let cell = Cell::new();
    let a = Arc::new(12);
    let b = Arc::new(12);
    let lock = cell.0.lock().unwrap();
    assert!(cell.get().is_none());
    assert!(!cell.offer(&a));
    drop(lock);
    assert!(cell.offer(&a));
    let held = cell.get().unwrap().unwrap();
    assert!(Arc::ptr_eq(&a, &held));
    drop(a);
    assert!(!cell.offer(&b));
    drop(held);
    assert!(cell.get().unwrap().is_none());
    assert!(cell.offer(&b));
    assert!(Arc::ptr_eq(&cell.get().unwrap().unwrap(), &b));
}

#[test]
fn shared_srv_retains_every_part_until_the_last_use_even_on_abandoned_tail() {
    let source = Arc::new(1);
    let run = Arc::new(2);
    let mut parts = Vec::new();
    let mut c = Chain::new();
    c.runs.push(run.clone());
    c.attach(11, |p| parts.push(p));
    c.attach(11, |_| panic!("duplicate hold"));
    c.attach(22, |p| parts.push(p));
    // Earlier part is queued. Last part is abandoned without running.
    drop(parts.pop());
    c.finish(source.clone());
    assert_eq!(Arc::strong_count(&run), 2);
    assert_eq!(Arc::strong_count(&source), 2);
    let repeat = parts[0].clone();
    drop(parts);
    assert_eq!(Arc::strong_count(&run), 2);
    drop(repeat);
    assert_eq!(Arc::strong_count(&source), 1);
    assert_eq!(Arc::strong_count(&run), 1);
}

#[test]
fn shared_srv_each_consumer_owns_its_sources_through_independent_retirement() {
    let cell = Cell::new();
    let mut first = Chain::new();
    let mut second = Chain::new();
    let run = Arc::new([8, 9, 8, 10]);
    let a = Arc::new(11);
    let b = Arc::new(22);
    assert!(cell.offer(&run));
    first.runs.push(run);
    second.runs.push(cell.get().unwrap().unwrap());
    let mut first_part = None;
    first.attach(77, |p| first_part = Some(p));
    drop(first_part); // first host reset before its State
    let mut second_part = None;
    second.attach(88, |p| second_part = Some(p));
    second.finish(b.clone());
    first.finish(a.clone());
    assert_eq!(Arc::strong_count(&a), 1);
    assert_eq!(Arc::strong_count(&b), 2);
    assert_eq!(*cell.get().unwrap().unwrap(), [8, 9, 8, 10]);
    drop(second_part);
    assert!(cell.get().unwrap().is_none());
    assert_eq!(Arc::strong_count(&b), 1);
}

#[test]
fn shared_srv_cap_includes_racing_unpublished_destinations() {
    let budget = Budget::new();
    let head = budget.claim(SLOTS - 8).unwrap();
    assert!(budget.claim(u32::MAX).is_none());
    assert!(budget.claim(0).is_none());
    let gate = Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                let charge = budget.claim(4);
                gate.wait();
                gate.wait();
                drop(charge);
            });
        }
        gate.wait();
        let live = budget.live.load(Relaxed);
        let extra = budget.claim(1);
        gate.wait();
        assert_eq!(live, SLOTS);
        assert!(extra.is_none());
    });
    assert_eq!(budget.peak.load(Relaxed), SLOTS);
    drop(head);
    assert_eq!(budget.live.load(Relaxed), 0);
}
