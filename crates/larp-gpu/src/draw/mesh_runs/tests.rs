use super::*;

fn fake(n: u64) -> Row {
    let mut roots = super::super::root_replay::mesh::test_roots();
    roots.ms[0] = n as u32;
    Row {
        id: Identity::default(),
        pair: Pair([1; 16], [2; 16]),
        epoch: n,
        roots,
        x: 8,
        hazard: Hazard::default(),
    }
}

#[test]
fn each_generation_and_identity_breaks_even_when_words_match() {
    let first = fake(0);
    let mut next = fake(1);
    assert_eq!(first.roots.ms_words().len(), 8);
    assert_eq!(next.gap(&first), None);
    next.roots.ms = first.roots.ms;
    assert!(first.roots.same_except_ms(&next.roots));
    assert_eq!(next.gap(&first), None);
    macro_rules! breaks {
        ($reason:ident, $($a:expr),+ $(,)?) => {{
            $(
                $a += 1;
                assert_eq!(next.gap(&first),Some(Cut::$reason),stringify!($a));
                $a -= 1;
            )+
        }};
    }
    breaks!(
        Identity,
        next.id.id,
        next.id.part,
        next.id.title,
        next.id.host,
        next.id.root,
        next.id.heaps[0],
        next.id.heaps[1],
        next.id.targets,
        next.id.depth,
        next.pair.0[1],
        next.pair.1[0]
    );
    breaks!(
        Hazard,
        next.hazard.live,
        next.hazard.global[0],
        next.hazard.global[1],
        next.hazard.global[2],
        next.hazard.global[3],
        next.hazard.refresh.0,
        next.hazard.refresh.1,
        next.hazard.uses.0,
        next.hazard.uses.1,
        next.hazard.writes,
        next.epoch
    );
    breaks!(Extent, next.x);
    breaks!(
        Layout,
        next.roots.width,
        next.roots.generation,
        next.roots.capacity,
        next.roots.param,
        next.roots.parameters
    );
    assert_eq!(next.gap(&first), None);
    let mut wrapped = fake(0);
    wrapped.epoch = u64::MAX;
    assert_eq!(first.gap(&wrapped), Some(Cut::Hazard));
}

#[test]
fn active_queries_or_extra_preparation_cannot_coalesce_neighbors() {
    let mut c = Chunk::default();
    c.cut(Cut::Other);
    c.cut(Cut::Indirect);
    c.cut(Cut::Indirect);
    for n in 0..9 {
        c.append(fake(n), n == 3);
    }
    c.cut(Cut::Query);
    c.append(fake(9), false);
    c.refuse(Cut::Unresolved);
    c.append(fake(10), false);
    c.cut(Cut::Barrier);
    let totals = std::mem::take(&mut c.totals);
    let p = &totals.families[0].1;
    assert_eq!(totals.accepted, 11);
    assert_eq!(totals.calls, 12);
    assert_eq!((totals.other_ops, totals.indirect_ops), (1, 2));
    assert_eq!(totals.ended[Cut::Indirect as usize], 0);
    for why in [Cut::Preparation, Cut::Query, Cut::Barrier, Cut::Unresolved] {
        assert_eq!(totals.ended[why as usize], 1);
    }
    assert_eq!(p.packets, [1, 1, 1]);
    assert_eq!(p.changed, 7);
    assert_eq!(p.singles, 2);
    assert_eq!(p.groups, 88);
    assert_eq!(totals.groups, p.groups);
    assert_eq!(p.words, 96);
    assert_eq!(p.longest, 6);
    assert_eq!(p.rows, 11);
    assert_eq!(p.attempts, 55);
    assert_eq!(p.setters, 22);
}

#[test]
fn a_nested_or_abandoned_recording_cannot_extend_a_run() {
    let stop = AtomicBool::new(false);
    let mut outer = Chunk::default();
    let mut inner = Chunk::default();
    outer.append(fake(0), false);
    let step = outer.begin(8, &stop).unwrap();
    COMMAND.with_borrow_mut(|slot| {
        let p = slot.as_mut().unwrap();
        p.row = Ok(fake(1));
        p.drawn = true;
        p.work = 1;
    });
    assert!(inner.begin(8, &stop).is_none());
    drop(step);
    assert!(COMMAND.with_borrow(Option::is_none));
    let step = outer.begin(8, &stop).unwrap();
    stop.store(true, Relaxed);
    drop(step);
    assert!(COMMAND.with_borrow(Option::is_none));
    let a = std::mem::take(&mut outer.totals);
    let b = std::mem::take(&mut inner.totals);
    assert_eq!(a.discarded[Cut::Missing as usize], 1);
    assert_eq!(a.discarded[Cut::Abandoned as usize], 1);
    assert_eq!(b.discarded[Cut::Missing as usize], 1);
    assert_eq!(a.families[0].1.singles, 1);
    assert_eq!(a.families[0].1.packets, [0, 0, 0]);
}
