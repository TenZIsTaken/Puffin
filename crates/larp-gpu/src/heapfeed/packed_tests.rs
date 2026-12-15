use super::*;
use std::sync::Arc;

#[test]
fn prefix_preserves_every_padding_byte_and_rejects_nonfitting_cuts() {
    let fit = |room, used| prefix([1, 16, 17, 32].into_iter(), room, used);
    assert_eq!(fit(31, 0), None);
    assert_eq!(
        fit(32, 0),
        Some(Run {
            count: 2,
            bytes: 32
        })
    );
    assert_eq!(
        fit(63, 0),
        Some(Run {
            count: 2,
            bytes: 32
        })
    );
    assert_eq!(
        fit(64, 0),
        Some(Run {
            count: 3,
            bytes: 64
        })
    );
    assert_eq!(
        fit(96, 0),
        Some(Run {
            count: 4,
            bytes: 96
        })
    );
    assert_eq!(fit(96, MAX_TAILS - 1), fit(32, 0));
    assert_eq!(fit(96, MAX_TAILS), None);
    assert_eq!(prefix([0, 16].into_iter(), 64, 0), None);
    assert_eq!(prefix([17, u64::MAX].into_iter(), u64::MAX, 0), None);
    assert_eq!(prefix([16].into_iter(), 4096, 0), None);
}

#[test]
fn several_sources_keep_their_own_offsets_and_lifetime() {
    let arena = Arc::new(7);
    let large = Arc::new(8);
    let queue = [
        (large.clone(), 99, 9, 14),
        (arena.clone(), 10, 32, 3),
        (arena.clone(), 444, 144, 22),
        (large.clone(), 108, 77, 2),
    ];
    let tails = [
        Tail {
            owner: 1,
            at: 20,
            displacement: 16,
            len: 31,
        },
        Tail {
            owner: 1,
            at: 52,
            displacement: 48,
            len: 2,
        },
        Tail {
            owner: 2,
            at: 777,
            displacement: 32,
            len: 3,
        },
    ];
    let rows = expand(&queue, &tails, |q| (q.1, q.2, q.3));
    assert_eq!(rows.len(), 7);
    let normalized: Vec<_> = rows.map(|(q, at, src, len)| (*q.0, at, src, len)).collect();
    assert_eq!(
        normalized,
        [
            (8, 99, 9, 14),
            (7, 10, 32, 3),
            (7, 20, 48, 31),
            (7, 52, 80, 2),
            (7, 444, 144, 22),
            (7, 777, 176, 3),
            (8, 108, 77, 2),
        ]
    );
    assert_eq!(Arc::strong_count(&arena), 3);
    drop(queue);
    assert_eq!(Arc::strong_count(&arena), 1);
    assert_eq!(Arc::strong_count(&large), 1);
}

/// Compare both the complete arena layout and every source byte with a
/// separate one-cut-per-block implementation. Include arena rollover,
/// scarce metadata, declined packets and interleaved destination order.
fn compare(lengths: &[u64], arena_size: u64, initial_cursor: u64) -> usize {
    let mut expected = Vec::new();
    let mut cursor = initial_cursor;
    let mut arena = 0usize;
    let mut staging = vec![vec![0xA5; arena_size as usize]];
    for (i, &len) in lengths.iter().enumerate() {
        let stride = (len + 15) & !15;
        assert!(stride <= arena_size);
        if stride > arena_size - cursor {
            arena += 1;
            cursor = 0;
            staging.push(vec![0xA5; arena_size as usize]);
        }
        let at = (i * 131 % 2053) as u64;
        expected.push((arena, at, cursor, len));
        staging[arena][cursor as usize..(cursor + len) as usize].fill(i.wrapping_mul(7) as u8);
        cursor += stride;
    }
    let mut queue = Vec::new();
    let mut tails = Vec::new();
    let mut memory = vec![vec![0xA5; arena_size as usize]];
    let mut head = 0usize;
    let mut offset = initial_cursor;
    while head < lengths.len() {
        let room = arena_size - offset;
        let Run { count, bytes } = prefix(lengths[head..].iter().copied(), room, tails.len())
            .unwrap_or(Run {
                count: 1,
                bytes: lengths[head].next_multiple_of(16),
            });
        if bytes > room {
            assert_eq!(count, 1);
            offset = 0;
            memory.push(vec![0xA5; arena_size as usize]);
        }
        let mut delta = 0;
        for i in head..head + count {
            let len = lengths[i];
            let from = (offset + delta) as usize;
            let at = (i * 131 % 2053) as u64;
            let data = memory.last_mut().unwrap();
            data[from..from + len as usize].fill(i.wrapping_mul(7) as u8);
            if i != head {
                tails.push(Tail {
                    owner: queue.len(),
                    at,
                    displacement: delta as u32,
                    len: len as u32,
                });
            }
            delta += len.next_multiple_of(16);
        }
        assert_eq!(delta, bytes);
        queue.push((
            memory.len() - 1,
            (head * 131 % 2053) as u64,
            offset,
            lengths[head],
        ));
        offset += bytes;
        head += count;
    }
    let rows: Vec<_> = expand(&queue, &tails, |q| (q.1, q.2, q.3))
        .map(|(q, at, src, len)| (q.0, at, src, len))
        .collect();
    assert_eq!(rows, expected);
    assert_eq!(memory, staging);
    assert_eq!(cursor, offset);
    assert_eq!(queue.len() + tails.len(), lengths.len());
    tails.len()
}

#[test]
fn exact_arena_and_source_map_for_randomized_runs() {
    let mut seed = 0x1474_69c9u32;
    let mut next = || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        seed as u64
    };
    for _ in 0..256 {
        let count = next() as usize % 300;
        let lengths: Vec<_> = (0..count).map(|_| 1 + next() % 255).collect();
        compare(&lengths, 1024, next() % 65 * 16);
    }
}

#[test]
fn exhausted_metadata_returns_to_standalone_cuts() {
    let lengths = vec![1; MAX_TAILS + 42];
    assert_eq!(compare(&lengths, 128 << 10, 0), MAX_TAILS);
    assert_eq!(compare(&[17, 17, 32], 32, 32), 0);
    assert_eq!(compare(&[1, 17, 31, 48], 128, 0), 3);
}
