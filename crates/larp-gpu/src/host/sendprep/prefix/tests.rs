use super::*;

fn data() -> Drain {
    use ThinReadyKind::*;
    let slots = [(Worker, 7), (Direct, 10), (Inline, 24), (UpperBound, 29)]
        .iter()
        .enumerate()
        .map(|(index, &(kind, at_us))| ThinReady { index, kind, at_us })
        .collect();
    Drain {
        entry: 10,
        finished: 30,
        slots: Some(slots),
    }
}

fn pair(id: u64) -> Trial {
    let mut t = Trial::new(64, 16, 31, data(), &[0, 2, 4]).unwrap();
    for (j, n) in [id, id + 65536].into_iter().enumerate() {
        let start = 32 + 10 * j as u64;
        t.groups[j].start = start;
        t.stamp(j, n, 100 + j as u64, 1000, 0, (start + 1, start + 2));
        t.groups[j].submitted = start + 5;
        t.groups[j].fence = 10 + j as u64;
    }
    t
}

#[test]
fn only_verified_cuts_covering_the_entire_input() {
    let t = Trial::new(64, 16, 31, data(), &[0, 1, 3, 4]).unwrap();
    assert_eq!(t.groups.map(|g| g.ready), [7, 24, 29]);
    assert_eq!(t.groups[1].sources, [0, 1, 1, 0]);
    assert_eq!(t.groups[2].sources, [0, 0, 0, 1]);
    for cuts in [
        &[0, 4][..],
        &[0, 1, 2, 3, 4],
        &[1, 2, 4],
        &[0, 2, 3],
        &[0, 2, 2, 4],
        &[0, 3, 1, 4],
    ] {
        assert!(Trial::new(1, 0, 30, data(), cuts).is_none());
    }
    let validate = |d| Trial::new(1, 0, 30, d, &[0, 2, 4]).is_none();
    let mut d = data();
    d.slots.as_mut().unwrap().swap(1, 2);
    assert!(validate(d));
    let mut d = data();
    d.slots.as_mut().unwrap()[0].at_us = 31;
    assert!(validate(d));
    assert!(validate(Drain {
        slots: None,
        ..data()
    }));
    assert!(validate(Drain {
        entry: 31,
        ..data()
    }));
    assert!(validate(Drain {
        finished: 31,
        ..data()
    }));
}

#[test]
fn full_ids_and_multiperiod_ranges_survive_compaction() {
    let mut r = Ring::new();
    let mut matched = Vec::new();
    r.add(pair(2)).unwrap();
    r.add(pair(1)).unwrap();
    assert_eq!(r.add(pair(65537)), Err(6));
    r.land(1 + 2 * 65536, 100, 1000, 0, 7, 8);
    r.land(1, 100, 1000, 92, 101, 108);
    r.land(1, 100, 1000, 108, 104, 112);
    r.land(2, 100, 1000, 60, 70, 76);
    r.land(65538, 101, 1000, 76, 77, 88);
    assert_eq!(r.drain(&mut matched), (0, 0));
    assert_eq!(matched.len(), 1);
    assert_eq!(r.by_id[&65537], (0, 1));
    r.land(65537, 101, 1000, 112, 115, 180);
    assert_eq!(r.drain(&mut matched), (0, 0));
    assert_eq!(matched.len(), 2);
    let g = matched[1].groups[0];
    assert_eq!((g.reach, g.first, g.last, g.spans), (92, 101, 112, 2));
    assert!(r.by_id.is_empty());
}

#[test]
fn incomplete_stale_or_unordered_attachments_do_not_match() {
    let mut r = Ring::new();
    assert!(pair(1).valid());
    for i in 0..11 {
        let mut t = pair(1);
        match i {
            0 => t.groups[0].id = 0,
            1 => t.groups[1].fence = 10,
            2 => t.groups[1].start = 36,
            3 => t.groups[0].before = 36,
            4 => t.groups[1].submitted = 43,
            5 => t.groups[1].clock = 99,
            6 => t.groups[0].clock = 0,
            7 => t.hz = 0,
            8 => t.stamp(0, 4, 99, 1000, 1, (34, 35)),
            9 => t.begin(2),
            _ => t.finish(0, 15, crate::queues::GRAPHICS),
        }
        assert_eq!(r.add(t), Err(3));
    }
    let mut matched = Vec::new();
    for (clock, hz, first, end) in [
        (0, 1000, 105, 110),
        (101, 999, 105, 110),
        (101, 1000, 105, 104),
        (101, 1000, 101, 110),
        (101, 1000, 0, 105),
    ] {
        r.add(pair(1)).unwrap();
        r.land(1, 100, 1000, 77, 90, 104);
        r.land(65537, clock, hz, 104, first, end);
        assert_eq!(r.drain(&mut matched), (1, 0));
    }
    assert!(matched.is_empty());
}

#[test]
fn bounded_buffer_expires_unobserved_calls() {
    let mut r = Ring::new();
    let mut matched = Vec::new();
    for id in 1..=CAP as u64 {
        r.add(pair(id)).unwrap();
    }
    assert_eq!(r.add(pair(900)), Err(5));
    r.land(1, 100, 1000, 80, 103, 106);
    for _ in 1..MAX_AGE {
        assert_eq!(r.drain(&mut matched), (0, 0));
    }
    assert_eq!(r.drain(&mut matched), (0, CAP));
    assert!(matched.is_empty() && r.calls.is_empty() && r.by_id.is_empty());
    r.add(pair(1)).unwrap();
}

#[test]
fn sampling_uses_high_bits_and_survives_counter_wrap() {
    let n = (1..=65536).filter(|&i| sample(i)).count();
    assert!((800..1250).contains(&n));
    assert!((1..=4096).any(|i| sample(i) != sample(i + 65536)));
    let _ = sample(u64::MAX);
}
