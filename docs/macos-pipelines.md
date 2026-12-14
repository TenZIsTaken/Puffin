# Shader compilation and pipeline prediction on the 16 GiB M6

> These measurements come from the VODKA 0.7.1 Mac development build, before the port to Puffin 0.7.3. Commands below use Puffin’s runner. See the [Mac guide](macos.md) for the current build and profile layout.

14 December 2026. The tests used macOS 27.0.1, Rosetta, MetalSharp Wine 15.0, D3DMetal 4.0b4 with MTL4 off, the Series S profile, native 1280×720 at 1/1 and a 30 FPS cap. The graphics budget remained 7,168 MiB and the stream target remained 2,304 MiB. The test title and all derived files stayed on the test Mac. No game content is needed to run the synthetic tests.

![Historical base pipeline hits by budget and elapsed offline preparation time](macos-pipelines.svg)

## Where the delay occurs

The title describes many permutations well before the world opens. The starting profile had 88,572 creations, 19,110 shader containers and 2,723 recorded graphics requests including 364 mask variants. Replaying all creations would discard the previous memory work. The lazy path loads compute pipelines, actual graphics history and a bounded group of predictions. It resolves bytecode only for the selected creations.

There are three distinct cache layers.

1. VODKA translates console shader containers to DXIL. Disk hits still involve reading, validation and binding setup.
2. The PSO combines those programs with graphics state, a root signature, mesh linkage and sometimes a quad mask. On the initial warm launch the translator had 6,033 cache hits and zero misses, but the host returned zero serializable blobs for 5,729 PSOs. A DXIL hit alone cannot rule out a driver compile.
3. D3DMetal retains its own cache. The launcher keeps offline and gameplay executable names, device settings and replacement selection aligned. It leaves the driver cache in place. A new VODKA history cannot simulate a cold Metal driver.

With deferred command lists the previous first demand could arrive only when replay was about to encode the draw. Several translator threads could wait for one PSO. The diagnostic counters include overlapping waits, so this report separates frame intervals, first-caller waits and time inside host creation calls. A slow frame can include GPU, streaming and CPU work alongside a wait. Its duration sets no reliable estimate for the savings from removing that wait.

## What changed

- The loading screen uses observed fractions for the vertex or mesh producer, producer plus state, pixel shader, shader pair across passes and graphics state. These supplement the existing name, family and variation hints. Related stages can nominate depth-only creations. Ranking never substitutes a different shader or graphics state. Exact requests retain priority. A draw can use the original base temporarily for a non-lasting mask under the existing policy, so the new ranking gives more slots to blocking base PSOs.
- During command recording the first qualifying draw, dispatch or potentially active indirect command after a binding or mask change can queue a PSO. This path requires an existing pool, uses try-locks and never invokes the synchronous fallback. Actual replay owns draw history, claims and the normal wait. A hint can keep a warm result that would otherwise be released.
- After bulk render-phase construction a second path addresses genuinely late creations. It limits speculation to 64 accepted hints, checks for fewer than two outstanding jobs and requires at least 1 GiB of reported physical and commit headroom. Real requests bypass this optional gate. Neither path changes shader code, target formats, texture policies or which draws are required.
- The Mac loader uses the driver blob index to avoid failed Wine file opens on negative lookups. Positive hits still require validation. DXIL shedding no longer walks the entire cache on each intermediate listing drain. Startup and phase fences still release verified copies.
- Offline preparation builds exact predicted graphics pipelines in batches of 64 with up to four workers. A private index locates the required shader bytes and validates full hashes on reread. It drops each returned PSO immediately and retires batch translations after joining workers. A 2 GiB headroom floor can stop new work. The command cannot force the driver to persist anything. It does not update play history.

## Prediction coverage

The private chronological test used six disjoint intervals of new requests, 447 bases and 121 masks. It trained on the draw prefix and restricted PSO creation records to the count at each boundary. A mask only enters training if its variant key appears in that prefix. The title can first create an item later in play, so perfect recall is impossible. Entries are counted once, regardless of how expensive or frequent they are.

| Prior draw records | End | Catalog records | New base / mask | Previous hits at 320 | Revised hits at 320 |
|---:|---:|---:|---:|---:|---:|
| 1,999 | 2,351 | 88,521 | 263 / 89 | 23 / 20 | 26 / 11 |
| 2,351 | 2,424 | 88,531 | 55 / 18 | 6 / 5 | 8 / 5 |
| 2,580 | 2,672 | 88,545 | 85 / 7 | 8 / 3 | 12 / 2 |
| 2,672 | 2,692 | 88,570 | 17 / 3 | 2 / 0 | 2 / 0 |
| 2,692 | 2,711 | 88,570 | 18 / 1 | 0 / 1 | 1 / 1 |
| 2,711 | 2,723 | 88,571 | 9 / 3 | 0 / 0 | 1 / 0 |
| **Total** | | | **447 / 121** | **39 / 29** | **50 / 19** |

With both ranking methods restricted to their first 256 base guesses, hits rose from 39 to 46. Moving another 32 seats to base guesses raised that to 50. Total coverage including masks increased only from 68 to 69. At 512 slots the new model hit 68 bases and 23 masks. The 2,048 and 8,192 budgets reached 128 and 272 bases respectively. Giving extra weight to neighbors of previously drawn records in creation order produced 48 base hits at 320 and 141 at 2,048. The shipping ranking keeps the same order at every budget. These are retrospective results with repeated exposure to the same title. They measure predicted identities, without weighting by compile time.

## Driver reuse

Two consecutive launches of `prepare-pipelines --limit 2048 --pipeline-prefix 1999 193 88521` on the same Mac gave the following results. The first launch already had warm entries. Neither the shader cache nor the Metal cache was cleared.

| Metric | First pass | Repeat |
|---|---:|---:|
| Exact PSOs built, including masks | 2,048 | 2,048 |
| Mask variants | 204 | 204 |
| Shader translation hits / misses | 2,579 / 1,155 | 3,734 / 0 |
| Elapsed preparation time | 50.8 s | 6.1 s |
| Cumulative host creation calls | 127.379 s | 0.909 s |
| Cumulative shader translation path | 39.807 s | 3.636 s |
| Serialized driver blobs returned | 0 | 0 |

The repeat completed 8.3 times as fast. The wall clock includes reading the catalog and ranking but excludes launcher setup. The worker sums overlap. Translation time includes validation and cache loading. The repeat is evidence for this device and driver combination. Reuse after an OS, driver, translator or shader-setting change remains uncertain.

The larger check used the full local history and `--limit 8192`. All 8,192 selections succeeded, including 421 masked variants. Both draw history files matched their pre-pass SHA-256 digests afterward. The first pass had 9,091 shader hits and 4,983 misses, took 158.4 s and peaked at 4,312 MiB of process footprint in the sampler. A repeat took 12.2 s, with 14,074 hits and zero misses. Cumulative host creation time fell from 438.151 s to 2.736 s. The 64-item batch limits temporary shader ownership. Shared root signatures and driver allocations can persist until the command exits. The driver cache on disk grew from roughly 1.0 to 1.5 GiB across the investigation.

## Fixed-save driving trials

Each session used the same reference save, launch settings, timed inputs and a private working profile discarded on exit. The warm starting baseline, before these edits, used the full available history. Over 60 seconds it averaged 17.60 FPS with p99 126.6 ms and a 226.6 ms maximum. All 21 intervals above 100 ms had 10 ms or less of pipeline wait. That baseline had very little new pipeline work.

To exercise misses, the runner replayed exactly 1,999 draws, 193 mask records and 88,521 creations from an earlier point in that same history for the following four trials. Each temporary pipeline directory was discarded. The shared DXIL and Metal caches continued to learn. The chronological order was revised, control, offline preparation, control, revised. A control uses the earlier ranking and no recording or late hints, on the instrumented build. All runs used the negative blob lookup and intermediate DXIL shedding changes. The last revised run also covered indirect commands with a nonzero upper bound.

The two control sessions lost the driving layout before 60 seconds, so the common comparison is the first 40 uninterrupted seconds after driver entry. Each row contains 39 streaming speed samples. No screenshots were taken during these timed runs. A slow interval is over 100 ms. The PSO subset also had over 10 ms of aggregate worker wait.

| Run | FPS | p99 / max ms | Slow / PSO | PSO worker ms | Predicted hits | Draws/frame | Camera distance | Peak streaming speed | Mean footprint MiB |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Revised, direct hints | 17.82 | 98.1 / 145.9 | 6 / 2 | 811 | 16 | 6,319 | 186 | 16.9 | 14,200 |
| Control | 18.14 | 115.5 / 385.2 | 17 / 4 | 1,494 | 12 | 6,893 | 141 | 24.5 | 14,303 |
| Control after preparation | 17.85 | 110.9 / 316.3 | 15 / 4 | 1,887 | 11 | 6,782 | 238 | 16.9 | 14,246 |
| Revised after preparation | 17.91 | 111.6 / 224.6 | 9 / 1 | 767 | 13 | 7,447 | 109 | 16.2 | 14,258 |

The two revised windows totaled 3 PSO-associated slow intervals versus 8 in the controls. Cumulative worker wait fell from 3,382 to 1,579 ms. This is observational. Traffic, vehicle contacts and routes diverged, and the revised runs included less movement. The 45 base PSOs with a measured first use in all four runs tell a more cautious story. First-caller waits summed to 354, 376, 384 and 419 ms respectively. Matching only misses also excludes successful startup predictions. There is no demonstrated general FPS or per-PSO latency win.

In the two revised windows, five graphics PSOs prepared at post-load creation were ready for their first requests. The median leads were 69 and 58 ms. Recording provided a shorter lead, with 6 of 50 and 5 of 77 hinted first uses ready, including masks. The rest could still overlap part of a compile. In the first revised run a host call beyond the 40-second window lasted 671 ms while its recording hint had less than 1 ms of lead. The two revised 60-second maxima were 537 and 414 ms. Both sessions continued to swap. Treat a promise of hitch-free play as unsupported.

## Accelerating into a new area

![Title streaming speed and frame intervals on the road](macos-road.svg)

After the four trials I capped unconfirmed hints at 64 across both sources and tightened the deferred recording check for foreign COM objects. I then used the full gameplay history. On the first revised route, 1,064 intervals in 60 seconds averaged 17.76 FPS, p99 was 101.1 ms and 11 intervals exceeded 100 ms. The only one with more than 10 ms of pipeline wait lasted 700.5 ms. The title issued a new graphics state for a known shader pair. The creation hint gave 96.1 ms of lead against a 691.3 ms host call. The peak streaming speed was 19.2, mean footprint was 14,674 MiB and system swap increased by 2,398 MiB from launch.

The next steering adjustment became [drive-road.txt](../tools/macos/drive-road.txt). The first 60 seconds with this script reached 34.1 on the title's own streaming speed field. The title enabled its speed-dependent streaming policy at 28. These units are uncalibrated. The car covered only part of the window at speed. No timed runs used screen readback or cinematic mode. Separate route scouting with screen captures and cinematic controls is excluded from the performance figures.

| Last reported speed as a fraction of 28 | Frames | Seconds | Over 100 ms | Also over 10 ms of PSO wait |
|---|---:|---:|---:|---:|
| Below 5% | 677 | 28.42 | 2 | 0 |
| 5% to below 50% | 337 | 17.39 | 0 | 0 |
| 50% to below 100% | 138 | 9.91 | 5 | 2 |
| At least 100% | 74 | 4.11 | 0 | 0 |

The tool takes the last speed sample **before** the interval began. It leaves out cinematic samples, samples with the policy disabled and readings over 1.5 seconds old. This avoids classifying a stall by the speed measured after it. Speed is sampled roughly once a second. Two of the 1,228 frames had no qualifying sample. The mean was 20.49 FPS, with 5,073 draws per frame, p99 of 92.5 ms and a 1,284.2 ms maximum. Process footprint averaged 14,515 MiB and peaked at 14,829 MiB within the window. System swap use rose 2,072 MiB from launch, with 566 MiB in and 819 MiB out during the minute.

Two successive frames during acceleration accounted for both PSO-associated hitches. One took 272.5 ms. The 1,284.2 ms frame included a 914.8 ms mesh pipeline creation call and a 1,230.4 ms first-caller wait. The recording hint provided 0.28 ms of lead. Two workers waited, producing a 2,461 ms aggregate wait on that one frame. The high speed samples came just after this. The script continued past two minutes, but the second minute had little travel. Even at low speed there was another 590.9 ms frame with a creation hint just 46.6 ms ahead of demand.

## Predicting a state absent from the catalog

Of 52 two-stage graphics records added after the 88,521-record checkpoint, 50 reused a shader pair. For each such pair I looked at the other pairs that shared one of its existing states. Only ten of the 50 new states could be found as a second state of one of those other pairs. This compares raw records, so padding differences can also prevent a match. The most expensive case on the road added a further record. Its shader pair already existed with two target layouts. One of them matched the new record everywhere except the blend descriptor. The new descriptor used both pixel outputs for a single render target.

The experimental `prepare-pipelines --dual-source` command learns just this case. It requires at least four distinct mesh and pixel pairs with an unambiguous change between the same two states. Every byte after the leading blend subobject must agree. The candidate reuses an entire recorded target state and a recorded pair. It must be single-sample, depth-tested geometry with one blended color target. Pixel signatures must show two fully written float4 targets in the original container and translated bytecode. Pixel replacements are excluded. Existing PSOs are excluded by their full runtime key. The experiment issues host creations in a separate process. It cannot add a candidate to the game's creation or draw history and no draw can select one of its results.

Across the original six intervals, this rule predicted eight additional requests in the first interval, all within the first 329 of 677 candidates. It added zero matches in the next five intervals. For the road test the input ended at draw 2,746 and creation 88,573. One of the following five requests was predicted at rank 39 of 668. I isolated request 2,748, the one whose first caller waited 1,230.4 ms, and verified an exact match. Ordinary ranking had zero matches for that request even at 8,192 guesses. This is a retrospective check of a rule designed after seeing the hitch. An independent route is still needed to estimate future accuracy.

| Dual-source pass with the earlier history | First pass | Repeat |
|---|---:|---:|
| Host creations successful | 668/668 | 668/668 |
| Shader translation hits / misses | 817 / 450 | 1,267 / 0 |
| Preparation time | 52.9 s | 2.1 s |
| Cumulative host creation calls | 180.109 s | 0.395 s |

Both passes left SHA-256 digests of all four live catalogs unchanged. Driver and translation caches persisted. The initial drive had already compiled the expensive pipeline once. A repeat cannot isolate the contribution of offline warming to that identity.

## Road retests with the new preparation pass

I repeated the same save and road input twice after the two preparation passes. Both sessions used the exact pre-drive history in a temporary directory. Both had all 320 optional PSOs ready at startup. Each row covers the first 60 uninterrupted seconds. Driver cache state, traffic, camera displacement and scene complexity varied.

| Trial | Peak speed | Camera distance | Draws/frame | FPS | p99 / max ms | Slow / PSO | Worker wait ms | Swap growth MiB |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| First road run | 34.1 | 444 | 5,073 | 20.49 | 92.5 / 1,284.2 | 7 / 2 | 2,550 | 2,072 |
| Repeat 1 | 19.9 | 170 | 7,096 | 19.22 | 98.3 / 142.7 | 11 / 0 | 168 | 2,539 |
| Repeat 2 | 17.2 | 149 | 7,349 | 19.24 | 99.2 / 127.7 | 10 / 0 | 79 | 2,030 |

Neither repeat reached 28 or requested the same costly pipeline. The smaller maximum frame times do not establish a high-speed improvement. To bound the cost of that pipeline when warm, I ran the offline pass again with the identical prefix and a limit of 39. All 39 built, including the exact match at rank 39. Cumulative host creation time was 80 ms. No individual host call exceeded 5.72 ms, versus 914.8 ms for the original in-game call. The offline process has a different workload and more available memory.

There was one prospective hit. After both tests I compared each trace's newly requested base keys against the 668 dual-source selections prepared **before** the repeats. I excluded every base already in the live draw history. The first repeat had four new bases. The new creation at 26.2 seconds matched rank 84 and its first caller waited 47.3 ms. Ordinary ranking missed that key at every tested budget. Two mesh host calls overlapped in that frame, so their individual times cannot be attributed uniquely. Repeat 2 had one new base and no dual-source hit. These five samples are too few to estimate a hit rate. All 21 slow frames across these repeats fell below the substantial pipeline wait criterion.

## Running the tests

Use the same save and unmodified graphics settings. Close the game before a build or offline pass. For a normal session, play once so the title has populated both creation and draw history, close the game, then run the optional preparation command.

```sh
./start-macos.sh build
./start-macos.sh test
./start-macos.sh smoke
./start-macos.sh probe
/usr/bin/python3 -B tools/macos/test_runner.py
./start-macos.sh prepare-pipelines --limit 2048
./start-macos.sh prepare-pipelines --dual-source
```

The following examples use the counts from this test Mac. Use counts that exist in your local history. A chronological split contains the count of earlier draw records, the end of the evaluation interval and the number of creation records available at the start. The runner prints aggregate results only. The temporal order is first appearance in persistent history, with some uncertainty from concurrent requests.

```sh
./start-macos.sh test --prediction-splits 1999:2351:88521,2351:2424:88531,2580:2672:88545,2672:2692:88570,2692:2711:88570,2711:2723:88571
```

Use `--pipeline-prefix DRAWS MASKS CREATIONS` to replay an earlier prefix in a temporary pipeline directory. Choose counts from the same checkpoint. The shader source catalog remains available, but ranking can see only the requested creation prefix. Unlike an ordinary reference launch this discards the run's PSO history on exit. The optional offline command also accepts this flag. Neither mode erases driver data.

```sh
export PUFFIN_PROFILE_MEMORY=1 LARP_MACOS_QUICK_START=1 LARP_PSO_HINT_TRACE=1
LARP_MACOS_PRELOAD_RANK=0 LARP_MACOS_PSO_HINTS=0 LARP_MACOS_PSO_LATE=0 \
  ./start-macos.sh play --reference-save NAME --input-script tools/macos/drive.txt \
  --pipeline-prefix 1999 193 88521
./start-macos.sh play --reference-save NAME --input-script tools/macos/drive.txt \
  --pipeline-prefix 1999 193 88521
/usr/bin/python3 -B tools/macos/pipelines.py --seconds 40 CONTROL_LOG REVISED_LOG
/usr/bin/python3 -B tools/macos/memory.py --seconds 40 CONTROL_LOG REVISED_LOG
```

Use the same environment with the road script for the acceleration test. The two prefixes below require a local history that includes the same checkpoints. The first checks the road interval and isolates the longest stall. The other commands warm and play from the history preceding this drive.

```sh
./start-macos.sh test --prediction-splits 2746:2751:88573,2747:2748:88573
./start-macos.sh prepare-pipelines --dual-source --pipeline-prefix 2746 369 88573
./start-macos.sh play --reference-save NAME --input-script tools/macos/drive-road.txt \
  --pipeline-prefix 2746 369 88573
/usr/bin/python3 -B tools/macos/pipelines.py --seconds 60 ROAD_LOG
```

Keep the CSV beside its matching log. The tools reject incomplete and interrupted driving windows. Trace mode adds timing for first-use misses and hinted PSOs and records host creation calls lasting at least 1 ms during play. It adds overhead. Use it on both sides of a comparison. Remove the three exported variables after profiling. The default launcher performs no automatic offline pass. Set `LARP_MACOS_PRELOAD_EXTRA=0` to keep just exact replay at startup. Normal recording hints and post-load preparation can be controlled independently. Use `LARP_MACOS_PSO_LATE=0` to disable the latter or an integer up to 128 to adjust the lifetime limit. A shared cap of 64 unconfirmed hints limits extra PSOs from abandoned recordings and zero-count indirect draws. Real demand is never denied by this cap.

## Verification and next steps

The selected Windows tests under Wine reported 495 passes and nine ignored results across invocations. That sum includes the explicit historical test and can count overlapping filters. A separate app test checked the streaming-speed reader. The native core and shader suites passed 287 tests with seven ignored. All 30 Python runner tests passed. The stand-in title, D3D12 copy, fence, indirect reset and readback probes passed. The packed lighting probe matched all 256 sample pixels for each view configuration. A profile lock prevented an overlapping smoke check, which passed after the history reader exited.

Gameplay tests check entry into the world, driving, PSO readiness, frame pacing and memory behavior. They cannot establish pixel equivalence for every material, long-session stability or the absence of texture streaming faults. The existing temporary mask fallback and unsupported command warnings remain. On normal window close the title reports that it did not finish suspending before the deadline. The test launcher discards the working profiles on exit.

1. Keep the 320-slot startup limit. Extra predictions should first prove useful per byte retained. The optional preparation commands shift more work to a closed-game pass. They consume disk space and can lose their benefit when the driver evicts entries.
2. Increase road coverage with repeated, uninterrupted runs on new routes and record time actually spent above the streaming threshold. Traffic and collisions make identical timed input insufficient for a controlled high-speed comparison. Preserve the same reference save, warm-up conditions and graphics settings.
3. Record per-key compilation time and frequency locally. Weight the next preparation plan by the time a prediction can realistically save. Evaluate changes against future first uses, counting both missed stalls and wasted compilations. Expand the blend experiment only when the pass layout and shader outputs can be validated.
4. Profile slow frames with little PSO wait separately. Correlate storage completion, guest decompression, command submission, GPU fences, texture residency and page-ins on a common time axis. The swap counters cover the whole system. They do not identify which operation blocked a particular frame.
