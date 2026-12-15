# GPU memory and deferred command lists on Windows

The Memory Trial changes the translation layer. It preserves the selected
resolution, texture quality, upscaler, worker policy, memory targets and
frame pacing options. All before/after results below are controlled
workloads. The [frame timing study](windows-frame-timing.md) includes live
GTA VI runs using this build as the starting point.

## The starting point

The 15 December 2026 Translation Trial log covered 01:11–01:19 UTC on an
i5-12450H, 16 GiB RAM and 6 GiB RTX 4050 laptop. DLSS evaluated 1120 × 624
input at 1920 × 1080 output with ray reconstruction. Six workers processed
deferred command lists. The three pipeline startup workers were a separate pool.

| Previous trial observation | Value |
| --- | ---: |
| Busy reporting windows, at least 1,000 draws per frame | 5,527 frames in 241.1 s |
| Mean interval / median of window p99 values | 43.63 / 86.8 ms |
| Mean preparation / draws per frame | 16.73 ms / 6,372 |
| Logged busy hitches / with pipeline wait / with deferred-list time | 674 / 18 / 669 |
| Median / p95 of deferred-list time across those hitches | 8.5 / 43.7 ms |
| Presentation median / p95 on the same hitches | 4.0 / 25.5 ms |
| At or above the VRAM budget after first DLSS evaluation | 37.3% of 5,400 samples |
| Last usage / Windows budget / worst margin | 5,663 / 5,096 / −749 MiB |
| First / last Copies pool reading | 643 / 949 MiB |
| Last reported free capacity inside layer heaps | 274 MiB |
| Cumulative texture moves / bytes copied / unsuccessful placements | 10,627 / 1,213 MiB / 440 |

Every sample in the last two 900-frame intervals reached the budget. Even
releasing all 274 MiB of reported free space would leave roughly 293 MiB
of the final 567 MiB excess. Only some of that space can be released.
The Copies pool also contains live data. Pool growth alone cannot tell us
which buffers were fragmented.

One reporting window averaged one draw per frame without a host pipeline.
The log showed zero reported queue ordering or dependency violations.
Check rendering before scoring. The 228.8 s startup had 489 shader misses
and 1,942 creations without a cached blob at the render checkpoint. A warm
start is a different workload.

## Device-local memory

**Placed buffers.** The allocator tracks the largest contiguous run as
pieces split or coalesce. It can reject unsuitable heaps before walking
their free maps. On the GPU it prefers fragmented heaps whose holes fit,
falls back to fullness for runs of at least a quarter of a heap, then
chooses the smallest suitable hole in the winning heap. Requests up to
1/128 of a heap favor active heaps less than 1/8 occupied. The aim is to
group persistent small buffers. Size is an imperfect lifetime predictor
and can prolong a draining heap. Empty spares come last. The CPU-visible
pools retain the previous placement order. Release and fence rules are unchanged.

The deterministic test mixes 4 MiB geometry, small persistent buffers,
8–32 MiB scratch buffers and short-lived allocations. Ten seeds, 1,200
simulated frames and 48 allocations per frame give 576,000 placements
per policy and size. Mean free space includes spares. Peaks count heaps
held by the simulated allocator, excluding driver release latency.

| Heap size | Mean free MiB, previous → trial | Creations | Peak heaps |
| --- | ---: | ---: | ---: |
| 32 MiB | 141.5 → 113.5 | 1,600 → 1,486 | 44 → 43 |
| 64 MiB | 233.3 → 197.3 | 287 → 219 | 24 → 22 |
| 128 MiB | 210.7 → 206.5 | 116 → 109 | 11 → 11 |

The first version minimized the largest run without a cutoff. For 64 MiB
heaps it reduced mean free space to 134.3 MiB but raised creations to 303.
The trial gives up some packing density to reduce driver calls. These
traces informed the design, so treat them as regression workloads.

### Replaying allocations on the RTX 4050

The hardware check precomputes identical request and retirement sequences
for both policies, then replays their placements with real D3D12
`CreateHeap` and `CreatePlacedResource` calls. Each round uses six seeds,
600 simulated frames per seed and 48 buffers per frame. The old policy
runs first on odd seeds, the new one on even seeds. Seven rounds with
the compiler and game closed produced 42 pairs and 1,209,600 placements
per policy. The driver sees 64 MiB heaps. CPU timing includes the test
harness and object release, excludes placement planning and does not
measure rendering, residency, paging or GPU execution.

| Measurement | Previous | Memory Trial |
| --- | ---: | ---: |
| Creations over six seeds per round | 145 | 128 |
| Peak simultaneous heaps | 23 | 22 |
| Mean free capacity across simulated frames | 211.0 MiB | 163.3 MiB |
| Median elapsed time for a six-seed round | 1,066.7 ms | 1,001.1 ms |
| Median time in CreateHeap per round | 393.6 ms | 349.4 ms |
| Median of the 42 per-trace p95 batch times | 410 µs | 344.5 µs |

Creations fell on every seed. Elapsed time improved in 34 of 42 pairs,
and p95 improved in 34 of 42 pairs. Each metric had eight regressions.
Individual timings varied with system load. Median round time improved
by about 6%. This does not predict a corresponding change in game FPS.

### Other allocations

**Buffer copies.** Device-local owned copies and uploaded copies now have
separate append-only heaps under the same combined growth limit. A spent
range stays spent. Each class starts at 4 MiB, can add 12 MiB, then uses
16 MiB heaps for bulk growth. Excess holes can trigger smaller heaps.
A dense recent heap lets a new burst return to bulk growth. When the
combined limit binds, an idle frontier with no placements can retire.
If a bulk heap would still exceed the limit, the allocator tries 4 MiB
before falling back to a separate committed buffer. Actual driver release
happens outside the lock. CPU-visible shared slabs stay separate.

In a constructed trace with 276 MiB live and 20 upload bursts, the old
single stream retained 576 MiB in 36 creations. The split streams retained
304 MiB in 39 creations. With 5 MiB live in each class the split can instead
retain 32 MiB where one stream would need 16 MiB. Watch both capacity and
creations. The lifetime counters can stop counting a placement before the
driver releases every object referring to it.

**Streamed textures.** A lazy index stores numeric heap and slot IDs.
Changed handles and unresolved placements refresh on the next scan. The
worker visits members of the sparse heaps selected by the allocator.
After building the index, 100 synthetic scans of 16,384 slots with 32
changes per pass required 3,200 refreshes and 25,600 member visits.
A full walk would inspect 1,638,400 slots. The index adds CPU memory,
hash lookups and a walk of one dirty word per 64 slots. These counts
measure different operations and give no direct timing ratio.

An allocator snapshot reports occupied bytes for each sparse heap.
The worker prioritizes groups whose eligible textures account for that
entire heap and fit the current per-pass byte and texture limits. The
allocator still validates actual destination space. Aliases, changed
handles, pending operations, refusals and elapsed time can prevent a
release. The priority counter measures candidates in reordered passes.

## Deferred lists

When an external operation needs a recorded prefix immediately, its
caller can translate a newly scheduled prefix directly outside a table
rewrite. Existing owners retain their work. The claim and wait registration
are serialized with worker handoff. A waiter requests a specific prefix
or completion. The normal chunk wake is suppressed until that point.
Closing exactly at a chunk boundary no longer allocates fresh scratch.
Reference pins remain with the recording through translation.

The submitter scans forward when taking queued lists from its batch.
It can restart after a timeout. The final submission preserves order,
duplicates and direct lists. With 64 busy lists ahead of 64 queued ones,
the stress test counts 4,160 candidate checks before and 128 after.
This is a deliberately oversized batch. A 16-chunk prefix test reduces
eligible progress wakes from 16 to one. Real wake counts depend on timing.

An optimized CPU microbenchmark with six active and 16 queued stand-in
records took about 0.91 µs before and 0.65 µs after per batch. It used
the actual forward scan with synthetic completion bits, queue locking,
setup and cleanup, with no worker contention or command translation.
One active and one queued took about 0.08 µs either way. Queue traversal
alone is unlikely to explain the observed multi-millisecond stalls.

The isolated D3D12 list check constructs 12 batches of 24 direct lists
per process. It records stencil changes, synchronizes some lists at a
short or multi-chunk prefix, appends more chunks and drains each batch.
It checks completion, recording identity and output order. All 1,152
lists passed with 1, 2, 6 and 8 worker threads across four processes.
A second 1,152 passed with early priority and largest-first scheduling
disabled and worker priority set to normal in those test processes.
The check records and closes host lists without drawing or executing them.

## Running the checks

Run from a configured Windows Rust and MSVC shell. The ignored hardware
test needs a separate process with at least 2 GiB available on the adapter.
Close the game before running it.

```powershell
cargo test --locked -p larp-gpu --lib
cargo test --locked -p larp-gpu --lib --features diagnostics
cargo test --locked -p larp-gpu --lib --release heaps::placement_tests::mixed_lifetime_placement_benchmark -- --exact --ignored --nocapture
cargo test --locked -p larp-gpu --lib heaps::placement_tests::mixed_lifetime_d3d12_trace -- --exact --ignored --nocapture --test-threads=1
cargo test --locked -p larp-gpu --lib list::thin::scheduler_tests::hardware_prefixes_and_closed_batches_preserve_recording_order -- --exact --ignored --nocapture --test-threads=1
python -I -B -m unittest discover -s scripts/tests -p test_translation_stats.py
```

## Reading a live trial

1. Keep caches and warm each executable. Capture the same save, camera,
   route, upscaling and frame generation state for several minutes per run.
   Close the game and launcher between runs. Repeat in reverse order.
2. Use the two measurement scripts in the trial folder for private bytes,
   working set and commit headroom. The plain shortcut also logs frame and
   GPU information. Compare with `Compare runs.cmd` or use the command below.
3. Reject runs with missing pipelines, ordering errors, visual corruption,
   or markedly different draw counts. Compare busy hitches per minute,
   window p99, preparation and VRAM budget pressure over a matched route.
4. Inspect `thin_wait_ms` as total submission processing. `thin_inline_ms`
   measures translation claimed by the submitter after promotion or stealing.
   `thin_sleep_ms` includes condition waiting and lock reacquisition. Both
   are already in the total. Direct external translation and synchronous
   close work are outside that inline counter. Multiple callers overlap,
   and frame boundaries can split timer updates.
5. Inspect free bytes in nonempty heaps, the largest contiguous span,
   completely empty heaps and retained versus live copy slab bytes.
   The script computes creations between first and last available samples
   by pool. Busy allocator locks can skip a reading. Heap and compaction
   metrics begin at the first DLSS evaluation or busy window. Older VRAM
   budget percentages retain the DLSS boundary. Compaction work counters
   can straddle intervals. Missing fields appear as dashes.

```powershell
python -I -B scripts/translation_stats.py --memory --last 1 "previous/logs/launcher.log" "trial/logs/launcher.log"
```
