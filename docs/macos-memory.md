# VODKA on a 16 GiB M6 — memory investigation

> These measurements come from the VODKA 0.7.1 Mac development build, before the port to Puffin 0.7.3. Commands below use Puffin’s runner. See the [Mac guide](macos.md) for the current build and profile layout.

14 December 2026. Local private tests on macOS 27.0.1, Apple M6 with 16 GiB of unified memory, Rosetta, MetalSharp Wine 15.0 and D3DMetal 4.0b4 in the existing Metal mode (`D3DM_MTL4=0`). Only aggregate results and controller inputs are included. Keep captures, logs, caches, game files and saves private.

**Outcome.** The selected Mac settings saved just over 2 GiB of average process footprint in the one-minute vehicle comparison. Medium-distance reductions stayed off during the final measurement. Mean driving FPS barely changed. The worst frame still exceeded a second and the system continued to page. No change to the graphics budget, draw distance or image resolution was needed.

![Five-second average footprint for the stationary and vehicle comparisons](macos-memory.svg)

## Reproduce

Build with the game closed. The runner creates a temporary working copy of the **same** existing reference snapshot for each launch and discards it on exit. Replace NAME with its local directory name. Keep the controller, keyboard and mouse idle during scripted tests. Use the ordinary window close button after the sample. Wait for the runner to return before the next command.

```sh
./start-macos.sh build
./start-macos.sh test
./start-macos.sh probe
./start-macos.sh smoke
python3 -B tools/macos/test_runner.py

# Stationary. Wait at least 70 s after the playable camera unlocks.
PUFFIN_PROFILE_MEMORY=1 LARP_MACOS_QUICK_START=1 ./start-macos.sh play --reference-save NAME

# Mixed driving. Allow 70 s after vehicle entry, or 205 s for the longer test.
PUFFIN_PROFILE_MEMORY=1 LARP_MACOS_QUICK_START=1 ./start-macos.sh play \
  --reference-save NAME --input-script tools/macos/drive.txt

# Use the private log paths printed at startup. Keep each .csv beside its .log.
python3 -B tools/macos/memory.py --scene world FIRST_STATIONARY_LOG SECOND_STATIONARY_LOG
python3 -B tools/macos/memory.py FIRST_DRIVE_LOG SECOND_DRIVE_LOG
python3 -B tools/macos/memory.py --seconds 180 LONG_DRIVE_LOG
```

The input file uses the existing gamepad format. The new `foot+` and `drive+` times begin at the respective input layouts. Switching to the driver cancels remaining on-foot actions. Leaving the driver seat cancels further playback. Launching with `--input-script` requires `--reference-save`. The script approaches the nearby vehicle, reverses, steers and accelerates several times. Traffic, entry animation, obstacles and simulation timing vary. The script does not steer by feedback. Check motion and draw counts alongside elapsed time.

The original configuration can be approximated on the rebuilt binary with these environment settings. The loader improvements, instrumentation and safety checks remain in the rebuilt binary. The older driver cache must already exist to reproduce its memory cost.

```sh
PUFFIN_PROFILE_MEMORY=1 LARP_MACOS_QUICK_START=1 PUFFIN_LAZY_CACHE=0 \
LARP_MACOS_SHARE_STATES=0 LARP_MACOS_SMALL_HEAPS=0 LARP_MACOS_SMALL_SLABS=0 \
LARP_MACOS_LAZY_ALIAS=0 LARP_MACOS_RECLAIM=0 LARP_MIPS_READ_POOL_MB=128 \
LARP_TEX_BLOCK_MB=32 ./start-macos.sh play --reference-save NAME --input-script tools/macos/drive.txt
```

## What the measurements mean

- [memory.c](../tools/macos/memory.c) samples the actual Wine process once per second using Darwin process resource usage. Physical footprint includes compressed or swapped charges and GPU allocations attributed to the process. Resident size alone missed much of the cost. The peak is the process lifetime high-water mark through the last sample in the window. The sampler also records system swap usage and VM counters. Page counts multiplied by the host page size (16 KiB here) are page equivalents, not compressed disk traffic. Other applications and the compiler service influence those counters. Swap growth is measured from launch to the end of the window. Swap-in and swap-out deltas cover just the sampled window.
- [memory.py](../tools/macos/memory.py) uses the first 60 seconds after the first playable camera unlock following the on-foot layout, or after first driver controls. It excludes intervals crossing a boundary and rejects incomplete coverage, camera locks or leaving the scene. It computes FPS from complete present intervals and uses nearest-rank percentiles. A 1 ms hitch threshold logs essentially all gameplay intervals at the 30 FPS cap. The high-volume tracing adds overhead. Pipeline waits can overlap other work.
- A profile-only sample of the existing render viewport gives straight-line camera displacements about a second apart. Motion includes changes in follow distance, turns and cuts. It cannot establish vehicle speed or identical paths. No coordinates are logged.
- VODKA reports heaps, allocations, idle capacity and DXGI usage every ten seconds during profiling. D3DMetal reports the same usage for both DXGI segments here. Count it once. These values overlap physical footprint. Pressure exposure counts complete frames at level 2 or higher, when medium-distance textures can also lose detail. It measures policy, not texture correctness.

## Where the memory went

The console budget is a useful reference, but this port runs an x86-64 Windows process on Rosetta with a GPU translation layer. It retains guest allocations and host resources at the same time. A late baseline `footprint --swapped --wired` snapshot showed around 5,554 MiB of untagged memory, 4,750 MiB of unmapped graphics charges, 3,163 MiB in IOAccelerator, 2,370 MiB in the medium, small and tiny malloc classes and 203 MiB of Rosetta JIT. These categories include swapped and compressed charges. Untagged pages cannot all be assigned to the guest from this snapshot. The live graphics allocation and the allocator and driver caches all matter. Simply tuning a 7,168 MiB graphics budget cannot bound this process.

### Changes and trade-offs

- **D3DMetal cache isolation.** The existing cache for `vodka.exe` had grown to about 3 GiB after previous runs including full precaching. Lazy play now uses a stable `vodka-lazy.exe` basename. Full precaching and tools keep their old names. No cache files are purged, copied or rewritten by this logic. The original VODKA draw history is still shared. On this runtime the separate driver cache was 952 MiB after first use. Medium and small malloc charges were 1,690 + 508 MiB in the old-cache candidate and 639 + 208 MiB on the warm isolated run, both sampled near world entry. The cache change accounts for much of the observed reduction, though the samples also differ in heap settings. Savings depend on cache history and may decline as more shaders are encountered.
- **First-use cost.** The cold driver cache took about 358 s from launch to a drained queue (5,249 pipelines), and about 386 s to the playable camera. The next warm queue drained in about 34 s, with camera unlock at 69 s. `PUFFIN_LAZY_CACHE=0` selects the original namespace. These times include launcher overhead. The smaller cache does not remove first-use stalls for previously unseen shaders.
- **Immutable pipeline state.** The renderer now shares graphics state across shader permutations using the full serialized state, including exact float bits and owned input names. Each shader set, pipeline key and compiled object keeps its own identity. The weak index stops growing at 8,192 entries or 4 MiB of keys. In a representative load 77,024 additional owners shared 1,419 states with 952,034 bytes of keys. The estimated duplicate payload avoided was 337,848,683 bytes (322 MiB), excluding input layouts and allocator overhead. This estimate is not an additional measured footprint saving. Set `LARP_MACOS_SHARE_STATES=0` to compare.
- **Unified-memory buffer pools.** The old automatic sizing picked 128 MiB blocks. The Mac runner now uses 64 MiB for upload and 32 MiB for readback and shared buffers, without changing the largest eligible piece. Above three quarters of the effective budget the upload pool can release one cold extra heap per tick after five seconds. It retains a spare and preserves the emergency trim. In the first comparison, free space in the PC-side heaps near entry went from about 552 to 232 MiB. Use `LARP_MACOS_SMALL_HEAPS=0` to revert.
- **Alias pool.** The port first computes the original placed-resource layout and worst-case budget. It divides the heap only where no allocation crosses the boundary, on the maximum required alignment. It allocates a group on first use and preserves every original overlap. This avoids the correctness risk of trying to infer new overlaps from guest pages. Refused groups fall back to standalone allocations. Tiled and incompatible layouts keep the old path. In one 646-resource layout, 39 groups used about 195 MiB early in loading, 1,292 MiB around scene entry and 1,335 MiB in gameplay versus 1,432 MiB upfront. Later content can consume the rest. Compare with `LARP_MACOS_LAZY_ALIAS=0`.
- **Image loading.** The main executable and DLL loader reuse the owned read buffers after parsing and hashing. Existing prepared images are checked in 64 KiB chunks through exact EOF. The main preparation buffer is released before loading DLLs. For a 120,181,760-byte input this removes about 229 MiB of overlapping temporary payload on a warm cache check. This is a startup allocation calculation, not a reduction in steady gameplay memory.

### Experiments

- **Smaller buffer slabs.** In the earlier 16 MiB slab configuration, capacity retained by small buffer copies grew from 416 to 496 MiB with about 411 MiB live. The experimental `LARP_MACOS_SMALL_SLABS=1` uses 4 MiB slabs for these copies. Both sizes place the same buffers of up to 1 MiB at fresh zeroed offsets, without reusing memory a live descriptor could still reference. In the extended experimental run retained capacity grew from 440 to 532 MiB over nearly three minutes, with 419 MiB live at the end. Smaller slabs reduce the cost of retaining a sparsely occupied heap but cannot stop all growth. They also require more heap creations. The 16 MiB size remains the default.
- **Read buffers.** The experiment `LARP_MIPS_READ_POOL_MB=64` halves the idle CPU buffer pool for texture reads. Outstanding reads, mip data and texture resolutions are unchanged. The first long drive had roughly 9,500 misses by vehicle entry and 15,687 by the last sample, with 93,703 hits. The 128 MiB candidate had about 6,750 misses near entry and about 7,800 after a minute. These loads differed, but allocating more buffers is a real trade-off. In the stationary run misses stopped increasing after the first 15 s. The 128 MiB cap remains the default.

An isolated Wine test filled 32 MiB of pages. Both `DiscardVirtualMemory` and `MEM_RESET` reported success while the measured footprint remained about 38.8 MiB. Decommit followed by immediate recommit returned it to about 6.7 MiB. This is specific to the runtime tested.

The opt-in `LARP_MACOS_RECLAIM=1` path only attempts this for whole disposable 4 KiB pages from live multi-page GPU blocks after a detile snapshot or successful synchronous upload. It skips outstanding writes and conflicting mappings and uses the existing change guard. Individual-page retries and a circuit breaker handle commit errors. Wine tests checked neighboring bytes and write tracking. In one drive 201 MiB passed through this path, with 138 MiB processed on blocks still live, in 29 ms cumulative time. There were no retries or recommit failures. These are counters of processed bytes, not savings measured by Darwin. **Reclamation stays off by default.** A failed restore can leave a hole until the block is returned. The measured system improvements did not depend on this risk.

A 16 MiB texture allocator block experiment still had about 197 MiB free in the streamed heaps at the last 900-frame report. The runs differed in texture demand and compaction. There was no clear case for replacing the automatic 32 MiB choice. The Mac launcher passes through `LARP_TEX_BLOCK_MB` for comparison. Aggressive alias packing was also rejected because matching some guest pages is insufficient to prove that host resources can safely overlap.

## Workloads

All sessions used the same private open-world reference save, original draw distance, Series S profile, 1280×720 at 1/1, 30 FPS cap, hardware ray tracing, extended lighting views and the wide shader pack. The 2,304 MiB category target, native 3,977 MiB streaming pool, 7,168 MiB card budget, 6,944 MiB working target, mip policy and quality settings were unchanged. Background applications and the evolving draw history varied. Optional preloads were allowed up to 320. The complete driving control prepared 160, the shorter repeat control prepared none and the two selected-settings drives prepared 320 each. Resource-intensive builds were separated from every live game run.

- **Stationary** uses no input script or frame capture. The baseline used the existing executable, with a VM map inspection during loading. That launch is unsuitable for comparing load times.
- **Initial vehicle test** used the same early script with sparse private frame readbacks in each run. Readbacks bypass the presentation filter. The control disabled the new memory policies. The candidate enabled state sharing, small buffer heaps and page reclamation with the original driver cache. The control averaged 16,322 MiB versus 15,530 MiB in the candidate. FPS went from 17.41 to 19.56 and p95 from 93.8 to 73.8 ms. Frames over 100 ms fell from 39 to 13. The longest **increased** from 171.1 to 721.2 ms, with a pipeline wait. This was a mixed parking-area test.
- **Cache and route trials** had different inputs or readbacks. The isolated cold run averaged 14,236 MiB but included a rollover. Its frame rate is excluded. The warm trial with lazy alias groups, 16 MiB texture blocks and page reclamation averaged 13,962 MiB. Its 425 units of camera motion and a 621 ms outlier make it unsuitable as a matched timing trial. An earlier run with manual intervention and one that missed vehicle entry were also excluded.
- **Scripted comparison** uses identical inputs through 66 seconds without frame readbacks. The control and first candidate used the same rebuilt executable. The first candidate used the selected defaults and enabled the separate cache, pipeline sharing, small buffer heaps and lazy alias allocation. Both retained 16 MiB slabs and the 128 MiB idle read pool. Page reclamation was off. In the last 900-frame graphics summary, samples over target fell from 681 to 6, minimum headroom rose from 72 to 220 MiB and both reported zero allocation refusals. These summaries overlap the drive but are not exactly the same as its 60-second window.

## Results in 60-second windows

MiB throughout. The last two memory columns are system measurements. The peak is through the end of that measurement window.

| Run | Mean footprint | Max sampled | Lifetime peak | DXGI range | Frames at level ≥2 | Swap growth | Swap in / out |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Stationary, original executable | 16,190 | 16,449 | 16,456 | 6,960–7,104 | 87.5% | +4,142 | 828 / 1,515 |
| Stationary, final defaults | 14,265 | 14,434 | 14,434 | 6,539–6,701 | 0% | +1,608 | 541 / 1,039 |
| Stationary, small slabs and read pool | 14,038 | 14,226 | 14,228 | 6,509–6,716 | 0% | +1,477 | 358 / 893 |
| Vehicle, control | 16,299 | 16,561 | 16,564 | 6,926–7,105 | 100% | +3,680 | 713 / 1,023 |
| Vehicle, new settings, earlier build | 14,209 | 14,441 | 14,492 | 6,795–6,950 | 0% | +1,630 | 635 / 888 |
| Vehicle, small slabs and read pool, pass 1 | 14,137 | 14,285 | 14,341 | 6,641–6,844 | 0% | +1,498 | 761 / 999 |
| Vehicle, small slabs and read pool, pass 2 | 14,255 | 14,688 | 14,703 | 6,617–6,873 | 0% | +2,103 | 896 / 1,735 |
| Vehicle, new settings, final build | 14,091 | 14,338 | 14,338 | 6,602–6,755 | 0% | +1,536 | 980 / 1,280 |

| Run | FPS | Draws/frame | p50 / p95 / p99 ms | Worst ms | Over 100 ms | Of those, pipeline wait >10 ms | Camera units |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Stationary, original | 24.05 | 5,006 | 40.1 / 55.1 / 78.2 | 190.0 | 6 | 0 | — |
| Stationary, final defaults | 24.46 | 5,003 | 39.9 / 51.7 / 62.4 | 151.8 | 2 | 0 | 0 |
| Stationary, small slabs and read pool | 24.87 | 4,937 | 38.9 / 53.7 / 77.1 | 151.1 | 2 | 0 | 0 |
| Vehicle, control | 17.44 | 7,128 | 53.0 / 88.8 / 113.1 | 426.4 | 25 | 1 | 156 |
| Vehicle, new settings, earlier build | 19.54 | 5,621 | 47.6 / 82.1 / 104.8 | 187.9 | 16 | 1 | 251 |
| Vehicle, small slabs and read pool, pass 1 | 16.68 | 7,340 | 56.9 / 85.5 / 108.9 | 818.2 | 19 | 2 | 291 |
| Vehicle, small slabs and read pool, pass 2 | 15.75 | 6,662 | 56.0 / 97.0 / 150.3 | 1,227.8 | 43 | 4 | 441 |
| Vehicle, new settings, final build | 17.49 | 6,964 | 53.9 / 82.7 / 112.5 | 1,058.2 | 15 | 2 | 271 |

The full-minute driving control and final settings differ by 2,208 MiB (13.5%) in mean process footprint and 2,144 MiB (58.3%) in system swap growth. The final run had 2.3% fewer draws per frame and more camera travel. There was virtually no average FPS difference. P95 improved about 7% and there were 10 fewer intervals over 100 ms. The worst frame grew by 632 ms and included substantial pipeline waits. Swap-in and swap-out activity **increased** by 267 and 257 MiB in page equivalents in this particular window. Peak memory and total swap growth are not substitutes for a frame-time or paging trace.

With the two additional experiments enabled, both driving passes had more read-buffer misses and lower FPS than the selected settings. The incremental memory benefit did not repeat across runs. Near vehicle entry the original idle capacity had 4,855 misses, compared with 9,494 and 8,013 on the experimental passes. Retained slab capacity was 448 MiB versus 440 and 444 MiB. The defaults favor reuse. The results do not isolate these settings from route or cache effects.

### Common 40-second window

The control repeated on the final executable lost camera control at 41.9 seconds. Driver controls ended soon afterwards and the script stopped. Its data is excluded from the 60-second comparisons. The first 40 seconds are complete on each of these passes. The order below is chronological. The final four passes used the same binary and accumulated more history. Use `memory.py --seconds 40` to compare them.

| Run | Mean footprint MiB | Swap growth MiB | Level ≥2 | FPS | p95 ms | Over 100 ms | Camera units | Draws/frame |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Control, earlier build | 16,222 | +3,616 | 100% | 17.39 | 94.0 | 23 | 131 | 6,762 |
| New settings, earlier build | 14,149 | +1,574 | 0% | 18.65 | 87.5 | 14 | 215 | 5,773 |
| Small slabs and read pool, pass 1 | 14,099 | +1,475 | 0% | 16.69 | 89.2 | 15 | 163 | 7,275 |
| Control, final build | 16,178 | +3,575 | 100% | 16.75 | 85.0 | 5 | 246 | 6,733 |
| Small slabs and read pool, pass 2 | 14,112 | +2,279 | 0% | 16.38 | 96.2 | 30 | 309 | 6,587 |
| New settings, final build | 14,018 | +1,620 | 0% | 17.62 | 83.2 | 14 | 185 | 6,411 |

The final build saved 2,160 MiB on average in the 40-second comparison. Average FPS and p95 improved slightly. The p99 worsened from 98.6 to 129.6 ms and there were more intervals above 100 ms. The second small-pool run had a 1,228 ms interval with no logged pipeline wait. Memory savings were much more repeatable than timing gains.

### Stationary results

The original and final stationary runs are the closest match, with 5,006 and 5,003 draws per frame. Mean physical footprint fell 1,925 MiB (11.9%) and peak through the window fell 2,022 MiB. System swap growth fell 2,534 MiB (61.2%). Swap-in and swap-out page equivalents fell 35% and 31%, and decompressions fell from 2.38 to 1.65 million. FPS rose 1.7% and p99 fell 20%. A single pair cannot establish statistical significance.

The snapshots below were taken after each stationary minute. They include compressed charges. They cover multiple changes at once and are not synchronized to the exact end of the measured interval.

| Darwin category | Original MiB | Final MiB | Reduction MiB |
| --- | ---: | ---: | ---: |
| Medium, small and tiny malloc | 2,370 | 997 | 1,373 |
| Untagged | 5,554 | 5,252 | 302 |
| IOAccelerator graphics | 3,163 | 2,832 | 331 |
| Unmapped graphics | 4,750 | 4,664 | 86 |
| Unmapped, other | 202 | 294 | −92 |
| Rosetta JIT | 203 | 204 | −1 |

## Extended streaming tests

With the selected settings the full 180-second run peaked at **14,551 MiB** and averaged 14,315 MiB. The game presented 3,369 intervals at 18.73 FPS. P95 was 73.4 ms and 31 intervals exceeded 100 ms. DXGI samples ranged from 6,602 to 6,897 MiB. No medium-distance pressure event occurred. System swap grew by 1,625 MiB with 1,639 / 2,026 MiB of page-equivalent swap-ins / outs. Camera movement was about 271 units in the first minute, 88 in the second and negligible in the third. Slab capacity rose from 448 to 528 MiB despite about 413 MiB of live copies at the end. This includes a prolonged stationary period with the driver controls still active. Treat it as a retention test.


The more mobile **experimental** drive with smaller slabs and read buffers continued with further acceleration, reverse and steering inputs. The camera locked at 178.8 seconds and controls subsequently changed. The reporter correctly rejected a 180-second window. With `--seconds 178`, 2,812 complete intervals averaged 15.80 FPS with 7,623 draws per frame. The camera travelled about 703 sampled world units including follow motion. This was mixed driving with stops and obstacles, not sustained full-speed highway driving.

| Elapsed time | Mean footprint MiB | System swap growth MiB |
| --- | ---: | ---: |
| 0–60 s | 14,137 | 1,498 |
| 60–120 s | 14,527 | 1,988 |
| 120–178 s | 14,951 | 2,081 |

Peak process footprint through 178 seconds was 15,139 MiB. The system still swapped about 1,949 MiB in and 2,774 MiB out in page equivalents, with 13.1 million decompressions. Absolute swap occupancy and paging activity measure different things. The trajectory is too short and the scene too variable to classify the growth as a leak.

At about 108 seconds the graphics budget controller reported 7,053 MiB in use, then 7,077 MiB with just 90 MiB of headroom at 109 seconds. This burst fell between the 10-second samples. Pressure reached level 2 and stayed there through the end of the measured drive, affecting 37.8% of frames. A later 900-frame summary saw 110 samples over target and no streaming refusals. The existing requirement for consecutive calm frames remains in force. Eliminating one-minute detail reductions did not eliminate them over a longer drive.

There were 95 intervals over 100 ms, including 21 with more than 10 ms of pipeline waits. Those 21 intervals accounted for about 10.2 of the 19.2 seconds spent in slow frames. The longest interval was 1,382 ms. That interval logged 1,343 ms of translation-worker waits and 2,651 ms of cumulative pipeline waits across workers. These overlap. Eleven optional startup predictions had been used by the end of the run. Previously unseen shaders remain a major source of stutter.

## Verification and limitations

The release-style Mac development build and both shader layouts built successfully. The selected Wine suites reported 473 passed, 8 ignored. Native core and shader library tests reported 287 passed, 7 ignored. All 22 Python checks passed. The Metal blit, D3D12 copy, fence, readback, 4 KiB write tracking, CPU probe and synthetic title passed. Coverage includes heap alignment and overlap, slab churn, exact state identity, input-name ownership, upload retention, cache identity, partial image reads, page neighbors and write tracking, timed pad playback and interrupted profiler windows.

SHA-256 checks for all 18 reference files matched after the last exit. Temporary save copies and frame captures were removed. The runs used the wide descriptor heap and passed the existing lighting probe. Earlier sparse local readbacks showed the reference scene, vehicle, traffic and scenery. There is no pixel-perfect equivalence test, and the controller does not reproduce a fixed traffic path. No new graphics quality reductions were requested. No unhandled exception, compiler connection interruption, oversized mesh error, refused alias heap or nonzero streaming refusal count appeared in the summarized logs. The pre-existing ray tracing guard still skipped early dispatches over unbuilt structures. Window close returned success, but both the original and rebuilt sessions logged that suspension missed the deadline. Tests used disposable progress. These results do not certify save-on-exit behavior, other titles or multi-hour stability.

## Next measurements

1. Use a controlled high-speed route with steering feedback or a repeatable simulation replay. Record actual texture-ready latency and missing mip counts by distance. Profile a warm drive, a new area and return to the starting area, keeping the quality policy unchanged.
2. Track the delay from pipeline request through compilation and first draw. Rank candidates by measured blocking time and frequency, keeping a memory budget for preloading. Separate new-area stalls from steady driving. Retain rendering correctness checks when a pipeline is missing.
3. Track slab age and pinning by buffer lifetime, the non-graphics unmapped category, untagged pages and driver-cache growth over longer loops. Test separating transient and persistent copies before considering offset reuse. Any reuse would need GPU completion, descriptor lifetime and initialization guarantees.
4. Compare the idle read caps on a matched stream of storage requests. A lower cap saves idle bytes but causes more fresh allocations. Check I/O throughput and tail latency on other memory sizes before extending these defaults beyond this configuration.
