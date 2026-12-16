# Windows native efficiency study

**Resume with the [current goal and testing amendment](windows-native-goal.md).** The user requested an architecture-first development cycle on 2026-12-15. Batch expensive verification after significant changes and keep the complete acceptance standard.

## Acceptance and scope

The goal remains open. The reference must be independently optimized, run on the same hardware, reproduce the workload and pass separate fidelity checks. A Puffin build provides a regression control only. Track throughput (at least 95% of native), real-frame p95 and p99 (at most 110% of native), added CPU and GPU execution costs (each below 5%), added system memory and VRAM (each at most 10%) and compatibility separately. Require matched scenes, held-out captures, repeated runs, hardware counters, stability and visual review. No summing overlapping timings or shared memory views. No speed credit for lost work, changed settings or generated frames.

## 2026-12-15 • setup

Clean checkout fast-forwarded from e079c48 to c5a200b. Development branch `codex/native-efficiency`. Read the Windows translation, cost, memory, timing and unsent-interval studies plus CPU replay, GPU replay and visual protocols. The laptop's timing and budget constraints are historical observations. Its asynchronous offload trials did not establish an improvement. Preserve the corrected five-second submission denominator and remeasure locally.

The private lab is `$HOME\PuffinLab`. It holds a Git archive at c5a200b, isolated release outputs, a copy of the initial 18 data files and 102,801 cache files, separate cache copies per build and a fresh data copy per run. Use `run.py` there from the repository root. Keep saves, title files, captures and logs out of Git. Installed launcher, packaged runtime, mods, settings and caches stay separate. Pinned Rust 1.98.1, MSVC 14.44.35207, Windows SDK 10.0.26100.0, release locked x86_64-pc-windows-msvc, x86-64-v3, fat LTO, one codegen unit. The local SDK environment script is under `Documents\Codex\2026-12-15\c\work`.

Host Ryzen 7 9800X3D, 16 logical processors, 31.1 GiB visible RAM, RTX 5070 Ti, driver 621.24, Windows. Primary screen at (0,0) is 3840×2160. Use that screen, Series X, 2560×1440 output, DLSS Quality with M requested, hardware RT and Ray Reconstruction, Reflex Boost, full textures, draw scale 125%, crowd and traffic 100%, saved 60 fps cap, eight subrender workers, VSync off. Disable frame generation in the child process. Keep native third-party mods out of controls and candidates. The installed modded and generated-frame experience needs separate compatibility checks.

The operator reports existing CPU and GPU undervolts. Their observed full loads are about 220 W GPU, up to 250 W in very heavy workloads, and about 100 W CPU. Preserve the same voltage and power profiles across controls and references. Treat these numbers as contextual observations. The 300 W reported by NVIDIA is the configured limit. Neither value predicts consumption for this route. NVIDIA defines [GPU and memory utilization](https://docs.nvidia.com/deploy/nvidia-smi/index.html#utilization) as time-based activity. These counters alone cannot establish ALU utilization, occupancy or achieved bandwidth.

## Benchmark history

Each private run stores the binary and shader hashes, command, environment, input and data hashes, game hash, process memory samples, NVIDIA CSV, window bounds and game log. Timing runs must exclude GPU timestamps, readback, replay capture and builds. The six camera markers define the 110-second route. Check startup drain, availability, measured drops, ordering and scene identity before scoring. A cold manifest is distinct from an empty driver or shader cache. A power or utilization sample alone cannot diagnose a bottleneck.

### Desktop calibration, 21:30–21:48 UTC

The private release control SHA-256 is `c38e6e0870fd71f4a36a5e7774a9ac866c90d461691c1232758e6f232cf42715`. Title build Series X 1.0.2.1. Confirmed 3840×2160 foreground window, 2560×1440 swap chain, first DLSS input 1712×960. The game created Super Resolution M, then Ray Reconstruction F. Check which feature is evaluated in each scene. External desktop monitoring overlay visible. No driver, frequency, fan or power setting changed by the benchmark.

| Run | Findings | Disposition |
| --- | --- | --- |
| warm01 | First launch with copied caches but no matching manifest. 90,550 jobs, 79,171 skipped with blobs, zero manifest skips. Startup drained in about 63 s. The six-event route stayed at the player picker. | Menu only. Added a 350 ms A press at frame 700 to later inputs. |
| warm02 | Manifest skipped 79,167. First marker hit a fade. 3,608 frames in 21 complete GPU windows, 25.398 ms graphics, 4.096 ms between lists including 1.761 ms unsent and 0.797 ms overlapping deferred translation. RR 3.763 ms, acceleration structures 0.817 ms. | Exclude from scores. Capture and build overlap, 109 dropped draws or dispatches across the entire session, indirect skip warning. |
| visual01 | Delayed all six markers by 20 s for scene settling. Added left-stick neutral markers at foot+20 and +25 s for stationary captures. Reached the waterfront, but the 21:45:00 budget counted 47 drops and an indirect warning occurred during loading. | Reject as a fidelity reference. Build overlap. |

For warm02, 108 one-second samples within the route averaged 92.10% GPU activity, 14.56% memory activity, 127.63 W and 2879 MHz. No sampled SW power cap, SW thermal or HW slowdown. Device-wide memory usage averaged 10,710 MiB. Host private commit peaked at 22,625 MiB versus 11,318 MiB peak resident working set inside the route. These samples cannot explain SM occupancy, cache hit rates, memory throughput or all stalls. The 1.081 ms estimate for timestamp readback overlaps inter-list gaps. The first hold was heavier than the second in this pass, so retain both holds and all pans.

Readback and shared heaps each started at 128 MiB. The opt-in compact first heap passed eight alternating D3D12 roundtrips. Combined capacity was 256 vs 16 MiB at 8 MiB occupied per pool, then 256 vs 272 MiB when both crossed that boundary by one tile. In warm02 the upload pool kept two empty 128 MiB heaps beyond ten seconds. The separate upload spare experiment and read-only alias audit need their own trials. See [memory experiments](windows-compact-heaps.md).

The `probe` binary is from a frozen development snapshot in `probe-src` with replay, first-heap candidate, direct pipeline counters and ordered present intervals. The first build snapshot contained a half-written pool audit. Replaced both affected files in the snapshot with c5a200b originals and rebuilt. The snapshot excludes the alias audit, spare trim, and depth traffic counts. A changed binary requires its own manifest. Synthetic basic and extended GPU queries yielded the expected 64, 1088, 640 and 1664 CS invocations on this adapter.

### Repeating the desktop runs

From a local Windows checkout, use `$lab = "$HOME\PuffinLab"`, `$python = "$lab\venv\Scripts\python.exe"` and new run names. Never put game-derived inputs in the checkout. The desktop runner verifies isolated paths via `puffin.exe config`, uses the private data seed and selects the build-specific cache. Review the saved environment in each run. A score uses the 33 ms hitch threshold. The earlier calibration and visual runs used 18 ms.

```powershell
& $python -B "$lab\run.py" base Axx score
& $python -IB scripts/translation_route.py "$lab\runs\Axx"
& $python -IB scripts/translation_telemetry.py "$lab\runs\Axx" --gpu-utc-offset-minutes 0
& $python -IB scripts/translation_stats.py --memory "$lab\runs\Axx\launcher.log"
& $python -IB scripts/translation_gpu.py "$lab\runs\warm02"
```

The final command requires a GPU profile. Use the actual UTC offset of the NVIDIA timestamps. The local desktop was at UTC+0. `LARP_PRESENT_INTERVALS=1` records a monotonically numbered interval sequence before the meter sorts it and anchors the input events to the last metered return. The route tool reports the measured distribution in microseconds converted to ms, including fast frames. It rejects gaps, repeats, malformed sequences, absent anchors and missing end coverage. Exact covered losses include both boundary windows. The older build provides thresholded estimates only. Keep both workload counters and raw logs. Neither clock tracks display scanout.

## 2026-12-15 • desktop controls and losses

Both c5a200b controls used the same private input and data seed. Window observation confirmed the 4K screen. Timings below are for the 110 s camera path. The older hitch log estimates the tails. Power and activity are device samples.

| Run | Frames | fps | Hold 1 / 2 fps | p95 / p99 ms | >50 ms | GPU activity | GPU W mean / max | MHz | Peak private / working set MiB |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| A01 | 4558 | 41.44 | 31.20 / 43.10 | 39.9 / 47.6 | 20 | 89.79% | 136.57 / 147.18 | 2877 | 21697 / 10729 |
| A02 | 4937 | 44.88 | 36.81 / 41.61 | 39.3 / 44.8 | 6 | 85.88% | 136.75 / 146.92 | 2878 | 21672 / 11544 |

A01 lost 48 draws during loading. A02 lost 53 direct draws in the route at 21:52:32.708 UTC. Exclude A02. Neither certifies fidelity. Hold 1 consumed 128.77 and 128.96 W despite varying throughput. None of the 109 and 108 route samples showed software power cap, software thermal slowdown or hardware slowdown. Check actual work issued and device-wide GPU performance metrics next. Benchmarks with pipeline waits must use the same waits on both sides. The waits change synchronization and may change cost.

The probe SHA-256 is `698addc72f5f19a7be903e98286d7ca6ab7821c955f6a0768e325a901ce63a26`. It forces pending PSOs and quad variants to complete via child environment and emits ordered interval timestamps. The capture-only table01 run adds images, a descriptor trace and a virtual address audit. A debug build overlapped startup, so this run only supplies fixtures and diagnostics.

## 2026-12-15 • isolated fixtures and device activity

The [input](../scripts/translation_waterfront.txt) includes two static capture markers and a 110 s camera path. Two diagnostic captures used the strict probe, without editing the original data. GPU utilization samples below are time-weighted [NVML GPM metrics](https://docs.nvidia.com/deploy/nvml-api/latest/api/group__nvmlGpmFunctions.html) on the entire device. They include work from other applications. The power and graphics clock readings were queried at interval ends. CPU and GPU power profiles stayed unchanged.

| Capture | Returned intervals | fps | p50 / p95 / p99 ms | Drops / indirect skips | W | Graphics % | SM active % | Occupancy % | DRAM bandwidth % | PCIe RX MiB/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| table01 | 4836 | 43.963 | 20.624 / 38.520 / 46.424 | 0 / 0 | 135.56 | 82.18 | 57.13 | 13.52 | 11.48 | 3637 |
| gpu01 | 4905 | 44.589 | 20.415 / 39.074 / 45.249 | 0 / 0 | 136.71 | 82.97 | 57.74 | 13.64 | 11.87 | 4001 |

432 consecutive whole intervals covered 109.70 and 109.74 s. In the first stationary view table01 averaged 127.31 W and 2882 MHz, gpu01 averaged 128.70 W and 2880 MHz. Occupancy was 12.27% and 12.42% there. Consider fixed-function workloads, pending dependencies, work granularity and shader limits. No single causal explanation follows from these averages. PCIe volume merits comparison with software copy bytes and heap access patterns. See [address-space observations](windows-commit-map.md) for the separation between WC charge, working set and device accounting. Do not charge the inferred overlap twice.

To repeat with `nvidia-ml-py` installed, run the following commands during and after an isolated diagnostic session. Both initial recordings used an equivalent local prototype and the same CSV schema. The tracked sampler also records device, units and driver metadata. It requests no configuration changes. End collection with the runner's exit.json or timeout.

```powershell
& $python -IB scripts/translation_gpm.py $run --collect --index 0 --interval 0.25 --seconds 600
& $python -IB scripts/translation_gpm.py $run
```

* [Table replay](cpu-replay.md) skipped 15,500,000 calls then retained 65,536 from table01. All five process comparisons verified the final binding lists. Medians 1.841 ns native vs 10.652 ns Puffin. A/A noise reached 20.76%. Repeat with longer batches, a second capture, and the candidate. Only the binding-list operation was compared.
* [Sharpen replay](gpu-replay.md) captured 2560×1440 RGBA16F, strength 0.2 after skipping 1,000 dispatches. SHA-256 `c122b80d253c393b49fd4f2a75c1c2ae7d4c94cf31c31575e6df3496029c236c`. Ordered and wave shaders passed synthetic edge cases. Wave failed live bitwise comparison on 4,370 texels starting at (193,0). Excluded it before timing. In `gpu/gpu01-first` three rotating 24-block runs put the direct shader at 60.54–60.64 µs vs the existing tiled implementation at 54.18–54.37 µs, with 10.22–10.51% paired reductions. The independent ordered shader took 57.57–57.71 µs, with one of three rounds inconclusive (119.25% A/A p95). The complete batch is marked failed because wave differed. A second fixture and all compatibility checks remain pending. Even 6 µs saved is a small part of this frame.
* The adapter reported no PS-specified stencil reference support. Reject a fused restore requiring that capability. Test typed stencil producers separately.

## 2026-12-15 • diagnostic cost and follow-up

The stats01 query run returned 3,523 intervals at 32.022 fps, p50/p95/p99 of 28.974/49.584/60.176 ms. Zero covered losses. GPM over 109.71 s averaged 91.43% graphics activity, 45.94% SM activity, 9.88% occupancy, 8.70% DRAM and 114.59 W at 2884 MHz. Heavy query instrumentation changes the workload. Compare against gpu01 only to gauge the scale of this problem. Neither run is a score.

In 3,432 frames of complete GPU windows, 27.678 ms/frame of marked graphics work included 2.866 ms of Ray Reconstruction, 0.636 ms of RT builds and 0.220 ms of depth twins. The 3.340 ms between lists included 1.515 ms unsent (0.569 ms during translation), 1.020 ms sent (0.729 ms behind a copy wait) and 0.806 ms within a submission. Timestamp readback cost is part of the gaps. GPU timestamps identify associations with copy waits. Directly measure copy completion and vary upload scheduling to test causality. See [pipeline counter cautions](windows-gpu-statistics.md).

The new `LARP_CARD_TIMES=lists` mode retains one opening and one closing timestamp for each marked command list, preserving send attribution. It removes the additional readback probe and per-program queries. One resolve per list remains. Use `LARP_SUBMIT_TIMINGS=1` to add one-second copy counts, bytes, lists, signals, dependencies and waits. Compare with counters disabled. Do not infer shader costs from list-only mode.

table02 captured calls after 24,000,000. It recorded 4,972 intervals at 45.206 fps with 35.584 / 42.028 ms tails, no covered losses. Debug compilation and tests overlapped the launch. The first library suite failed two NGX local-path tests under the Windows 8.3 temporary directory. With process-local TEMP and TMP set to a long absolute path in the lab, the same test executable passed 1,158 tests with 66 ignored. No runtime guard changes. 105 Python tests passed.

## 2026-12-15 • independent controls and compact heaps

The V01, V02 and V03 triplet used the probe, full backbuffer, 4-frame bursts, memory logs and private copies of one save. V03 alone used `LARP_COMPACT_PC_HEAPS=1`. All returned normally with six markers, zero covered direct and indirect losses and zero reported order/dependency violations. These are visual and memory diagnostics. Capture pauses disqualify them for frame-time scoring.

| Run | Mean private MiB | Peak private MiB | Mean working set MiB | End readback / shared MiB |
|---|---:|---:|---:|---:|
| V01 | 21600.29 | 21853 | 10824.74 | 128 / 128 |
| V02 | 21675.08 | 21931 | 10659.55 | 128 / 128 |
| V03 | 21442.69 | 21708 | 10302.77 | 8 / 8 |

The aligned V02/V03 virtual memory walks corroborate **240 MiB** less charge in two allocation classes, also observed in the host's PC pools. No new readback or shared heap during the route. Other allocations varied. See [ownership checks](windows-commit-map.md). Do not sum device, process and heap savings. Check the 8 MiB boundary, especially when fragmented, in longer runs.

Metadata checks passed on the four stills and the contiguous pre-pan burst. The checks cover 3,842 and 3,817 raw interval frames on V02/V03 stills. The verifier flagged local changes on all four images plus temporal changes during the burst. Review showed a different idle animation in the first control, birds in different locations, different pedestrians and some framing drift. These inputs are unsuitable for pixel attribution. The comparison remains inconclusive. Preserve the reports under `visual/compact/{still,before-pan}/review`. Reproduce with `scripts/translation_shots.py` using the original PNG timestamps, then `scripts/visual_compare.py --require-metadata`. Never declare equivalence from two screenshots selected for close pixel values.

The direct decoder A/B measured a 21.25% and 25.45% reduction in CPU cycles on table01 and table02, with both directions above A/A cycle noise. A/A wall noise exceeded the observed wall gains. Confirm the integrated CLI and isolate gameplay before adopting any variant. See [replay report](cpu-replay.md).

gpu02 captured a new 2560×1440 input during Hold 1 with 2,650 skipped dispatches. SHA-256 `c04858c3abbf58b2cd4dca6cf76d62773b1d370d76550825a4e1664bfbbebef7`. Release compilation overlapped gpu02 and walk01. Use these for independent replay inputs and visual inspection only. The [crowd pilot](../scripts/translation_walk.txt) initiated NPC interaction that altered the scene. Use it for compatibility stress, not matched performance.

The complete walk01 contact sheet and operator observation confirm character death, loading and respawn. Mark this traversal failed even though the input runner recorded all six turns and a normal exit. There were 17 intervals above 100 ms within the route, maximum 1,053.6 ms. Do not use its aggregate rate. The small readback and shared heaps remained at 8 MiB each, with zero reported dependency violations. Preserve this stress trace. A separate [boardwalk pilot](../scripts/translation_boardwalk.txt) stops moving before the timed sweep.

Across walk01, 64 pipeline waits of at least 50 ms hit 34 previously undrawn graphics-depth keys. The private seed had cached blobs for 33. None were drawn in the seed history, and the probe cache now remembers all 34. The sum of worker waits overstates wall cost. Test prediction off the untrained seed with bounded memory, and measure first-use vs subsequent gameplay separately.

## 2026-12-15 • second release and held-out GPU replay

`candidate` build c5a200bb2360-lab-20261215221943, SHA-256 `74d13d56cb1d467480a4652068428240e7e76c9b243b221d746ad3dceaf22d0b`. Its 25-file source overlay is saved in `candidate-changes.json` and verified before play. Runtime source through 28d6cbb and 8c15673. The replay library suite initially had a missing test import in draw.rs. After repair, 1,164 passed with 66 ignored. Default features passed 1,148 with 65 ignored. Both captured traces passed CLI preflight and postflight, default two-worker replay and native eight-pass batches (524,288 calls) with both decoders. Five invalid cases rejected on each.

The held-out gpu02 input rejected wave again, with 3,779 differing pixels starting at (17,0). Tiled matched exactly with paired changes −10.19%, −10.33%, −10.14%. The third control had 124.48% A/A noise and was inconclusive. Ordered matched but every round was inconclusive. Retain the rejected batch and the individual pass reports. The [independent fullscreen binding test](../scripts/native/fullscreen/README.md) verified two synthetic grading paths and negative controls. About 53–56% faster draws on synthetic textures justify testing part of the change in a real replacement shader with live fallback. No corresponding real-game saving has been established.

## 2026-12-15 • copy traffic and queue supply

Both candidate runs enabled strict pipeline waits, list timestamps, submit timings, memory, alias and replay layout audits, and GPM sampling. C01 enabled short gaps with the paired metadata planner and had a cold pipeline manifest. C02 used the original planner on a warm launch. Build and library checks overlapped early startup of C01. Both completed the waterfront route, with no covered direct or indirect losses, shader misses or reported order or dependency violations. These are diagnostic observations. All times below are in ms.

| Run | Presents | FPS | p50 | p95 | p99 | Private MiB | Working set MiB | Layout reuse |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| C01 | 4588 | 41.720 | 21.498 | 43.975 | 54.175 | 22231 | 11130 | 69.253% |
| C02 | 4613 | 41.933 | 21.459 | 43.982 | 52.036 | 21743 | 10647 | 69.089% |

| Run | GPM intervals | Covered s | W | MHz | Graphics active % | SM active % | SM occupancy % | DRAM bandwidth % | PCIe RX MiB/s |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C01 | 433 | 109.709 | 131.26 | 2879 | 81.09 | 54.56 | 12.87 | 11.02 | 3581 |
| C02 | 434 | 109.788 | 131.15 | 2878 | 81.69 | 54.74 | 12.93 | 11.07 | 3480 |

| Run | Frames in complete GPU windows | Marked graphics | Between lists | Unsent | During deferred translation | During rest of execute | Before execute | Unattributed unsent | Sent | Behind copy wait |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| C01 | 4460 | 18.624 | 5.249 | 3.567 | 1.530 | 0.868 | 0.431 | 0.739 | 1.037 | 0.796 |
| C02 | 4481 | 18.522 | 5.248 | 3.481 | 1.432 | 0.883 | 0.486 | 0.680 | 1.060 | 0.805 |

These samples show both a supply gap and low occupancy during the workload. Driver utilization alone masks this distinction. They cannot distinguish register pressure, small grids, latency or competition between engines within a list. The CPU timers overlap each other and GPU work. C02 averaged 6.820 ms in deferred waits including 5.023 ms asleep across busy reports. The queue was only uncovered during part of that time. Identify the late lists before spending effort shortening all waits.

The [upload report](windows-short-gaps.md) measured about 58 decimal MB/frame of actual copy commands. Changes to the block count left queue waits and unsent intervals close across these two instrumented runs. The C01 alias audit found 486 observed objects with 1,531,634,478 guest bytes over 415,600,256 unique bytes, 1,553,399,808 host bytes and 226,951,168 protected bytes. Exact span and descriptor candidates accounted for zero bytes. Overlap alone is insufficient evidence of reclaimable memory. Check last-reader fences and representation lifetimes before allowing reuse.

## 2026-12-15 • warm crossover, 22:36–22:49 UTC

Reproduce with `python scripts/translation_pairs.py HEAP_SHORT_GAPS B01 B02 B03 B04 --gpu-utc-offset-minutes 0` from the run store using the absolute script path. The private report is `short-ABBA.json`. These four consecutive play processes used the same candidate binary, title, initial save tree, input, bindings, runtime, shaders, prior warmed pipeline cache and settings. Each launch updated that cache. Each arm ran once in each position of a pair. No simultaneous build, second game, GPM, screen capture, GPU queries, detailed submit tracing or paired planner. Memory sampling, interval and hitch logging stayed enabled. Each play remained in the foreground on the 4K screen and returned normally. No reported render or order loss. No sampled power or thermal limit. Recheck frame-level equivalence separately.

| Run | Planner | Frames | FPS | p50 ms | p95 ms | p99 ms | Hold 1 FPS | Hold 2 FPS | Draws/frame | Deferred wait ms | W |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| B01 | Original | 4923 | 44.753 | 19.952 | 40.428 | 46.907 | 36.864 | 41.388 | 7068 | 5.503 | 136.64 |
| B02 | Short | 4884 | 44.403 | 20.369 | 40.894 | 47.143 | 36.041 | 42.430 | 7144 | 5.596 | 136.24 |
| B03 | Short | 4962 | 45.110 | 20.732 | 35.533 | 41.574 | 37.909 | 42.524 | 7281 | 4.983 | 137.66 |
| B04 | Original | 4933 | 44.859 | 19.979 | 39.838 | 46.350 | 36.499 | 42.014 | 7220 | 5.402 | 137.47 |

Frame metrics use all 19,702 real intervals across the four plays. Draws and deferred waits cover 21 complete budget windows per play (4,780 / 4,744 / 4,805 / 4,776 frames). The first control alone spent 0.01588 ms/frame on pipeline waits. Mean device usage ranged from 10,570 to 10,717 MiB, process commit from 21,553 to 21,881 MiB and working set from 10,572 to 10,704 MiB. These are process or device observations with no native subtraction.

The two signed short-minus-original effects were −0.350 and +0.251 FPS. Median frame time rose by 0.417 and 0.753 ms. P95 changed by +0.466 and −4.305 ms, p99 by +0.236 and −4.776 ms. Two pairs give no consistent benefit. Preserve the outlying B03 and keep short gaps opt-in. Prioritize translation work and dependencies over further block-count tuning. Repeat in reverse order before any reconsideration. Do not pool thousands of correlated frames into a test of independent trials.

The offline [anticipation study](windows-pipeline-anticipation.md) covered only 7 of 34 calibration stall keys and 6 of 31 disjoint keys with 512 speculative proposals. Keep the pre-play catalog frozen. Avoid broad new preloads with unmeasured residency.

## 2026-12-15 • change of testing cadence

At the user's direction, stop the edit-by-edit series of live game tests. Finish the existing X05 capture, preserve its controls and perform the remaining comparison offline. Do not automatically launch queued diagnostics or another crossover block. Use archived data, small correctness checks and offline experiments to build the next architecture. Group costly tests around the decision on that architecture.

X03 was invalidated by the operator after accidental mouse input. The monitor confirmed focus loss at 22:57:06 UTC. X04 lost focus during the first turn, from 22:59:55 to 23:00:07. Preserve both with INVALID.txt and exclude both. Visual selection now checks window position, size and focus through the route, and rejects manual invalidation. The B01–B04 timing block had already ended. X01 and X02 showed differing idle poses and camera framing with the same configuration.

The 7cb8151 replay library suite passed 1,173 tests, 67 ignored. A later test link reused an obsolete C++ allocator library from a separate snapshot sharing the Cargo output directory. The missing symbols were verified with dumpbin. Rebuilding the shim in the working tree resolved the issue. The expanded suite passed 1,179 tests, 69 ignored. The Python suite ran 163 tests with one skipped. Keep source snapshots and generated native libraries paired. The new copy-planner reference matched the production planner and a byte-level oracle on 500 synthetic streams. No actual captured upload timing has yet been measured.

## 2026-12-15 • architecture batch, 23:05–23:28 UTC

The user amendment is in commit 01e8256, [AGENTS.md](../AGENTS.md) and the [project goal](windows-native-goal.md). The desktop goal remains active. Its status API has no objective replacement field. Retain the amendment when resuming. No additional live launches during this work.

X05 finished with six markers, foreground 4K display and normal exit. Reviewed the event-matched full-resolution stills and pre-pan sequences from X01, X02 and X05 offline. Both reports in `$HOME\PuffinLab\visual\short` completed their metadata checks. Still comparisons flagged 338, 281, 425 and 516 local regions. The sequence also flagged temporal differences. Camera framing, head turns, arm poses and birds differ. X05 and X01 show crossed arms at the start, X02 differs. Keep HEAP_SHORT_GAPS unpromoted. These scenes cannot prove image equivalence. Keep X03 and X04 invalid.

* [Queue analysis](windows-queue-supply.md) joined archived C01 and C02. The busiest seven C02 windows took 8.016 ms/frame longer than the lightest seven. Marked work increased 5.365 ms and list gaps 2.652 ms, of which 1.563 ms overlapped deferred translation. Existing send preparation splits many groups **after** the whole recording drain. A better schedule needs evidence of an earlier safe prefix and earlier GPU completion. The aggregates do not identify which list blocked.
* [Frame programs](windows-frame-programs.md) now run behind a single replay-build opt-in with independently selectable stages, descriptor, deferred setter and submission paths. The first CPU selection passed 21 tests. After selection guards, memory reporting and the shared build, 34 passed in `tests\plan-integration-02.log`. Python discovery ran 187 tests with one skip. No live performance or correctness claims.
* [Root packet model](windows-root-packets.md) passed six tests, including 256 generated streams under both policies. Changing table handles prevented batching in the existing interface. A separate indexed-table concept needs actual adjacent draw metadata and a compatible shader. The first synthetic graphics replay smoke failed at bind zero, returning [3,2,10,4,12] instead of [1,2,10,0,12]. Retain `tests\root-smoke01.log`. The fixture now uses distinct aligned UAV addresses. No replay timing is admissible until the hardware checks pass.
* [Upload lifetime model](windows-owned-versions.md) passed ten CPU tests including 723 randomized drains. Object transfers account for 16.203 of 57.664 MB/frame, a gross upper bound of 28.1% for elimination across drains before checking equality or exclusive ownership. GPU-writable data remains outside that reuse. [Copy replay](windows-copy-replay.md) preserves source mappings and offsets. There is no real payload or timing result yet.
* [Dense shader rows](windows-dense-user-data.md) targets wasted physical root constants in translated shaders. The first paired check caught a 7 vs 6 input mismatch. Packing could change the compiler's resource-promotion retry. With the pre-packing budget retained, 145 pairs out of 146 private shader inputs translated. One failed identically in both modes. All 290 resulting modules passed SDK validation. 139 pairs used less space, with 2,588 → 876 DWORDs summed across all successful shaders. This is a static unweighted layout result. The same sample was used after the failure and is now development data.

The build in `$HOME\PuffinLab\flight` is a 7cb8151 snapshot predating this batch. Do not launch it as the candidate. Rebuild any future candidate from a clean recorded snapshot and warm its private shader and PSO caches independently. No score run is queued.

### 23:29 UTC • offscreen checkpoint decision

The corrected fixture passed `draw::root_replay::offline::device::smoke` in the combined debug test binary. The offscreen run took 0.31 s. Both paths matched the expected tag, values and padding on all 32 synthetic draws before and after recording. See `tests\root-smoke02.log`. The earlier failure remains in the record. This clears only synthetic checkpoint addressing. No timing, game shader correctness or live binding equivalence follows. The standalone upload reference rebuilt with SHA-256 `0415D541FB895BFBC1F2320D1F6E7465C598BDEC0CA5E095EDABDD50A8B9114C` and passed four tests.

### 23:33 UTC • shader verification decision

Hold the compiler at 4ee5e47. In a dedicated process select disjoint source hashes beginning A4 or A5 before any validation. Compare both translations and validate both modules. On second digest byte below 32 also require identical lean bytecode and metadata. A difference blocks further candidate evaluation. A separate short offscreen check will run the actual relocation and DXIL emission on five synthetic layouts with changing, repeated and partially changed inputs. Check all 64 output words on every dispatch against original register values. Stop on any discrepancy. This covers generated compute probes with fixed and dynamic addressing. It cannot qualify mesh or pixel behavior. No new gameplay or timing session.

### 23:38 UTC • compact input evidence

The first offscreen fixture build failed on a ManuallyDrop borrow. Explicitly taking and dropping the transition resource fixed the test code before any execution. Keep `tests\holdout-01.log`. At fixed compiler 4ee5e47 the previously unseen A4/A5 groups passed 143 pairs, 286 DXIL modules, 21 lean comparisons. 135 layouts shrank, from a total of 2,572 to 776 DWORDs across the full sample. See `tests\holdout-02.log`. The synthetic driver check passed all 20,480 words across 320 dispatches in 0.41 s in `tests\dense-readback-01.log`. This is [correctness evidence](windows-dense-user-data.md) for specific compiler paths only. No game, timing or integrated candidate runs are active.

### 23:47 UTC • indexed resource interface

Implemented an opt-in path from the shader emitter through both binders. Retain every original promotion, shift lane, description and resource check. Eligible stages carry SRV indices in b0 in lieu of individual or bundled descriptor tables. Guard the total root size against the original layout. Inputs are resolved afresh. Keep this opt-in separate from compact rows alone and the frame programs.

In `tests\idx-01.log` the SDK rejected record 2037 for an extra raw-buffer declaration bit after moving the last raw SRV into the heap. The corrected emitter clears this bit when no raw binding remains. The ordinary and indexed 00/01 development pairs then passed all 290 modules from 145 successful translations and one matching failure. 16 lean pairs were identical. 106 stages moved 277 individual and 175 grouped views in 22 bundles, 275 raw in all. The 2,588 original user DWORDs became 1,320 with indices included. This is static and unweighted. See `tests\idx-02.log`.

Decision for this batch: require unchanged stage metadata apart from the specified physical relocation, matching shader support, no additional root cost and valid modules on C2/C3 fresh inputs. Check five high-cost stats01 graphics pairs in both standard and masked modes against the control. Test actual slots across two heaps on an isolated synthetic driver workload including bounds, typed values, unaligned biases, nulls and sparse bundles. Any discrepancy blocks gameplay evaluation. Keep diagnostics separate from scored gameplay. No gameplay run is scheduled.

### 23:50 UTC • integrated development checks

The [indexed path](windows-indexed-srvs.md) at 0f9d646 passed 128 new C2/C3 pairs, 256 modules and 18 identical lean controls. 94 stages indexed 411 slots. All five source pairs in the graphics check passed both standard and quad-masked compilation. Seven of ten unmasked stages indexed at least one slot. No pair needed the relinking branches. The 7c649c42 source comparison does not represent its active replacement. The short offscreen driver check passed all 4,096 words across two heaps. Logs under `$HOME\PuffinLab\tests` are `indexed-holdout-01.log`, `indexed-links-01.log` and `indexed-device-01.log`.

The replay integration selection passed 58 tests including [deferred draw packets](windows-packet-capture.md), [Object snapshots](windows-owned-versions.md), compiler cache round-trip and rejection, live word patching, arena packing and pre-existing sharded tests in `plan-integration-03.log`. Removed one unused import. Python discovery ran 201 tests with one skip in `python-integrated-03.log`. No game, driver benchmark or large test run is queued. No independent native acceptance criterion has been established.

### 23:57 UTC • implementation checkpoint

The [heap upload variant](windows-packed-heap.md) is 8505f2e. Four standalone planner tests, one staging test and a temporary mocked assembly comparison passed. The constructed 2,050-block assembly took two reservations while preserving every source and destination. This is a synthetic reservation count. The actual live hit rate and costs are unknown. Archived C02 reported 554 small blocks/frame and only 2.86 destination overlaps. Preserve all copy rows and optimize their staging and reference costs first.

Adaptive indexing at cc54f4b covers the case where all independent views fit but the bundle does not. `LARP_DENSE_USER_DATA=1` and `LARP_INDEXED_SRVS=adaptive` keep that whole range and identify the moved prefix explicitly in user metadata. Mode 1 still requires full coverage. Performance and mixed-layout driver behavior remain unknown.

The active branch is `codex/native-efficiency`. The next offline batch will compare the five stats01 graphics pairs with adaptive indexing, a new single-write exact-count mesh export path, and conservative arithmetic scheduling separately. Reject invalid DXIL, binding changes, missing guards or unproved paths. Include the declined replacement fallback and stage-specific relink fixes. The next queue experiment streams native list closes while preserving submission boundaries. C02's existing close totals were 0.532 CPU ms/frame with 78.1% receiving appended maintenance. Sending a partially resolved prefix would change resource and synchronization decisions. Retain the recording barrier until its obligations are resolved. No hardware or gameplay jobs are running.

### 2026-12-16 • 00:02 UTC • mesh experiments

The first negative test incorrectly expected a branch even in its no-export example. Split this case out and add an explicit missing-count case. Keep `mesh-abi-01.log`. The next batch `mesh-abi-02.log` passed 13 CPU tests and the five source pairs in both masked and unmasked forms. Adaptive indexing now covered nine of ten ordinary stages. Exact-count final index emission changed all three mesh programs. Schedule-only and combined forms passed SDK validation too. Estimated peak live values changed from 141 to 128 for 4d13, 71 to 71 for b7a8 and 168 to 160 for adc5. The middle one retained its existing schedule. Do not infer physical registers, occupancy or GPU execution cost from these counts.

Next decision: compare an independent DXC `ms_6_6 -O3` program with original and merged mesh emitters on identical hardware in one short offscreen check. Use 12 cases covering zero, partial, full and clamped counts, alternating, missing and overlapping exports. Require every sample of each result to match an independent top-left edge calculation. Stop for any difference. No timing and no gameplay.

### 00:09 UTC • coordinated offline decision

The synthetic mesh reference check in `mesh-device-01.log` passed. DXC native, original and single-write variants matched the independent top-left raster model across 12 cases each, 18,432 pixels and 73,728 float channels in total. Synthetic coverage only. The frozen pipeline catalog has 9,050 recorded pairings, 6,166 mesh sources and 50 reduced cached output signatures. Five keys were unavailable. Four selected pairings produced 32 mandatory relinks and 128 successful module validations across two masks and four binding mixtures (`link-mixed-01.log`). The integrated replay selection passed 95 CPU checks, one ignored (`plan-integration-04.log`).

Check a separate risk before admitting streaming to the integrated trial. Native command lists must remain valid through an appended barrier and a later reset even when the worker wins the claim. A single short offscreen recording test exercises D3D12 list reuse and verifies that the final list stays pending for the submitter. Reject streaming if the accounting or API calls fail. This check cannot establish GPU execution or performance. No game runs planned for this step.

### 00:19 UTC • guarded compiler and queue work

The native recording check passed all five list groups in `stream-device-01.log`. No work was submitted to a queue. Only the CPU tests forced both claim outcomes. The base and replay+diagnostics builds passed `cargo check` in `features-01.log`. Local commits f21e9d1, 0e6d738, 306c6f8 and 03d3d25 preserve the [stage policies](windows-indexed-srvs.md), [streamed close](windows-stream-close.md), [mesh export](windows-mesh-indices.md), [scheduling](windows-shader-work.md) and comparison fixtures.

Early mesh allocation at e124a48 passed the [isolated comparisons](windows-mesh-counts.md). The pass moved allocation past 4,025 static instructions on 4d13 and 652 or 691 on b7a8. It preserved estimated peak live counts, and declined adc5 because of a bypass return. Both vertex controls stayed byte-identical. Four focused tests, source coverage and ten original/candidate mask combinations passed in `mesh-early-02.log`. Estimated liveness and placement do not predict physical hardware cost.

Instead of repeatedly reloading the scene to compare grading, build a private same-list control and trial from the actual draw. Preserve the original root, PSO, texture and title draw. Require GPU table confirmation, a meaningful change from the seed target and bitwise agreement between the repeated original and the title draw. This can detect an incorrect direct-CBV variant under identical inputs. It cannot replace independent capture, held-out gameplay, visual, controller or stability tests. The first integrated compile (`plan-integration-05.log`) failed on a Rust 2024 reference pattern in a test. Review also exposed a pending-barrier hazard in the earlier inventory. Flush before any probe commands.

Next, check the paired draw and shared staging implementations in the integrated suite. Verify bound shader eligibility and command-state restoration before the next coordinated hardware decision. Keep simultaneous profiling out of all score arms. No gameplay session has started since the change in test cadence. All five acceptance conditions remain unverified.

### 00:21 UTC • paired draw decision

Use a single short offscreen check before allowing the diagnostic into a live session. The private target must receive identical seed data before each draw and the original list must recover its signature, its constants, its pipeline and its bound render target. A scissored 19×13 test compares five GPU images to a CPU calculation. Change the red CBV deliberately in one trial. Require the original image to remain untouched until the real draw, a changed private image only for the deliberate substitution, and exact border preservation. No title code, benchmarks or gameplay. Any difference or API failure blocks the diagnostic.

### 00:28 UTC • integration and next hardware decision

[The grading diagnostic](../scripts/native/fullscreen/README.md) at 7568bd6 passed all 1,235 synthetic pixels, including the deliberately changed input and the original after restoration (`grade-device-01.log`). CPU suite `plan-integration-06.log` passed 117. The subsequent review added the existing AMD compiler guard and the expanded `plan-integration-07.log` selection passed 180. Also compare the exact CPU words placed for the pixel stage before issuing the trial, then independently verify the live table readback. A successful same-list comparison covers just that draw, including any scissor.

The complete requested compiler combination (dense rows, adaptive SRVs, final indices, scheduling and early counts) passed both mask modes of five real source pairs, with unchanged binding metadata versus the adaptive-only arm. It also passed all 32 mandatory mixed-layout relinks. See `mesh-stack-01.log`. The [mesh evidence](windows-mesh-indices.md) remains structural. The active 7c64 replacement was outside these source checks.

[Shared staging](windows-staging-regions.md) at 755a421 passed the 14 new CPU cases in the combined suite. The synthetic ten-owner scenario fell from 416 to 192 MiB, while two alternating producers increased from 32 to 64 MiB. The integration changes only the eight heap shards. Require coverage and check actual mapped offsets, submission lifetime and completed reuse before considering live tests. One offscreen correctness exercise fills 16 regions on eight owners and compares every byte after two GPU copies with changed contents and reassigned owners. Refuse any early reuse or difference. No timing. Leave staging independent of packed coalescing.

### 00:31 UTC • release freeze

The two sequential hardware passes matched 33,553,792 bytes in total with the same private backing, with reuse prohibited before completion (`stage-device-01.log`). The staged constant guard at e933585 and combined fixture at 0b0ff9f passed the replay selection (`plan-integration-08.log`, 181 passed, four ignored). Mouse activity is now counted between metered scripted anchors at 701178e. Thirteen motion and script cases passed in `route-guard-01.log`. The [compiler auditor](windows-variants.md) is 6022983. All 225 Python checks passed with the independent fullscreen parser enabled (`python-integrated-04.log`). No new score or whole-game fidelity evidence.

Prepare one private release build from this clean snapshot on `codex/native-efficiency`. Run `$HOME\PuffinLab\build_variant.ps1` with name `render01` and the existing isolated SDK script. Store the exact revision, archive digest, build identity, log, binary and dependency hashes under `$HOME\PuffinLab\variants\render01`. The ordinary control and the five-switch compiler arm will use the same new executable. Keep runtime experiments independent. The private runner is `$HOME\PuffinLab\run_variants.py`. No automatic launch on build completion.

The first decision is whether the linked driver pipelines and the private grading probe can execute faithfully under the new runtime. Preflight representative archived driver PSOs and inspect refusals before any counterbalanced gameplay campaign. Plan compatible one-time captures at a warm scene separately from scores. Preserve the untrained seed and use fresh cache, data and binding copies. Check the actual 4K primary window, graphics and input guards each time. A score comparison with Puffin serves only as a regression control. Independently optimized equivalent native work remains essential.

### 00:41 UTC • archived driver and memory decisions

The private release in `$HOME\PuffinLab\variants\render01` is frozen at 0a3c679edadd2d1096283233814c8e4defd24ee8. SHA-256 of its stage executable is `F3C5A0CE3A80351CA55360395CABE92D843CC5E714E6E63C2D05803534C52019`. Build and dependency hashes are in build.json. Its dedicated cache-discovery was copied from the seed without warm manifests. No game started. Do not run the grading comparison from this build.

The new ignored Windows `archived_graphics_driver` test uses the seed pipelines directory directly for input and copies the flight pack next to the private test executable. Select the five stats01 and four link pairs with `LARP_TEST_GRAPHICS_PAIRS` in separate processes with render01 plan A and B and the pinned twin requested. Both accepted all 19 actual graphics states with no lean or fallback stages. A had no indexed stages and B had 29. Both tests **failed** the separate grading requirement with zero twins (`tests/archived-driver-01`). Targeted diagnostics in 02 found the expected original pixel digest and eligible state. The vertex stage reports possible writes. Preserve the refusal unless the actual emitted programs are independently shown to be free of observable side effects. Fold any proven correction into the next substantial build before unscored capture. Driver acceptance is separate from output equivalence and timing.

The [archived memory audit](windows-footprint.md) and [packed record analysis](windows-packed-records.md) prioritize lifetime-aware storage release and per-lane packed-index simplification. The latter can expose contiguous records to the existing vector load optimizer. Require strict loop bounds, unchanged raw load semantics, SDK validation, direct driver creation and an independent reference. No subsequent gameplay batch is warranted for a new counter alone.

### 00:51 UTC • packed indices and grading preflight

Archived 4d13 mesh bytecode in `$HOME\PuffinLab\tests\packed-01` through 03 **failed** the independent residual instruction comparison. An extra general optimization pass changed one unrelated floating multiply-add. Reject these results for promotion. Replacement propagation now follows only the derived integer instructions. 04 is the isolated case and 05 uses the five other compiler switches. Both match all 60 field positions and reduce those read sites to 26. Whole-stage calls change from 204 to 170 and 203 to 169 respectively. Normalized remaining instructions and operands agree. Estimated peak live values remain at 144 and 131 respectively. Preserve the skipped paths and validate actual outputs. Nineteen related cases passed in `packed-cpu-03.log`.

The [verified vertex gate](windows-grade-eligibility.md) at df29c73 addresses the previous refusal. Both Windows processes in `tests/archived-driver-batch02` passed the complete 19-state check including one grading twin each with no fallback. Arm B also selected bounded direct strides and packed indices in addition to the five-switch plan. Preserve the render01 release unchanged. No in-game grading or timing evidence yet.

The [texture-read policy](windows-idle-reads.md) at a339765 passed 13 focused checks including the manifest. Shader source compression was rejected at only 13.50 MiB gross potential savings. The independent [packed record reference](../scripts/native/packed/README.md) passed a synthetic D3D12 correctness comparison with an independent CPU oracle. Next use its unchanged 25 cases with compiler-generated kernels instead of HLSL, retaining short and null descriptors, adversarial biases, inactive lanes, early exits and sentinels. Require every output bit and a deliberate substitution detection. The SDK validated the generated versions at 24 and 11 static load sites with 27 DWORDs each (`packed/compiler-01.log`). No frame-time inference.

### 00:53 UTC • next combined decision

The revised compiler at 985c038, independent replay and audit at dd42644, and scoring treatment checks at b1ffeb5 passed the focused gates. Both compiler kernels matched 13,107,200 CPU-oracle words apiece with a detected negative control (`packed/gpu-01/gpu.log`). The final static audit of 04 and 05 is in `tests/packed-audit-final-01.json`. The Python suite passed 240 tests in `tests/python-integrated-05.log`. No estimate of dynamic speed, actual memory release or whole-game fidelity follows.

Prepare an isolated release in `$HOME\PuffinLab\variants\render02` via the private build_variant.ps1. Preserve render01 and its independent unlaunched cache. Use a fresh copy for render02. Keep the seven compiler switches in plan B out of the first unscored diagnostic. The grading probe requires the new build. This next session is the first integrated test of the reusable plans, packed heap transfers, retirement of staging regions, overlapped list close and the validated grading probe. The diagnostic will distinguish whether recorded work can be reused under real dependencies, whether actual lifetime overlap permits smaller storage, and whether the color pass is bit-identical on the same current inputs. Its copy, stream, object delta, card timing and GPM records are private inputs for independent replay. Exposure to idle-read trimming is diagnostic only. No scorer, root-packet capture or timing claims from this process.

Require a verified stage and private inputs, 4K primary, fixed resolution and features, no competing build or profiler, real foreground and input guards. Stop after one diagnostic. Reject compromised runs and investigate any refusal, missing reports or discrepancy offline before considering another live session. No immediate repeat. The next engineering action after capture is the independent stream ownership and copy placement replay, followed by classification of binding and queue misses. The native references and full acceptance tests remain outstanding.

### 00:59 UTC • render02 launch record

Clean source `76a5e20c61e2aec725b44eb70d249bd0ada5f45e` built in 5m28s. Under `$HOME\PuffinLab`, `build_variant02.ps1` preserves the seven-switch score plan. The render02 executable has SHA-256 `A2EC3BB1438EA1C55B9D7A7E0EB41B9FEECFE17915E3E1C1D3FD8A0BC13F6C67`. All dependency digests match render01. A dedicated copy of the seed excludes warm manifests. `run_discovery02.py` passed five synthetic checks and `variants/render02/preflight-01.log` confirms the isolated stage, settings, save and history, 3840×2160 primary, memory and no conflicts.

Schedule exactly one unscored `--launch Discovery01` around 01:00 UTC with the documented runtime diagnostic and `LARP_IDLE_READ_TRIM=1`. The private output is `runs/Discovery01`. On interruption inspect its launcher, exit, guard and telemetry inventory before taking any action. Do not relaunch it. Use `review_discovery02.py Discovery01` after closure. It checks immutable evidence and separately verifies grade, canonical copy digest, and the stream trace under `variants/render02/Discovery01-analysis`. Preserve all failed gates. A private run with `INVALID.txt` cannot count for speed or fidelity.

### 01:10 UTC • Discovery01 invalid, no gameplay

The single 4K diagnostic ran at 01:00–01:02 UTC with the new release and preserved profile. I stopped it using the isolated runner's stop marker. The child closed with status 0 and zero camera markers. Keep `runs/Discovery01/INVALID.txt`, `stop`, and the SHA-256 receipt for 37 files (`80e29390c4c4b256ddbab1f7f187145b6f6e93f65da4cf7581beefbdd27c4bf2`). The capture at 3530 contained only one copy per frame during startup. No grade was recorded. The last report still showed 86,752 outstanding pipelines. The private post-run check validated a matching canonical copy digest and parsed 387 stream checkpoints at startup. Exclude the entire run from gameplay, route coverage, visual and native comparisons. No mouse or focus problem prompted my stop. The operator is remote and no manual actions are required.

The initial assumption that a copied seed would warm a changed compiler was wrong. Preserve compiler-specific cache keys and history integrity. Build an offline Windows command to prepare actual recorded pipeline states, including replacement and quad variants in each configuration, and check the resulting manifest for genuine cache coverage. Never rebrand old keyed shaders as current. Validate independently with a fresh process before considering another game trial. History regeneration adds startup, CPU and storage costs that must remain visible.

The fix at f396ef3 accepts `LARP_FULLSCREEN_AFTER=pan+120` and `LARP_COPY_REPLAY_AFTER=pan+300`. Only a nonzero right-stick action timed from on-foot or driver layout with metered presents can publish the first queue anchor. Both probes remain dormant during an arbitrarily long menu. Preserve the separation of queue and interval clocks. For a future diagnostic require the actual logged anchor and first pan, resolve both absolute queue positions via `translation_runtime_report.pan_windows`, enforce the original sample lengths, ordering and integrity checks and retain the first-pan cutoff. Never reuse the old absolute trigger runner. GPU tests passed 15, one ignored, HLE passed one (`tests/capture-anchor-01.log`). Python suite passed 256 cases in `tests/python-integrated-06.log`.

### 01:10 UTC • descriptor lookup experiment

At db2aa83 `LARP_TABLE_FORWARD=1` reuses nearby immutable scalar t252 extracts when the existing operand dominates the later read. Six cases cover exclusions, idempotence and register pressure. The first pressure fixture failed to raise live pressure because removal also freed a base operand. An independent use now keeps it live and tests exact rollback. The final 33 selected shader checks passed with seven ignored in `shader-integration-09.log`. This includes source completeness after adding both packed and table modules to the compiler fingerprint. Earlier render02 used neither experimental module for Discovery01. Its partial cache is not a seed for new compiler work.

Generate the 4d13 and adc5 pairs with `archived_packed_records` in two fresh processes. Use render02 plan B, let the test produce both packed settings and add the table switch to the second process. Run `scripts/translation_table_audit.py` on the folders. For `tests/forward-control01` and `forward-trial01`, the default packed comparison kept every residual instruction and control edge. Table load sites fell from 43 to 40 and from 51 to 45. Total raw sites fell from 169 to 166 and 358 to 352. The independent post-scheduling peak estimates were unchanged at 131 and 159. The pre-scheduling estimate uses a different definition. Keep all three passes opt-in. This is a static compiler result without measured throughput or hardware register counts.

### 01:29 UTC • queue and pipeline replay

Changes f9b9ed6, e1c8cde and dc4156c cover the [startup audit](windows-discovery-startup.md), [offline preparation](windows-prepare-history.md) and [graphics prefix timing](windows-queue-supply.md). The isolated `readiness-history-03.log` includes 88 GPU library and one CLI test passing with three hardware or input-dependent tests ignored. The synthetic prefix reader passed nine tests. Queue timing remains an opt-in retrospective observation with no send-order change. No new gameplay or score.

The private `history_smoke.py cold01` used the debug replay executable, render02 plan B plus table forwarding, two workers and a limit of five, with four copied ledgers and empty shader and blob directories. All 90,550 jobs were enumerated. One compute, one vertex, one mesh and both quad classes succeeded on the RTX 5070 Ti. Eleven shader misses and five blob writes, no fallback or replacements. A fresh process in `history_check.py cold02` on copies had eleven hits, five accepted blobs and no writes. The wrapper incorrectly inventoried the second cache before copying four ledgers and its final assertion failed. Independent SHA-256 comparison of the completed trees found 20 files each and no differences. The sorted comparison receipt in `tests/cold02/independent-comparison.txt` has SHA-256 `c0bfb2b18d22eb8f34f13bf027e4d3288a1dc9d225203510cfd2d0c961d72e90`. Both children exited zero with zero manifests as required for limited mode. This development binary predated the separate compute blob receipt. It does not verify the new auditor, full cache, manifest reload, replacement coverage, release profile or speed.

### 01:29 UTC • next architecture decisions

Preserve the reduced testing cadence. No game is running. Compare shared mesh preamble lowering against the exact archived stack and require independent residual, lane, export and synchronization validation. Investigate promoted table work remaining on bundle hits. For memory, try shared 64 KiB-aligned stream placement with no change to resource lifetime, 4 KiB resources, render targets or dedicated thresholds. The Discovery01 stream is a startup-only allocator fixture, invalid as gameplay. Test churn and order dependence separately. A subsequent full history preparation needs a frozen compiler, private initial cache, independent preflight and readback, and exact runtime environment agreement before planning a new diagnostic.

### 01:42 UTC • grouped preflight

The first integrated suite `tests/architecture-01.log` passed 109 GPU, six shader and one CLI tests. Three unrelated gated checks were ignored. The 289 Python checks in `tests/python-integrated-07.log` include allocator WARP cases and the local fullscreen helper. Before staging a release, use the same GPU test binary with two private processes and the earlier nine-pair selection in `archived-driver-batch03`. Compare the empty compiler arm with the nine-switch candidate. This checks real driver acceptance, indexed stage coverage, fallbacks and the grading probe with shared calculations and forwarded table loads. Reject the combination on refusal, missing coverage or unexpected fallback. No timing or draw result follows from PSO creation.

### 01:46 UTC • render03 freeze and decisions

* GPU work still leads the measured frame budget. The [group-shared calculations](windows-mesh-shared-prefix.md) passed six independent listing comparisons in `tests/mesh-sharedcontrol01` and `mesh-sharedtrial01`. The first folder setup failed before translation due to name interpolation. No existing data were overwritten. The first audit rejected an arithmetic shift until the exact operation was handled. The corrected reader and mutations passed. CPU interpretation of b7a8 matched 51,198 ordered exports on 32 synthetic groups, with a separate position and triangle oracle. These results omit driver arithmetic and timing. The hardware follow-on is an offscreen coverage test with unchanged real DXIL.
* `tests/archived-driver-batch03` accepted 19/19 states and all nine pairs per arm, with one grading twin and zero fallback stages on each. Arm B indexed 29 stages. Ordinary and diagnostics plus replay configurations passed `cargo check --locked -p larp` and `--features diagnostics,replay`. [Promoted view reuse](windows-promoted-program.md) targets about 129,800 outcomes per frame in C02. Its source identity and current-use guards remain mandatory.
* [WARP placement](windows-stream-replay.md) matched the measured startup control at all 387 checkpoints. The first C++ build failed on a Windows macro. The first survivor fixture used an impossible epoch and the reader refused it. Corrected tests and receipts for all four layouts are in `tests/placements-04`. Every alternate layout reduced startup peak capacity from 320 to 256 MiB but lost on at least one stress case. Leave the control in place during the next full lifetime capture. No native memory or gameplay claim.
* Freeze one new replay release using `build_variant03.ps1 -Name render03 -SdkEnvironment $work\env.ps1` on the next clean revision. Control has no shader switches. Candidate adds table forwarding and shared mesh preambles to render02 B. Keep all treatments opt-in. The major grouped change is the runtime binding, heap upload and recording architecture plus [verified offline preparation](windows-prepare-history.md) and anchored capture. Rebuilding is necessary because the compiler sources, identity checks and CLI have changed. No other release is planned until the cache and runtime decision.
* Check `variants/render03/build.json` and the plan. Run one limited control preparation with two workers on an independent full copy and verify its receipt. Only if that succeeds, prepare a separate full control with a bounded worker count. Confirm both independent readback and identical manifest inputs before a single unscored combined diagnostic. If interrupted, inspect `variants/render03/prepare-*/`, `cache-*` and live child state before taking any action. Keep the old Discovery01 invalid. No game is active. The original five acceptance gates remain open.

### 01:54 UTC • full private preparation initiated

The release at bfe75e45501ea1139d889620101aa1ccf203221d built in 5m22s, build ID `bfe75e45501e-lab-20261216014615`. Stage executable SHA-256 `6f3c5dd9efb11b62f633ec2c5628fce84fcf4ccd4683ca9c05c2786a7de740ee`, inventory digest `bbe9767a85368ac89cf6a126f5e9563f0ffa34d413dee6f25a56cfc66266e765`. The frozen compiler profile matched the intended runtime identity under the independent reader. The private tool `prepare_control03.py render03 smoke --jobs 2 --execute` completed. All five accepted existing blobs, all 11 new shader entries verified, zero replacements and fallbacks, no launchable manifest. Receipt SHA-256 `94f0a65f5f1dd47c57c50964f22eb9e1727bcda984aa1ccbdfb895baeed0af8d`.

Run `prepare_control03.py render03 full --jobs 4 --execute` once in the private lab venv with `-IB` from this checkout. Preserve any partial cache or quarantine. Check `variants/render03/prepare-full-control` and process status before proceeding. Require complete accepted-job, publication, identity, unique shader store, and driver mapping receipts. The unscored `run_discovery03.py` requires those files and verifies again before a possible launch. Only the runtime treatment is planned. Keep all three streamed placement policies and the candidate compiler off. A runtime warm resume still needs exact 27-sampler, wave32, adapter, manifest and cold-counter evidence because Streamline is initialized only in the game path. No gameplay yet.

### 02:08 UTC • coordinated offscreen decision

The private four-worker preparation is still running, 84,992 of 90,550 jobs reported. Do not compete with that process. Two independent correctness checks are ready once preparation and readback exit. Use the x64 SDK environment in `$work\env.ps1`, lab Python and a new directory under `$HOME\PuffinLab\tests` for each attempt.

* [Mesh-grid](../scripts/native/mesh-grid/README.md) uses the actual b7a8 packed control and shared prefix DXIL with synthetic inputs and a counting pixel stage. Require the CPU oracle, input SHA-256 `9a36eee03458daaf94108b4cd50de8c69be9245b533aad2fba4d3fd22cd20aea`, all coverage bytes and hardware counts. A failure challenges the compiler treatment. Success still leaves the original pixel stage, other attributes, and performance open.
* [Reconstruction guide comparison](../scripts/native/reconstruction/GUIDES.md) asks whether the bit-level guide contract permits paired evaluations, changed dispatch shape and factored BRDF arithmetic. The seed 517 flags 15 camera 1 pack in `tests/guide-fixtures/half.bin` was independently regenerated, file SHA-256 `49304b69a5db8ec12933ed3d65a31035377c833e196d7febb9c95e21b5380938`. Nine Python checks passed after correcting a roundoff bug in the test for exact integer mapping. Require all bytes and inspect CPU oracle outliers before choosing any variants for future timing. No NGX execution, complete scene or timing claim.
* Keep both workloads offscreen, run sequentially with no game. The [reconstruction plan](windows-reconstruction-reference.md) includes state and lifetime proof for a separate real temporal capture in a future release. The active render03 runtime treatment has neither compiler change. Its only intended gameplay process still depends on the verified cache, separate preflight and display controls.
* A new investigation targets the interstage interface itself. The ordinary Windows pipeline preserves the individual translation signatures even when the consumer ignores part of a mesh export. Compare the producer and consumer signatures and actual operand uses for 4d13, b7a8 and adc5. Preserve system values and root metadata. Require SDK, real pair and output evidence before adoption.

### 02:12 UTC • render03 cache accepted and one unscored combined diagnostic

At 02:09:27 the full preparation and independent readback passed. All 90,550 jobs used the driver cache, 2,682 compute, 87,868 graphics, zero fallbacks and shader store failures. There were 302 lean and 94 replacement stages. The independent census included 80,325 distinct blobs. Manifest SHA-256 `c4cc1715d1842dc75a44fc779e3bbab6a1fd7ffeb5018f70306ce3ec87a38cc8`, receipt SHA-256 `bac9d759c859957661095ca537523f3d3415b9d482dd217eb67cae9fc820c4ac`. Six private runner tests and read-only `run_discovery03.py --dry-run Discovery02` passed.

Mesh-grid attempt 01 hit MSVC C4324 on pointer-aligned pipeline stream records. Attempt 02 passed the CPU check but PSO creation returned E_INVALIDARG. Attempt 03 added the declared unused t255 range with a null raw descriptor and explicit triangle topology, preserving every shader and input byte. The hardware matched all 1,048,576 coverage pixels and both sets of 1,802 primitives. No conclusion about the original shading or speed. In `tests/guide-01` all six native guide variants failed. Ordered arithmetic differed on 241 specular pixels and factored on 522. All differed on two surface pixels. Diffuse, hit and mask planes matched exactly. The control itself had 47 diffuse and 7 mask sample channels outside the initial CPU diagnostic bands. Investigate transfer quantization, rounding and emitted instructions before further tests. No timing.

Use one `run_discovery03.py --launch Discovery02` with the lab venv `-IB`. Hypotheses are that recurring frame programs avoid enough real repeated binding and dependency work to justify timing, and that localized object changes, idle reads, placement and contiguous ready queues expose larger architecture opportunities. Require exact warm startup and render checkpoints before pan. Capture grading at pan+120 and copies at pan+300 as independent workload inputs, plus GPM, prefix readiness, stream, staging, heap and lifetime evidence. The result can reject a runtime treatment, change which designs to implement, and determine which replays can proceed. It cannot score throughput. Same 4K monitor, 2560 × 1440 render, settings, script and hardware profile. Isolated control shaders only. Preserve failures and avoid automatic repetition. On interruption check `runs/Discovery02`, private process and exit state, then run `review_discovery03.py Discovery02` only after completion.

### 02:18 UTC • Discovery02 excluded, offline engineering continues

The unattended session on the 4K monitor used render03 control shaders. Window and input guards passed, the game loaded the exact 87,868-entry manifest, both reuse checkpoints reported zero cold counts and the runner observed all six markers and clean exit (0). **The combined diagnostic failed.** No grading inventory or refusal was logged, despite the replacement stage loading. `check_run` stopped at `capture_summary`. Leave `runs/Discovery02/INVALID.txt`, ledger and all 36 files intact. No route verdict, grading output, score or native comparison. No automatic replacement or other live process. Narrow the cause offline. The current probe filters by the literal direct draw (3,1,0,0) before comparing the actual pair. Counters alone cannot establish that exact opcode or its arguments. Add bounded pair diagnostics and restrict any twin to an exact supported invocation.

The separate private `review_discovery03.py Discovery02` verified unchanged files and recorded the missing grade in `variants/render03/Discovery02-analysis/status.json`. The independent Rust and Python copy readers agreed on 34,448 rows and 1,470 lists over 64 frames, BLAKE3 output `bfedd23f2a6a0e659ee8a7e24ed5e30930863d85838f5b6efa3bdb545e97fceb`. Use as an offline input only. No scored result follows from the single replay.

Full unsegmented stream SHA-256 `81b2e7f442e35210b4eb852545bfb15010473ec04f8cf794ec0df8b8bc423b4d` has 726 checkpoints, 47,712 successful placements and 18,119 releases. [Paired growth](../scripts/translation_stream_pairs.py) with a small first heap improved the earlier startup-only input 320 → 223.5 MiB after correcting mixed-size rounding (first attempt 250.94). The adversarial 15+7×16 MiB case loses 128 → 160. On the longer trace it cut peak by only 4.6875 MiB from 1,952 MiB and added 51.87 MiB on average relative to recorded capacity. It lost at 551 checkpoints and created 57 heaps versus 35 in the independent class model. Keep off. Compare the allocator itself on the same metadata with WARP. Investigate how to free the 538 MiB of holes in still-live blocks at the end. No extrapolation to hardware memory parity.

The [temporal admission](windows-reconstruction-reference.md) and setter recorder passed all 14 CPU tests in `tests/temporal-01.log`, still disconnected from runtime. The paired column linker has four passing unit tests plus source coverage and the expected reductions (0/1,024/2,048 bytes of declared group output for 4d13/b7a8/adc5) on all six SDK cases in `tests/columns-archive-01`. The first independent comparison refused adc5 on declaration and effect differences. Resolve before pipeline integration. All five acceptance criteria remain open.

## Priorities and next measurements

1. Attack work inside expensive mesh and pixel stages, preserving the [physical shader interface](windows-dense-user-data.md). Check real relinking, unpromoted fallback, replacement selection and the mixed binding path before a new game trial.
2. Go beyond per-command interpretation. C02 observed about 150,000 root attempts and 89,000 host setter calls per frame. Test indexed SRV tables and contiguous direct draws as candidates for shared root payloads. Preserve lifetimes, ordering, all fallbacks and the original shader interface where required. Gather prefix readiness without changing queue ordering. Seek improvements inside marked GPU work in parallel.
3. At the next substantial trial, gather compatible metadata for the 33 MB/frame heap stream and 24 MB/frame of object and GPU-writable uploads, streamed allocation lifetimes and root binding replay. Use the independent placement reference. Keep side effects and payload checks explicit.
4. Isolate high-cost GPU passes and capture the original grading interface. Require matching original replay and exact held-out output before any promotion. Keep the untrained pipeline seed intact.
5. Validate the integrated architecture on controlled and representative gameplay with independent reference workloads. Separate diagnostic probes and score runs. All five native comparisons remain open.
