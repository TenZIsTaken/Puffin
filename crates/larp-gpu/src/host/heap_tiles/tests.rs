//! Compare the production span planner and tiled gather with an independent
//! chronological interval paint. No D3D12 objects or title payloads are used.
use super::*;
use std::collections::BTreeSet;

fn row(from: usize, at: u64, offset: u64, len: u64) -> Upload {
    Upload {
        to: 9001,
        from,
        at,
        offset,
        len,
        class: 0,
    }
}

fn anchors(n: usize, sources: usize) -> Vec<Upload> {
    // Holes prevent adjacent folds. Reverse order forces the spans path.
    (0..n)
        .rev()
        .map(|i| row(41 + i % sources, 16 * i as u64, 128 * i as u64, 4))
        .collect()
}

fn pack(rows: &[Upload]) -> Option<Packed> {
    let get = |i: usize| rows[i];
    gather(&copy_stream::prepare(rows.len(), get), get)
}

// Split at every cut, then search for the last chronological owner of
// each cell. The integer offset at its start determines every byte within
// it. Omitted cells are holes, never candidate bridge bytes.
fn paint(rows: &[Upload]) -> Vec<Upload> {
    let mut boundaries = Vec::with_capacity(2 * rows.len());
    for r in rows {
        assert_eq!((r.class, r.to), (0, rows[0].to));
        boundaries.extend([r.at, r.at + r.len]);
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    let mut result: Vec<Upload> = Vec::new();
    for cell in boundaries.windows(2) {
        let (at, end) = (cell[0], cell[1]);
        let Some(r) = rows
            .iter()
            .rev()
            .find(|r| r.at <= at && r.at + r.len >= end)
        else {
            continue;
        };
        let offset = r.offset + (at - r.at);
        if let Some(last) = result.last_mut()
            && last.from == r.from
            && last.at + last.len == at
            && last.offset + last.len == offset
        {
            last.len += end - at;
        } else {
            result.push(Upload {
                at,
                offset,
                len: end - at,
                ..*r
            });
        }
    }
    result
}

// Decode all stripes and tiles in logical order, independent of wave size.
// Within a vector action all four consecutive DWORDs must be in bounds.
fn lanes(p: &Packed) {
    let tiny = p.tiny as usize;
    let stripes = tiny.div_ceil(4);
    let mut accounted = vec![0u32; p.entries.len()];
    assert_eq!(p.groups() as usize, stripes + 4 * (p.entries.len() - tiny));
    assert!((1..=65535).contains(&p.groups()));
    for group in 0..p.groups() as usize {
        if group < stripes {
            for stripe in 0..4 {
                let index = group * 4 + stripe;
                if index >= tiny {
                    continue;
                }
                let size = p.entries[index].len_dw;
                for half in [0, 32] {
                    for lane in 0..32 {
                        let word = half + lane;
                        if word < size {
                            assert_eq!(accounted[index], word);
                            accounted[index] += 1;
                        }
                    }
                }
            }
        } else {
            let tile = group - stripes;
            let index = tiny + tile / 4;
            let base = (tile as u32 % 4) * 1024;
            let size = p.entries[index].len_dw;
            if base >= size {
                continue;
            }
            let words = (size - base).min(1024);
            let wide = words & !3;
            for step in [0, 512] {
                for lane in 0..128 {
                    let first = 4 * lane + step;
                    if first < wide {
                        assert_eq!(accounted[index], base + first);
                        assert!(base + first + 4 <= size);
                        accounted[index] += 4;
                    }
                }
            }
            for tail in 0..words - wide {
                assert_eq!(accounted[index], base + wide + tail);
                accounted[index] += 1;
            }
        }
    }
    for (e, n) in p.entries.iter().zip(accounted) {
        assert_eq!(e.len_dw, n);
    }
}

fn compare(rows: &[Upload], expected: &[Upload], p: &Packed) {
    let mut tiny = Vec::new();
    let mut bulk = Vec::new();
    for r in expected {
        // Classify the range before chopping. Even a one-DWORD final
        // fragment of a large range belongs to the bulk partition.
        let dst = if r.len <= 256 { &mut tiny } else { &mut bulk };
        for dx in (0..r.len).step_by(16384) {
            dst.push((r.from, r.at + dx, r.offset + dx, (r.len - dx).min(16384)));
        }
    }
    assert_eq!(p.copies, expected.len() as u64);
    assert_eq!(p.bytes, expected.iter().map(|r| r.len).sum::<u64>());
    assert_eq!(p.tiny as usize, tiny.len());
    assert!(tiny.len() >= 64 && tiny.len() + bulk.len() <= 2048);
    assert_eq!(p.entries.len(), tiny.len() + bulk.len());
    let sources = expected.iter().map(|r| r.from).collect::<BTreeSet<_>>();
    let mut used = [false; 4];
    for (entry, label) in p.entries.iter().zip(tiny.into_iter().chain(bulk)) {
        assert!((1..=4).contains(&entry._pad));
        let rank = entry._pad as usize - 1;
        let src = rows[p.indices[rank]].from;
        used[rank] = true;
        assert_eq!((entry.dst_off | entry.src_off) & 3, 0);
        assert!((1..=4096).contains(&entry.len_dw));
        let (at, offset, bytes) = (
            u64::from(entry.dst_off),
            u64::from(entry.src_off),
            u64::from(entry.len_dw) * 4,
        );
        assert!(at.max(offset) + bytes <= u64::from(u32::MAX));
        assert_eq!((src, at, offset, bytes), label);
    }
    for (rank, &index) in p.indices.iter().enumerate() {
        assert!(index < rows.len());
        assert_eq!(used[rank], rank < sources.len());
        if !used[rank] {
            assert_eq!(index, p.indices[0]);
        }
    }
    lanes(p);
}

fn verify(rows: &[Upload]) -> Packed {
    let p = pack(rows).expect("eligible heap batch");
    compare(rows, &paint(rows), &p);
    p
}

#[test]
fn checked_pool_has_eight_disjoint_packets_and_no_second_allocation() {
    assert!(slot_offsets(0, 0).is_none());
    assert!(slot_offsets(STRIDE + 1, 0).is_none());
    for pending in 1..=8 {
        assert!(slot_offsets(16, pending).is_none());
    }
    let starts = slot_offsets(STRIDE, 0).unwrap();
    assert_eq!(starts, slot_offsets(16, 0).unwrap());
    assert_eq!(starts[0], 0);
    for pair in starts.windows(2) {
        assert_eq!(pair[0] + STRIDE, pair[1]);
    }
    assert_eq!(starts[7] + STRIDE, 256 * 1024);
}

#[test]
fn rank_padding_overwrites_and_affine_late_winners() {
    for count in 1..=4 {
        let mut rows = anchors(65, count);
        let last = 40 + count;
        rows.extend([
            row(41, 4096, 4, 37000),
            row(last, 4112, 0, 260),
            row(41, 4120, 8, 12),
            row(last, 24000, 0, 240),
            row(41, 24008, 32000, 16),
            row(last, 42000, 400, 64),
            row(41, 42000, 0, 64),
        ]);
        let p = verify(&rows);
        assert!(p.bytes < rows.iter().map(|r| r.len).sum::<u64>());
    }
}

#[test]
fn thresholds_apply_to_merged_ranges_before_chopping() {
    let mut rows = anchors(63, 2);
    rows.extend([row(42, 4096, 12, 128), row(42, 4224, 140, 128)]);
    let p = verify(&rows);
    assert_eq!((p.tiny, p.copies, p.entries.len()), (64, 64, 64));
    assert!(!p.has_bulk());
    rows.last_mut().unwrap().len = 132; // two tiny inputs but one bulk output
    assert!(pack(&rows).is_none());
    rows.truncate(63);
    rows.push(row(41, 4096, 8, 16388));
    assert!(pack(&rows).is_none());
    rows.push(row(42, 40960, 0, 4));
    let p = verify(&rows);
    assert_eq!((p.tiny, p.copies, p.entries.len()), (64, 65, 66));
    assert!(p.has_bulk());
    assert_eq!(p.entries.last().unwrap().len_dw, 1);
    assert_eq!(p.groups(), 24);
    let mut rows = anchors(64, 1);
    rows.push(row(41, 4096, 0, (2048 - 64) * 16384));
    let p = verify(&rows);
    assert_eq!((p.entries.len(), p.groups()), (2048, 7952));
    rows.last_mut().unwrap().len += 4;
    assert!(pack(&rows).is_none());
}

#[test]
fn direct_mixed_target_fifth_source_alignment_and_end_overflow_refuse() {
    let good = anchors(64, 4);
    let mut ordered = good.clone();
    ordered.reverse();
    assert!(matches!(
        copy_stream::prepare(ordered.len(), |i| ordered[i]),
        Plan::Direct(_)
    ));
    assert!(pack(&ordered).is_none());
    assert!(pack(&good[1..]).is_none());
    assert!(pack(&[]).is_none());
    let mut extremes = good.clone();
    let max_start = u64::from(u32::MAX) - 7;
    extremes.push(row(41, max_start, max_start, 4));
    verify(&extremes);
    // Normal planning discards zero-length writes before gather. Inject
    // the empty projected span explicitly, after 64 otherwise valid rows.
    let mut bad_plan = copy_stream::prepare(good.len(), |i| good[i]);
    let Plan::Spans(spans) = &mut bad_plan else {
        panic!("expected spans")
    };
    spans.push(copy_stream::CopySpan {
        copy: 0,
        from: good[0].at,
        to: good[0].at,
    });
    assert!(gather(&bad_plan, |i| good[i]).is_none());
    for bad in [
        Upload {
            to: 9002,
            ..row(41, 4096, 0, 4)
        },
        Upload {
            to: 0,
            ..row(41, 4096, 0, 4)
        },
        row(0, 4096, 0, 4),
        row(9001, 4096, 0, 4),
        row(45, 4096, 0, 4),
        row(41, 4097, 0, 4),
        row(42, 4096, 1, 4),
        row(43, 4096, 0, 5),
        row(44, max_start, 0, 8),
        row(41, 4096, max_start, 8),
        row(42, 4096, u64::MAX - 3, 4),
    ] {
        let mut rows = good.clone();
        rows.push(bad);
        assert!(pack(&rows).is_none(), "accepted {bad:?}");
    }
}

#[test]
fn vector_tail_and_alignment_cartesian_product() {
    for src in [0, 4, 8, 12] {
        for dst in [0, 4, 8, 12] {
            let mut rows = anchors(67, 4);
            for (n, words) in [
                1u64, 2, 3, 4, 31, 32, 33, 63, 64, 65, 511, 512, 513, 1023, 1024, 1025, 4095, 4096,
                4097,
            ]
            .into_iter()
            .enumerate()
            {
                rows.push(row(
                    41 + n % 4,
                    4096 + dst + n as u64 * 32768,
                    src,
                    4 * words,
                ));
            }
            verify(&rows);
        }
    }
}

#[test]
fn randomized_overlap_and_source_partition_differential() {
    let mut state = 0x5b88_b951u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        u64::from(state)
    };
    for i in 0..128 {
        let sources = 1 + i % 4;
        let mut rows = anchors(64 + i % 9, sources);
        for _ in 0..96 {
            let from = 41 + next() as usize % sources;
            let at = 4096 + 4 * (next() % 4096);
            let offset = next() % 32768 * 4;
            let len = 4 * (1 + next() % 1024);
            rows.push(row(from, at, offset, len));
        }
        verify(&rows);
    }
}

// copy_replay.rs is a standalone program with a private parser and its
// own copy of the production module. Decode only the fixed, sealed body
// here. IDs are list-local ranks. Offset identities by one to avoid nulls.
#[test]
#[ignore = "requires private Discovery06 PFCP0001 via LARP_TEST_HEAP_TILES"]
fn discovery06_frozen_single_heap_subset() {
    use std::io::Read;

    fn take<const N: usize>(cursor: &mut &[u8]) -> [u8; N] {
        let (head, tail) = cursor.split_at(N);
        *cursor = tail;
        head.try_into().unwrap()
    }
    fn word(cursor: &mut &[u8]) -> u32 {
        u32::from_le_bytes(take(cursor))
    }
    let path =
        std::path::PathBuf::from(std::env::var_os("LARP_TEST_HEAP_TILES").expect("private trace"));
    assert!(path.is_absolute() && path.extension().is_some_and(|ext| ext == "vku"));
    let mut data = Vec::new();
    std::fs::File::open(path)
        .unwrap()
        .take(1_374_337)
        .read_to_end(&mut data)
        .unwrap();
    assert_eq!(data.len(), 1_374_336);
    let (mut cursor, trailer) = data.split_at(data.len() - 32);
    let digest = blake3::hash(cursor);
    assert_eq!(digest.as_bytes().as_slice(), trailer);
    assert_eq!(
        digest.to_hex().as_str(),
        "a8667a6b1fd7e4e1d61f4402e92b0d7525c78d33b776791b9b91b46852160ac2"
    );
    assert_eq!(&take::<8>(&mut cursor), b"PFCP0001");
    assert_eq!(u64::from_le_bytes(take(&mut cursor)), 3444);
    assert_eq!(word(&mut cursor), 64);
    let mut selected = Vec::new();
    let mut records = 0;
    let mut n_batches = 0;
    let mut bytes = 0u64;
    let mut copies = 0u64;
    let mut entries = 0usize;
    let mut tiny = 0u32;
    let mut tiny_bytes = 0u64;
    for list in 0..1569 {
        assert!(word(&mut cursor) < 64);
        let batches = word(&mut cursor);
        let ids = word(&mut cursor) as usize;
        assert!((1..=2).contains(&batches) && (2..=262144).contains(&ids));
        n_batches += batches;
        for _ in 0..batches {
            let n = word(&mut cursor);
            assert!((1..=65536).contains(&n));
            records += n;
            let mut rows = Vec::with_capacity(n as usize);
            for _ in 0..n {
                let class = word(&mut cursor) as usize;
                let to = word(&mut cursor) as usize + 1;
                let from = word(&mut cursor) as usize + 1;
                let at = u64::from_le_bytes(take(&mut cursor));
                let offset = u64::from_le_bytes(take(&mut cursor));
                let len = u64::from_le_bytes(take(&mut cursor));
                assert!(class < 4 && to != from && to.max(from) <= ids && len != 0);
                rows.push(Upload {
                    class,
                    to,
                    from,
                    at,
                    offset,
                    len,
                });
            }
            if batches != 1
                || rows.len() < 64
                || rows.iter().any(|r| {
                    r.class != 0
                        || r.to != rows[0].to
                        || (r.at | r.offset | r.len) & 3 != 0
                        || r.at.max(r.offset) + r.len > u64::from(u32::MAX)
                })
            {
                continue;
            }
            let expected = paint(&rows);
            let result = pack(&rows);
            if expected.iter().filter(|r| r.len <= 256).count() < 64 {
                assert!(result.is_none());
                continue;
            }
            let p = result.expect("missing frozen batch");
            assert!(p.has_bulk());
            compare(&rows, &expected, &p);
            selected.push(list);
            bytes += p.bytes;
            copies += p.copies;
            entries += p.entries.len();
            tiny += p.tiny;
            tiny_bytes += expected
                .iter()
                .filter(|r| r.len <= 256)
                .map(|r| r.len)
                .sum::<u64>();
        }
    }
    assert_eq!(word(&mut cursor), u32::MAX);
    assert_eq!(word(&mut cursor), 1569);
    assert_eq!(word(&mut cursor), 37457);
    assert!(cursor.is_empty());
    assert_eq!((records, n_batches), (37457, 1748));
    assert_eq!(
        selected,
        [
            13, 59, 108, 153, 237, 319, 349, 359, 394, 522, 541, 559, 606, 680, 719, 739, 808, 860,
            909, 975, 1061, 1122, 1149, 1180, 1205, 1219, 1285, 1309, 1326, 1363, 1411, 1434,
        ]
    );
    assert_eq!(
        (copies, bytes, entries, tiny, tiny_bytes),
        (12380, 223253592, 24580, 9712, 876176)
    );
}
