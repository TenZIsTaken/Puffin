# Windows frame timing

## What the trial measures

The target is a 33.33 ms interval between real game presents. Puffin
measures the return times of the game's present calls. The display,
driver and compositor can still affect when those frames appear. Check
the slow-frame distribution, missing draws and ordering counters alongside
the average. Leave frame generation off when comparing game frames.

The test machine had a Core i5-12450H, 16 GiB of RAM and a 6 GiB laptop
RTX 4050. The saved profile used 1120 × 624 DLSS input, 1920 × 1080 output,
Ray Reconstruction and Reflex Boost. The game frame limit remained 60.
All comparison runs used AC power. A separate battery run averaged 12.52
FPS in busy windows with GPU power around 15 W and is excluded.

### Portable Windows trial

The portable ZIP contains a matched launcher and runtime, replacement
shaders and the measurement scripts. Extract it into its own writable
folder. Use a Windows x64 machine with AVX2 and open PowerShell there.
For an NVIDIA system with Ray Reconstruction, the included script can
download and verify the vendor components.

```powershell
.\scripts\get-runtimes.ps1 -Components D3D12,DLSS,DLSSRR,Streamline,SDL3
.\puffin-launcher.exe
```

Choose the existing game directory in Game & Paths. Give this trial its
own save folder with a **copy** of the desired save. A fresh cache takes
longer to warm up. The package omits game files, personal data, caches
and vendor DLLs. For a manual play, leave the timing switches below unset.
The Python reporting scripts use the standard library.

### Repeating the test

1. Use the same save snapshot, installed game and settings for each
   build. Give the trial a separate data folder. Quick Play uses the
   launcher's configured paths and the game can autosave into that folder.
2. Start each build once and let its pipeline manifest populate. The
   manifest depends on the executable. Keep the original shared cache in
   place. Avoid simultaneous builds, recordings or game sessions.
3. In PowerShell, run the following from the repository root, replacing
   the launcher path. The switches apply only to that PowerShell process
   and its children. Use an on-foot save and leave the controller idle.

   ```powershell
   $launcher = 'C:\Games\Puffin\puffin-launcher.exe'
   $env:LARP_INPUT_SCRIPT = (Resolve-Path 'scripts/translation_orbit.txt').Path
   $env:LARP_HITCH_MS = '33'
   Start-Process -FilePath $launcher -WorkingDirectory (Split-Path $launcher) -ArgumentList '--play' -Wait
   ```

4. Wait for the third pan to end before closing the game. Check the six
   `input script: frame` lines. The first and last bracket about 110 s.
   Divide their frame-number difference by the precise timestamp difference.
   Compare the same segments. This is a timed camera movement in a live
   world. The camera, traffic, lighting and draw counts can still vary.
5. For a diagnostic run, additionally set `$env:LARP_CARD_TIMES = '1'`
   and `$env:LARP_SUBMIT_TIMINGS = '1'` before launch. The first adds
   GPU timestamps, the second times CPU stages. Keep GPU profiling out
   of scored runs. Leave `LARP_GPU_TIMING` unset to retain queue overlap.
6. Run the route and whole-window comparisons against separate logs. Optional `memory-*.csv` files
   from `scripts/translation_memory.py` go beside their matching log. To
   measure disk space as well, run the sampler from another terminal in
   the portable folder before starting a play.

   ```powershell
   python -I -B scripts/translation_memory.py .\puffin.exe --min-seconds 5 --storage
   ```

   The sampler reports free space and the length of `pagefile.sys` on the
   Windows volume in decimal GB. Other volumes are outside its scope.
   Missing or unreadable values stay blank. Compare the logs with
   `--memory` after each play.

   ```powershell
   python -I -B scripts/translation_route.py --last 1 "before/logs/launcher.log" "after/logs/launcher.log"
   python -I -B scripts/translation_stats.py --last 1 --memory "before/logs/launcher.log" "after/logs/launcher.log"
   ```

`translation_route.py` brackets the camera movements by their six markers.
The counts of long frames use logged hitch events with durations rounded to
tenths of a millisecond. Use identical hitch thresholds on both builds.
The estimated p95 and p99 intervals rank the logged tail against the number
of frames begun on the entire route. They require a constant threshold and
complete logs. A blank percentile means its rank falls outside the logged
tail. Logged excess sums the portions of recorded intervals longer than
1/30 second. Faster frames cannot offset those misses.
`translation_stats.py` summarizes full reporting windows with at least 1,000 draws per
frame by default. That includes some activity outside the scripted route.
The new `frame budget` totals cover the same presents as each interval
distribution. Older logs use the FPS line's shorter draw sample. Disabling
hitch collection with `LARP_HITCH_MS=0` also disables these new totals.

## Camera sweep results

See [Sixth revision](#sixth-revision) for matched reruns against the
Memory Trial, [Ninth revision](#ninth-revision) for disk measurements
and [Model M Performance](#model-m-performance) for the latest experiments.
The earliest baseline had much lower graphics preload coverage. Comparing
only that run with the last build overstates the average FPS gain.

The 15 December 2026 baseline used the Memory Trial. The first Frame Trial
added compact descriptor shadows, placed object uploads, shared shader
translations and deferred-list scheduling changes. The second revision
reduced upload and command preparation work. The third changed heap
staging, descriptor carry and queue dependency checks. All Frame Trial
runs used CPU stage counters and the same six camera events. A menu
button press before the first marker does not affect the route boundaries.

| 110-second interval | Memory Trial | Frame 1 | Frame 2 | Frame 3 |
| --- | ---: | ---: | ---: | ---: |
| Frames begun | 2,703 | 2,748 | 2,754 | 2,800 |
| Average FPS | 24.58 | 24.98 | 25.04 | 25.46 |
| Heavy stationary segment, FPS | 20.92 | 21.72 | 21.41 | 22.19 |
| Frames logged above 40 ms | 1,285 | 1,310 | 1,330 | 1,159 |
| Frames logged above 50 ms | 428 | 363 | 351 | 261 |
| Frames logged above 65 ms | 104 | 74 | 66 | 55 |
| Frames logged above 100 ms | 9 | 3 | 4 | 4 |
| Longest logged interval, ms | 338.8 | 199.2 | 175.3 | 190.1 |
| Mean device memory in use, MiB | 5,703 | 5,608 | 5,610 | 5,640 |
| Peak process private bytes, MiB | 15,615 | 15,846 | 15,883 | 16,175 |

These are single runs with different cache histories. The baseline logged
missing pipeline draws during loading before the first marker. The later
runs had no measured missing draws or order violations. The FPS differences
are small enough to require repeated trials. About 79% of the third run's
intervals still exceeded 33.33 ms. Peak private memory grew on this run.
Private memory measures commit and can exceed the resident working set.

## Interpreting the profile

Across 3,244 busy frames in a separate instrumented first trial, measured
graphics work averaged 32.74 ms and Ray Reconstruction averaged 4.57 ms
where reported. The graphics queue averaged 6.36 ms between lists waiting
for the next submission to be sent and 1.46 ms after submission but before
execution where reported. GPU timestamps themselves add work. Queue gaps
can include unmeasured work, and queue times can overlap with CPU times.
The heaviest-40 list can omit small costs.

One 1,211.7 ms frame included a 1,179.6 ms deferred-list wait. Two threads
waited for the same previously undrawn shadow pipeline, for 1,193 and
1,151 ms. The summed wait therefore exceeded the frame duration. Replaying
the save with the warmed cache showed no pipeline wait in logged slow
frames. It still missed the frame target. These two problems need separate
measurements.

The second revision separates owned uploads, heap drains, the direct
write cutoff, copy fence signals and tile mappings. Compare the old
`small_send` total with care because it included several of those stages.
Summing a CPU stage with the time a GPU queue spent waiting for it can
double-count the same delay.

The third revision breaks `heap_send` down into gathering, partitioning,
staging, waiting for writers and dispatching copies. These times are
included in the total. The remaining time includes cleanup.

## Async compute experiment

On this game build the normal eight-worker recording path uses the
graphics queue. A temporary five-worker run let the title use its async
compute contexts. The host received 4.33 ms of compute work per frame
in the instrumented part of the route. The two queues can overlap.
With GPU profiling off, five workers averaged 23.95 FPS, 19.60 FPS in
the second hold and 459 logged intervals over 50 ms. The comparable
eight-worker run averaged 25.04 FPS and had 351 such intervals. The
experiment changes both recording concurrency and compute scheduling,
so it cannot separate their effects. Neither the launcher defaults nor
the saved profile need to change.

## Submission overlap experiment

One third-revision run with `LARP_SUBMIT_AHEAD=1` averaged 25.90 FPS with
218 intervals above 50 ms. The second hold averaged 21.30 FPS. This path
uses a separate submission thread and bypasses the usual early-send
planner. Its order counters were absent. Repeat with the normal path on
the same build before interpreting this result.

## Fourth revision and validation

The fourth revision reuses descriptor records and constant-buffer snapshots,
avoids redundant resource holds and separates pipeline-worker pressure from
ordinary scheduling. One run averaged 26.16 FPS with 232 intervals over
50 ms. It also reported 237 dropped draws or dispatches, including 56
inside the route. Exclude it from clean comparisons. The startup queue
spent 4.348 seconds at a two-worker memory limit and zero at a one-worker
limit. Its warmed CPU sampling run retained 2,926 preloads instead of
2,763 and reported zero drops. Profiling changes frame time.

`translation_route.py` separates drop counts from whole reporting windows
inside the route and windows crossing the first or last marker. Boundary
counts can include time outside the route. A dash means the log did not
bracket both ends with frame budget reports. Check the full log for order
violations, loading issues and other reasons a draw could be skipped.

### Parallel list closing

The experimental `LARP_PARALLEL_CLOSE=1` path closes independent parked
lists after barrier finalization and joins them before submission. Measured
closing time increased from 0.91 to 1.04 ms per busy frame on this laptop.
The route averaged 25.87 FPS with seven dropped draws or dispatches.
The standard path still closes these lists on the submitting thread.

### Mesh shader experiment

A separate prototype removed unused mesh exports for selected mesh and
pixel shader pairs. Both runs used GPU timestamps. Across 17 matched
windows the mean graphics time was 33.96 ms with the original outputs
and 34.23 ms with the prototype. One pair improved in seven of eight
windows with similar work, but the full route went from 24.59 to 24.50
FPS. The prototype and its private pipeline data are excluded from the
trial build.

## Fifth revision

When a graphics submission ends with independent object and fed-heap
uploads, the runtime can encode both copy plans on one command list.
It checks the destinations, staging sources, copy classes and overlap
before combining them. Readbacks, scatter and direct heap writes keep
their own paths. Compare the sum of `small_send` and `heap_send` across
this change. Encoding the object copies can now count toward the second
stage. The breakdown inside `heap_send` is already part of the total.

The fifth revision also skips zero-length AVX2 copy tails and rechecks
driver-cache pressure sooner during the existing preload wait. The
first run spent 1.693 seconds under a two-worker limit, zero at one
worker and kept 2,941 graphics preloads. It combined 2.78 pairs per busy
frame. No measured drops or ordering violations were reported.

| Same 110-second route | Memory Trial | Frame 5 |
| --- | ---: | ---: |
| Frames begun | 2,703 | 2,845 |
| Average FPS | 24.58 | 25.86 |
| Heavy stationary segment, FPS | 20.92 | 21.71 |
| Logged intervals over 40 ms | 1,285 | 1,074 |
| Logged intervals over 50 ms | 428 | 223 |
| Logged intervals over 65 ms | 104 | 38 |
| Logged intervals over 100 ms | 9 | 2 |
| Longest logged interval, ms | 338.8 | 212.9 |
| Mean device memory in use, MiB | 5,703 | 5,710 |
| Peak process private bytes, MiB | 15,615 | 16,006 |

Frame 5 included CPU submission, storage and memory counters. About 78%
of the route's intervals still exceeded 33.33 ms. These runs do not
establish a stable 30 FPS or a reduction in peak private memory.

The warm repeat also averaged 25.86 FPS. It recorded 267 intervals
over 50 ms, 38 over 65 ms, one over 100 ms and zero pipeline waits.
The second hold averaged 21.55 FPS. Mean device usage was 5,658 MiB
and peak private memory during the route was 15,875 MiB. The game
reached the first camera marker in 69.5 seconds with a warm manifest
versus 98.4 seconds on the first play. Startup stayed at full pipeline
worker availability during the repeat. Ray Reconstruction was requested
on every run. During some transitions the runtime reported a fallback
to DLSS Super Resolution when the required geometry buffers were absent.

The separate `LARP_HEAP_DIRECT=1` diagnostic averaged 25.53 FPS and
22.39 FPS in the second hold. The 108 one-second reports inside the
route averaged 69% of ranges written in place. It still logged 233
intervals over 50 ms and five over 100 ms. The trial keeps the existing
copy queue path for regular launches.

## Sixth revision

The first successful file read uses a worker's reusable decompression
buffer. A bounded history records its exact file generation, byte range
and output size. A subsequent miss for the same key can keep the decoded
block in the existing cache. This can cost an extra decode for an asset
used exactly twice. Memory-backed requests retain the content hash and
immediate caching. `LARP_INFLATE_STATS=1` reports observed hits, first
and admission misses and live decoded capacity.

Under sustained low physical RAM or commit headroom, the texture read
pool releases old idle blocks in small batches. Outstanding requests keep
their allocations. `LARP_MEM_LOG=1` reports idle and cumulative released
bytes. The latter can exceed the size of the pool because later requests
may allocate more blocks.

For an eligible two-part submission, Puffin checks whether the previous
graphics fence has finished. It can move the first cut earlier without
adding another submission. It rechecks dependencies at that boundary and
retains the whole-call readback veto. A completed fence is a scheduling
hint and cannot establish that the entire GPU is idle.

### Matched first and warm launches

The original Memory Trial executables were restored in the isolated
folder and run again using the same game save and settings. Each build
ran once after changing executables and once with its manifest warm.
The driver and shader caches remained populated. The very first Memory
Trial launch in the earlier table retained just 351 graphics preloads.
The matched trials retained similar numbers. No frame generation or
GPU timestamps were enabled in these four runs.

| 110-second route | Memory first | Frame 6 first | Memory warm | Frame 6 warm |
| --- | ---: | ---: | ---: | ---: |
| Graphics preloads kept | 2,940 | 2,942 | 2,943 | 2,947 |
| Seconds to first marker | 94.1 | 83.8 | 70.0 | 69.3 |
| Average FPS | 26.07 | 25.78 | 25.28 | 25.88 |
| Heavy stationary segment, FPS | 21.31 | 22.68 | 21.56 | 22.98 |
| Intervals over 33.33 ms | 2,138 | 2,237 | 2,251 | 2,229 |
| Intervals over 40 ms | 1,023 | 1,115 | 1,138 | 1,248 |
| Intervals over 50 ms | 278 | 244 | 285 | 207 |
| Intervals over 65 ms | 40 | 38 | 50 | 36 |
| Intervals over 100 ms | 4 | 1 | 5 | 3 |
| Longest logged interval, ms | 216.6 | 243.7 | 221.1 | 189.7 |
| Mean device memory, MiB | 5,745 | 5,761 | 5,748 | 5,684 |
| Peak process private bytes, MiB | 16,428 | 16,068 | 16,094 | 15,793 |

Across the two runs per build, long intervals over 50 ms fell from
563 to 451. Intervals over 40 ms increased from 2,161 to 2,363.
The average rate changed by about 0.16 FPS. The second hold improved
in both pairs. About 79% of Frame 6 intervals missed 33.33 ms. Both
Frame 6 runs reported zero dropped draws and ordering violations. The
older build lacks the precise five-second drop totals. One first launch
and one repeat per build cannot establish a general speedup.

Frame 6 advanced 349 and 433 cuts within the camera sweeps. The first
startup spent 6.4 seconds limited to two pipeline workers and zero at
one. The warm repeat had no worker limit. On the warm route, the cache
reused approximately 924 MiB of decoded output versus 893 MiB on the
warm baseline. The read pool released 232 MiB cumulatively. Changes to
Windows residency and cache history can affect the memory differences.

A separate GPU timestamp run measured 33.53 ms of graphics work per
frame on average, including 4.58 ms for Ray Reconstruction. The average
gap waiting for a submission to be sent was 4.02 ms. This run reported
two dropped draws inside the route and is excluded from the comparison.

The final warm play kept just the camera script and the 33 ms hitch
threshold. Hardware timestamps, storage, submission and detailed memory
profiling were off. It averaged 25.83 FPS across 2,841 frames and 22.59
FPS in the second hold. Of those frames, 2,189 exceeded 33.33 ms, 232
exceeded 50 ms and three exceeded 100 ms. The runtime reported no
pipeline wait, dropped draw or ordering violation. The remaining long
frames can therefore occur after pipeline warmup. To reproduce this
play use `f995baf-pace6-20261215` and the route instructions above.

## Seventh revision

The seventh build tested changes to how Puffin records and replays D3D12 barriers. Title
lists that contain only barriers can share one recording with the commands
that precede them. If a list acquires native work, Puffin records any
pending barriers before that work and preserves the original batches for
replay. Diagnostics and DRED retain their native recordings.

The list publishes all of a title call's texture layouts in order under
one lock pair. For layer copies and presentation it builds temporary
transitions directly from the host layouts. Equal adjacent mip levels
can share a range. Only complete rows of mip levels can extend across
array slices, and each plane keeps its own ranges. Uniform textures
still use one whole-texture range.

A separate test on build six with `PUFFIN_SCOPED_BARRIERS=1` logged
25.71 FPS on the route and 21.38 FPS on the second hold. It had two
dropped draws. That run is excluded and the switch remains off.

A Windows upload experiment on build seven paired 1.09 out of 3.19
eligible early uploads per busy frame. The setting `LARP_HEAP_PACKET=1`
delayed the early send until the end of CPU preparation to combine it
with a second batch. It left both snapshots of the game's memory at
their original points. Heap dispatch went from 2.38 to 2.23 ms per
busy frame. The camera route went from 25.19 to 25.13 FPS and the number
of intervals over 50 ms went from 285 to 333. Both runs had zero missing
draws. The experiment was removed after this test. It was separate from
the object uploads labeled **Late heap pairs/frame**.

For windowed tests, only the isolated save copy's `[picture]` section
received `display_mode = windowed`. Render and output resolutions were
unchanged. The first windowed build-six play averaged 26.31 FPS but
missed a draw. It is excluded. The table compares the clean runs.

| Windowed, 110 seconds | Build 6 repeat | Build 7 first | Build 7 warm |
| --- | ---: | ---: | ---: |
| Route FPS | 25.50 | 24.82 | 25.19 |
| Heavy hold FPS | 21.00 | 20.83 | 21.70 |
| Estimated p95 interval, ms | 54.8 | 56.3 | 55.6 |
| Estimated p99 interval, ms | 71.8 | 71.1 | 72.4 |
| Intervals over 50 ms | 272 | 324 | 285 |
| Intervals over 100 ms | 4 | 4 | 6 |
| Peak private memory, MiB | 15,866 | 15,907 | 15,721 |

The last two warm plays differed by only 0.31 FPS and the second
hold moved in the other direction. With no clear whole-route gain,
the next build returned to the sixth build's barrier recording.

## Eighth revision

Build eight tested smaller new GPU heaps near the local memory
budget on native Windows. This applied to known discrete adapters with
less than 10 GiB of dedicated memory. A 16 MiB heap can absorb a small
overflow, with 32 MiB for larger requests and further growth during the
same memory sample. The normal 64 MiB size returns after budget headroom
recovers. Existing resources stay put. The ordinary allocator remains
in use for unknown devices, unified memory and fixed-size overrides.

Use `LARP_CARD_HEAP_MB=64` to compare fixed sizing on the 6 GiB test
card in build eight. The **Last buffer heap capacity** and **Compact buffer
heaps created** counters cover the GPU buffer pool. With `LARP_MEM_LOG=1`, the host memory report
also separates empty upload, readback and shared heaps from free space
in heaps that still hold live buffers.

For a separate profiling pass use `LARP_CARD_TIMES=rt`. Each draw group
shows the number of live and requested color targets. For example,
`[rt=1/6]` means one live color resource among six requested slots.
These timings include adjacent work between timestamp markers. Counts
of bound targets alone cannot establish that it is safe to remove
shader outputs.

| Same build, windowed | Adaptive first | Adaptive warm | Fixed warm |
| --- | ---: | ---: | ---: |
| Route FPS | 25.36 | 24.91 | 25.58 |
| Heavy hold FPS | 21.06 | 20.80 | 21.42 |
| Estimated p95 interval, ms | 55.6 | 56.5 | 52.8 |
| Estimated p99 interval, ms | 71.4 | 69.5 | 66.3 |
| Intervals over 50 ms | 282 | 345 | 216 |
| Last buffer heap capacity, MiB | 1,024 | 1,024 | 1,024 |
| Compact heaps created | 3 | 6 | 0 |
| Peak process private memory, MiB | 16,128 | 15,708 | 15,560 |

All three runs logged zero dropped draws and ordering errors. The
adaptive warm pass reached 1,072 MiB in the sampled buffer pool and
spent 78.9% of measured post-DLSS budget samples at or above budget,
versus 49.6% with fixed heaps. The peak demand differed between runs.
The adaptive path showed no consistent saving, so it was removed.

In a separate timestamped pass, two expensive pixel shaders
(`19acd330dacc8f32` and `2af15279e972b948`) appeared with six live
targets in the reported groups. Neither appeared with a single target.
Each shader was in the top 30 list for about 89% of the frames covered
by reports ending within the route. These truncated reports cannot
exclude occasional use in a cheaper pass. No output was removed.

## Ninth revision

Build nine retains the sixth build's GPU heap sizes. It changes the
first allocation in each of two CPU-visible pools on native Windows
with a known discrete GPU below 10 GiB. Across the three unprofiled
build-eight runs, sampled usage peaked at 4.94 MiB for readbacks and
3.50 MiB for shared buffers. The two pools each held 64 MiB.

The first heap in each pool starts at 8 MiB and grows to 16 or 32 MiB
if needed to fit the request. The first attempt is claimed atomically.
Later requests that cannot fit use normal heap sizes. When two spares
are available, the allocator keeps the larger one. Existing mappings
stay in place. An early burst can still require an additional normal
heap. The upload pool keeps its original sizing.

| Windowed, 110 seconds | Build 8 fixed warm | Build 9 first | Build 9 warm |
| --- | ---: | ---: | ---: |
| Route FPS | 25.58 | 25.96 | 25.21 |
| Heavy hold FPS | 21.42 | 22.32 | 21.59 |
| Estimated p95 interval, ms | 52.8 | 52.8 | 56.1 |
| Estimated p99 interval, ms | 66.3 | 67.7 | 70.9 |
| Intervals over 33.33 ms | 2,276 | 2,298 | 2,308 |
| Intervals over 50 ms | 216 | 208 | 286 |
| Intervals over 100 ms | 3 | 2 | 2 |
| Readback and shared capacity combined, MiB | 128 | 16 | 16 |
| Peak process private memory, MiB | 15,560 | 15,892 | 15,701 |
| Minimum available physical RAM, MiB | 2,111 | 449 | 479 |
| Minimum system commit headroom, MiB | 737 | 423 | 567 |

Each smaller pool needed just one heap in both plays. Sampled readback
and shared usage peaked at 5.00 MiB and 3.44 MiB respectively. This
saved 112 MiB of reserved heap capacity. Peak process private memory
remained higher than in the fixed-size comparison. These runs do not
show a consistent frame rate gain or lower total memory consumption.

Both build-nine launches began with four pipeline workers. The first
spent 2.10 seconds at two workers and the repeat stayed at four.
Neither reached the one-worker limit. Both reported zero pipeline wait
in gameplay, missing draws and ordering violations. The warm repeat
still missed the 33.33 ms budget on 83% of frames. This route needs
more than faster startup compilation to sustain 30 FPS.

### Disk space during the warm repeat

On this machine the Windows pagefile was configured for 12 GiB initially
and up to 32 GiB. Free space on C: fell from 50.86 GB before launch
to 42.80 GB during play and returned to 50.86 GB after exit. The length
of `C:\pagefile.sys` rose from 12.88 GB to 20.95 GB and fell back to
12.88 GB. This accounts for the temporary change in disk space. File
length measures disk reservation. It does not measure pages read or
written, or establish a cause for a particular slow frame.

Disk figures use decimal GB. To check the same two values on a machine
with its pagefile on C:, run this before, during and after a play.

```powershell
[pscustomobject]@{
    FreeGB = [math]::Round((Get-PSDrive -Name C).Free / 1e9, 2)
    PagefileGB = [math]::Round((Get-Item -Force -LiteralPath C:\pagefile.sys).Length / 1e9, 2)
}
```

## Tenth revision experiments

The instrumented ninth build with `LARP_THIN_TRACE_MS=1` and
`LARP_CARD_TIMES=rt` averaged 25.59 FPS and 20.29 FPS during the second
hold. The 3,371 deferred submission waits logged above the 1 ms threshold
totaled 14.21 seconds over 2,815 frames. Translation of the last recording
overlapped 13.71 seconds of those waits. This is elapsed time. A translator
can be blocked or preempted during a chunk. For example, one 60.91 ms
chunk recorded only 651,955 thread cycles.

The graphics reports ending in the heavy hold attributed about 38 ms per
frame to graphics work and another 6.7 ms to gaps before submissions
arrived. Those windows include some frames outside the hold. GPU timestamps
have their own overhead. The heavy scene gives us a reason to investigate
both shader cost and how soon lists reach the queue.

### Bounded mesh shader loads

`LARP_BOUNDED_STRIDE_LOADS=1` lets the optimizer combine reads of adjacent
fields in a fixed-stride record when it can prove the loop index and
address range. The loop must increment a zero-based counter on every trip
and exit at a fixed upper bound. A second counter can supply the bound
when both have identical starting values, predecessors and increments.
The displacement, last lane and largest possible view offset must all fit
below the address clamp. The optimization preserves the original guarded
base address, loop exit and read-only load rules.

A local offline check translated every one of the 6,685 distinct mesh
programs found in the 19,056-record creation history in both modes. All
passed the Windows DXIL validator. 706 changed bytecode, with no changes
to the recorded host interfaces or the signature checks. In each of
`adc5c689b0552cc2` and `89a622617919c92a`, four loops went from 56 guarded
load instructions to 20 while retaining all 56 scalar values. Each shader
had 140 fewer DXIL instructions. The control `0a2ea81ca59d6510` was byte
identical. These checks do not measure GPU execution time or prove that
every rendered pixel is unchanged.

This switch changes shader cache and warm manifest identity. Keep it
constant when measuring the following options. Use a warm repeat for
steady-state comparisons.

### Graphics submissions and fallback creation

* `LARP_SEND_AS_PREPARED_BACKLOG=1` tests a single graphics submission for
  moderate work when at least three signalled batches are outstanding.
  It targets the normal two-part scheduler on native Windows. A fence
  sample only influences whether to split. Existing ordering and
  dependency checks remain in force. With `LARP_SUBMIT_TIMINGS=1`,
  compare **Queue backlog probes** and **Splits avoided for queue backlog**.
* `LARP_RR_PREWARM_SR_SMALL=1` allows a standby Super Resolution feature
  on smaller Windows systems if the output size and free RAM, commit and
  video memory pass the additional checks. A standby feature can consume
  memory for the rest of the session even if the game never falls back.
  Test separately. Guide freshness and output quality settings stay fixed.

The first turn of the camera is a useful diagnostic. In both ninth-build
comparison runs, cold Super Resolution creation overlapped a long frame.
The instrumented run still had a 197.4 ms frame there without creating
that feature. It spent 154.5 ms waiting for deferred submissions. The
timers can overlap, so subtracting feature creation from a frame would
overstate the benefit of preparing it in advance.

### Tenth revision results

All three runs used the mesh change. Only the third enabled the
backlog check. The first run took 483 seconds to reach the route
after a separate shader preparation pass. The two warm runs took
73 and 69 seconds. Startup is excluded from the frame statistics.

| Windowed, 110 seconds | First | Warm | Warm with backlog check |
| --- | ---: | ---: | ---: |
| Route FPS | 26.03 | 24.97 | 25.36 |
| Heavy hold FPS | 22.83 | 20.14 | 22.02 |
| Estimated p95 interval, ms | 52.1 | 57.4 | 56.0 |
| Estimated p99 interval, ms | 65.9 | 75.7 | 73.0 |
| Intervals over 33.33 ms | 2,208 | 2,265 | 2,209 |
| Intervals over 50 ms | 190 | 324 | 290 |
| Intervals over 100 ms | 2 | 1 | 2 |
| Peak process private memory, MiB | 15,900 | 15,586 | 15,818 |

The first run built 2,819 pipelines without a driver blob. The two
warm runs had all the required blobs. All three recorded zero
gameplay pipeline wait, missing draws and ordering violations.
The first two results span both build-nine runs, so they do not
establish a steady frame rate gain from combining mesh loads.

Across the whole third play, the backlog check avoided 7,134 splits
out of 11,188 probes. In busy windows, native execute time fell from
1.87 to 1.65 ms per frame. Sleep waiting for deferred submissions
rose from 4.18 to 4.65 ms. Those timings can overlap other work.
79% of intervals on the third route still exceeded 33.33 ms. Both
experiments stay opt-in.

## Eleventh revision

The shader optimizer reuses liveness information while the instruction
graph is unchanged. It indexes uses for reciprocal square roots only
where needed and delays several whole-function analyses until there is
a candidate. These changes target cold translation. A warm game run
usually has very little shader work left to accelerate.

`LARP_RECYCLE_SPARE_HOSTS=1` tests reusing a native command list when
the pool of complete wrappers is full. Only an unused, detached list
can enter the existing idle pool. The allocator and recordings already
sent for execution retain their original lifetimes. Enable
`LARP_SUBMIT_TIMINGS=1` to see the counters for this path.

### Shader preparation

For each of the two mesh modes, all 6,685 rows of the earlier audit
matched byte for byte across the compiler change. Each row captures
the input hash, translation status, DXIL hash, host interface hash,
signature hash and output size. The DXIL validator passed every result.

An additional four-worker test used a fixed 1,024-record mixed sample
in Fast mode with the bounded mesh change enabled in both builds. Each
pass started with an empty, separate cache and immediately repeated
against its new entries. The order was 10, 11, 11, 10, 10, 11.

| Wall time, ms | Build 10 | Build 11 |
| --- | ---: | ---: |
| Three cold runs | 14,365 / 14,841 / 14,484 | 15,701 / 14,295 / 14,242 |
| Median cold | 14,484 | 14,295 |
| Median warm | 65 | 67 |

Every run prepared all 1,024 entries. All warm reads hit. All six
sets of cached shader payloads matched including duplicate counts,
excluding the 32-byte key-dependent footer. This mixed check compared
sets of outputs. Only the mesh check paired each output with its input.
The cold median improved by 1.3%, less than the observed variation.

### Eleventh revision game tests

The game runs used the normal mesh path. Separate five-worker Fast
preparation took 275.2 seconds for 19,050 of 19,056 captured shaders.
Six were skipped. The first launch rebuilt the warm manifest. The
other three reused it. All four found every required driver blob.

| Windowed, 110 seconds | First, recycle | Warm control | Warm recycle | Warm SR standby |
| --- | ---: | ---: | ---: | ---: |
| Startup queue, s | 123.9 | 22.8 | 19.1 | 19.1 |
| Route FPS | 27.15 | 25.79 | 25.63 | 25.56 |
| Heavy hold FPS | 23.41 | 22.52 | 20.12 | 21.90 |
| Estimated p95 interval, ms | 50.3 | 53.0 | 56.8 | 54.1 |
| Estimated p99 interval, ms | 59.9 | 66.7 | 72.3 | 71.4 |
| Intervals over 33.33 ms | 2,107 | 2,342 | 2,197 | 2,258 |
| Intervals over 50 ms | 153 | 200 | 338 | 256 |
| Longest interval, ms | 195.3 | 148.0 | 218.9 | 188.1 |
| Spare lists recycled per busy frame | 25.05 | 0 | 14.96 | 0 |
| Spare list pool misses per busy frame | 0.14 | 7.97 | 0.15 | 7.58 |
| Peak private memory on route, MiB | 15,898 | 15,544 | 15,973 | 15,757 |
| Minimum free disk space during play, GB | 34.36 | 34.31 | 33.39 | 34.47 |
| Maximum Windows volume pagefile, GB | 20.95 | 20.95 | 20.97 | 20.95 |

The first launch started with three workers, spent 1.55 seconds at
two and never reached one. Physical RAM fell to 2,036 MiB available
with 7,471 MiB of free commit at the throttle event. All warm launches
kept their initial worker counts (three, four, four). All four runs
had zero gameplay pipeline wait, missing pipeline draws and ordering
violations. The pagefile started at 12.88 GB in each sample series
and returned to that size after exit.

Recycling eliminated most pool misses. The warm repeat did not show
a frame rate gain and had a worse 50 ms tail. The number of wrapper
overflows varied between runs, so the number of reusable lists also
varied. The first run's 27.15 FPS was not sustained in the repeat.

The last run created a standby SR feature in 207.4 ms before the
first camera movement. Free GPU budget was 840 MiB at the check.
The first pan still had a 188.1 ms interval including 155.5 ms
waiting on deferred submissions. The control never created SR and
had a 148.0 ms interval there. Neither experiment demonstrated
consistent pacing benefits. Both remain off by default.

## Twelfth revision

### Pixel shader flag tests

`LARP_LITERAL_MASKS=1` lets the translator prove that a bit test cannot
succeed for any literal value reaching it. The proof visits both arms
of a select and every incoming phi value, with depth and traversal
limits. It recognizes 32-bit AND and OR with a constant, and single-bit
unsigned extracts. It stops on unsupported inputs. Only the affected
Boolean selects are simplified. Other uses of the condition, including
branches, remain in place. The compiler's dead code pass then removes
instructions whose results are no longer used. The switch changes
shader and warm manifest identity.

Windows DXIL validation succeeded for all 8,523 distinct captured pixel
shaders in both modes. Of these, 159 changed, with total bytecode size
falling from 11,961,633 to 11,813,729 bytes for that group. All recorded
binding interfaces and signatures matched. For the two programs seen in
the heavy hold, disassembly gave the following counts.

| Program | Instructions before | After | Boolean selects before | After |
| --- | ---: | ---: | ---: | ---: |
| `19acd330dacc8f32` | 8,508 | 8,320 | 373 | 222 |
| `2af15279e972b948` | 9,070 | 8,914 | 276 | 157 |

Each retained the same branch, output store, sample and raw load counts.
These are intermediate instructions. The driver can optimize them further.
Validation checks structure and interfaces. It cannot certify pixel equality.

### Measuring delays in submissions and heap uploads

With `LARP_CARD_TIMES=rt`, the [unsent interval report](windows-unsent-intervals.md)
divides the wait before the next graphics submission by the CPU phase
it overlaps. The matching busy windows are summarized by
`scripts/translation_stats.py`.

The sharded upload counters classify unmerged gaps from 65 to 4,096 bytes
within each block plan. They count zero-gap replay, blocked ranges,
span limits and gap width before counting opportunities rejected only
by the byte budget. `budget_kb` estimates how many decimal kB separate the
latter pairs. Merging one pair can prevent another from fitting.
The final copy list also contains large writes and separate overlap
replays, so counts from the two reports can differ.

### Twelfth revision results

With literal masks enabled, offline preparation took 275.9 seconds,
with the same six skips as in build eleven. The first launch needed
979 render pipelines without driver blobs. It included GPU profiling.
The two following passes used warm caches with GPU profiling off.

| Windowed, 110 seconds | Profile | Warm | Warm repeat |
| --- | ---: | ---: | ---: |
| Startup queue, s | 172.4 | 21.3 | 19.6 |
| Route FPS | 25.49 | 25.87 | 25.88 |
| Heavy hold FPS | 21.89 | 21.20 | 25.78 |
| Estimated p95 interval, ms | 54.7 | 53.7 | 54.7 |
| Estimated p99 interval, ms | 72.4 | 65.8 | 71.4 |
| Intervals over 33.33 ms | 2,217 | 2,191 | 2,287 |
| Intervals over 50 ms | 268 | 243 | 252 |
| Intervals over 100 ms | 4 | 3 | 3 |
| Peak private memory on route, MiB | 16,018 | 15,617 | 15,606 |
| Minimum free disk space during play, GB | 33.34 | 33.29 | 33.01 |

All three showed zero gameplay pipeline wait, missing draws and order
errors. The warm repeats kept four workers during startup. There is
no clear route improvement over the build-eleven control. The second
hold varied by more than four FPS even on the same build.

In 21 GPU timing windows ending 5 to 110 seconds into the route,
graphics work took 33.83 ms per frame. The 3.97 ms of unsent time
per frame included 0.48 ms before the queue call, 0.73 ms in deferred
translation, 1.17 ms in other parts of the call and 1.59 ms without
attribution. The two windows ending in the second hold included
39.34 ms of graphics work and 3.84 ms of unsent time. Those windows
can include frames outside the hold.

Ten upload reports ending in that hold averaged 867 small blocks
per frame. On average, 605 eligible gaps totaling 223 kB per frame
were left unmerged after the budget for larger gaps ran out. None
were attributed to a full scratch buffer. The rate of budget misses
over the wider route was lower at 131 per frame.

## Thirteenth revision

On native Windows, `LARP_HEAP_DENSE_BATCH=1` allows a second pass over
large sharded upload batches. The first pass keeps its reservation of
one quarter of the 1 MiB gap budget for gaps up to 64 bytes. Once that
pass has finished, the second pass can use up to 256 KiB of the remaining
budget. All snapshots and the original tiny gap merges stay in place.

Only a plan with at least 128 blocks near the larger-gap budget can
qualify. The pass considers adjacent blocks with contiguous write groups
and gaps between 65 and 1,024 bytes, further limited by the configured
gap width. It excludes overlap replay and checks protected ranges,
queued writes and the 256 KiB span limit before each merge. Neither
the total byte limit nor the scratch buffer capacity changes.

With `LARP_CARD_TIMES=rt`, the sharded gap report still shows the
first pass. Subtract `dense_merges` from `small_blocks` to get the
post-merge count. `dense_kb` gives the additional bytes uploaded
per frame in decimal kB. Keep the shader switches fixed when testing
this path. It leaves the shader and warm manifest keys unchanged.

### Dense upload results

All build-thirteen runs below used the same matched launcher and runtime
and `LARP_LITERAL_MASKS=1`. The first instrumented play with dense
uploads enabled averaged 25.09 FPS. Ten reports ending in the heavy
hold showed 619.74 small blocks per frame before the second pass
and 398.51 after it. The 221.23 additional merges transferred
78.32 kB per frame. Graphics work in the two GPU timing windows
ending there took 42.39 ms per frame.

The four warm passes used Balanced with Ray Reconstruction, in the
order shown. The graphics timers were off. Each launch used four
pipeline workers without throttling.

| Windowed, 110 seconds | Control | Dense | Dense repeat | Control repeat |
| --- | ---: | ---: | ---: | ---: |
| Route FPS | 25.50 | 25.59 | 25.62 | 25.31 |
| Heavy hold FPS | 22.22 | 21.61 | 21.73 | 21.56 |
| Estimated p95 interval, ms | 54.3 | 53.5 | 54.0 | 55.0 |
| Estimated p99 interval, ms | 69.2 | 66.7 | 69.0 | 70.0 |
| Intervals over 50 ms | 262 | 241 | 240 | 248 |
| Heap send, ms per busy frame | 4.01 | 3.73 | 3.94 | 4.00 |
| Heap dispatch, ms per busy frame | 2.29 | 2.07 | 2.24 | 2.31 |

CPU heap send time was lower in both dense runs. The FPS differences
are small and the heavy scene showed no consistent improvement. The
second pass remains opt-in. The minimum sampled free disk space was
32.28 GB with build artifacts present. In the first three plays
the pagefile reached 20.96 GB. It stayed at 12.88 GB in the last one.

### Model M Performance

In the test copy, select DLSS Performance, preset M and disable Ray
Reconstruction so DLSS Super Resolution processes the main image.
Frame generation stayed off and output stayed at 1920 × 1080.
Puffin logged successful feature creation and first evaluation with
960 × 544 input and a request for preset M. This is the preset sent to
NGX. A driver override cannot be ruled out from this log alone.
The control used 1120 × 624 and Ray Reconstruction preset F. The change
affects both input resolution and reconstruction, so these figures do
not isolate the cost of a particular model.

For the last two plays only, the launcher inherited
`LARP_SUBMIT_AHEAD=1` to test a separate queue submission thread.
All five plays used normal upload batching and the same camera
sequence. The first column repeats the last control above.

| Windowed, 110 seconds | Balanced RR | M | M repeat | M ahead | M ahead repeat |
| --- | ---: | ---: | ---: | ---: | ---: |
| Route FPS | 25.31 | 26.15 | 27.04 | 27.69 | 27.74 |
| Heavy hold FPS | 21.56 | 21.42 | 22.57 | 23.41 | 23.47 |
| Estimated p95 interval, ms | 55.0 | 51.7 | 49.3 | 47.0 | 46.8 |
| Estimated p99 interval, ms | 70.0 | 66.3 | 61.3 | 56.7 | 55.7 |
| Intervals over 33.33 ms | 2,345 | 2,210 | 2,128 | 2,103 | 2,035 |
| Intervals over 50 ms | 248 | 194 | 134 | 84 | 86 |
| Intervals over 100 ms | 2 | 1 | 1 | 1 | 1 |
| VRAM samples at budget in whole post-DLSS reports | 70.5% | 3.8% | 0.1% | 0.0% | 12.3% |
| Peak process private memory on route, MiB | 15,720 | 15,370 | 15,474 | 15,355 | 15,428 |

There were no measured pipeline waits or missing draws. The separate
submission thread bypasses the normal split planner and its order
counters, so no zero-violation claim is possible on that path. These
two warm runs are encouraging but they followed both normal M runs.
The camera route covers a live world and does not fix the draw count.
Even the highest average missed the 33.33 ms budget on 66.7% of frames.

VRAM percentages use complete 900-sample reports ending after first
DLSS evaluation. These can include time outside the route and differ
in number per play. The report covering the heavy hold recorded
898 samples at or above the Windows budget for Balanced, 102 and
zero for the normal M runs. All three reports recorded zero pool
refusals. Budget proximity alone cannot measure evictions or bandwidth.
In the two ahead runs, the whole-play sample count was 3,600 each.
The first never reached the budget and the second reached it in
12.3% of samples. Both still averaged about 23.4 FPS in the heavy hold.

A separate M profile with the normal submission path averaged 26.29
FPS. The two timing windows ending in the heavy hold recorded 34.57 ms
of graphics work per frame and 5.94 ms before the next submission was
sent. That work alone exceeded the 33.33 ms frame budget. The periods
before submission included 1.40 ms in deferred translation and 2.11 ms
unattributed. They may include preemption and unmarked GPU work.

In once-per-second NVIDIA samples during the heavy hold, the software
power cap was active 9 of 10 times on Balanced, 3 of 9 and 0 of 10
on normal M, and 4 of 10 and 2 of 10 on M with the submission thread.
There were no reported hardware or software thermal slowdown events
in those samples. No clocks, power limits or voltages were changed.

### Waiting for translation on a worker

Three warm runs used the same 110-second route, DLSS Performance with
preset M requested, and `LARP_SUBMIT_AHEAD=1`. The baseline at `e079c48`
finished pending translation and detached command lists on the game's
thread. The experiments moved those steps to the submission worker or
to a separate worker feeding it.

| Thread finishing translation | Route FPS | Heavy hold FPS | Intervals over 50 ms |
| --- | ---: | ---: | ---: |
| Game thread (baseline) | 27.23 | 24.28 | 97 |
| Submission worker | 26.58 | 22.32 | 154 |
| Separate worker | 26.81 | 22.60 | 140 |

With one run per design, these results give no reason to replace the
existing path. Both experiments recorded more long frames.

In older logs, including the baseline above, the submit-ahead report
divided five seconds of work by the last one-second frame count.
For example, one window used 33 frames instead of 160. This inflated
per-frame submission counts and times. Route FPS and long-frame counts
come from separate measurements and are unaffected.
