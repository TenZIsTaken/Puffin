use super::super::recycle::Pool;
use super::*;

const PAGE: usize = QUANTUM;
const UNIT: usize = MIN_BYTES;

impl<T> Cache<T> {
    // Fixture: perform a complete producer overwrite and check whether the
    // allocation, not a second copy, became the resident image.
    fn place(&mut self, key: &Arc<T>, data: &[u8]) -> Option<Placement> {
        let pool = Pool::new(LIMIT, SLOTS);
        let mut capture = pool.admit(key, data.len()).ok()?;
        capture.data.copy_from_slice(data);
        let source = capture.data.as_ptr();
        let (placement, resident) = self.adopt(key, &mut capture)?;
        assert_eq!(source, resident.as_ptr());
        assert_eq!(resident, data);
        Some(placement)
    }
}

// Upload every patch in reverse job order before *any* mirror-to-object
// copies. This catches a planner that reuses a touched span within the batch.
// External contents are deliberately destroyed on every simulated send.
fn publish(resident: &mut [u8], jobs: &[(Placement, &[u8])]) {
    let mut holds = Vec::new();
    for (placement, image) in jobs.iter().rev() {
        let offset = placement.offset as usize;
        let end = offset + image.len().next_multiple_of(PAGE);
        assert_eq!(offset % PAGE, 0);
        assert!(end <= resident.len());
        for &(a, b) in &holds {
            assert!(end <= a || b <= offset, "same-batch residence overlap");
        }
        holds.push((offset, end));
        assert!(placement.patches.len() <= 8);
        let mut last = 0;
        for range in &placement.patches {
            assert!(range.start >= last && range.start < range.end && range.end <= image.len());
            assert_eq!(range.start % PAGE, 0);
            assert!(range.end % PAGE == 0 || range.end == image.len());
            resident[offset + range.start..offset + range.end]
                .copy_from_slice(&image[range.clone()]);
            last = range.end;
        }
    }
    for (placement, image) in jobs {
        let offset = placement.offset as usize;
        let mut external = vec![0x99; image.len() + 2];
        for (out, value) in external[1..=image.len()].iter_mut().zip(image.iter()) {
            *out = !*value;
        }
        external[1..=image.len()].copy_from_slice(&resident[offset..offset + image.len()]);
        assert_eq!(&external[1..=image.len()], *image);
        assert_eq!((external[0], external[image.len() + 1]), (0x99, 0x99));
    }
}

fn full(p: &Placement, n: usize) {
    assert_eq!(p.patches.as_slice(), &[0..n]);
}

fn bounds<T>(cache: &Cache<T>) {
    let [payload, capacity, count, _] = cache.usage();
    assert!(payload <= capacity && capacity <= cache.limit as u64);
    assert!(count <= cache.slots as u64);
    let mut end = 0;
    for e in &cache.entries {
        assert!(e.offset >= end && e.end() <= cache.limit);
        assert_eq!(e.offset % PAGE, 0);
        assert!(e.image.capacity() <= e.end() - e.offset);
        end = e.end();
    }
}

#[test]
fn admission_size_duplicate_and_bounds() {
    let key = Arc::new(1);
    let data = vec![0x54; UNIT + PAGE];
    let mut cache = Cache::new(UNIT + PAGE - 1, 1);
    assert!(cache.place(&key, &data[..UNIT]).is_none());
    cache.begin();
    for len in [0, UNIT - 1, UNIT + 1, data.len()] {
        assert!(cache.place(&key, &data[..len]).is_none());
    }
    assert_eq!(cache.usage(), [0; 4]);
    full(&cache.place(&key, &data[..UNIT]).unwrap(), UNIT);
    assert!(cache.place(&key, &data[..UNIT]).is_none());
    bounds(&cache);
    let mut zero = Cache::new(usize::MAX, 0);
    zero.begin();
    assert!(zero.place(&key, &data).is_none());
    assert_eq!(zero.limit, LIMIT);
    assert_eq!(Cache::<()>::new(0, usize::MAX).slots, SLOTS);
}

#[test]
fn private_equal_and_patch_hits_always_restore_the_entire_external_range() {
    let mut data = vec![0x23; 48 * PAGE + 17];
    let mut resident = vec![0xd8; 49 * PAGE];
    let mut cache = Cache::new(resident.len(), 1);
    let key = Arc::new(0);
    cache.begin();
    let first = cache.place(&key, &data).unwrap();
    full(&first, data.len());
    publish(&mut resident, &[(first, &data)]);
    cache.begin();
    let hit = cache.place(&key, &data).unwrap();
    assert!(hit.patches.is_empty());
    publish(&mut resident, &[(hit, &data)]);
    cache.begin();
    for x in (0..48).step_by(4) {
        data[x * PAGE] ^= 0x40;
    }
    *data.last_mut().unwrap() = 0xfd;
    let delta = cache.place(&key, &data).unwrap();
    assert_eq!(delta.patches.len(), 8);
    assert_eq!(delta.patches[0], 0..PAGE);
    assert_eq!(delta.patches[7], 28 * PAGE..data.len());
    publish(&mut resident, &[(delta, &data)]);
    assert!(resident[data.len()..].iter().all(|&b| b == 0xd8));
    bounds(&cache);
}

#[test]
fn no_reassignment_after_a_key_dies_in_a_prepared_batch() {
    let (a, b, c, d) = (Arc::new(1), Arc::new(1), Arc::new(1), Arc::new(1));
    let mut resident = vec![0x7b; 2 * UNIT];
    let mut cache = Cache::new(resident.len(), 2);
    let one = vec![9; UNIT];
    let two = vec![10; UNIT];
    cache.begin();
    let pa = cache.place(&a, &one).unwrap();
    let pb = cache.place(&b, &two).unwrap();
    publish(&mut resident, &[(pa, &one), (pb, &two)]);
    assert_eq!(Arc::strong_count(&a), 1);
    cache.begin();
    let hit = cache.place(&a, &one).unwrap();
    assert!(hit.patches.is_empty());
    drop(a);
    let new = cache.place(&c, &one).unwrap();
    full(&new, UNIT);
    assert!(cache.place(&d, &two).is_none());
    publish(&mut resident, &[(hit, &one), (new, &one)]);
    cache.begin();
    let other = cache.place(&d, &two).unwrap();
    full(&other, UNIT);
    publish(&mut resident, &[(other, &two)]);
    assert_eq!(cache.usage()[3], 1);
}

#[test]
fn exact_length_qualifies_identity_even_inside_one_quantum() {
    let key = Arc::new(());
    let bytes = vec![0; UNIT + PAGE];
    let mut cache = Cache::new(2 * bytes.len(), 2);
    cache.begin();
    full(&cache.place(&key, &bytes).unwrap(), bytes.len());
    assert!(cache.place(&key, &bytes[..UNIT + 1]).is_none());
    for n in [UNIT + 1, UNIT + 2, UNIT, UNIT + 1] {
        cache.begin();
        full(&cache.place(&key, &bytes[..n]).unwrap(), n);
        assert_eq!(cache.usage()[2], 1);
        bounds(&cache);
    }
}

#[test]
fn resize_may_use_a_disjoint_hole_but_never_the_neighboring_pin() {
    let a = Arc::new(1);
    let b = Arc::new(2);
    let mut cache = Cache::new(4 * UNIT, 2);
    let data = vec![0x7c; 2 * UNIT];
    let mut resident = vec![3; 4 * UNIT];
    cache.begin();
    let old = cache.place(&a, &data[..UNIT]).unwrap();
    let stable = cache.place(&b, &data[..UNIT]).unwrap();
    publish(
        &mut resident,
        &[(old, &data[..UNIT]), (stable, &data[..UNIT])],
    );
    cache.begin();
    let pinned = cache.place(&b, &data[..UNIT]).unwrap();
    let resized = cache.place(&a, &data).unwrap();
    assert_eq!(resized.offset, (2 * UNIT) as u64);
    full(&resized, data.len());
    publish(&mut resident, &[(pinned, &data[..UNIT]), (resized, &data)]);
    bounds(&cache);
    cache.begin();
    let shrunk = cache.place(&a, &data[..UNIT]).unwrap();
    assert_eq!(shrunk.offset, 0);
    assert_eq!(cache.usage()[2..], [2, 2]);
}

#[test]
fn recurrent_large_image_survives_cold_pressure_then_ages_out() {
    let data = vec![0x51; 1 << 20];
    let mut cache = Cache::new(data.len(), 1);
    let hot = Arc::new(22);
    let cold = Arc::new(23);
    cache.begin();
    cache.place(&hot, &data).unwrap();
    cache.begin();
    assert!(cache.place(&hot, &data).unwrap().patches.is_empty());
    for _ in 0..4 {
        cache.begin();
        assert!(cache.place(&cold, &data[..UNIT]).is_none());
    }
    cache.begin();
    full(&cache.place(&cold, &data[..UNIT]).unwrap(), UNIT);
    assert_eq!(cache.usage()[3], 1);
}

#[test]
fn pressure_never_discards_a_large_collection_for_one_cold_seed() {
    let mut cache = Cache::new(5 * UNIT, 5);
    let keys: Vec<_> = (0..6).map(Arc::new).collect();
    let data = vec![5; 5 * UNIT];
    cache.begin();
    for key in &keys[..5] {
        cache.place(key, &data[..UNIT]).unwrap();
    }
    cache.begin();
    let prior = cache.usage();
    assert!(cache.place(&keys[5], &data).is_none());
    assert_eq!(cache.usage(), prior);
    let admitted = cache.place(&keys[5], &data[..4 * UNIT]).unwrap();
    full(&admitted, 4 * UNIT);
    assert_eq!(cache.usage()[2..], [2, 4]);
    bounds(&cache);
}

#[test]
fn abandoned_preparation_requires_a_new_full_seed() {
    let mut cache = Cache::new(UNIT, 1);
    let key = Arc::new(1);
    let mut image = vec![0; UNIT];
    let mut resident = vec![0xe1; UNIT];
    cache.begin();
    publish(
        &mut resident,
        &[(cache.place(&key, &image).unwrap(), &image)],
    );
    cache.begin();
    image[PAGE] = 1;
    let abandoned = cache.place(&key, &image).unwrap();
    assert_eq!(abandoned.patches, [PAGE..2 * PAGE]);
    cache.clear();
    assert!(cache.place(&key, &image).is_none());
    assert_eq!(cache.usage(), [0; 4]);
    cache.begin();
    let seed = cache.place(&key, &image).unwrap();
    full(&seed, UNIT);
    publish(&mut resident, &[(seed, &image)]);
    cache.batch = u64::MAX;
    cache.begin();
    assert!(cache.place(&key, &image).is_none());
    assert_eq!(cache.usage(), [0; 4]);
}

#[test]
fn randomized_batches_restore_private_images_after_reuse_pressure_and_bypass() {
    let mut cache = Cache::new(6 * UNIT, 5);
    let mut resident = vec![0x73; 6 * UNIT];
    let mut keys: Vec<_> = (0..10).map(Arc::new).collect();
    let mut images = vec![vec![5; UNIT]; keys.len()];
    let mut seed = 0x4927u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as usize
    };
    let mut bypass = 0;
    for n in 0..64 {
        cache.begin();
        for (i, v) in images.iter_mut().enumerate() {
            if random() % 8 == 0 {
                v.resize(UNIT + random() % (UNIT + 1), i as u8);
            }
            let pos = random() % v.len();
            v[pos] ^= 0x7c;
        }
        if n % 5 == 0 {
            let i = random() % keys.len();
            keys[i] = Arc::new(i);
        }
        let mut jobs = Vec::new();
        let start = random() % keys.len();
        for j in 0..7 {
            let i = (start + 3 * j) % keys.len();
            if let Some(p) = cache.place(&keys[i], &images[i]) {
                jobs.push((p, images[i].as_slice()));
            } else {
                bypass += 1;
            }
            bounds(&cache);
        }
        if n % 17 == 0 {
            cache.clear();
        } else {
            publish(&mut resident, &jobs);
        }
    }
    assert!(bypass > 0 && cache.usage()[3] > 0);
}

#[test]
fn cold_equal_changed_and_replaced_slots_exchange_the_original_allocation() {
    let pool = Pool::new(UNIT, 1);
    let mut cache = Cache::new(UNIT, 1);
    let key = Arc::new(10);
    let other = Arc::new(10);
    let mut resident = vec![0xfa; UNIT];
    let mut expected = vec![0x5b; UNIT];
    let mut previous = None;
    let mut recycled = None;
    for step in 0..9 {
        if step == 8 {
            cache.begin();
            cache.begin();
        }
        cache.begin();
        let id = if step == 8 { &other } else { &key };
        let mut scratch = pool.admit(id, UNIT).unwrap();
        if let Some(spare) = recycled {
            assert_eq!(scratch.data.as_ptr(), spare);
        }
        if step == 2 {
            expected[PAGE + 1] ^= 8;
        }
        if step == 8 {
            expected.fill(0xc4);
        }
        scratch.data.copy_from_slice(&expected);
        let original = scratch.data.as_ptr();
        let (placement, captured) = cache.adopt(id, &mut scratch).unwrap();
        assert_eq!(captured.as_ptr(), original);
        assert_eq!(captured, &expected[..]);
        assert!(
            !scratch.matches(id),
            "an adopted image cannot be submitted again"
        );
        match step {
            0 | 8 => full(&placement, UNIT),
            2 => assert_eq!(placement.patches, [PAGE..2 * PAGE]),
            _ => assert!(placement.patches.is_empty()),
        }
        if let Some(pointer) = previous {
            assert_eq!(pointer, scratch.data.as_ptr());
        } else {
            assert!(scratch.data.is_empty());
        }
        recycled = previous;
        previous = Some(original);
        drop(scratch);
        publish(&mut resident, &[(placement, captured)]);
    }
    // The ninth capture evicts the first identity after its grace period.
    assert_eq!(cache.usage(), [UNIT as u64, UNIT as u64, 1, 1]);
    assert_eq!(
        pool.usage(),
        [0, 0, UNIT as u64, 1, UNIT as u64, 1, 7, 2, 0]
    );
}

#[test]
fn refusal_keeps_the_snapshot_intact_for_the_original_full_upload() {
    let mut cache = Cache::new(UNIT, 1);
    let pool = Pool::new(UNIT * 2, 2);
    let key = Arc::new(77);
    let other = Arc::new(77);
    let mut a = pool.admit(&key, UNIT).unwrap();
    let mut b = pool.admit(&other, UNIT).unwrap();
    a.data.fill(0x64);
    b.data.fill(0xce);
    let pending = b.data.as_ptr();
    cache.begin();
    assert!(cache.adopt(&key, &mut b).is_none());
    cache.adopt(&key, &mut a).unwrap();
    assert!(cache.adopt(&other, &mut b).is_none());
    assert_eq!(pending, b.data.as_ptr());
    assert!(b.matches(&other));
    assert!(b.data.iter().all(|&v| v == 0xce));
    let mut wc = vec![0; UNIT];
    wc.copy_from_slice(&b.data);
    assert_eq!(wc, vec![0xce; UNIT]);
    cache.begin();
    assert!(cache.adopt(&key, &mut a).is_none());
}
