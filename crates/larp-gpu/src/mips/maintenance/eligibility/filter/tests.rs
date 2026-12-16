use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Placement {
    // None is an unmade, still pending allocation. Zero is dedicated.
    heap: Option<u64>,
    width: u16,
    // A changing observation (e.g. lease/settlement), never cached.
    state: u64,
}

impl Placement {
    fn explicit(self) -> bool {
        matches!(self.heap, Some(2 | 9))
    }
}

type Rows = (Vec<(u64, Placement)>, Vec<(usize, Placement)>);

fn check(
    filter: &mut Filter,
    changes: &Changes,
    tick: u64,
    kept: &BTreeMap<u64, Placement>,
    slots: &[Placement],
) -> usize {
    let mut pass = filter.begin().unwrap();
    let mut rows = Rows::default();
    let mut visits = 0;
    let result = filter
        .cold(
            kept,
            tick,
            |since, &p| {
                visits += 1;
                if p.explicit() {
                    rows.0.push((since, p));
                }
                Ok(p.explicit())
            },
            || false,
        )
        .and_then(|()| {
            filter.shown(
                &mut pass,
                changes,
                slots.len(),
                |slot| {
                    visits += 1;
                    let p = slots[slot];
                    if p.explicit() {
                        rows.1.push((slot, p));
                    }
                    Ok(p.heap.is_none() || p.explicit())
                },
                || false,
            )
        });
    assert_eq!(filter.finish(pass, true, result), Ok(()));
    // Independent full traversal; reject omissions, duplicates and stale
    // observations, including changed state on an unmodified placement.
    let full: Rows = (
        kept.iter()
            .filter(|(_, p)| p.explicit())
            .map(|(&t, &p)| (t, p))
            .collect(),
        slots
            .iter()
            .copied()
            .enumerate()
            .filter(|(_, p)| p.explicit())
            .collect(),
    );
    assert_eq!(rows, full);
    visits
}

#[test]
fn matches_full_scan_under_reuse_replacement_and_late_making() {
    let mut filter = Filter::default();
    let changes = Changes::default();
    let make = |heap| Placement {
        heap,
        width: 4,
        state: 20,
    };
    let mut tick = 1024;
    let mut kept: BTreeMap<_, _> = (1..=tick).map(|t| (t, make(Some(t % 13)))).collect();
    let mut slots: Vec<_> = (0..1117).map(|i| make(Some(i % 13))).collect();
    assert_eq!(
        check(&mut filter, &changes, tick, &kept, &slots),
        kept.len() + slots.len()
    );
    for n in 0..64usize {
        let slot = n * 101 % slots.len();
        let neighbor = (slot + 1) % slots.len();
        let pending = (slot + 2) % slots.len();
        for id in [slot, neighbor, pending] {
            changes.mark(id);
        }
        // Equal widths across every replacement, including a compactor
        // replacement on a different explicit heap.
        slots[slot] = make(Some(2));
        slots[neighbor] = make(Some(1));
        slots[pending] = make(None);
        slots.push(make(Some(9)));
        // The kept object of a reused name gets a new epoch.
        kept.remove(&(1 + n as u64));
        tick += 1;
        kept.insert(tick, make(Some(9)));
        check(&mut filter, &changes, tick, &kept, &slots);
        // No change notification on deferred placement completion or
        // changes to dynamic eligibility.
        slots[pending].heap = Some(2);
        slots[slot].state += 1;
        kept.get_mut(&tick).unwrap().state += 1;
        check(&mut filter, &changes, tick, &kept, &slots);
    }
}

#[test]
fn unrelated_live_placements_have_no_recurring_owner_lookups() {
    let mut filter = Filter::default();
    let changes = Changes::default();
    let mut kept = BTreeMap::new();
    let mut slots = Vec::new();
    for i in 0..16_384u64 {
        let p = Placement {
            heap: Some(if i % 16 == 0 { 9 } else { 7 }),
            width: 3,
            state: i,
        };
        kept.insert(i + 1, p);
        slots.push(p);
    }
    assert_eq!(check(&mut filter, &changes, 16_384, &kept, &slots), 32_768);
    assert_eq!(check(&mut filter, &changes, 16_384, &kept, &slots), 2_048);
    changes.mark(1);
    changes.mark(1);
    changes.mark(64); // already a possible owner
    assert_eq!(check(&mut filter, &changes, 16_384, &kept, &slots), 2_049);
}

#[test]
fn deadline_prefix_is_never_a_sample_and_needs_a_stable_census() {
    for unchanged in [false, true] {
        let mut f = Filter::default();
        let kept: BTreeMap<_, _> = (1..=96).map(|id| (id, id == 21)).collect();
        let pass = f.begin().unwrap();
        let mut checks = 0;
        let first = f.cold(
            &kept,
            96,
            |_, &present| Ok(present),
            || {
                checks += 1;
                checks == 2
            },
        );
        assert_eq!(f.finish(pass, unchanged, first), Err("cold_deadline"));
        assert_eq!(f.through, if unchanged { STRIDE as u64 } else { 0 });
        let pass = f.begin().unwrap();
        let mut visits = 0;
        let mut fresh = Vec::new();
        let second = f.cold(
            &kept,
            96,
            |id, &present| {
                visits += 1;
                if present {
                    fresh.push(id)
                }
                Ok(present)
            },
            || false,
        );
        assert_eq!(f.finish(pass, true, second), Ok(()));
        assert_eq!(visits, if unchanged { 96 - STRIDE + 1 } else { 96 });
        assert_eq!(fresh, [21]);

        let mut pass = f.begin().unwrap();
        let changes = Changes::default();
        let mut checks = 0;
        let partial = f.shown(
            &mut pass,
            &changes,
            96,
            |_| Ok(false),
            || {
                checks += 1;
                checks == 3
            },
        );
        assert_eq!(f.finish(pass, unchanged, partial), Err("shown_deadline"));
        let mut pass = f.begin().unwrap();
        let mut ids = Vec::new();
        let second = f.shown(
            &mut pass,
            &changes,
            96,
            |id| {
                ids.push(id);
                Ok(false)
            },
            || false,
        );
        assert_eq!(f.finish(pass, true, second), Ok(()));
        assert_eq!(
            ids,
            ((if unchanged { STRIDE } else { 0 })..96).collect::<Vec<_>>()
        );
    }
}

#[test]
fn post_read_writer_and_aborted_revision_cannot_hide_reused_slots() {
    let mut f = Filter::default();
    let changes = Changes::default();
    for stable in [true, false, true] {
        let mut pass = f.begin().unwrap();
        let mut seen = Vec::new();
        let read = f.shown(
            &mut pass,
            &changes,
            65,
            |id| {
                seen.push(id);
                Ok(false)
            },
            || false,
        );
        if stable && seen.len() != 65 {
            assert_eq!(seen, [0, 63, 64]);
        }
        // The MIPS writer changed slots after the read and before the
        // allocator revision check. The next attempt sees all marks.
        if stable {
            for id in [0, 63, 64] {
                changes.mark(id);
            }
        } else {
            assert_eq!(seen, [0, 63, 64]);
        }
        assert_eq!(
            f.finish(pass, stable, read),
            if stable {
                Ok(())
            } else {
                Err("allocator_race")
            }
        );
    }
}

#[test]
fn sparse_compactor_index_need_not_have_been_built_for_writer_marks() {
    use crate::mips::{handle_of, maintenance::Sources};
    let mut f = Filter::default();
    let mut sources = Sources::default();
    let changes = changes();
    let mut pass = f.begin().unwrap();
    let read = f.shown(&mut pass, changes, 130, |_| Ok(false), || false);
    f.finish(pass, true, read).unwrap();
    sources.changed(65);
    sources.replaced(handle_of(129, 1));
    let mut pass = f.begin().unwrap();
    let mut visited = Vec::new();
    let read = f.shown(
        &mut pass,
        changes,
        130,
        |id| {
            visited.push(id);
            Ok(true)
        },
        || false,
    );
    f.finish(pass, true, read).unwrap();
    // Other concurrent tests may also dirty the global advisory mask.
    assert!(visited.contains(&65) && visited.contains(&129));
}

#[test]
fn clock_and_caps_reject_inconsistent_or_overfull_indices() {
    let mut f = Filter::default();
    let changes = Changes::default();
    let mut pass = f.begin().unwrap();
    let oversized = f.shown(
        &mut pass,
        &changes,
        MAX_RECORDS + 1,
        |_| Ok(false),
        || false,
    );
    assert_eq!(f.finish(pass, true, oversized), Err("record_cap"));
    let end = MAX_OBSERVATIONS as u64;
    let kept: BTreeMap<_, _> = (1..=end + 1).map(|id| (id, ())).collect();
    let pass = f.begin().unwrap();
    let oversized = f.cold(&kept, end + 1, |_, _| Ok(true), || false);
    assert_eq!(f.finish(pass, true, oversized), Err("owner_cap"));
    assert!(f.possible.is_empty());
    for (from, to) in [(1, end), (end + 1, end * 2)] {
        let pass = f.begin().unwrap();
        let replacement: BTreeMap<_, _> = (from..=to).map(|id| (id, ())).collect();
        let scan = f.cold(&replacement, to, |_, _| Ok(true), || false);
        f.finish(pass, true, scan).unwrap();
        assert_eq!(f.possible.len(), MAX_OBSERVATIONS);
        assert_eq!(f.possible[0], from);
    }
    for tick in [0, u64::MAX] {
        let pass = f.begin().unwrap();
        let stale = f.cold(&kept, tick, |_, _| Ok(false), || false);
        assert_eq!(f.finish(pass, true, stale), Err("stale_keep"));
    }
    assert!(f.possible.is_empty());
}
