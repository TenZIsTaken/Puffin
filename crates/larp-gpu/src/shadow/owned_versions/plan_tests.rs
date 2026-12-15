use super::*;

fn check_replay(old: &[u8], new: &[u8]) -> Plan {
    let plan = Plan::compare(old, new).unwrap();
    let mut memory = old.to_vec();
    let mut previous = 0;
    let mut bytes = 0;
    let mut count = 0;
    for (a, b) in plan.spans() {
        assert!(previous <= a && a < b && b <= new.len());
        memory[a..b].copy_from_slice(&new[a..b]);
        previous = b;
        bytes += b - a;
        count += 1;
    }
    assert_eq!(&memory[..new.len()], new);
    assert_eq!(&memory[new.len()..], &old[new.len()..]);
    let t = plan.totals();
    assert_eq!(t[2..4], [bytes as u64, count as u64]);
    assert!(count <= COPIES && t[4] <= t[2] && t[2] <= t[0]);
    plan
}

#[test]
fn dirty_tail_and_padding() {
    let old = vec![0x2a; 65536];
    let mut new = old[..QUANTUM * 4 + 7].to_vec();
    assert_eq!(check_replay(&old, &new).totals(), [0; 6]);
    new[0] = 3;
    *new.last_mut().unwrap() = 3;
    assert_eq!(
        check_replay(&old, &new).totals(),
        [16391, 1, 4103, 2, 4103, 2]
    );
    assert!(Plan::compare(&new, &old).is_none());
    assert!(Plan::compare(&old, &[]).is_none());
}

#[test]
fn exhaustive_mask_cost_matches_all_partitions() {
    let old = vec![0x35; QUANTUM * 8];
    for mask in 0u32..256 {
        let mut new = old.clone();
        let dirty: Vec<usize> = (0..8).filter(|&i| mask & (1 << i) != 0).collect();
        for i in &dirty {
            new[(i + 1) * QUANTUM - 1] = 0;
        }
        let totals = check_replay(&old, &new).totals();
        assert_eq!(totals[4], (dirty.len() * QUANTUM) as u64);
        if dirty.is_empty() {
            assert_eq!(totals, [0; 6]);
            continue;
        }
        let mut cost = usize::MAX;
        // Independent enumeration of every possible cut between dirty pages.
        for cuts in 0usize..1 << (dirty.len() - 1) {
            let mut begin = dirty[0];
            let mut total = 0;
            for (j, &page) in dirty.iter().enumerate() {
                if j + 1 == dirty.len() || cuts & (1 << j) != 0 {
                    total += (page - begin + 1) * QUANTUM + COMMAND_PENALTY;
                    if let Some(next) = dirty.get(j + 1) {
                        begin = *next;
                    }
                }
            }
            cost = cost.min(total);
        }
        assert_eq!(
            totals[2] as usize + totals[3] as usize * COMMAND_PENALTY,
            cost
        );
    }
}

#[test]
fn bounded_plan_keeps_largest_gaps_and_earlier_ties() {
    let old = vec![0u8; QUANTUM * 39];
    let mut new = old.clone();
    for i in [0, 3, 6, 9, 12, 15, 18, 21, 24, 30, 38] {
        new[i * QUANTUM] = 1;
    }
    let plan = check_replay(&old, &new);
    let first: Vec<_> = plan.spans().map(|(a, _)| a / QUANTUM).collect();
    assert_eq!(first, [0, 3, 6, 9, 12, 15, 30, 38]);
    assert_eq!(plan.totals(), [159744, 1, 69632, 8, 45056, 11]);
}

#[test]
fn exact_random_edits_replay_without_reading_padding() {
    let mut seed = 0x1234_5678_u32;
    let mut rand = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as usize
    };
    let mut old = vec![0u8; 64 * QUANTUM];
    for _ in 0..256 {
        let mut new = old[..1 + rand() % old.len()].to_vec();
        for _ in 0..rand() % 97 {
            let i = rand() % new.len();
            new[i] ^= 1;
        }
        check_replay(&old, &new);
        old[..new.len()].copy_from_slice(&new);
    }
}

#[test]
fn captured_upload_coverage_is_exact_and_faults_are_terminal() {
    let mut sent = Coverage::default();
    let mut captured = Coverage::default();
    assert_eq!(captured.check(&sent, 0), Err(Reject::Incomplete));
    captured.record(65536, true, false, false);
    sent.record(65536, false, false, false);
    sent.record(17, false, false, false);
    assert_eq!(captured.check(&sent, 65536), Err(Reject::Incomplete));
    captured.record(17, false, true, false);
    assert!(captured.first && captured.open);
    assert_eq!(captured.check(&sent, 65536), Ok(()));
    assert_eq!(captured.check(&sent, 17), Err(Reject::Incomplete));
    captured.record(17, false, false, true);
    sent.record(17, false, false, false);
    assert_eq!(captured.check(&sent, 65536), Err(Reject::Fault));
}

#[test]
fn bypass_writable_directory_requires_a_complete_aligned_page() {
    assert!(directory_possible(0, 65536));
    assert!(!directory_possible(0, 65535));
    assert!(!directory_possible(1, 131070));
    assert!(directory_possible(1, 131071));
    assert!(directory_possible(u64::MAX - 1, 3));
}

#[test]
fn weak_identity_does_not_retain_a_resource_or_match_its_replacement() {
    let mut store = Store::new(LIMIT, SLOTS);
    let key = Arc::new(42u64);
    let mut image = store.admit(&key, 3).unwrap();
    image.data.copy_from_slice(b"abc");
    store.retain(image);
    assert_eq!(Arc::strong_count(&key), 1);
    drop(key);
    assert!(store.prior[0].key.upgrade().is_none());
    let other = Arc::new(42u64);
    assert!(store.take(&other).is_none());
    assert_eq!(store.usage()[0..2], [3, 1]);
    let duplicate = store.admit(&other, 3).unwrap();
    let pending = store.admit(&other, 3).unwrap();
    store.retain(duplicate);
    store.discard(&pending);
    assert!(store.take(&other).is_none());
    assert_eq!(store.usage()[0..2], [6, 2]);
}

#[test]
fn detached_and_current_versions_share_the_same_cap() {
    let key = Arc::new(1);
    let other = Arc::new(2);
    let mut store = Store::new(8, 2);
    let first = store.admit(&key, 4).unwrap();
    store.retain(first);
    let detached = store.admit(&key, 4).unwrap();
    assert!(matches!(store.admit(&key, 1), Err(Reject::Budget)));
    assert!(matches!(store.admit(&other, 5), Err(Reject::Budget)));
    let current = store.admit(&other, 3).unwrap();
    assert!(store.take(&key).is_none());
    assert!(matches!(store.admit(&other, 1), Err(Reject::Budget)));
    assert_eq!(store.usage(), [7, 2, 8, 2, 1]);
    drop(detached);
    drop(current);
    assert_eq!(store.usage(), [0, 0, 8, 2, 1]);
}
