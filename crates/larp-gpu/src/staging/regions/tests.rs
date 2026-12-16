use super::*;

fn acquire(store: &mut Store<usize>, len: u64, finished: u64) -> Region<usize> {
    match store.request(len, finished) {
        Ok(r) => r,
        Err(Need::Grow) => {
            let id = store.entries.len();
            let (region, extra) = store.supply(len, finished, id).unwrap();
            assert!(extra.is_none());
            region
        }
        Err(Need::Fallback) => panic!("unexpected fallback"),
    }
}

#[test]
fn independent_fences_and_out_of_order_multiplicity() {
    let mut pool = Store::new();
    let mut held = acquire(&mut pool, 1, 7);
    assert_eq!(held.cut(1), Some(0));
    assert_eq!(held.cut(23), Some(16));
    assert_eq!(held.cut(7), Some(48));
    assert_eq!(held.room(), MIN_REGION - 64);
    assert_eq!(held.cut(held.room() + 1), None);
    assert!(!held.taken(7, 1));
    assert!(!held.taken(11, 0));
    assert!(!held.taken(11, 4));
    assert!(!held.taken(HELD, 1));
    assert!(held.taken(21, 2));
    assert!(held.pending());
    assert!(held.taken(12, 1));
    assert!(!held.pending());
    assert!(!held.taken(22, 1));
    drop(held);
    let rest: Vec<_> = (1..16).map(|_| acquire(&mut pool, 1, 8)).collect();
    assert_eq!(pool.entries.len(), 1);
    assert!(matches!(pool.request(1, 20), Err(Need::Grow)));
    let mut reused = pool.request(1, 21).unwrap();
    assert_eq!(reused.cut(MIN_REGION), Some(0));
    assert!(reused.taken(22, 1));
    drop(rest);
    drop(reused);
    assert!(pool.trim(21, 0).is_empty());
    assert!(pool.trim(22, IDLE_MS).is_empty());
    assert_eq!(pool.trim(22, 2 * IDLE_MS), vec![0]);
}

#[test]
fn dropping_a_waiting_region_quarantines_the_whole_span() {
    let mut pool = Store::new();
    let mut region = acquire(&mut pool, MAX_CUT, 0);
    assert!(region.cut(1).is_some());
    drop(region);
    let active: Vec<_> = (0..3).map(|_| acquire(&mut pool, MAX_CUT, 120)).collect();
    assert!(matches!(pool.request(1, HELD - 1), Err(Need::Grow)));
    drop(active);
    assert!(pool.trim(HELD - 1, 0).is_empty());
    assert!(pool.trim(HELD - 1, 2 * IDLE_MS).is_empty());
}

#[test]
fn supply_race_budget_exhaustion_and_invalid_sizes_return_backing() {
    let mut pool = Store::new();
    for len in [0, MAX_CUT + 1, u64::MAX] {
        assert!(matches!(pool.request(len, 0), Err(Need::Fallback)));
        assert!(matches!(pool.supply(len, 0, 7), Err(7)));
    }
    assert!(matches!(pool.request(1, HELD), Err(Need::Fallback)));
    assert!(matches!(pool.request(MAX_CUT, 1), Err(Need::Grow)));
    let first = acquire(&mut pool, MAX_CUT, 1);
    let (other, extra) = pool.supply(MAX_CUT, 1, 99).unwrap();
    assert_eq!(extra, Some(99));
    assert_eq!(first.buffer(), other.buffer());
    let held: Vec<_> = (2..4 * MAX_ARENAS)
        .map(|_| acquire(&mut pool, MAX_CUT, 1))
        .collect();
    assert!(matches!(pool.request(1, 2), Err(Need::Fallback)));
    assert!(matches!(pool.supply(1, 2, 999), Err(999)));
    drop((first, other, held));
    assert_eq!(pool.trim(1, 10).len(), MAX_ARENAS - 1);
    let recent = pool.request(MAX_CUT, 1).unwrap();
    drop(recent);
    assert!(pool.trim(1, 10 + IDLE_MS).is_empty());
    assert_eq!(pool.trim(1, 10 + 2 * IDLE_MS).len(), 1);
}

#[test]
fn payloads_survive_address_reuse_on_other_owners() {
    // Byte-level source oracle. Model snapshots as independent vectors,
    // retained until the first global horizon covering their submission.
    let mut pool = Store::new();
    let mut mapped = vec![0xedu8; ARENA as usize];
    let mut outstanding = Vec::new();
    for submission in 1u64..=128 {
        let finished = submission.saturating_sub(4);
        outstanding.retain(|(fence, _, _)| *fence > finished);
        for owner in 0..4 {
            let mut slot = acquire(&mut pool, 1, finished);
            assert_eq!(*slot.buffer(), 0);
            for k in 1..=9 {
                let bytes = vec![(submission * 53 + owner * 17 + k) as u8; (k * 71) as usize];
                let at = slot.cut(bytes.len() as u64).unwrap() as usize;
                assert_eq!(at % 16, 0);
                mapped[at..at + bytes.len()].copy_from_slice(&bytes);
                outstanding.push((submission, at, bytes));
            }
            assert!(slot.taken(submission, 9));
        }
        for (_, at, bytes) in &outstanding {
            assert_eq!(&mapped[*at..*at + bytes.len()], bytes);
        }
    }
}

#[test]
fn parallel_owners_never_claim_the_same_lane() {
    use std::sync::{Barrier, Mutex};
    let mut initial = Store::new();
    drop(acquire(&mut initial, 1, 0));
    let store = Mutex::new(initial);
    let active = AtomicU64::new(0);
    let round = Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut valid = true;
                for iteration in 1..=64 {
                    let mut region = store.lock().unwrap().request(MAX_CUT, iteration - 1).ok();
                    let bits = region
                        .as_mut()
                        .and_then(|r| r.cut(MAX_CUT))
                        .and_then(|at| 0xffffu64.checked_shl((at / UNIT) as u32))
                        .unwrap_or(0);
                    valid &= bits.count_ones() == 16;
                    valid &= active.fetch_or(bits, Ordering::AcqRel) & bits == 0;
                    round.wait();
                    valid &= region.as_mut().is_some_and(|r| r.taken(iteration, 1));
                    valid &= active.fetch_and(!bits, Ordering::AcqRel) & bits == bits;
                    drop(region);
                    round.wait();
                }
                // Report a claim failure only once no peer needs this barrier.
                assert!(valid);
            });
        }
    });
    assert_eq!(active.into_inner(), 0);
}

// Independent model of ordinary per-owner arenas, with tails off, no
// trimming, one producer per owner and cuts handed off at submission.
#[derive(Default)]
struct Ordinary {
    arenas: Vec<(u64, u64)>,
    current: usize,
}

impl Ordinary {
    fn put(&mut self, bytes: u64, submission: u64, finished: u64) {
        let bytes = bytes.next_multiple_of(16);
        if self
            .arenas
            .get(self.current)
            .is_none_or(|&(used, _)| used + bytes > ARENA)
        {
            self.current = self
                .arenas
                .iter()
                .position(|&(_, last)| last <= finished)
                .unwrap_or_else(|| {
                    self.arenas.push((0, 0));
                    self.arenas.len() - 1
                });
            self.arenas[self.current] = (0, 0);
        }
        self.arenas[self.current].0 += bytes;
        self.arenas[self.current].1 = submission;
    }
}

#[derive(Default)]
struct Owner {
    ordinary: Ordinary,
    region: Option<Region<usize>>,
    extend: bool,
}

impl Owner {
    fn put(
        &mut self,
        store: &mut Store<usize>,
        bytes: u64,
        submission: u64,
        done: u64,
    ) -> (usize, u64, u64) {
        self.ordinary.put(bytes, submission, done);
        if self.region.as_mut().is_none_or(|r| {
            r.room() < bytes.next_multiple_of(16) && !(self.extend && store.extend(r, bytes, done))
        }) {
            drop(self.region.take());
            self.region = Some(acquire(store, bytes, done));
        }
        let region = self.region.as_mut().unwrap();
        let offset = region.cut(bytes).unwrap();
        assert!(region.taken(submission, 1));
        (*region.buffer(), offset, offset + bytes)
    }
}

#[test]
fn synthetic_ten_owner_stream_checks_every_live_interval() {
    ten_owners(false);
    ten_owners(true);
}

fn ten_owners(extend: bool) {
    let mut store = Store::new();
    let mut owners: [Owner; 10] = std::array::from_fn(|_| Owner {
        extend,
        ..Owner::default()
    });
    let mut spans = Vec::new();
    for frame in 0..64 {
        for part in 1..=16 {
            let submission = frame * 16u64 + part;
            let done = submission.saturating_sub(48);
            spans.retain(|&(_, _, _, fence)| fence > done);
            for (i, owner) in owners.iter_mut().enumerate() {
                let (count, bytes) = match i {
                    8 => (32, 32 << 10),
                    9 => (5, 300 << 10),
                    _ => (1, 128 << 10),
                };
                for _ in 0..count {
                    let (page, at, end) = owner.put(&mut store, bytes, submission, done);
                    assert_eq!(at % 16, 0);
                    assert!(end <= ARENA);
                    spans.push((page, at, end, submission));
                }
            }
            spans.sort_unstable();
            assert!(
                spans
                    .windows(2)
                    .all(|pair| pair[0].0 != pair[1].0 || pair[0].2 <= pair[1].1)
            );
        }
    }
    let ordinary: usize = owners.iter().map(|o| o.ordinary.arenas.len()).sum();
    let shared = store.entries.len();
    println!("ten owners, ordinary={ordinary} shared={shared} extend={extend}, units of 16 MiB");
    assert!(shared < ordinary);
}

#[test]
fn large_unaligned_stream_can_use_more_backing() {
    for extend in [false, true] {
        let mut owner = Owner {
            extend,
            ..Owner::default()
        };
        let mut store = Store::new();
        for _ in 0..31 {
            owner.put(&mut store, (512 << 10) + 16, 1, 0);
        }
        assert_eq!(owner.ordinary.arenas.len(), 1);
        assert_eq!(store.entries.len(), if extend { 1 } else { 2 });
    }
}

#[test]
fn extension_respects_neighbor_fence_and_store_identity() {
    let mut pool = Store::new();
    let mut region = acquire(&mut pool, 1, 0);
    let mut neighbor = acquire(&mut pool, 1, 0);
    assert_eq!(region.cut(7), Some(0));
    assert_eq!(neighbor.cut(64), Some(MIN_REGION));
    assert!(neighbor.taken(7, 1));
    assert!(!pool.extend(&mut region, MIN_REGION, 9));
    drop(neighbor);
    assert!(!pool.extend(&mut region, MIN_REGION, 6));
    assert!(!Store::new().extend(&mut region, MIN_REGION, 7));
    assert!(pool.extend(&mut region, MIN_REGION, 7));
    assert_eq!(region.cut(MIN_REGION), Some(16));
    assert!(region.taken(8, 2));
}

#[test]
fn interleaved_owners_can_prevent_extension() {
    for extend in [false, true] {
        alternating_owners(extend);
    }
}

fn alternating_owners(extend: bool) {
    let mut pool = Store::new();
    let mut owners: [Owner; 2] = std::array::from_fn(|_| Owner {
        extend,
        ..Owner::default()
    });
    for _ in 0..31 {
        for owner in &mut owners {
            owner.put(&mut pool, (512 << 10) + 16, 1, 0);
        }
    }
    assert_eq!(
        owners
            .iter()
            .map(|o| o.ordinary.arenas.len())
            .sum::<usize>(),
        2
    );
    println!(
        "two alternating owners, ordinary=2 shared={} extend={extend}, units of 16 MiB",
        pool.entries.len()
    );
    assert!(pool.entries.len() > 2);
}
