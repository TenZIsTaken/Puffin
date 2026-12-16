use super::*;

fn active() -> Owner {
    Owner {
        width: 16 * CHUNK,
        chunk: CHUNK,
        index: 0,
        users: 3,
        mapped: true,
        pending: false,
        idle: false,
        dead: false,
    }
}

fn heap(s: &mut Snapshot, slot: usize, spans: &[(u64, u64)]) {
    assert!(s.accounts[slot].is_none());
    s.accounts[slot] = Some(Account {
        size: HEAP,
        free: spans.iter().map(|(_, n)| *n).sum(),
        largest: spans.iter().map(|(_, n)| *n).max().unwrap_or(0),
    });
    for &(at, len) in spans {
        s.ranges.push(Interval::hole(slot, at, len));
    }
}

fn source(s: &mut Snapshot, slot: usize, count: u32) {
    let bytes = u64::from(count) * CHUNK;
    heap(s, slot, &[(bytes, HEAP - bytes)]);
    for i in 0..count {
        s.ranges.push(
            Interval::geometry(
                slot,
                u64::from(i) * CHUNK,
                CHUNK,
                Owner {
                    index: i,
                    ..active()
                },
            )
            .unwrap(),
        );
    }
}

fn pair() -> Snapshot {
    let mut s = Snapshot::allocate().unwrap();
    source(&mut s, 1, 1);
    source(&mut s, 3, 1);
    s
}

#[test]
fn complete_assignment_excludes_both_sources_and_preserves_tile_alignment() {
    let mut s = pair();
    heap(&mut s, 0, &[(STEP, CHUNK + STEP)]);
    heap(&mut s, 31, &[(HEAP - CHUNK, CHUNK)]);
    s.ranges.reverse();
    let r = s.analyze().unwrap();
    assert_eq!((r.pairs, r.by_bytes, r.feasible), (1, 1, 1));
    let p = r.best.unwrap();
    assert_eq!((p.sources, p.bytes, p.destinations), ([1, 3], 2 * CHUNK, 2));
    let mut assignments = Vec::new();
    s.place(p, |from, to, offset| {
        assignments.push((from.slot, to, offset))
    })
    .unwrap();
    assert_eq!(assignments, [(1, 0, STEP), (3, 31, HEAP - CHUNK)]);
    assert_eq!(r.capacity, r.free + r.unknown + r.active);
}

#[test]
fn enough_bytes_cannot_bridge_a_gap() {
    let mut s = pair();
    heap(&mut s, 2, &[(0, CHUNK + STEP), (2 * CHUNK, CHUNK - STEP)]);
    let r = s.analyze().unwrap();
    assert_eq!(r.free, 2 * HEAP);
    assert_eq!((r.pairs, r.by_bytes, r.feasible), (1, 1, 0));
    assert_eq!(r.best, None);
    // Even a large usable hole inside a source cannot help.
    let r = pair().analyze().unwrap();
    assert_eq!((r.pairs, r.by_bytes, r.feasible), (1, 0, 0));
}

#[test]
fn reserve_is_never_spent_and_minimum_copy_pair_wins() {
    let mut s = Snapshot::allocate().unwrap();
    source(&mut s, 4, 4);
    source(&mut s, 5, 1);
    source(&mut s, 6, 2);
    let r = s.analyze().unwrap();
    assert_eq!((r.exclusive, r.pairs, r.feasible), (3, 3, 3));
    assert_eq!(r.best.unwrap().sources, [5, 6]);
    heap(&mut s, 0, &[(0, HEAP)]);
    let r = s.analyze().unwrap();
    assert_eq!(r.empty, 1);
    assert_eq!(r.pairs, 3);
    assert_eq!(r.best.unwrap().sources, [0, 5]);
    assert_eq!(r.best.unwrap().chunks, 1);
    heap(&mut s, 7, &[(0, HEAP)]);
    assert_eq!(s.analyze(), Err("multiple_existing_spares"));
}

#[test]
fn one_untracked_tile_or_missing_retiring_owner_disqualifies_a_whole_heap() {
    let mut s = Snapshot::allocate().unwrap();
    source(&mut s, 0, 1);
    heap(&mut s, 1, &[(CHUNK + STEP, HEAP - CHUNK - STEP)]);
    s.ranges
        .push(Interval::geometry(1, 0, CHUNK, active()).unwrap());
    heap(&mut s, 2, &[(0, 6 * CHUNK)]);
    let r = s.analyze().unwrap();
    assert_eq!((r.exclusive, r.pairs), (1, 0));
    assert_eq!(r.unknown, HEAP - 6 * CHUNK + STEP);
    // Removed from the registry by send(). Tiles still awaits retirement.
    s.ranges.retain(|r| r.slot != 0 || r.kind == Kind::Hole);
    let retired = s.analyze().unwrap();
    assert_eq!(retired.exclusive, 0);
    assert_eq!(retired.unknown, r.unknown + CHUNK);
}

#[test]
fn pending_idle_and_dead_are_not_move_candidates() {
    let mut s = Snapshot::allocate().unwrap();
    let idle = Owner {
        users: 0,
        idle: true,
        ..active()
    };
    for (slot, owner) in [
        active(),
        Owner {
            mapped: false,
            pending: true,
            ..active()
        },
        idle,
        Owner { dead: true, ..idle },
    ]
    .into_iter()
    .enumerate()
    {
        heap(&mut s, slot, &[(CHUNK, HEAP - CHUNK)]);
        s.ranges
            .push(Interval::geometry(slot, 0, CHUNK, owner).unwrap());
    }
    let r = s.analyze().unwrap();
    assert_eq!([r.active, r.pending, r.idle, r.dead], [CHUNK; 4]);
    assert_eq!((r.exclusive, r.idle_only, r.pairs), (1, 1, 0));
    assert_eq!(r.unknown, 0);
}

#[test]
fn same_slot_different_heap_and_invalid_owner_records_do_not_join() {
    assert!(same_heap(Some(11), 11).is_ok());
    assert_eq!(same_heap(Some(12), 11), Err("heap_identity"));
    assert_eq!(same_heap(None, 11), Err("absent_heap"));
    for owner in [
        Owner {
            width: CHUNK - 1,
            ..active()
        },
        Owner {
            index: 16,
            ..active()
        },
        Owner {
            chunk: STEP,
            ..active()
        },
        Owner {
            idle: true,
            ..active()
        },
        Owner {
            dead: true,
            ..active()
        },
        Owner {
            users: 0,
            ..active()
        },
        Owner {
            mapped: false,
            ..active()
        },
        Owner {
            pending: true,
            ..active()
        },
    ] {
        assert!(Interval::geometry(0, 0, CHUNK, owner).is_err());
    }
    assert!(Interval::geometry(0, 0, CHUNK - STEP, active()).is_err());
}

#[test]
fn malformed_map_or_partial_census_is_rejected() {
    for (at, len) in [
        (0, 0),
        (0, STEP + 1),
        (1, STEP),
        (HEAP, STEP),
        (0, u64::MAX),
    ] {
        let mut s = Snapshot::allocate().unwrap();
        heap(&mut s, 0, &[(at, len)]);
        assert!(s.analyze().is_err());
    }
    for hole in [(0, STEP), (CHUNK - STEP, STEP), (CHUNK, STEP)] {
        let mut s = pair();
        s.ranges.push(Interval::hole(1, hole.0, hole.1));
        assert!(s.analyze().is_err());
    }
    let mut s = pair();
    s.ranges
        .push(Interval::geometry(1, 0, CHUNK, active()).unwrap());
    assert!(s.analyze().is_err());
    let mut s = pair();
    s.accounts[3] = None;
    assert_eq!(s.analyze(), Err("missing_slot"));
    let mut s = pair();
    s.accounts[3].as_mut().unwrap().largest -= STEP;
    assert_eq!(s.analyze(), Err("free_map_mismatch"));
    let mut s = pair();
    s.accounts[3].as_mut().unwrap().size /= 2;
    assert_eq!(s.analyze(), Err("unsupported_heap_size"));
    let mut s = pair();
    s.ranges
        .resize(MAX_INTERVALS + 1, Interval::hole(1, 0, STEP));
    assert_eq!(s.analyze(), Err("interval_limit"));
}

#[test]
fn exact_hole_proof_matches_exhaustive_disjoint_placement_oracle() {
    // Ten 1 MiB units on a 64 KiB offset. The oracle tries every pair
    // of four-unit windows directly on the free bitmap, without sorting
    // holes or computing per-hole capacity.
    let one = CHUNK / 4;
    for mask in 0..1024u32 {
        let can_place = (0..=6).any(|a| {
            (0..=6).any(|b| {
                let x = 15u32 << a;
                let y = 15u32 << b;
                x & y == 0 && (x | y) & mask == (x | y)
            })
        });
        let mut spans = Vec::new();
        let mut start = None;
        for i in 0..=10u64 {
            if mask & (1 << i) != 0 {
                if start.is_none() {
                    start = Some(i);
                }
            } else if let Some(a) = start.take() {
                spans.push((STEP + one * a, one * (i - a)));
            }
        }
        let mut s = pair();
        heap(&mut s, 0, &spans);
        let r = s.analyze().unwrap();
        assert_eq!(r.feasible, usize::from(can_place), "{mask:010b}");
        if let Some(p) = r.best {
            let mut seen = 0u32;
            s.place(p, |_, dst, offset| {
                assert_eq!(dst, 0);
                assert_eq!((offset - STEP) % one, 0);
                let cut = 15u32 << ((offset - STEP) / one);
                assert_eq!(cut & mask, cut);
                assert_eq!(cut & seen, 0);
                seen |= cut;
            })
            .unwrap();
            assert_eq!(seen.count_ones(), 8);
        }
    }
}
