# Offline descriptor table replay

Check production rendering with the [visual regression procedure](visual-regression.md) before promoting a faster path. A missing descriptor or dropped draw can improve timing while breaking the picture.

This developer tool measures the CPU work of decoding a descriptor layout. It reuses the decoder that builds the table's ordered slot and class entries. Inputs and references come from the same live calls. There is no game, D3D12 device, GPU submission or driver work during replay. Locks, memory residency, descriptor creation and submission waits fall outside this measurement.

## Capture once

Use the same feature build and isolated test profile as [GPU replay](gpu-replay.md). Use a private directory on a filesystem supporting hard links. Clear the GPU capture and live comparison variables. In the shell that launches the test build, set a new absolute path and the number of valid calls to skip before recording.

```powershell
$work = Join-Path $env:TEMP 'puffin-replay'
New-Item -ItemType Directory -Path $work -Force | Out-Null
$env:LARP_TABLE_REPLAY_CAPTURE = Join-Path $work 'tables.vkt'
$env:LARP_TABLE_REPLAY_AFTER = '8500000'
```

The skip is a call count. Estimate it from an earlier run's `descriptor tables from the title's fills` reports, summing the number of frames multiplied by both table counts for each interval. The example targets a busy part of one saved prologue sequence. Check the actual capture timestamp and surrounding logs. A different save, route, build or frame rate can change the sampled scene.

Wait for `table replay capture saved`, then close the isolated game. The recorder takes 65,536 successful decodes and serializes the snapshot briefly on the calling threads. Avoid using capture runs to measure live performance. Keep traces private. The 32 MiB limit applies to the complete trace. A failed or interrupted recording needs a fresh path.

## Replay and read the evidence

Use the staged executable from a clean shell, or unset both recording variables. Choose a new result directory for every run. The available worker count is bounded by the number of recorded threads, at most 32.

```powershell
Remove-Item Env:LARP_TABLE_REPLAY_CAPTURE, Env:LARP_TABLE_REPLAY_AFTER -ErrorAction SilentlyContinue
& $exe replay-tables "$work\tables.vkt" --out "$work\one" --workers 1
$run = Get-Content -Raw "$work\one\run.json" | ConvertFrom-Json
$workers = [Math]::Min(4, $run.captured_threads)
if ($workers -gt 1) {
    & $exe replay-tables "$work\tables.vkt" --out "$work\parallel" --workers $workers
}
cargo test --locked -p larp-gpu --features replay --lib tablefill::
```

The VKTABLE1 format stores the layout fields used by the decoder, slot index bits, table kind, anonymized thread and ordinal, and the complete expected output. The reader checks the BLAKE3 digest, count, record boundaries and order. Entries past the slot count follow the same filtering as live calls. Duplicate entries stay in order. The reference checks before and after measurement cover every decoded output. A mismatch invalidates the run.

`run.json` gives batch wall time in nanoseconds, worker times, capacity growth during preflight, worker distribution and paired A/A noise. Increasing the worker count partitions independent recorded lanes. Each lane stays on one worker in original order. Wall time includes signaling the workers. Worker times cover only their decoding loops, which use warmed scratch vectors. Capacity growth counts only scratch expansions. This trace does not measure allocator traffic elsewhere or recreate live lock contention.

The default 12 blocks of four batches alternate ABBA and BAAB using identical code on both sides. The paired spread estimates how much timing can change without a code change. Treat differences between worker counts as scaling in this isolated workload. Establish a CPU bottleneck separately with a live trace and check any improvement in normal gameplay.

## Compare against native binding lists

Use a release build with `replay`, close the game and repeat the comparison
in fresh processes with the same trace. Keep all reports, the build hash,
compiler flags and the scene associated with each capture.

```powershell
1..5 | ForEach-Object {
    & $exe replay-tables "$work\tables.vkt" --native --workers 1 --iterations 64 --out "$work\native-$_"
    if ($LASTEXITCODE -ne 0) { throw "Table replay failed" }
}
$reports = 1..5 | ForEach-Object { "$work\native-$_\run.json" }
python -B scripts/table_stats.py @reports
```

This tests a specific contract in `draw::State::stand`. A rebuilt list needs
the slot count and a writable sequence of ordered (slot, class) entries.
The consumer can then modify per-entry state. An engine targeting Windows
can prepare this sequence once per immutable layout. The native reference
independently compiles the five class lengths and slot words, preserving
duplicates and filtering out-of-bounds slots. A copies the prepared entries
into reusable storage. B runs Puffin's production decoder into the same
storage. Neither implementation uses the captured answers to prepare its
inputs. Both must match every recorded count and entry before and after
timing.

Both consume the same sequence of compact layout IDs in recorded order on
one thread. Identical input bytes share one plan on **both** sides. This
makes layout reuse explicit and avoids streaming over padding and recorded
answers. It assumes direct layout handles are available. VKTABLE1 omits
addresses and cannot prove a pointer is immutable or safe to cache live.
Setup, including interning and native compilation, is reported separately.
`baked_entry_bytes` covers entry payloads only. The original A/A mode still
measures the serialized input stream with worker signaling. Its wall times
use a different memory layout and timing boundary.

After eight warm-up pairs, `aa` uses native on both sides. In `ab`, A is
native and B is Puffin. Each phase alternates ABBA and BAAB. Each
`paired_change_pct` is 100 × (sum B / sum A − 1) within a block. Positive
means Puffin took longer in A/B. Compare both order medians with the A/A
p95 absolute change and repeat with independent captures. Keep noisy
results inconclusive. Each slot times a full 65,536-call batch, with
nearest-rank batch p50, p95 and p99 in the A/B summary. Windows thread
cycles bracket the wall timer and include timer overhead. A missing or
invalid cycle sample makes that phase's cycle array null.

`table_stats.py` requires a common executable hash, trace hash and block
count. It derives the paired changes from raw samples and gives the median
of process medians. Its 95% percentile interval resamples processes and
then blocks within each order, with seed 711 and 5,000 draws. One process
cannot expose process-to-process variance. The noise statistic is the
largest A/A p95 across runs. Per-call estimates divide each process's
median A/B batch time for that variant by 65,536 before taking the median
across runs. Keep wall time and thread cycles separate.

`--passes N` in native mode repeats the full trace N times in every timed
sample, from 1 (default) to 32. Larger values help isolate timer and
preemption noise. Batch times and workload counters cover all N passes.
Repetitions do not add new input diversity or independent measurements.
Use the same pass count and block count on both arms. The summary tool
rejects mixed pass counts, decoder variants and duplicated raw samples.

The measurements exclude live layout lookup, descriptor creation,
synchronization, driver calls, GPU work and all other frame costs. They
support a decision about this one CPU operation. They cannot establish a
whole-game native baseline, CPU overhead or frame-time percentiles.

### First desktop measurement, 2026-12-15

The [Windows study](windows-native-journal.md) used the isolated probe on a
Ryzen 7 9800X3D. The `table01` recorder skipped 15,500,000 calls. Its
publication message at 21:56:06.474 UTC followed the first right-stick
event by 235 ms. The trace spans only a short part of the waterfront
camera sweep. Startup compilation and gameplay capture were separate
from CPU replay, which ran with the game closed.

* VKTABLE1 body BLAKE3
  `e084749acbb1d8f02f73e6a884e43076b6c41f25e5ff73496635e7ab1fdeb731`.
* Replay executable BLAKE3
  `d905a4fd14662629d7581ab1c252fdf1630c0002c1816589c710bc512b9dcd7f`.
* Nine recorded lanes, 65,536 calls including 416 persistent, 525,276
  entries and 153 distinct inputs. Baked entries occupied 14,748 payload
  bytes. Median setup including both representations and the call stream
  was 4.427 ms.

Five fresh processes each ran 64 four-slot blocks per phase. All preflight
and postflight comparisons passed. Each column below is the median of
the corresponding per-process measurements. Batch tails concern 65,536
calls and include OS interruptions.

| A/B arm | ns/call | Thread cycles/call | Batch p50 µs | p95 µs | p99 µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native editable list | 1.841 | 8.65 | 120.6 | 241.4 | 327.2 |
| Puffin decoder | 10.652 | 49.88 | 698.0 | 1196.9 | 1546.1 |

The median paired increase was 476.28% in elapsed time (95% interval
473.13–487.05%) and 474.53% in thread cycles (470.56–485.19%).
The largest process A/A p95 absolute changes were 20.76% and 15.96%
respectively. Both order medians in every process cleared that noise.
The noise still rules out resolving a small overhead near 5% here.

Every recorded slot sequence was exactly 0 through count − 1. Of 19,485
one-word layouts, 19,388 contained just one CBV. Any specialization must
still handle duplicates, out-of-range indices and reuse of layout memory.
A separate exploratory Rust driver compared four implementations over
five processes with eight warm-up and 64 measured rounds in a balanced
Latin square. With an independent build and the system allocator, median
times were 1.723 ns/call for native, 11.306 for production, 9.775 for
unrolling lengths up to eight and 8.900 for a flat loop selecting the
class by the two run boundaries. The flat loop also reduced median thread
cycles from 52.87 to 41.44. These pilot results motivate testing in the
real binary with held-out captures. Keep the native and pilot series
separate. The private pilot sources and reports are under
`$HOME\PuffinLab\cpu\pilot` and `$HOME\PuffinLab\cpu\table01`.

### Overlapping vector blocks

The second private pilot tested eight variants with the system allocator.
Its first diagnostic run overlapped a game launch. After the game closed,
five new processes each ran eight warm-up rounds and 64 measured rounds
with a balanced Latin square. Per-round effects compare each variant
with production, followed by the median within and across processes.

| Variant | Median ns/call | Thread cycles/call | Paired elapsed change |
| --- | ---: | ---: | ---: |
| Native materialization | 1.730 | 8.13 | −84.50% |
| Production | 11.174 | 52.31 | 0% |
| Short layouts unrolled | 9.746 | 45.66 | −12.84% |
| Flat loop | 8.891 | 41.67 | −20.05% |
| Flat loop with 32-bit indices | 8.597 | 40.23 | −23.19% |
| Verified dense sequence plus class templates | 7.320 | 34.17 | −34.61% |
| Four-word blocks | 7.089 | 33.20 | −36.57% |
| Variable-width blocks | 6.557 | 30.67 | −41.25% |

The best pilot compares positions with both class boundaries in fixed
groups of 1, 2, 4, 8 or 16 words. Two groups, one starting at the first
word and one ending at the last, cover any length up to 32. They may
overlap, writing the same result for shared positions. Both stay inside
the input. Longer layouts use one flat loop. The implementation checks
all slot bounds and retains the original ordered filtering on failure.
It needs no address cache or assumptions about sequential indices. The
private driver and measurements are in `cpu\pilot2` and `cpu\table01-solo2`.

Only builds with `replay` include the experimental path. The same
`LARP_REPLAY_TABLE_DECODER` switch selects it during live translation and
offline verification. Unset or `production` uses the existing decoder.
Use new processes to switch variants. For an independent holdout, take
a second capture under production with a different scene offset before
evaluating either decoder. Use the same binary, retain all runs, alternate
order and keep each trace and decoder in a separate summary.

```powershell
try {
    foreach ($variant in 'production', 'blocks') {
        $env:LARP_REPLAY_TABLE_DECODER = $variant
        & $exe replay-tables "$work\held-out.vkt" --native --iterations 16 --passes 8 --out "$work\held-out-$variant"
        if ($LASTEXITCODE -ne 0) { throw "Table replay failed" }
    }
} finally {
    Remove-Item Env:LARP_REPLAY_TABLE_DECODER -ErrorAction SilentlyContinue
}
```

### Held-out replay and timing limits

`table02` skipped 24,000,000 calls in a fresh session. The save message
followed the first right-stick marker by 16.403 s. This sampled a different
part of the same route. Its body BLAKE3 is
`6d1e0dfdc0425a113c17094f777a8b0c004fc5347aa955f8be741c119963ffc6`.
The 65,536 calls produced 834,484 entries over 147 layouts. The trace
included 1,199 persistent calls and 13,088 layouts of 17 or more words,
versus 416 and 3,692 in `table01`. Five isolated processes of the original
probe with 64 blocks and one pass agreed exactly. Native took 2.184 ns
per call and production took 11.826 ns. The paired increase was 442.56%
(95% interval 440.48–451.06%), with a maximum A/A p95 of 47.18%.

A separate driver compiled the repository replay modules with the system
allocator, using a standalone Rust harness that stubbed unrelated methods.
It kept the runtime decoder switch. For each trace, six process pairs
alternated the decoder order and used 16 four-slot blocks per phase with
eight full trace passes per timed sample. All checks passed. The driver
BLAKE3 was `9dc7f053d30d45087d5d44edd716c9f3a4c8af4c194a0d9a45c4952f6641035c`.
The table reports median per-call times and the median of six within-pair
changes for each unit.

| Trace | Production ns | Blocks ns | Elapsed change | Cycle change | Worst native A/A p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| table01 | 12.624 | 8.866 | −29.06% | −28.53% | 134.83% |
| table02 | 14.282 | 9.350 | −33.59% | −32.99% | 56.84% |

Every pair favored blocks, but longer samples did not resolve the large
native A/A tail. Treat these separate-process comparisons as exploratory.
The private harness and raw reports are in `cpu\trial` and `cpu\trialA`.
Use a direct production A/A and production-versus-blocks A/B within
each process to check the candidate's direction.

### Direct decoder check

The private `cpu\pilot3` driver compared the two decoder functions
without the environment switch on either side. It used the same input
IDs and exact verification, the system allocator and five fresh processes
per trace. Each process timed 64 A/A and 64 A/B blocks with one pass
per sample. Here **A is production** and **B is the integrated block
decoder**. The native representation was outside both timed loops.
The standalone executable BLAKE3 was
`d436412909de748c1e755ef59a2560f76c7272c62746f4eaefad06a4ca9612f9`.
The raw reports are in `cpu\directA`.

| Trace | Production → blocks | Paired change | 95% interval | Worst A/A p95 |
| --- | ---: | ---: | ---: | ---: |
| table01, thread cycles/call | 50.66 → 40.01 | −21.25% | −21.56 to −19.94% | 14.54% |
| table02, thread cycles/call | 56.58 → 42.13 | −25.45% | −25.80 to −24.91% | 14.07% |
| table01, ns/call | 10.819 → 8.533 | −21.14% | −21.84 to −20.02% | 32.76% |
| table02, ns/call | 12.093 → 9.000 | −25.61% | −26.04 to −24.89% | 33.10% |

All ten processes passed exact checks. For thread cycles, every order
median and both intervals cleared the maximum A/A p95 on their trace.
Elapsed time failed that noise screen on both traces. Keep the candidate
opt-in. The larger speedup of the earlier eight-way pilot did not repeat
in this build. Live benefit needs separate observation.

### Live transient layout reuse

To try skipping the decoder, set `LARP_REPLAY_TABLE_REUSE=1` only in a
fresh live `replay` process. Use `LARP_CARD_TIMES=1` separately to inspect
`transient layout reuse per frame` hits and misses. Compare production
alone, blocks alone, reuse alone and both together before selecting any
configuration. Check the same shader and pipeline coverage, table counts,
draw drops, ordering, visuals and process memory.

Reuse requires the same root slot's preceding list to remain eligible
under the normal layout, lifetime, command list, heap and movement checks.
Its scratch space holds the class boundaries and all raw words. An exact
match with the same slot count keeps the prior editable entries in place.
The walk still compares descriptor records, refreshes per-entry state and
checks dirty masks and synchronization. A miss decodes the layout and
checks semantic equivalence, preserving prior bookkeeping where only
unused bits changed. Persistent tables retain their original locking and
snapshot behavior. Each miss can cost an extra copy, and retained scratch
capacity can grow.

The recorder disables reuse. VKTABLE1 omits root slots, prior-list state
and unused word bits, so offline replay cannot establish hit rates or
validate the live path. Replay rejects an active reuse setting. Keep this
experiment off by default pending live evidence.

### Dense transient descriptor programs

The `replay` build supports a separate experiment with
`LARP_REPLAY_TABLE_PROGRAM=1`. It is disabled by default. The
[program selector](../crates/larp-gpu/src/tablefill/program.rs) shares
immutable slot instructions across frames, command lists and graphics
or compute recording threads. The
[executor](../crates/larp-gpu/src/draw/table_program.rs) performs the
host table fill after the guest has written the whole transient table.
Guest fill functions and their side effects remain unchanged.

This targets repeated structural work. In C02's final 193-frame window,
the live counters reported 12,647 transient and 86 persistent builds
per frame, 102,081 total entries and 29,548 carried entries. Of the
8,892 builds carrying from a previous list, just 404 reported no word
change. The original code already avoids much of the resource work for
carried entries. Verified dense layouts also allow one direct walk on
fresh tables, between unrelated lists and after cache invalidation.

#### Selection and ownership

* Require a transient, non-standing build with 1–64 entries. Read the
  live layout's count and class lengths again. Check all ten index bits
  of every source word for exact order from zero through count minus one.
  Require the identical bound heap handle for the first slot and enough
  room for every entry. Changes at a reused address are observed again.
  Missing, sparse, duplicate, reordered, oversized and out-of-range
  shapes take the ordinary path. Persistent snapshots retain the rewrite
  guard. No new descriptor reads or driver calls run under that guard.
* The three class boundaries select precomputed instructions containing
  the entry, resource kind and a one-bit mask. Storage consists of
  192 instructions and 64 reverse indices process-wide, approximately
  3,200 bytes on x64, plus code and counters. There is no per-resource
  cache. Programs contain no guest addresses, slots from a GPU heap,
  resource pointers, descriptor contents or table lifetimes.
* A fresh fill can overwrite each word directly. Its reverse indices
  come from an immutable slice. Existing vectors may grow on demand.
  The prior-fill kernel runs only after the original
  part, list ID, live serial, heap, stage movement and layout checks, plus
  an ordered shape comparison. It may keep a word only after reading the
  full descriptor through the normal writer-stripe protocol, matching
  all 32 bytes of a nonzero record and checking ownership. Scratch
  constants, single views, null substitutions, deferred uploads and
  changed records retain the original resolution rules.
* Both kernels call the original fed-heap and descriptor resolution
  functions in slot order. A failed resolution aborts without publishing
  the incomplete build. Local masks track carried work, rebuilt slots and
  outstanding reads. The shared tail still refreshes raw shifts, places
  GPU words, retains host resources, counts carries and processes pending
  work. A changed record naming the same bytes still forces placement
  when the stage's own view list depends on its identity.

#### Verification and limits

Table capture, active exact reuse, diagnostics and non-production
decoder settings disable this experiment. `replay-tables`
rejects an active program flag in either decoder mode. The VKTABLE1
decoder replay lacks descriptor contents, prior state and hazard epochs.
It cannot measure the new executor. Use the `table_program` unit-test
filter on the replay library for shape validation, malformed inputs,
ordered resolution calls, lifetime changes, deferred work, dirty masks,
failure and recovery against the existing walk's bookkeeping helpers.

In a batched diagnostic run, `LARP_CARD_TIMES=1` adds a separate
`dense transient program per frame` line. Compare builds, eligible
prior fills and entries against the existing descriptor counts. The
counts bound coverage. At most one generic layout
materialization per eligible build and one ordinary bookkeeping step
per eligible entry can be displaced. No extra resource-resolution skip
is assumed. Program selection, slot checks and prior-shape validation
can offset these savings. This cannot directly remove submit waits,
descriptor creation, guest fill cost or GPU shading.

For live evaluation retain an isolated default configuration and a
second configuration changing only the program switch. Verify shader
coverage, carry behavior, deferred reads, drops, visual regression,
queue ordering and memory. Compare recording-thread cycles and exposed
translation stalls alongside paired uninstrumented frame timings.
The C02 counts and decoder pilots supply no estimate of gameplay gains.

## Live CPU headroom diagnostic

With `LARP_THIN_TRACE_MS` enabled, a slow submission can include two records about its last recording to finish. The lifetime record includes work before submission. Use the second record to measure time inside the submission window. `translate_overlap_us` counts elapsed time inside translation, including any blocking. `close_chunk_overlap_us` is a subset and can include earlier calls in the same chunk. `uncovered_us` combines leading, inter-chunk and trailing gaps. An overflow retains the newest 64 chunks and marks the missing interval as `unknown_us`.

The timeline uses signed nanosecond offsets from submission. Each entry describes a whole chunk, including any part before submission. Only fully contained chunks contribute to `full_calls` and `full_cycles`. Check `cycle_samples` against `full_chunks` before comparing thread cycle counts. A long elapsed interval can include descheduling. A trace of the last recording alone cannot attribute other workers' time or establish the cause of a stall.

The title can request a 16,667 microsecond interval even after accepting a higher frame-rate setting. A `replay` build supports `LARP_REPLAY_UNPACED=1` to bypass full frame-event waits. Short polls retain their timeout semantics and the title still receives consecutive frame tokens. The switch leaves game settings and other limiters alone. A run can still be limited by the GPU, the title or another wait.

1. Use an isolated test profile and a copy of the same checkpoint. Clear all replay capture variables. Set frame generation, VSync, Reflex and RT off. Use the same upscaler, preset, output and camera for both runs. Record the driver, game and binary identities.
2. Set `LARP_REPLAY_UNPACED=1`, `LARP_CARD_TIMES=1` and `LARP_THIN_TRACE_MS=2` for the child process. Confirm the startup warning about bypassing blocking waits. Check the reported frame-event sleep in each measured interval and the applied internal dimensions. The logged interval request alone does not tell you how long the thread actually waited.
3. Compare two low internal resolutions. Check pipeline drain, skipped draws, scene alignment, GPU busy time, clocks and submission stalls in the same window. A throughput increase at lower resolution indicates remaining GPU sensitivity. A plateau requires a thread or queue trace before assigning the cause to the CPU.
4. Clear all three switches. Use ordinary builds and unchanged player settings to measure gameplay gains. Changing RT changes CPU work too. Avoid using these diagnostics as release scores or judging simulation speed from the presented rate.
