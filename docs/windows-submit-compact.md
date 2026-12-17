# Windows submission preparation

The Optimized Windows replay build selects two independent changes. Compare them on the same Optimized executable with one flag changed at a time. When running controls outside the launcher reproduce the other Optimized settings. The launcher sets both flags itself. The pinned Original stays unchanged.

## Scratch fills

`LARP_SUBMIT_COMPACT=1` applies to detached title lists. [Submission](../crates/larp-gpu/src/host.rs) already gathers every static refresh, exact read and GPU-write declaration while checking flights. When those sets are empty, a dependency program could neither combine reads nor elide declarations. Bypass its allocation and extra scans. Dynamic card copies, planned source watches, prelude waits and declarations still run.

[The executor](../crates/larp-gpu/src/host/submit_compact.rs) walks the original steps without moving them. Every callback and non-fill operation is a boundary. A run containing even one planned step uses the ordinary path. Each accepted run still reads the source of **every** fill at submission, including repeated sources and overlapping scratch destinations. What can be shared is the proof that the source remains readable.

* Limit a proof to 64 fills, 64 KiB of reads and a 64 KiB envelope. Separate ranges can share it within one 64 KiB block. Use the existing committed-heap or runtime-view check and exclude taken buffers. A runtime view holds the mapping guard while copying. A gap in the envelope is never copied.
* On denial use the ordinary checked reads. If a direct read fails after writing a prefix, release any mapping guard before retrying that entire fill and the rest of the group through the ordinary reader.
* A separate shortcut for a list's own upload block requires both an upload tag and containment of the entire source inside a live allocation of this exact detached recording. Probe at most eight headers. An earlier split-list part without the backing storage takes the ordinary reader. No allocation is moved, retained longer or read from a cached pointer.
* An isolated one-item input slice uses the ordinary executor unless a private block is possible. Diagnostics builds and fine tracing keep the original path. The projection owns no heap memory.

With `LARP_SUBMIT_TIMINGS=1`, read the `submission scratch fills` line alongside the existing stage totals. `fills` covers accepted runs. `shared` and `owned` count successful direct reads, `guards` counts shared proofs, and `mapped` counts ordinary reads within accepted runs. `upload_tags` includes failed ownership probes. `faults` counts failed direct copies. `planned` counts rows left on the original path by a planned run, and `scalar_singletons` counts separately excluded one-item fill slices. `empty_plans` counts bypassed dependency plans. The dependency program's own input counter therefore no longer covers every submission. These sampled totals can straddle report boundaries. Compare `steps_us` and complete frame costs. `copies_ms` now accumulates accepted fills with one clock per run, reducing per-item rounding losses.

## Sharded heap staging

`LARP_HEAP_STREAM_WRITE=1` lets [the submit coalescer](../crates/larp-gpu/src/heapfeed.rs) assemble [disjoint cuts](../crates/larp-gpu/src/heapfeed/stream_write.rs) directly into existing mapped upload storage. The source snapshots remain in cached CPU memory. This removes an intermediate write to a temporary buffer and its subsequent full read. It leaves the GPU copy volume unchanged.

Only consider cuts of at least 64 KiB with at least 256 padded bytes per input snapshot on average. Reject the whole cut for any overlap. Preserve the earlier single-snapshot shortcut, sorting, conflict epochs, gap budget, GPU-owned exclusions, packet boundaries, writer joins, queues and retirement. In address order each block receives the original snapshots and ordinary reads for precisely the already-approved gaps. No read from write-combined memory is needed. Inter-block alignment padding stays outside all copy rows. `heap staging cuts including padding` gives selection counts and reserved bytes with submission timing enabled.

## Focused evidence on 17 December

The desktop camera diagnostic ran with scratch compaction before the singleton exclusion and tighter envelope cap, with streaming assembly still off. Twenty complete reporting windows held 4,818 frames. Of 27,304,526 fills, 18,594,942 shared a proof across 3,454,546 groups. That saves 15,140,396 separate range validations for those successful reads. A validation can be a local check. The count does not measure system calls or net time. No private shortcut or direct fault was observed.

The six heaviest windows by draw density averaged 10,543 draws, 1.126 ms in steps, 2.141 ms in heap send and 6.041 ms of total preparation per frame. These stages overlap other work. Historical runs differ in engine, instrumentation and cache state. There is no isolated frame-rate delta here.

The focused tests below compare equal synthetic bytes. Each pair reverses order on the next repetition. Two warm pairs precede measurement in each of three separate release runs. The tables pool individual times across the three runs and report medians and paired wins. The first run preceded the singleton exclusion, which these tests deliberately bypass in all three runs. The private `dual05/fill02` to `fill04` logs are indexed in `prep/summary.json`, SHA-256 `699de21881db089adaee090882723206c49d20cc9b67a82c571ca71213ec12fb`.

Each scratch trial fills 7,200 destinations, 192–256 bytes each. The scalar control gives the old reader an advantage by omitting the per-item clocks, plan lookup and counters. The mapped test registers real memory as a title view in a fresh process and removes the view afterwards. It verifies the expected shared count before timing. The unproven and private cases use ordinary process allocations. Every repetition verifies all bytes against an independent pattern, including the guards.

| Scratch executor case | Scalar µs | Compact µs | Faster pairs |
| --- | ---: | ---: | ---: |
| Mapped, groups of five | 216.35 | 105.05 | 60/60 |
| Mapped, two-thirds in groups of five | 215.10 | 147.20 | 60/60 |
| Mapped, all on separate pages | 213.00 | 233.20 | 1/60 |
| All private | 2,256.60 | 89.65 | 60/60 |
| One private in 16, rest unproven | 2,263.30 | 2,173.20 | 54/60 |
| All ownership lookups miss | 2,256.25 | 2,337.20 | 4/60 |
| All unproven | 2,256.00 | 2,289.65 | 9/60 |
| Unproven one-item slices, forcing the rejected executor path | 2,268.10 | 2,744.70 | 2/60 |

The singleton loss motivated the exclusion. The isolated mapped and ownership-miss cases remain useful negative controls. No game performance estimate follows from the private result, especially given zero observed private hits.

The RTX 5070 Ti staging test uses a real mapped D3D12 upload buffer. Each arm assembles 4 MiB of snapshots from four synthetic shards. Time covers the sharded coalescer, staging, packet rows and CPU fence. The fixture supplies an existing mapped arena. GPU transfer and independent readback verification follow every arm outside the timer. The ordinary and streamed rows, offsets, sequence numbers and reconstructed images must match.

| Snapshot width and periodic interior gap | Ordinary µs | Streamed µs | Faster pairs |
| --- | ---: | ---: | ---: |
| 256 B, no gap | 518.55 | 398.20 | 36/36 |
| 2,048 B, no gap | 303.05 | 180.70 | 36/36 |
| 2,048 B, 48 B gap | 311.10 | 191.90 | 35/36 |
| 4,096 B, 64 B gap | 293.40 | 172.10 | 36/36 |

All 336 readbacks passed, including warmups. Streamed assembly won 143 of 144 measured pairs. The fixture exercises eligible cuts and says nothing about their frequency in the game or the response of a different laptop driver.

## Reproduction and next check

Run from a fresh native Windows build shell with the project dependencies available. Keep hardware checks separate from builds and gameplay. Use the same release compiler options on both arms. Each ignored test runs alone.

```powershell
cargo test --locked -p larp-gpu --lib --features replay --release -- host::submit_compact
cargo test --locked -p larp-gpu --lib --features replay --release -- heapfeed::stream_write
cargo test --locked -p larp-gpu --lib --features replay --release -- --exact host::submit_compact::executor::tests::measure_shared_submission_fills --ignored --nocapture --test-threads=1
cargo test --locked -p larp-gpu --lib --features replay --release -- --exact host::submit_compact::executor::tests::measure_private_submission_fills --ignored --nocapture --test-threads=1
$env:LARP_HEAP_STREAM_WRITE = '1'
cargo test --locked -p larp-gpu --lib --features replay --release -- --exact heapfeed::stream_write::tests::streaming_upload_hardware --ignored --nocapture --test-threads=1
```

On the laptop compare both changes independently, including both off and both on, in counterbalanced blocks from equivalent private warmed caches. Match high-draw zero-pipeline-wait windows. Check adoption, direct faults, remap waits, preparation, steps, heap staging, writer waits, GPU gaps, full-frame p95/p99, short hitches, dropped work, ordering, RAM and both GPU segments. Reject corruption or altered output at matched save and camera points. A shift in where the CPU waits can obscure a local gain. Keep uninstrumented scoring separate under the [testing policy](windows-native-goal.md).
