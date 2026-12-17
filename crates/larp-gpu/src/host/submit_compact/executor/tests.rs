use super::*;
use std::cell::{Cell, RefCell};

fn table(dst: usize, src: usize, len: usize) -> Step {
    Step::Fill(dst, src, len, StepFrom::FillTable)
}

#[test]
fn isolated_nonprivate_steps_keep_the_ordinary_executor() {
    use crate::host::submit_compact::candidate;
    assert!(!candidate(&[], &[]));
    assert!(!candidate(&[table(1, 2, 3)], &[vec![1; 4]]));
    assert!(!candidate(&[Step::Host(Box::new(|| {}))], &[]));
    let upload = [Step::Fill(1, 2, 3, StepFrom::FillUpload)];
    assert!(!candidate(&upload, &[]));
    assert!(candidate(&upload, &[vec![1; 4]]));
    assert!(candidate(&[table(1, 2, 3), table(4, 5, 6)], &[]));
}

#[test]
fn bypass_requires_absence_of_static_reads_and_declarations() {
    use crate::host::{SubmitCopies, submit_compact::bypass};
    let mut copies = SubmitCopies::default();
    copies.gather(0, &[table(1, 2, 3)], false);
    assert!(!bypass(false, &copies));
    assert!(bypass(true, &copies));
    copies.writes.push((0, 0));
    assert!(!bypass(true, &copies));
}

#[test]
fn private_reads_need_exact_live_owner_and_complete_extent() {
    let blocks = vec![vec![1; 8], vec![3; 27]];
    let src = blocks[1].as_ptr() as usize;
    let mut cursor = 0;
    assert!(owns(&blocks, &mut cursor, src + 3, 24));
    assert_eq!(cursor, 1);
    assert!(!owns(&blocks, &mut cursor, src + 3, 25));
    assert!(!owns(&blocks, &mut cursor, src - 1, 3));
    assert!(!owns(&blocks, &mut cursor, src, 0));
    assert!(!owns(&blocks, &mut cursor, usize::MAX - 1, 2));
    assert!(!owns(&[], &mut cursor, src, 27));
    assert!(!owns(&blocks[..1], &mut 0, src, 27));
    assert!(owns(&blocks, &mut cursor, blocks[0].as_ptr() as usize, 8));
    let many = (0..32).map(|_| vec![0; 8]).collect::<Vec<_>>();
    assert!(!owns(&many, &mut 0, many[31].as_ptr() as usize, 8));
}

#[test]
fn window_limits_mapping_span_and_read_traffic() {
    let pair = |a, b, n| window(&[table(2, a, n), table(6, b, n)]).0;
    assert_eq!(pair(80, 4, 2), 2);
    assert_eq!(pair(65_532, 65_536, 4), 2);
    assert_eq!(pair(65_532, 65_537, 4), 1);
    assert_eq!(pair(0, 0, MAX_BYTES / 2 + 1), 1);
    assert_eq!(pair(4, usize::MAX, 2), 1);
    assert_eq!(pair(7, 9, 0), 1);
    let rows = (0..100).map(|i| table(i, i, 1)).collect::<Vec<_>>();
    assert_eq!(window(&rows), (MAX_FILLS, 0, MAX_FILLS));
}

#[test]
fn scheduling_retains_addresses_boundaries_and_waits() {
    let steps = [
        table(1, 2, 3),
        Step::Host(Box::new(|| {})),
        table(4, 5, 6),
        table(7, 8, 9),
        Step::Copy(2, 3, 4, StepFrom::CopyRegion),
        Step::Run(Box::new(|| {})),
        table(7, 8, 9),
        Step::HostRead(1, 2, Box::new(|| {})),
    ];
    let observed = RefCell::new(Vec::new());
    let record = |segment: &[Step], fast| {
        for row in segment {
            observed.borrow_mut().push((row as *const _, fast));
        }
    };
    let skipped = visit(
        &steps,
        |group| group.iter().any(|s| std::ptr::eq(s, &steps[3])),
        |group| record(group, false),
        |group| record(group, true),
    );
    assert_eq!(skipped, 2);
    for (i, &(row, fast)) in observed.borrow().iter().enumerate() {
        assert_eq!(row, &steps[i] as *const Step);
        assert_eq!(fast, matches!(i, 0 | 6));
    }
    assert_eq!(observed.borrow().len(), steps.len());
}

struct Held<'a>(&'a Cell<bool>);
impl Drop for Held<'_> {
    fn drop(&mut self) {
        assert!(self.0.replace(false));
    }
}

#[test]
fn partial_reads_retry_entire_item_after_unlock_without_reordering() {
    let mut seed = 70713u64;
    let mut next = |bound: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) as usize % bound
    };
    let held = Cell::new(false);
    let source = (0..2048).map(|i| (i * 37) as u8).collect::<Vec<_>>();
    let mut faults = 0;
    let mut accepted = 0;
    for trial in 0..512 {
        let mut expected = [0xcc; 320];
        let mut steps = Vec::new();
        let mut bytes = 0;
        for _ in 0..next(256) {
            let item = (next(256), next(1984), next(65));
            let (dst, src, len) = item;
            expected[dst..dst + len].copy_from_slice(&source[src..src + len]);
            bytes += len;
            steps.push(table(dst, src, len));
        }
        let actual = RefCell::new([0xcc; 320]);
        let reads = Cell::new(0);
        let write = |(dst, src, len): Fill| {
            let index = reads.get();
            assert_eq!(fill(&steps[index]), (dst, src, len));
            reads.set(index + 1);
            actual.borrow_mut()[dst..dst + len].copy_from_slice(&source[src..src + len]);
        };
        let mut counts = Counts::default();
        execute(
            &steps,
            &[],
            &mut counts,
            |_, _| {
                (trial % 3 != 0).then(|| {
                    assert!(!held.replace(true));
                    Held(&held)
                })
            },
            |item| {
                assert!(held.get());
                if (reads.get() + trial) % 13 == 0 {
                    actual.borrow_mut()[item.0..item.0 + item.2 / 2].fill(0xee);
                    false
                } else {
                    write(item);
                    true
                }
            },
            |item| {
                assert!(!held.get());
                write(item);
            },
        );
        assert_eq!(*actual.borrow(), expected);
        assert_eq!(counts.bytes, bytes as u64);
        assert_eq!(counts.fills, steps.len() as u64);
        assert_eq!(reads.get(), steps.len());
        accepted += counts.shared;
        faults += counts.faults;
    }
    assert!(accepted > 0 && faults > 0);
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
fn real_private_copies_match_ordinary_submission_across_reuse_and_splits() {
    let mut blocks = vec![vec![0u8; 1600], vec![0u8; 1600]];
    let mut dst = vec![0xcc; 2200];
    let rows = [1, 5, 16, 17, 31, 64, 65, 255, 256, 512, 1027]
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            Step::Fill(
                dst.as_mut_ptr() as usize + i * 80,
                blocks[i % 2].as_ptr() as usize + i,
                n,
                StepFrom::FillUpload,
            )
        })
        .collect::<Vec<_>>();
    for pass in 0..4 {
        for (i, block) in blocks.iter_mut().enumerate() {
            for (at, byte) in block.iter_mut().enumerate() {
                *byte = (at * 17 + i + pass) as u8;
            }
        }
        dst.fill(0xcc);
        for row in &rows {
            let (d, s, n) = fill(row);
            copy_mapped(d as *mut u8, s as *const u8, n, false);
        }
        let expected = dst.clone();
        dst.fill(0xcc);
        let live = if pass == 2 { &[][..] } else { &blocks[..] };
        let mut counts = Counts::default();
        execute(
            &rows,
            live,
            &mut counts,
            crate::fillclose::readable,
            |(d, s, n)| crate::safecopy::copy_known(s as *const u8, d as *mut u8, n),
            |(d, s, n)| copy_mapped(d as *mut u8, s as *const u8, n, false),
        );
        assert_eq!(
            counts.owned as usize,
            if pass == 2 { 0 } else { rows.len() }
        );
        assert_eq!(dst, expected);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "standalone CPU comparison, run serially with --nocapture"]
fn measure_private_submission_fills() {
    for (name, width, owned_every, mismatch) in [
        ("all-owned", 72, 1, false),
        ("one-in-16-owned", 80, 16, false),
        ("all-owner-misses", 72, 1, true),
        ("unproven-pages", 72, 0, false),
        ("isolated-unproven", 1, 0, false),
    ] {
        measure(name, width, owned_every, mismatch);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn measure(name: &str, width: usize, owned_every: usize, mismatch: bool) {
    const N: usize = 7200;
    let mut blocks: Vec<_> = (0..N).map(|i| vec![(i * 37) as u8; 256]).collect();
    let mut dst = vec![0xcc; 256 * N];
    let rows = blocks
        .iter()
        .enumerate()
        .map(|(i, b)| {
            Step::Fill(
                dst.as_mut_ptr() as usize + i * 256,
                b.as_ptr() as usize,
                192 + i % 65,
                if owned_every != 0 && i % owned_every == 0 {
                    StepFrom::FillUpload
                } else {
                    StepFrom::FillTable
                },
            )
        })
        .collect::<Vec<_>>();
    if owned_every > 1 {
        // Move the private Vec headers first. Their backing allocations,
        // including the sources used as stand-ins for guest pages, stay put.
        for list in blocks.chunks_exact_mut(width) {
            for i in 1..width / owned_every {
                list.swap(i, i * owned_every);
            }
        }
    }
    let mut reference = dst.clone();
    for (i, out) in reference.chunks_exact_mut(256).enumerate() {
        out[..192 + i % 65].fill((i * 37) as u8);
    }
    compare(name, width, &rows, dst, &reference, |list| {
        let at = ((list + usize::from(mismatch)) * width) % N;
        &blocks[at..at + width.checked_div(owned_every).unwrap_or(0)]
    });
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "isolated real title-view registration, --exact, --nocapture"]
fn measure_shared_submission_fills() {
    assert!(std::env::args_os().any(|s| s == "--exact"));
    const BLOCK: usize = 1 << 16;
    const BYTES: usize = 64 * BLOCK;
    const N: usize = 7200;
    const WIDTH: usize = 75;
    let src = (0..BYTES + BLOCK)
        .map(|i| (i * 37 + (i >> 8) + (i >> 16)) as u8)
        .collect::<Vec<_>>();
    let offset = src.as_ptr().align_offset(BLOCK);
    let live = &src[offset..offset + BYTES];
    let at = live.as_ptr() as usize;
    // Same registration and exclusion protocol as the remap test in
    // safecopy. Remove the view while the backing allocation is still live.
    struct View(usize);
    impl Drop for View {
        fn drop(&mut self) {
            let _changing = crate::watch::title_memory_remapping(self.0, BYTES);
            crate::titleviews::views_gone(self.0, BYTES);
        }
    }
    crate::titleviews::title_memory_view(at, BYTES, at, 0);
    let view = View(at);
    for (name, grouped) in [
        ("mapped-grouped", 15),
        ("mapped-two-thirds", 10),
        ("mapped-isolated", 0),
    ] {
        let mut dst = vec![0xcc; 256 * N];
        let mut reference = dst.clone();
        let rows = (0..N)
            .map(|i| {
                // The mixed case has two five-row windows and five singletons
                // per fifteen fills. Visit different mapped blocks in order.
                let j = i % 15;
                let page = ((i / 15) * 15 + if j < grouped { j / 5 } else { j }) % 64;
                let from = page * BLOCK + ((i * 7) % 256) * 256;
                let len = 192 + i % 65;
                reference[i * 256..i * 256 + len].copy_from_slice(&live[from..from + len]);
                table(dst.as_mut_ptr() as usize + i * 256, at + from, len)
            })
            .collect::<Vec<_>>();
        let mut counts = Counts::default();
        for rows in rows.chunks(WIDTH) {
            execute(
                rows,
                &[],
                &mut counts,
                crate::fillclose::readable,
                |(d, s, n)| crate::safecopy::copy_known(s as *const u8, d as *mut u8, n),
                |(d, s, n)| copy_mapped(d as *mut u8, s as *const u8, n, false),
            );
        }
        assert_eq!(counts.shared as usize, N / 15 * grouped);
        assert_eq!(counts.faults, 0);
        assert_eq!(dst, reference);
        compare(name, WIDTH, &rows, dst, &reference, |_| &[]);
    }
    drop(view);
    assert!(!crate::titleviews::shown(at, BYTES));
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn compare<'a>(
    name: &str,
    width: usize,
    rows: &[Step],
    mut dst: Vec<u8>,
    reference: &[u8],
    owners: impl Fn(usize) -> &'a [Vec<u8>],
) {
    use std::hint::black_box;
    let mut samples = [Vec::new(), Vec::new()];
    for round in 0..22 {
        for i in 0..2 {
            let compact = (round + i) % 2 != 0;
            dst.fill(0xcc);
            let start = std::time::Instant::now();
            for (list, group) in rows.chunks(width).enumerate() {
                if compact {
                    // Measure the executor in isolation, including the
                    // singleton stress case that candidate() now excludes.
                    run(group, owners(list), |_| panic!("unexpected host work"));
                } else {
                    // A favorable lower bound for the ordinary path. Omit its
                    // per-item timers, TLS lookup and counter traffic.
                    for row in group {
                        let (d, s, n) = fill(row);
                        copy_mapped(d as *mut u8, s as *const u8, n, false);
                    }
                }
            }
            let ns = start.elapsed().as_nanos();
            assert_eq!(black_box(dst.as_slice()), reference);
            if round >= 2 {
                samples[usize::from(compact)].push(ns);
            }
        }
    }
    println!(
        "synthetic fills case={name} n={} scalar_ns={:?} compact_ns={:?}",
        rows.len(),
        samples[0],
        samples[1]
    );
}
