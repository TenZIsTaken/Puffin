use super::super::{POOL_BYTES, Pool, class_of};
use super::{Demand, FLOOR};
use std::collections::{HashSet, VecDeque};

const MIB: usize = 1 << 20;

fn adaptive() -> Pool {
    let mut pool = Pool::new(POOL_BYTES);
    pool.demand = Some(Box::default());
    pool
}

// Use distinct integer tokens for blocks. As in Memory::for_read, every
// miss creates an outstanding block, and each has one final return.
fn seed(pool: &mut Pool, bytes: usize, count: usize) {
    let (class, cap) = class_of(bytes).unwrap();
    for _ in 0..count {
        assert!(pool.take(class, cap).is_none());
    }
    for token in 1..=count {
        assert!(pool.give(class, cap, token));
    }
}

#[test]
fn steady_eight_read_overlap_keeps_the_hot_tail_and_trims_only_cold_blocks() {
    let (class, cap) = class_of(2 * MIB).unwrap();
    for mut pool in [Pool::new(POOL_BYTES), adaptive()] {
        seed(&mut pool, cap, 64);
        let mut removed = Vec::new();
        for tick in 1..=90 {
            for token in (57..=64).rev() {
                assert_eq!(pool.take(class, cap), Some(token));
            }
            for token in 57..=64 {
                assert!(pool.give(class, cap, token));
            }
            let cold = pool.age(false);
            if tick < 40 {
                assert!(cold.is_empty(), "initial burst is still protected");
            }
            assert!(cold.len() <= 2);
            removed.extend(cold);
        }
        if let Some(demand) = &pool.demand {
            assert_eq!(pool.bytes, FLOOR);
            assert_eq!(demand.keep(class), 10);
            assert_eq!(removed, (1..=48).map(|i| (i, cap)).collect::<Vec<_>>());
            assert_eq!(demand.stats(), (96 * MIB as u64, 0));
        } else {
            assert_eq!(pool.bytes, POOL_BYTES);
            assert!(removed.is_empty());
        }
    }
}

#[test]
fn post_trim_miss_protects_only_its_size_even_after_the_peak_expires() {
    let mut pool = adaptive();
    seed(&mut pool, 2 * MIB, 64);
    for _ in 0..90 {
        drop(pool.age(false));
    }
    let (class, cap) = class_of(2 * MIB).unwrap();
    for token in (49..=64).rev() {
        assert_eq!(pool.take(class, cap), Some(token));
    }
    assert_eq!(pool.take(class, cap), None);
    for token in 49..=65 {
        assert!(pool.give(class, cap, token));
    }
    seed(&mut pool, MIB, 40);
    for _ in 0..90 {
        for (_, retired_cap) in pool.age(false) {
            assert_eq!(retired_cap, MIB);
        }
    }
    assert_eq!(pool.free[class].len(), 17);
    assert_eq!(pool.bytes, 35 * MIB);
    assert_eq!(pool.demand.as_ref().unwrap().stats(), (135 * MIB as u64, 1));
    // Protection never disables the independent pressure response.
    assert!(pool.age(true).is_empty());
    assert!(pool.age(true).is_empty());
    assert_eq!(pool.age(true).as_slice(), &[(49, cap), (50, cap)]);
}

#[test]
fn concurrent_read_peak_crosses_window_boundaries_and_expires_after_return() {
    let mut demand = Demand::default();
    for _ in 0..20 {
        demand.acquire(3, false);
    }
    for tick in 1..=50 {
        demand.advance(tick);
        assert_eq!(demand.keep(3), 25);
    }
    for _ in 0..20 {
        demand.release(3);
    }
    for tick in 51..90 {
        demand.advance(tick);
        assert_eq!(demand.keep(3), 25);
    }
    demand.advance(90);
    assert_eq!(demand.keep(3), 1);
}

#[test]
fn fresh_returns_are_protected_even_once_the_startup_peak_is_gone() {
    let mut pool = adaptive();
    seed(&mut pool, 4 * MIB, 32);
    let (class, cap) = class_of(4 * MIB).unwrap();
    // Keep eight checked out. Neither outstanding nor recently returned
    // blocks may be reclaimed.
    let held: Vec<_> = (0..8).map(|_| pool.take(class, cap).unwrap()).collect();
    for _ in 0..39 {
        assert!(pool.age(false).is_empty());
    }
    let recent = pool.take(class, cap).unwrap();
    assert!(pool.give(class, cap, recent));
    let mut removed = HashSet::new();
    for _ in 0..20 {
        for (at, _) in pool.age(false) {
            assert!(!held.contains(&at) && at != recent && removed.insert(at));
        }
    }
    assert!(!removed.is_empty());
    assert_eq!(pool.free[class].len(), 12); // peak nine plus a quarter
    for at in held {
        assert!(pool.give(class, cap, at));
    }
}

#[test]
fn large_blocks_only_use_the_original_pressure_path() {
    let mut pool = adaptive();
    seed(&mut pool, 8 * MIB, 16);
    for _ in 0..80 {
        assert!(pool.age(false).is_empty());
    }
    assert!(pool.age(true).is_empty());
    assert!(pool.age(true).is_empty());
    assert_eq!(pool.age(true).as_slice(), &[(1, 8 * MIB)]);
    assert_eq!(pool.demand.as_ref().unwrap().stats(), (0, 0));
}

#[test]
fn burst_rejections_late_returns_and_pressure_preserve_unique_ownership() {
    let mut pool = adaptive();
    let mut available: [VecDeque<usize>; 3] = Default::default();
    let mut issued = 0usize;
    let mut disposed = HashSet::new();
    let mut held = VecDeque::new();
    let mut denied = 0;
    for tick in 0..300 {
        for i in 0..if tick % 97 == 0 { 90 } else { 2 } {
            let k = (i + tick) % 3;
            let (class, cap) = class_of(MIB << k).unwrap();
            let got = pool.take(class, cap);
            assert_eq!(got, available[k].pop_back());
            let id = got.unwrap_or_else(|| {
                issued += 1;
                issued
            });
            held.push_back((id, k));
        }
        while held.len() > tick % 9 {
            let (at, k) = held.pop_front().unwrap();
            let (class, cap) = class_of(MIB << k).unwrap();
            if pool.give(class, cap, at) {
                available[k].push_back(at);
            } else {
                denied += 1;
                assert!(disposed.insert(at));
            }
        }
        for (at, cap) in pool.age(tick % 73 >= 68) {
            let k = (cap / MIB).trailing_zeros() as usize;
            assert_eq!(available[k].pop_front(), Some(at));
            assert!(disposed.insert(at));
        }
        let mut all = disposed.clone();
        for &(at, _) in &held {
            assert!(all.insert(at));
        }
        let mut total = 0;
        for (k, free) in available.iter().enumerate() {
            for &at in free {
                assert!(all.insert(at));
                total += MIB << k;
            }
            let (class, _) = class_of(MIB << k).unwrap();
            let active = held.iter().filter(|(_, kind)| *kind == k).count();
            assert_eq!(pool.demand.as_ref().unwrap().classes[class].active, active);
        }
        assert_eq!(all.len(), issued);
        assert_eq!(total, pool.bytes);
        assert!(pool.bytes <= POOL_BYTES);
    }
    assert!(denied > 0 && pool.released > 0);
}
