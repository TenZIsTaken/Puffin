use super::*;
use std::cmp::Reverse;
use survey::fixture;

const KEY: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 0x70001, 28, 1, 0, 0x109, 0, 0];
const A: Name = Name {
    path: 17,
    index: 4,
    first: 1,
};
const B: Name = Name { index: 5, ..A };

fn owner(serial: u32, width: u16, since: u64) -> Owner {
    Owner {
        serial,
        width: Reverse(width),
        since,
    }
}

fn pair() -> [Owner; 2] {
    [owner(9, 4, 83), owner(9, 2, 42)]
}

fn rows() -> [Row; 2] {
    let [a, b] = pair();
    [
        Row {
            owner: a,
            resource: 1,
        },
        Row {
            owner: b,
            resource: 2,
        },
    ]
}

fn page() -> Page {
    fixture(9, 16, &[(0, 4), (8, 2)])
}

fn census() -> Census {
    Census {
        pages: vec![page(), fixture(10, 16, &[])],
        revision: 100,
        spare: true,
    }
}

#[test]
fn growth_and_drop_require_every_copied_level_in_order() {
    let pairs = [(0, 2), (1, 3), (2, 4)];
    assert!(copied_tail(3, (1, 3), 6, &pairs));
    assert!(copied_tail(1, (3, 3), 6, &[(2, 0), (3, 1), (4, 2)]));
    assert!(!copied_tail(3, (1, 3), 6, &pairs[1..]));
    assert!(!copied_tail(3, (1, 3), 6, &[pairs[1], pairs[0], pairs[2]]));
    assert!(!copied_tail(3, (1, 3), 6, &[pairs[0], pairs[0], pairs[2]]));
    assert!(!copied_tail(4, (1, 3), 6, &pairs));
    assert!(!copied_tail(3, (2, 3), 6, &pairs));
    assert!(!copied_tail(3, (1, 6), 6, &[]));
}

#[test]
fn identical_totals_or_reused_widths_never_prove_the_same_page() {
    let mut c = census();
    let mut prior = Vec::new();
    let mut current = Vec::new();
    assert!(choose(&c, &mut rows(), &[], &mut prior).is_none());
    assert_eq!(prior, pair());
    let mut scrambled = rows();
    scrambled.reverse();
    assert_eq!(
        choose(&c, &mut scrambled, &prior, &mut current)
            .unwrap()
            .serial,
        9
    );
    assert!(choose(&c, &mut rows()[..1], &prior, &mut current).is_none());
    for invalid in [
        [owner(9, 4, 84), pair()[1]],       // equal-size replacement
        [owner(9, 4, 42), owner(9, 2, 83)], // swapped widths
        [owner(8, 4, 83), owner(8, 2, 42)], // new page serial
    ] {
        assert!(choose(&c, &mut rows(), &invalid, &mut current).is_none());
    }
    c.spare = false;
    assert!(choose(&c, &mut rows(), &prior, &mut current).is_none());
    assert!(current.is_empty());
    c.spare = true;
    c.pages[0] = fixture(9, 16, &[(0, 3), (5, 3)]);
    assert!(choose(&c, &mut rows(), &prior, &mut current).is_none());
    assert!(current.is_empty());
}

#[test]
fn one_candidate_by_stranded_capacity_and_no_missing_owners() {
    let mut c = census();
    c.pages.insert(1, fixture(11, 18, &[(0, 2)]));
    c.pages.sort_unstable_by_key(|p| p.serial);
    let mut all = rows().to_vec();
    all.push(Row {
        owner: owner(11, 2, 90),
        resource: 3,
    });
    let mut prior = Vec::new();
    let mut current = Vec::new();
    choose(&c, &mut all, &[], &mut prior);
    assert_eq!(
        choose(&c, &mut all, &prior, &mut current).unwrap().serial,
        11
    );
    assert_eq!(on_page(&current, 11).len(), 1);
    assert_eq!(on_page(&current, 9), pair());
    let mut broken = rows();
    broken[1].resource = 1;
    assert!(!closed(&page(), &broken));
    broken[1].resource = 0;
    assert!(!closed(&page(), &broken));
    broken[1] = Row {
        owner: owner(9, 2, 83),
        resource: 2,
    };
    assert!(!closed(&page(), &broken));
    assert!(!closed(&fixture(9, 10, &[(0, 4), (7, 2)]), &rows()));
    let large = fixture(9, 1024, &[(0, 256), (256, 1)]);
    let mut over = rows();
    over[0].owner.width = Reverse(256);
    over[1].owner.width = Reverse(1);
    assert!(!closed(&large, &over));
}

#[test]
fn consecutive_clock_rejects_unfinished_work_reversal_loss_or_expiry() {
    let first = Clock {
        frame: 70,
        started: 45,
        tick: 202,
        revision: 4,
    };
    let next = Clock {
        frame: 130,
        started: 48,
        tick: 215,
        revision: 9,
    };
    assert!(first.covers(next, 45));
    for bad in [44, 49, u64::MAX] {
        assert!(!first.covers(next, bad));
    }
    for bad in [
        Clock { frame: 129, ..next },
        Clock { frame: 191, ..next },
        Clock { frame: 10, ..next },
        Clock {
            revision: 3,
            ..next
        },
        Clock { tick: 201, ..next },
        Clock {
            started: u64::MAX,
            ..next
        },
        Clock {
            revision: u64::MAX,
            ..next
        },
        Clock {
            tick: u64::MAX,
            ..next
        },
    ] {
        assert!(!first.covers(bad, 45));
    }
}

// These inert Hosted identities have no device. Only the two boundaries
// (actual placed resource inspection and the allocator watch) are supplied.
// The real Store, uniqueness proof, lookup and history code run unchanged.
fn kept() -> Store {
    let mut s = Store::default();
    for (name, owner) in [A, B].into_iter().zip(pair()) {
        assert!(s.enter(name, KEY, &Hosted::for_compaction_test(9), None));
        let e = s.by_name.get_mut(&name).unwrap();
        e.users = 0;
        e.since = owner.since;
        e.bytes = u64::from(owner.width.0) * UNIT;
        e.rebuildable = true;
        s.tick = s.tick.max(e.since);
        s.kept.insert(e.since, name);
        s.kept_bytes += e.bytes;
    }
    s.cold_pages = Some(History::allocate().unwrap());
    s
}

fn mock(h: &Hosted, heap: u64, _: u64) -> Option<usize> {
    (h.heap() == heap).then_some(std::ptr::from_ref(h) as usize)
}

fn perform(s: &mut Store, admit: bool) -> Result<(), &'static str> {
    forecast(s, &page(), &pair(), crate::frame::current(), mock, || admit)
}

fn intact(s: &Store) {
    assert_eq!(s.by_name.len(), 2);
    assert_eq!(s.kept.len(), 2);
    assert_eq!(s.kept_bytes, 6 * UNIT);
    assert!(s.going.is_empty());
    assert!(s.cold_pages.as_ref().unwrap().ghosts.is_empty());
}

#[test]
fn final_lease_check_catches_new_strong_or_weak_holds_on_last_owner() {
    let mut s = kept();
    let hold = s.by_name[&B].hosted.clone();
    assert_eq!(perform(&mut s, true).err(), Some("leased"));
    intact(&s);
    let weak = Arc::downgrade(&hold);
    drop(hold);
    assert_eq!(perform(&mut s, true).err(), Some("leased"));
    intact(&s);
    drop(weak);
    assert_eq!(perform(&mut s, false).err(), Some("final_guard"));
    intact(&s);
    perform(&mut s, true).unwrap();
    assert_eq!(s.cold_pages.as_ref().unwrap().ghosts.len(), 2);
    assert_eq!(s.by_name.len(), 2);
    assert_eq!(s.kept.len(), 2);
    assert_eq!(s.kept_bytes, 6 * UNIT);
    assert!(s.going.is_empty());
}

#[test]
fn admitted_forecast_preserves_actual_store_hits_and_no_extra_holds() {
    let mut s = kept();
    let original = Arc::as_ptr(&s.by_name[&A].hosted);
    let before = (s.insertions, s.tick);
    perform(&mut s, true).unwrap();
    assert_eq!(before, (s.insertions, s.tick));
    for (name, owner) in [A, B].into_iter().zip(pair()) {
        assert_eq!(s.kept.get(&owner.since), Some(&name));
        let entry = &s.by_name[&name];
        assert_eq!(entry.users, 0);
        assert_eq!(Arc::strong_count(&entry.hosted), 1);
        assert_eq!(Arc::weak_count(&entry.hosted), 0);
    }
    let h = s.cold_pages.as_mut().unwrap();
    h.hit(A, &KEY, 82);
    h.hit(A, &[0; 14], 83);
    assert_eq!(h.counts.hits, 0);
    for _ in 0..2 {
        let (found, _) = s.find(A, &KEY, 0).unwrap();
        assert_eq!(Arc::as_ptr(&found), original);
    }
    assert_eq!(s.by_name[&A].users, 2);
    assert_eq!(s.kept_bytes, 2 * UNIT);
    let h = s.cold_pages.as_mut().unwrap();
    h.request(A, &KEY, true);
    h.indexed(A, &KEY);
    let c = h.counts;
    assert_eq!((c.hits, c.hit_bytes, c.repeated_hits), (1, 4 * UNIT, 1));
    assert_eq!((c.read_requests, c.rebuilt, c.already_open), (0, 0, 0));
}

#[test]
fn replacement_after_observation_or_stale_index_never_watches_a_prefix() {
    let mutations: [fn(&mut Stored); 6] = [
        |e| e.since += 1,
        |e| e.bytes += UNIT,
        |e| e.users = 1,
        |e| e.rebuildable = false,
        |e| e.hashes = Some(Arc::default()),
        |e| e.hosted = Hosted::for_compaction_test(11),
    ];
    for change in mutations {
        let mut s = kept();
        change(s.by_name.get_mut(&B).unwrap());
        assert!(perform(&mut s, true).is_err());
        intact(&s);
    }
    let mut s = kept();
    s.kept.insert(42, A);
    assert!(perform(&mut s, true).is_err());
    intact(&s);
    let mut s = kept();
    assert!(forecast(&mut s, &page(), &pair(), 0, actual, || true).is_err());
    intact(&s);
    assert!(forecast(&mut s, &page(), &pair(), 0, |_, _, _| Some(42), || true).is_err());
    intact(&s);
}

#[test]
fn history_attributes_only_first_exact_request_and_following_whole_reindex() {
    let mut s = kept();
    perform(&mut s, true).unwrap();
    let h = s.cold_pages.as_mut().unwrap();
    let mut wrong = KEY;
    wrong[4] += 1;
    h.request(A, &wrong, true);
    h.request(Name { first: 2, ..A }, &KEY, true);
    h.request(A, &KEY, false);
    h.request(A, &KEY, true);
    h.indexed(A, &KEY);
    h.indexed(A, &KEY);
    h.indexed(B, &KEY);
    h.request(B, &KEY, true);
    let c = h.counts;
    assert_eq!((c.forecast, c.bytes), (2, 6 * UNIT));
    assert_eq!(
        (c.read_requests, c.drop_requests, c.requested_bytes),
        (0, 1, 4 * UNIT)
    );
    assert_eq!(
        (c.rebuilt, c.rebuilt_bytes, c.already_open),
        (1, 4 * UNIT, 1)
    );
    let frame = h.ghosts[&A].frame;
    h.prune(frame + HISTORY - 1);
    assert_eq!(h.ghosts.len(), 2);
    h.prune(frame + HISTORY);
    assert_eq!((h.ghosts.len(), h.counts.expired), (0, 2));
}

#[test]
fn no_repeated_forecast_of_a_recently_rebuilt_name_or_unbounded_history() {
    let mut old = kept();
    perform(&mut old, true).unwrap();
    let mut s = kept();
    s.cold_pages = old.cold_pages.take();
    assert_eq!(perform(&mut s, true).err(), Some("changed"));
    assert_eq!(s.kept_bytes, 6 * UNIT);
    let mut s = kept();
    let frame = crate::frame::current();
    let h = s.cold_pages.as_mut().unwrap();
    for i in 0..MAX_HISTORY {
        h.ghosts.insert(
            Name {
                index: 100 + i as u32,
                ..A
            },
            Ghost {
                frame,
                key: KEY,
                bytes: UNIT,
                since: 1,
                hit: false,
                requested: false,
                indexed: false,
            },
        );
    }
    assert_eq!(perform(&mut s, true).err(), Some("history_full"));
    assert_eq!(s.kept_bytes, 6 * UNIT);
}
