use super::*;
use std::sync::atomic::AtomicBool;

const PAIR: Pair = Pair(*b"0123456789abcdef", *b"0123456789abcdee");

fn single() -> Layout {
    Layout {
        original: (10, 12, 1),
        execution: (10, 12),
        signature: (10, 12),
        counted: false,
        rewritten: false,
        parts: false,
        single_bind: true,
        bytes: 12,
        offset: 4,
    }
}

fn pending(epoch: u64) -> Pending {
    let offset = epoch * 12 + 4;
    Pending {
        stamp: [0; 4],
        x: 0,
        binding: true,
        drawn: true,
        invalid: false,
        work: 1,
        row: Ok(Row {
            pair: PAIR,
            roots: crate::draw::root_replay::mesh::test_roots(),
            id: Default::default(),
            hazard: Default::default(),
            epoch,
            x: 0,
        }),
        physical: Some(Physical {
            layout: Layout { offset, ..single() },
            address: Address { signature: 99, buffer: 123, offset },
            ordinary: (1, 2),
            pair: Some(PAIR),
            sibling: true,
        }),
    }
}

#[test]
fn physical_single_requires_matching_signature_bind_range_and_treatment() {
    for bit in 0..=255 {
        let mut l = single();
        if bit & 1 != 0 { l.original.2 = 2; }
        if bit & 2 != 0 { l.execution.0 = 2; }
        if bit & 4 != 0 { l.signature.1 = 16; }
        l.counted = bit & 8 != 0;
        l.rewritten = bit & 16 != 0;
        l.parts = bit & 32 != 0;
        l.single_bind = bit & 64 == 0;
        if bit & 128 != 0 { l.bytes = 16; }
        assert_eq!(l.treatment() == SINGLE, bit == 0);
    }
    let padded = Layout {
        original: (10, 16, 1),
        execution: (10, 16),
        signature: (10, 16),
        bytes: 16,
        ..single()
    };
    assert_eq!(padded.treatment(), 4);
    for offset in [3, u64::MAX - 11, u64::MAX] {
        assert_eq!(Layout { offset, ..single() }.treatment(), 5);
    }
    assert_eq!(Layout { bytes: 0, ..single() }.treatment(), 5);
}

#[test]
fn only_common_identity_and_epochs_allow_argument_relation_buckets() {
    let first = pending(0);
    let prev = Previous { row: first.row.unwrap(), address: first.physical.unwrap().address };
    let mut row = pending(1).row.unwrap();
    for changed in 0..2 {
        for (bin, buffer, offset) in [(0,123,16), (1,123,4), (2,123,28), (3,124,16)] {
            let next = Address { signature: 99, buffer, offset };
            assert_eq!(edge(&prev, &row, next), Ok(bin + changed * 4));
            assert_eq!(edge(&prev, &row, Address { signature: 100, ..next }), Err(Cut::Identity));
        }
        row.roots.ms[0] ^= 1;
    }
    let at = prev.address;
    row.epoch += 1;
    assert_eq!(edge(&prev, &row, at), Err(Cut::Hazard));
    row.epoch -= 1;
    row.id.part += 1;
    assert_eq!(edge(&prev, &row, at), Err(Cut::Identity));
    row.id.part -= 1;
    row.roots.generation += 1;
    assert_eq!(edge(&prev, &row, at), Err(Cut::Layout));
}

fn close(chunk: &mut Chunk, mut p: Pending) {
    chunk.cut(Cut::Indirect);
    finish_at(chunk, Some(&mut p), false, || [0; 4]);
}

#[test]
fn completed_rows_must_reconcile_without_joining_across_rejections_or_barriers() {
    let mut c = Chunk::default();
    close(&mut c, pending(0));
    close(&mut c, pending(1));
    c.cut(Cut::Barrier);
    close(&mut c, pending(2));
    let mut prepared = pending(3);
    prepared.work = 2;
    close(&mut c, prepared);
    close(&mut c, pending(4));
    let mut missing = pending(5);
    missing.physical.as_mut().unwrap().sibling = false;
    close(&mut c, missing);
    let mut counted = pending(6);
    counted.physical.as_mut().unwrap().layout.counted = true;
    close(&mut c, counted);
    let mut changed = pending(7);
    changed.row.as_mut().unwrap().hazard.global[0] = 1;
    close(&mut c, changed);
    close(&mut c, pending(8));
    close(&mut c, pending(10)); // one extra write
    let mut split = pending(11);
    split.physical.as_mut().unwrap().layout = Layout {
        original: (2, 12, 1),
        signature: (2, 12),
        execution: (2, 12),
        parts: true,
        single_bind: false,
        ..single()
    };
    close(&mut c, split);
    let snapshot = std::mem::take(&mut c.totals);
    assert_eq!((snapshot.calls, snapshot.accepted, snapshot.indirect_ops), (0, 0, 11));
    let mut counts = Counts::default();
    counts.merge(&snapshot.indirect);
    assert_eq!(counts.status, [0, 0, 0, 0, 11]);
    assert_eq!(counts.original, [0, 0, 1, 10, 0]);
    assert_eq!(counts.issued, [0, 0, u64::from(crate::indirect::SPLIT), 10, 0]);
    assert_eq!(counts.treatment, [9, 0, 1, 0, 0, 0, 0]);
    assert_eq!(counts.caps, [0, 0, 9, 1, 0, 0]);
    assert_eq!(counts.stride, [10, 0, 0]);
    assert_eq!((counts.all.rows, counts.all.attempts, counts.all.setters), (6, 30, 12));
    assert_eq!(counts.all.adjacency, [1, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(counts.starts, 4);
    assert_eq!(counts.gaps[Cut::Hazard as usize], 1);
    for reason in [Cut::Preparation, Cut::NoBatch, Cut::Hazard] {
        assert_eq!(counts.refused[reason as usize], 1);
    }
}

#[test]
fn abandoned_nested_skipped_and_failed_commands_are_not_executions() {
    let mut c = Chunk::default();
    let mut nested = Chunk::default();
    let stop = AtomicBool::new(false);
    let active = c.indirect(&stop).unwrap();
    assert!(nested.indirect(&stop).is_none());
    drop(active);
    drop(c.indirect(&stop).unwrap());
    let step = c.indirect(&stop).unwrap();
    super::super::COMMAND.with_borrow_mut(|p| {
        let mut failed = pending(0);
        failed.drawn = false;
        *p = Some(failed);
    });
    drop(step);
    let canceled = AtomicBool::new(true);
    drop(c.indirect(&canceled).unwrap());
    assert!(super::super::COMMAND.with_borrow(Option::is_none));
    let a = std::mem::take(&mut c.totals);
    let b = std::mem::take(&mut nested.totals);
    assert_eq!(a.indirect.status, [1, 1, 1, 1, 0]);
    assert_eq!(b.indirect.status, [0, 1, 0, 0, 0]);
    assert_eq!(a.calls + b.calls, 0);
}

#[test]
fn profile_caps_preserve_aggregate_coverage_and_reserved_siblings() {
    let mut c = Chunk::default();
    for n in 0..FAMILIES + 3 {
        let mut p = pending(n as u64);
        let call = p.physical.as_mut().unwrap();
        call.sibling = false;
        call.pair = Some(Pair([n as u8; 16], [1; 16]));
        close(&mut c, p);
    }
    close(&mut c, pending(50));
    let totals = std::mem::take(&mut c.totals).indirect;
    assert_eq!(totals.profiles[0].len(), FAMILIES);
    assert_eq!(totals.profiles[1].len(), 1);
    assert_eq!(totals.unprofiled.calls, 3);
    assert_eq!(totals.all.calls, FAMILIES as u64 + 4);
    assert_eq!(totals.all.rows, 1);
}
