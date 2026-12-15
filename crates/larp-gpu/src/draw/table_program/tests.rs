//! Exercise fresh writes, carry and rejection without a GPU or title memory.

use super::*;
use crate::tablefill::program::test_program;

#[derive(Clone, Default)]
struct Model {
    records: Vec<[u64; 4]>,
    calls: Vec<(u32, ResourceType, bool, Option<(u8, u32)>)>,
    fail: Option<u32>,
}

impl Source for Model {
    fn record(&self, slot: u32) -> [u64; 4] {
        self.records[slot as usize]
    }

    fn resolve(
        &mut self,
        slot: u32,
        kind: ResourceType,
        read: bool,
        previous: Option<(Own, u32)>,
        record: [u64; 4],
    ) -> Option<Resolved> {
        self.calls
            .push((slot, kind, read, previous.map(|(o, w)| (o as u8, w))));
        if self.fail == Some(slot) {
            return None;
        }
        if let Some(entry) = Entry::keep_deferred(read, previous) {
            return Some(Resolved {
                entry,
                bytes: false,
            });
        }
        let id = record[0] % 9;
        let own = match id {
            1 => Own::View,
            2 => Own::Refused,
            3..=5 => Own::Place,
            6 if !read => Own::Deferred,
            _ => Own::None,
        };
        let lasts = match (slot + id as u32) % 4 {
            0 => Lasts::Buffers,
            1 => Lasts::Opening,
            2 => Lasts::List,
            _ => Lasts::Textures,
        };
        let high = if matches!(id, 4 | 5) { 1 << 31 } else { 0 };
        Some(Resolved {
            entry: Entry {
                word: high | (slot + 100),
                owed: !read,
                lasts,
                own,
            },
            bytes: id == 5,
        })
    }
}

// Use the ordinary walk's write_entry, carry_entry and per-slot owed logic
// as the oracle. It deliberately has no dense masks or template lookup.
fn ordinary(
    classes: &[u32],
    prior: bool,
    built: &mut Built,
    now: Counts,
    reads: u64,
    source: &mut Model,
) -> Option<Outcome> {
    let old = std::mem::replace(&mut built.entries, classes.to_vec());
    if !prior {
        built.words = vec![999_999; classes.len()];
        built.at = vec![0; classes.len()];
        built.prepare_snapshots(1);
    }
    let dirty = built.counts.dirty_mask(now) & built.lasts_mask;
    built.reset_owing();
    built.found.clear();
    let mut outcome = Outcome {
        changed: !prior,
        carried: 0,
        carried_owed: false,
        found: 0,
    };
    let mut lasts = 0;
    for (i, &e) in classes.iter().enumerate() {
        let slot = e & tablefill::INDEX;
        let record = source.record(slot);
        let mut previous = None;
        if prior && built.records[i] == record && record != [0; 4] {
            let bytes = built.before_bytes.contains(&slot);
            let word = built.words[slot as usize];
            match Own::of(old[i]) {
                Own::Place if !bytes && word & (1 << 31) == 0 => {}
                Own::None | Own::Place => {
                    outcome.carried_owed |= built.carry_entry(i, slot, old[i], dirty, &mut lasts);
                    outcome.carried += 1;
                    if bytes {
                        built.bytes.push(slot);
                    }
                    continue;
                }
                own => previous = Some((own, word)),
            }
        }
        if prior {
            built.mark_found(&mut outcome.found, slot);
        }
        let got = source.resolve(
            slot,
            super::super::entry_kind(e),
            reads & (1u64 << slot) != 0,
            previous,
            record,
        )?;
        if got.bytes {
            built.bytes.push(slot);
            outcome.changed = true;
        }
        outcome.changed |= built.write_entry(i, 1, record, &got.entry);
        built.note_owed(slot, got.entry.owed, got.entry.lasts, &mut lasts);
    }
    built.lasts_mask = lasts;
    Some(outcome)
}

fn same(a: &Built, b: &Built) {
    assert_eq!(a.entries, b.entries);
    assert_eq!(a.words, b.words);
    assert_eq!(a.records, b.records);
    assert_eq!(a.at, b.at);
    assert_eq!(a.bytes, b.bytes);
    assert_eq!(a.owed, b.owed);
    assert_eq!(a.owing, b.owing);
    assert_eq!(a.lasts_mask, b.lasts_mask);
    assert_eq!(a.found, b.found);
}

#[test]
fn mixed_fills_match_the_ordered_walk_for_all_lifetimes() {
    let (mut regular, mut direct) = (Built::default(), Built::default());
    for n in [1u8, 2, 3, 4, 7, 8, 17, 31, 32, 48, 63, 64, 9, 1] {
        let mut records: Vec<_> = (0..n).map(|i| [u64::from(i), 1, 2, 3]).collect();
        for turn in 0..96u64 {
            let srv = if turn < 48 { n / 3 } else { n / 2 };
            let uav = (n - srv) / 3;
            let program = test_program(srv, uav, n - srv - uav);
            let classes: Vec<_> = (0..n)
                .map(|i| {
                    let class = if i < srv {
                        tablefill::SRV
                    } else if i < srv + uav {
                        tablefill::UAV
                    } else {
                        tablefill::CBV
                    };
                    u32::from(i) | (class << tablefill::CLASS_SHIFT)
                })
                .collect();
            if turn % 3 == 1 {
                records[turn as usize % n as usize][3] += 1;
            }
            if turn == 37 {
                records[n as usize - 1] = [0; 4];
            }
            let (mut a, mut b) = (Model::default(), Model::default());
            a.records.clone_from(&records);
            b.records.clone_from(&records);
            let now = Counts {
                moved: turn / 13,
                buffers: turn / 2,
                textures: turn / 3,
                objects: turn / 5,
            };
            let eligible = turn % 11 != 0 && regular.counts.moved == now.moved;
            let prior = eligible && program.matches(direct.count, &direct.entries);
            let expected_prior = eligible
                && regular.count == program.count()
                && regular
                    .entries
                    .iter()
                    .map(|v| v & 0x3ffff)
                    .eq(classes.iter().copied());
            assert_eq!(prior, expected_prior);
            for built in [&mut regular, &mut direct] {
                std::mem::swap(&mut built.before_bytes, &mut built.bytes);
                built.bytes.clear();
            }
            let reads = 0xe401_3264_99fc_1808u64.rotate_left(turn as u32);
            let expected = ordinary(&classes, expected_prior, &mut regular, now, reads, &mut a);
            let actual = if prior {
                execute::<true>(program, &mut direct, now, reads, &mut b)
            } else {
                execute::<false>(program, &mut direct, now, reads, &mut b)
            };
            assert_eq!(actual, expected);
            assert_eq!(a.calls, b.calls);
            same(&regular, &direct);
            for built in [&mut regular, &mut direct] {
                built.count = program.count();
                built.counts = now;
            }
        }
    }
}

#[test]
fn failed_slot_stops_resolution_and_a_new_fill_replaces_every_word() {
    let program = test_program(2, 1, 1);
    let mut model = Model {
        records: vec![[5; 4]; 4],
        fail: Some(2),
        ..Default::default()
    };
    let mut built = Built::default();
    assert!(execute::<false>(program, &mut built, Counts::default(), 0, &mut model).is_none());
    assert!(!built.made);
    assert_eq!(model.calls.len(), 3);
    model.fail = None;
    model.records.fill([3; 4]);
    built.bytes.clear();
    let fresh = execute::<false>(program, &mut built, Counts::default(), 15, &mut model).unwrap();
    assert!(fresh.changed);
    assert_eq!(built.words, [100, 101, 102, 103]);
    assert_eq!(built.at, [1, 2, 3, 4]);
    assert!(built.bytes.is_empty());
    assert_eq!(built.owed, 0);
    assert_eq!(built.owing, [0]);
}
