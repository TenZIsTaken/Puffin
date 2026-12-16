use super::*;

const KEY: [u32; 14] = [3, 0, 0, 0, 64, 0, 64, 0x70001, 28, 1, 0, 0x109, 0, 0];
const OLD: Name = Name {
    path: 7,
    index: 0,
    first: 2,
};
const NEW: Name = Name { first: 1, ..OLD };
const FINE: Name = Name { first: 0, ..OLD };
const FRAME: u64 = 100;
const BYTES: u64 = 1 << 20;

fn image_at(first: u32) -> (Arc<Shape>, D3D12_RESOURCE_DESC) {
    let shape = crate::texevents::handle_shape(&KEY, first).unwrap();
    let desc = crate::resource::placed_desc_from(&KEY, first, 7);
    (shape, crate::resource::placed_host_desc(&desc).unwrap())
}

#[test]
fn only_complete_ordered_suffix_with_exact_descriptors() {
    let (a, from) = image_at(2);
    let (b, into) = image_at(1);
    let good = [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)];
    let exact =
        |d: &D3D12_RESOURCE_DESC, delta, pairs: &[(u32, u32)]| copied((&a, &from, 2), (&b, d, 1), delta, pairs);
    assert!(exact(&into, (1, 2), &good));
    for delta in [(1, 1), (1, 7), (2, 1), (0, 2)] {
        assert!(!exact(&into, delta, &good));
    }
    assert!(!exact(&into, (1, 2), &good[..4]));
    for i in 0..good.len() {
        let mut wrong = good;
        wrong[i].0 += 1;
        assert!(!exact(&into, (1, 2), &wrong));
        wrong = good;
        wrong[i].1 -= 1;
        assert!(!exact(&into, (1, 2), &wrong));
    }
    let mutations: [fn(&mut D3D12_RESOURCE_DESC); 8] = [
        |d| d.DepthOrArraySize = 2,
        |d| d.SampleDesc.Count = 2,
        |d| d.Width += 1,
        |d| d.Height += 1,
        |d| d.MipLevels -= 1,
        |d| d.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE3D,
        |d| d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
        |d| d.Format.0 = 29,
    ];
    for change in mutations {
        let mut desc = into;
        change(&mut desc);
        assert!(!exact(&desc, (1, 2), &good));
    }
    let mut planar = into;
    planar.Format.0 = 103;
    assert!(!image(&b, &planar, 1));
}

// Inert Hosted identities. Supply the normal store state after a completed
// promotion, with the disk and device work entirely outside this fixture.
fn add_pair(m: &mut Mips, index: u32, bytes: u64) {
    let old = Name { index, ..OLD };
    let new = Name { index, ..NEW };
    let a = Hosted::for_compaction_test(7);
    let b = Hosted::for_compaction_test(9);
    assert!(m.store.enter(old, KEY, &a, None));
    assert!(m.store.enter(new, KEY, &b, None));
    m.store.tick += 1;
    let tick = m.store.tick;
    let s = m.store.by_name.get_mut(&old).unwrap();
    s.users = 0;
    s.bytes = bytes;
    s.since = tick;
    m.store.kept.insert(tick, old);
    m.store.kept_bytes += bytes;
    let (shape, _) = image_at(new.first);
    let r = Record {
        range: Range {
            kind: Kind::InPlace,
            texinfo: 0,
            class: 0,
            desc: KEY,
            first: old.first,
            size: shape.layout().size,
            cpu_read: false,
            shifted: false,
            content: Some(Content {
                path: old.path,
                index,
            }),
        },
        key: KEY,
        shown: Some((new.first, shape, b.clone())),
        shown_name: Some(new),
        shown_whole: true,
        shown_hashes: None,
        target: new.first,
        changes: VecDeque::new(),
        next_change: 3,
        cpu_slices: BTreeMap::new(),
        cpu_image: None,
        loaded: None,
    };
    let handle = insert(m, r);
    offer(
        &mut m.store,
        handle,
        Proof {
            id: 2,
            key: KEY,
            old,
            new,
            source: Arc::downgrade(&a),
            destination: Arc::downgrade(&b),
        },
        FRAME,
    );
}

fn fixture() -> Mips {
    let mut m = Mips::default();
    add_pair(&mut m, 0, BYTES);
    m
}

fn advance(m: &mut Mips, done: u64) -> Released {
    let mut released = Released::new();
    poll(m, FRAME, |_| true, || done, &mut released);
    released
}

fn release_one(m: &mut Mips) -> Released {
    assert!(advance(m, 20).is_empty());
    let released = advance(m, 21);
    assert_eq!(released.len(), 1);
    assert_eq!(m.store.kept_bytes, 0);
    assert!(m.store.kept.is_empty() && m.store.going.is_empty());
    assert!(!m.store.by_name.contains_key(&OLD));
    assert_eq!(m.store.by_name[&NEW].users, 1);
    released
}

fn counts(m: &Mips) -> Counts {
    m.store.suffixes.as_ref().unwrap().counts
}

// Keep this entirely device-free. open_change() for a real growth would
// queue the creation worker. Model its FIFO entry and a completed fill.
fn queue_fine(m: &mut Mips) {
    let r = m.slots[0].record.as_mut().unwrap();
    let (shape, _) = image_at(FINE.first);
    r.changes.push_back(Change {
        id: r.next_change,
        first: FINE.first,
        new: (FINE.first, NEW.first),
        shape: Some(shape),
        hosted: Some(Hosted::for_compaction_test(11)),
        open: 0,
        issued: true,
        done: [(0, 0)].into_iter().collect(),
        name: Some(FINE),
        checked_at: m.store.insertions,
        found: false,
        found_hashes: None,
        hashes: Hashes::new(),
    });
    r.target = FINE.first;
    r.next_change += 1;
    assert!(ordered_tail(r, NEW, 2));
}

// The first proof ends at NEW. Its exact destination is the input here.
// Use real shapes and subresource numbers, inert Hosted identities, and
// mimic Store::release without device allocation or a live card budget.
fn finish_fine(m: &mut Mips, bytes: u64, mutate: impl FnOnce(&mut Mips, &mut Proof)) {
    let handle = handle_of(0, m.slots[0].generation);
    let r = m.slots[0].record.as_mut().unwrap();
    let c = r.changes.pop_front().unwrap();
    assert!(ordered_tail(r, FINE, c.id));
    let shape = c.shape.unwrap();
    let h = c.hosted.unwrap();
    let (_, before, from) = r.shown.as_ref().unwrap();
    let (_, old_desc) = image_at(NEW.first);
    let (_, new_desc) = image_at(FINE.first);
    assert!(copied(
        (before, &old_desc, NEW.first),
        (&shape, &new_desc, FINE.first),
        c.new,
        &[(0, 1), (1, 2), (2, 3), (3, 4), (4, 5), (5, 6)],
    ));
    let mut edge = Proof {
        id: c.id,
        key: r.key,
        old: NEW,
        new: FINE,
        source: Arc::downgrade(from),
        destination: Arc::downgrade(&h),
    };
    assert!(m.store.enter(FINE, KEY, &h, None));
    m.store.tick += 1;
    let s = m.store.by_name.get_mut(&NEW).unwrap();
    assert!(Arc::ptr_eq(from, &s.hosted));
    s.users = 0;
    s.since = m.store.tick;
    s.bytes = bytes;
    m.store.kept.insert(s.since, NEW);
    m.store.kept_bytes += bytes;
    r.shown = Some((FINE.first, shape, h));
    r.shown_name = Some(FINE);
    mutate(m, &mut edge);
    offer(&mut m.store, handle, edge, FRAME);
}

fn joined() -> Mips {
    let mut m = fixture();
    queue_fine(&mut m);
    finish_fine(&mut m, 2 * BYTES, |_, _| {});
    let t = m.store.suffixes.as_ref().unwrap();
    assert_eq!((t.ready.len(), t.pending.len(), t.edges), (1, 1, 2));
    assert_eq!(counts(&m).joined, 1);
    m
}

#[test]
fn queued_growth_is_not_evidence_and_every_copy_must_retire() {
    let mut m = fixture();
    let a = Arc::downgrade(&m.store.by_name[&OLD].hosted);
    let b = Arc::downgrade(&m.store.by_name[&NEW].hosted);
    queue_fine(&mut m);
    for done in [10, 11, 99] {
        assert!(advance(&mut m, done).is_empty());
    }
    assert_eq!((counts(&m).stale, counts(&m).joined), (0, 0));
    finish_fine(&mut m, 2 * BYTES, |_, _| {});
    assert_eq!((a.strong_count(), b.strong_count()), (1, 1));
    let mut out = Released::new();
    for heap in [7, 9, 11] {
        poll(&mut m, FRAME, |h| h.heap() != heap, || 105, &mut out);
        assert!(out.is_empty());
    }
    let lease = m.store.by_name[&NEW].hosted.clone();
    assert!(advance(&mut m, 106).is_empty());
    assert!(advance(&mut m, 106).is_empty());
    let released = advance(&mut m, 107);
    assert_eq!(released.len(), 2);
    assert_eq!((a.strong_count(), b.strong_count()), (1, 2));
    assert_eq!(m.store.kept_bytes, 0);
    assert!(m.store.kept.is_empty() && m.store.going.is_empty());
    assert_eq!(m.store.by_name[&FINE].users, 1);
    let c = counts(&m);
    assert_eq!((c.demoted, c.demoted_bytes), (2, 3 * BYTES));
    assert_eq!((c.transitive, c.transitive_bytes), (1, BYTES));
    drop(released);
    assert_eq!((a.strong_count(), b.strong_count()), (0, 1));
    assert!(restore(&mut m.store, OLD, &KEY, false).is_none());
    let restored = restore(&mut m.store, NEW, &KEY, false).unwrap();
    assert!(Arc::ptr_eq(&restored, &lease));
    assert!(!Arc::ptr_eq(&restored, &m.store.by_name[&FINE].hosted));
    assert_eq!(counts(&m).expired_hosted_bytes, BYTES);
}

#[test]
fn joining_after_the_first_watermark_requires_a_fresh_watermark() {
    let mut m = fixture();
    assert!(advance(&mut m, 10).is_empty());
    queue_fine(&mut m);
    finish_fine(&mut m, BYTES, |_, _| {});
    assert!(advance(&mut m, 11).is_empty());
    assert!(advance(&mut m, 11).is_empty());
    assert_eq!(advance(&mut m, 12).len(), 2);
}

#[test]
fn invalid_or_skipped_fifo_head_cannot_certify_a_prefix() {
    let changes: &[fn(&mut Record)] = &[
        |r| r.changes[0].id += 1,
        |r| r.changes[0].found = true,
        |r| r.changes[0].first = 1,
        |r| r.changes[0].new = (0, 2),
        |r| r.changes[0].name.as_mut().unwrap().index += 1,
        |r| r.changes[0].shape = None,
        |r| r.changes[0].hosted.as_ref().unwrap().failed_for_test(),
        |r| r.next_change += 1,
        |r| r.changes.clear(),
    ];
    for change in changes {
        let mut m = fixture();
        assert!(advance(&mut m, 10).is_empty());
        queue_fine(&mut m);
        let r = m.slots[0].record.as_mut().unwrap();
        change(r);
        assert!(!ordered_tail(r, NEW, 2));
        assert!(!ordered_tail(r, NEW, u64::MAX));
        assert!(advance(&mut m, 11).is_empty());
        assert_eq!(counts(&m).stale, 1);
        assert_eq!(m.store.kept_bytes, BYTES);
    }
}

#[test]
fn same_heap_or_name_is_not_a_link_and_id_gaps_break_composition() {
    let changes: &[fn(&mut Mips, &mut Proof)] = &[
        |m, p| {
            let s = m.store.by_name.get_mut(&NEW).unwrap();
            s.hosted = Hosted::for_compaction_test(9);
            p.source = Arc::downgrade(&s.hosted);
        },
        |_, p| p.id += 1,
        |_, p| p.id -= 1,
        |_, p| p.key[4] += 1,
        |_, p| p.source = p.destination.clone(),
    ];
    for change in changes {
        let mut m = fixture();
        queue_fine(&mut m);
        finish_fine(&mut m, 2 * BYTES, change);
        assert!(advance(&mut m, 3).is_empty());
        assert!(advance(&mut m, 4).is_empty());
        let c = counts(&m);
        assert_eq!((c.joined, c.stale, c.demoted), (0, 1, 0));
        assert_eq!(m.store.kept_bytes, 3 * BYTES);
    }
}

#[test]
fn every_identity_and_idle_epoch_is_rechecked_before_any_unlink() {
    let changes: &[fn(&mut Mips)] = &[
        |m| m.slots[0].generation += 1,
        |m| m.slots[0].record.as_mut().unwrap().next_change += 1,
        |m| m.store.by_name.get_mut(&OLD).unwrap().users += 1,
        |m| m.store.by_name.get_mut(&NEW).unwrap().users += 1,
        |m| m.store.by_name.get_mut(&NEW).unwrap().since += 1,
        |m| m.store.by_name.get_mut(&NEW).unwrap().key[4] += 1,
        |m| m.store.by_name.get_mut(&NEW).unwrap().hosted = Hosted::for_compaction_test(9),
        |m| m.store.by_name.get_mut(&FINE).unwrap().hosted = Hosted::for_compaction_test(11),
        |m| m.store.by_name[&NEW].hosted.failed_for_test(),
        |m| m.store.by_name[&FINE].hosted.failed_for_test(),
        |m| m.store.kept_bytes = 2 * BYTES,
    ];
    for change in changes {
        let mut m = joined();
        assert!(advance(&mut m, 10).is_empty());
        change(&mut m);
        assert!(advance(&mut m, 11).is_empty());
        let t = m.store.suffixes.as_ref().unwrap();
        assert_eq!((t.ready.len(), t.pending.len(), t.edges, t.ghosts.len()), (0, 0, 0, 0));
        assert_eq!(t.counts.stale, 2);
        assert!(m.store.by_name.contains_key(&OLD) && m.store.by_name.contains_key(&NEW));
        assert_eq!(m.store.kept.len(), 2);
    }
}

#[test]
fn a_chain_cannot_straddle_a_partial_wake_budget() {
    let mut m = Mips::default();
    add_pair(&mut m, 0, DROP_BYTES / 2);
    queue_fine(&mut m);
    finish_fine(&mut m, DROP_BYTES / 2, |_, _| {});
    add_pair(&mut m, 1, BYTES);
    m.store.suffixes.as_mut().unwrap().ready.rotate_right(1);
    assert!(advance(&mut m, 10).is_empty());
    assert_eq!(advance(&mut m, 11).len(), 1);
    assert_eq!(m.store.kept_bytes, DROP_BYTES);
    assert_eq!(counts(&m).transitive, 0);
    assert_eq!(advance(&mut m, 12).len(), 2);
    assert_eq!(counts(&m).transitive_bytes, DROP_BYTES / 2);
    assert_eq!(m.store.kept_bytes, 0);
}

#[test]
fn requires_settlement_and_a_subsequent_full_completion() {
    let mut m = fixture();
    let weak = Arc::downgrade(&m.store.by_name[&OLD].hosted);
    assert_eq!(weak.strong_count(), 1);
    let mut out = Released::new();
    poll(&mut m, FRAME, |h| h.heap() == 7, || 13, &mut out);
    poll(&mut m, FRAME, |h| h.heap() == 9, || 14, &mut out);
    assert!(out.is_empty());
    assert!(advance(&mut m, 15).is_empty());
    assert!(advance(&mut m, 15).is_empty());
    poll(&mut m, FRAME, |_| false, || 16, &mut out);
    assert!(out.is_empty());
    assert!(advance(&mut m, 16).is_empty());
    let released = advance(&mut m, 17);
    assert_eq!(released.len(), 1);
    assert_eq!(weak.strong_count(), 1);
    assert_eq!(counts(&m).demoted_bytes, BYTES);
    assert_eq!(counts(&m).expired_hosted_bytes, 0);
    drop(released);
    assert_eq!(weak.strong_count(), 0);
    assert!(advance(&mut m, 17).is_empty());
    assert!(advance(&mut m, 18).is_empty());
    assert_eq!(counts(&m).expired_hosted_bytes, BYTES);
}

#[test]
fn intermediate_copy_resets_retirement_for_every_link() {
    for heap in [7, 9, 11] {
        let mut m = joined();
        assert!(advance(&mut m, 10).is_empty());
        let mut out = Released::new();
        poll(&mut m, FRAME, |h| h.heap() != heap, || 11, &mut out);
        assert!(out.is_empty());
        assert!(advance(&mut m, 12).is_empty());
        assert_eq!(m.store.kept_bytes, 3 * BYTES);
        assert_eq!(advance(&mut m, 13).len(), 2);
    }
}

#[test]
fn invalidated_or_reused_candidates_leave_the_ordinary_store_untouched() {
    let invalidate: &[fn(&mut Mips)] = &[
        |m| m.slots[0].generation += 1,
        |m| m.slots[0].record = None,
        |m| m.slots[0].record.as_mut().unwrap().range.cpu_read = true,
        |m| m.slots[0].record.as_mut().unwrap().range.shifted = true,
        |m| m.slots[0].record.as_mut().unwrap().range.kind = Kind::Whole,
        |m| m.slots[0].record.as_mut().unwrap().range.content = None,
        |m| m.slots[0].record.as_mut().unwrap().shown_whole = false,
        |m| m.slots[0].record.as_mut().unwrap().shown_name = Some(OLD),
        |m| m.slots[0].record.as_mut().unwrap().target += 1,
        |m| m.store.by_name.get_mut(&OLD).unwrap().users += 1,
        |m| m.store.by_name.get_mut(&OLD).unwrap().since += 1,
        |m| m.store.by_name.get_mut(&OLD).unwrap().key[4] += 1,
        |m| m.store.by_name.get_mut(&OLD).unwrap().hosted = Hosted::for_compaction_test(7),
        |m| m.store.by_name[&OLD].hosted.failed_for_test(),
        |m| m.store.by_name[&NEW].hosted.failed_for_test(),
        |m| m.store.by_name.get_mut(&NEW).unwrap().users = 0,
        |m| m.store.by_name.get_mut(&NEW).unwrap().hosted = Hosted::for_compaction_test(9),
        |m| m.store.kept.clear(),
    ];
    for change in invalidate {
        let mut m = fixture();
        assert!(advance(&mut m, 5).is_empty());
        change(&mut m);
        assert!(advance(&mut m, 6).is_empty());
        assert_eq!(counts(&m).stale, 1);
        assert_eq!(m.store.kept_bytes, BYTES);
        assert!(m.store.by_name.contains_key(&OLD));
    }
}

#[test]
fn other_owners_are_respected_and_only_the_exact_original_can_return() {
    let mut m = fixture();
    let lease = m.store.by_name[&OLD].hosted.clone();
    drop(release_one(&mut m));
    assert_eq!(Arc::strong_count(&lease), 1);
    let mut other = KEY;
    other[4] *= 2;
    assert!(restore(&mut m.store, OLD, &other, false).is_none());
    assert!(restore(&mut m.store, NEW, &KEY, false).is_none());
    let r = m.slots[0].record.as_mut().unwrap();
    open_change(&mut m.store, r, OLD.first, (OLD.first, OLD.first));
    assert!(r.changes[0].found);
    let old = r.changes[0].hosted.clone().unwrap();
    assert!(Arc::ptr_eq(&old, &lease));
    assert_eq!(m.store.by_name[&OLD].users, 1);
    assert!(restore(&mut m.store, OLD, &KEY, false).is_none());
    let (found, _) = m.store.find(OLD, &KEY, 0).unwrap();
    assert!(Arc::ptr_eq(&old, &found));
    assert_eq!(m.store.by_name[&OLD].users, 2);
    assert_eq!(counts(&m).restored_bytes, BYTES);
    assert_eq!(counts(&m).expired_hosted, 0);
    assert_eq!(counts(&m).missed_bytes, 0);
}

#[test]
fn unmade_ghost_never_enters_the_store_or_acquires_a_user() {
    let mut m = fixture();
    let lease = m.store.by_name[&OLD].hosted.clone();
    drop(release_one(&mut m));
    // A real candidate required a successfully populated OnceLock.
    // Inject a failed identity to check the independent lookup guard.
    lease.failed_for_test();
    let insertions = m.store.insertions;
    assert!(restore(&mut m.store, OLD, &KEY, false).is_none());
    assert_eq!(m.store.insertions, insertions);
    assert!(!m.store.by_name.contains_key(&OLD));
    assert_eq!(Arc::strong_count(&lease), 1);
    assert_eq!(counts(&m).unmade, 1);
    assert_eq!(counts(&m).restored, 0);
}

#[test]
fn dead_entries_count_first_lookup_only_and_never_resurrect_replacements() {
    for drop_only in [false, true] {
        let mut m = fixture();
        drop(release_one(&mut m));
        for _ in 0..2 {
            assert!(restore(&mut m.store, OLD, &KEY, drop_only).is_none());
        }
        assert_eq!(counts(&m).missed_bytes, BYTES);
        assert_eq!(counts(&m).missed_drop, u64::from(drop_only));
        assert_eq!(counts(&m).missed_read, u64::from(!drop_only));
        assert_eq!(counts(&m).expired_hosted_bytes, BYTES);
    }
    let mut m = fixture();
    let still_held = release_one(&mut m);
    let replacement = Hosted::for_compaction_test(7);
    assert!(m.store.enter(OLD, KEY, &replacement, None));
    assert_eq!(Arc::weak_count(&still_held[0].hosted), 0);
    assert!(restore(&mut m.store, OLD, &KEY, false).is_none());
    let (found, _) = m.store.find(OLD, &KEY, 0).unwrap();
    assert!(Arc::ptr_eq(&found, &replacement));
    assert!(!Arc::ptr_eq(&found, &still_held[0].hosted));
    m.store.by_name.remove(&OLD);
    assert!(restore(&mut m.store, OLD, &KEY, false).is_none());
    assert_eq!(counts(&m).superseded, 1);
}

#[test]
fn bounded_wakes_never_credit_hypothetical_free_space() {
    for (bytes, n) in [(BYTES, DROPS), (16 << 20, 2)] {
        let mut m = Mips::default();
        for i in 0..(n as u32 + 1) {
            add_pair(&mut m, i, bytes);
        }
        assert!(advance(&mut m, 10).is_empty());
        assert_eq!(advance(&mut m, 11).len(), n);
        assert_eq!(m.store.kept_bytes, bytes);
        assert_eq!(advance(&mut m, 12).len(), 1);
        assert_eq!(m.store.kept_bytes, 0);
        assert!(m.store.going.is_empty());
        let mut out = Released::new();
        poll(&mut m, FRAME + HISTORY, |_| true, || 99, &mut out);
        let t = m.store.suffixes.as_ref().unwrap();
        assert!(t.ghosts.is_empty() && t.order.is_empty());
        assert_eq!(t.counts.aged, n as u64 + 1);
    }
    for (frame, done) in [(FRAME + EXPIRE, 15), (FRAME, u64::MAX)] {
        let mut m = fixture();
        let mut out = Released::new();
        poll(&mut m, frame, |_| true, || done, &mut out);
        assert!(out.is_empty());
        assert_eq!(counts(&m).stale, 1);
        assert_eq!(m.store.kept_bytes, BYTES);
    }
}
