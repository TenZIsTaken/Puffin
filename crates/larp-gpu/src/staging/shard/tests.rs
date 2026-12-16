use super::*;

#[cfg(windows)]
mod hardware;

const MIB: u64 = 1 << 20;

fn reserve(store: &mut Store<usize>, bytes: u64, finished: u64) -> Option<Region<usize>> {
    match store.request(bytes, finished) {
        Ok(region) => Some(region),
        Err(Need::Grow) => {
            let (region, surplus) = store.supply(bytes, finished, 19).unwrap();
            assert!(surplus.is_none());
            Some(region)
        }
        Err(Need::Fallback) => panic!("unexpected fallback"),
    }
}

#[test]
fn ordinary_requests_stay_ordinary_and_large_cuts_remain_dedicated() {
    let mut staging = ShardStaging {
        ordinary: Staging::new("test", |_, _| {}),
        local: None,
    };
    let first = staging.cut_from(4097, &mut None).err().unwrap();
    assert!(!first.shared && !first.want.own);
    staging.local = Some(Box::new(Local::new()));
    let second = staging.cut_from(4097, &mut None).err().unwrap();
    assert!(second.shared && !second.want.own);
    let fallback = Refill {
        shared: None,
        ordinary: None,
    };
    let third = staging.cut_from(4097, &mut Some(fallback)).err().unwrap();
    assert!(!third.shared && !third.want.own);
    let large = staging
        .cut_from(ARENA_PIECE_MOST + 1, &mut None)
        .err()
        .unwrap();
    assert!(!large.shared && large.want.own);
}

#[test]
fn competing_refill_keeps_the_first_tail_and_returns_unused_backing() {
    let mut owner = Local::new();
    let mut store = Store::new();
    let mut late = reserve(&mut store, 17, 0);
    let mut first = reserve(&mut store, 33, 0);
    let (_, at, slot) = owner.cut(33, &mut first).unwrap();
    assert_eq!((at, slot), (MIB, REGION));
    assert!(first.is_none());
    let (_, next_at, next_slot) = owner.cut(17, &mut late).unwrap();
    assert_eq!((next_at, next_slot), (MIB + 48, slot));
    assert!(late.is_some());
    drop(late);
    assert_eq!(store.occupancy(0), (1, MIB));
    owner.take(slot, 7, 2);
    assert_eq!(owner.totals.installed, 1);
    assert_eq!(owner.totals.bytes, 50);
    owner.expire(7, 9);
    owner.expire(7, 9 + IDLE_MS);
    assert_eq!(store.occupancy(7), (1, 0));
}

#[test]
fn replacing_a_region_before_handoff_pins_all_cuts_and_separates_slots() {
    let mut owner = Local::new();
    let mut store = Store::new();
    let mut one = reserve(&mut store, MIB, 0);
    let (_, _, old) = owner.cut(MIB / 2, &mut one).unwrap();
    let (_, _, old_again) = owner.cut(MIB / 2, &mut None).unwrap();
    assert_eq!(old, old_again);
    assert!(owner.cut(1, &mut None).is_none());
    let mut next = reserve(&mut store, MIB, 0);
    let (_, at, current) = owner.cut(MIB, &mut next).unwrap();
    assert_eq!(at, MIB);
    assert_ne!(old, current);
    owner.take(old, 11, 1);
    owner.take(current, 6, 1);
    assert_eq!(store.occupancy(11), (1, MIB));
    owner.take(old, 9, 1);
    assert_eq!(store.occupancy(10), (1, MIB));
    assert_eq!(store.occupancy(11), (1, 0));
    let (_, _, recycled) = owner.cut(1, &mut reserve(&mut store, 1, 11)).unwrap();
    assert_eq!(old, recycled);
    owner.take(recycled, 12, 1);
}

#[test]
fn dormancy_starts_after_completion_and_restarts_at_each_cut() {
    let mut owner = Local::new();
    let mut store = Store::new();
    let (_, _, slot) = owner.cut(1, &mut reserve(&mut store, 1, 0)).unwrap();
    owner.expire(0, 0);
    owner.take(slot, 6, 1);
    owner.expire(5, IDLE_MS);
    owner.expire(6, 2 * IDLE_MS);
    assert_eq!(owner.current, Some(0));
    let (_, _, same) = owner.cut(1, &mut None).unwrap();
    assert_eq!(same, slot);
    owner.take(slot, 8, 1);
    owner.expire(8, 4 * IDLE_MS);
    assert_eq!(owner.current, Some(0));
    owner.expire(8, 5 * IDLE_MS);
    assert!(owner.current.is_none() && owner.slots.is_empty());
}

#[test]
fn eight_shards_keep_disjoint_sources_until_both_generations_retire() {
    let mut store = Store::new();
    let mut shards: [Local<usize>; 8] = std::array::from_fn(|_| Local::new());
    let mut queued = Vec::new();
    let mut image = vec![0u8; ARENA as usize];
    for number in 1..=2 {
        for (i, owner) in shards.iter_mut().enumerate() {
            let mut incoming = reserve(&mut store, MIB, 0);
            let mut previous = None;
            for len in [8192, MIB - 8192] {
                let (&buffer, at, slot) = owner.cut(len, &mut incoming).unwrap();
                assert_eq!(buffer, 19);
                assert!(slot & REGION != 0);
                if let Some((prev_slot, end)) = previous {
                    assert_eq!((slot, at), (prev_slot, end));
                }
                previous = Some((slot, at + len));
                let tag = (i + 1) as u8 + (number as u8) * 16;
                queued.push((at as usize, (at + len) as usize, tag));
            }
            // A merged row takes both reservations. The original writer
            // can still be outside the shard lock at this point.
            owner.take(previous.unwrap().0, number, 2);
        }
    }
    assert_eq!(store.occupancy(0), (1, ARENA));
    assert!(matches!(store.request(1, 0), Err(Need::Grow)));
    // Finish producers in reverse order, then check every queued byte.
    for &(a, b, tag) in queued.iter().rev() {
        image[a..b].fill(tag);
    }
    for &(a, b, tag) in &queued {
        assert!(image[a..b].iter().all(|&v| v == tag));
    }
    assert!(!image.contains(&0));
    assert_eq!(store.occupancy(1), (1, ARENA / 2));
    assert_eq!(store.occupancy(2), (1, 0));
}
