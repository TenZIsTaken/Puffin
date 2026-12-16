# Comparing warmed graphics compiler variants

[translation_variants.py](../scripts/translation_variants.py) measures the effect of requested compiler settings in one Windows build on the 110-second route. Use [translation_pairs.py](../scripts/translation_pairs.py) for a runtime-only switch. Its same-cache check remains unchanged.

## Fix the plan first

Save a private JSON file with exactly two maps, `A` and `B`. An omitted switch must be absent from that process. For example, this isolates adaptive indexing on top of dense rows.

```json
{
  "A": {"LARP_DENSE_USER_DATA": "1"},
  "B": {"LARP_DENSE_USER_DATA": "1", "LARP_INDEXED_SRVS": "adaptive"}
}
```

The ordinary control is `{}`. Valid treatments are `LARP_DENSE_USER_DATA=1`, `LARP_INDEXED_SRVS=1` or `adaptive` with dense rows, `LARP_MESH_EARLY_COUNTS=1`, `LARP_MESH_FINAL_INDICES=1`, `LARP_MESH_SCHEDULE=1`, `LARP_BOUNDED_STRIDE_LOADS=1` and `LARP_PACKED_RECORDS=1`. A comparison with several changed settings measures their combined effect. Report modes, capture, profiling, GPM, other experiments and unknown switches are excluded. The private runner uses `LARP_MEM_LOG=1` throughout.

## Prepare two fixed caches

1. Keep one executable and runtime stage. Keep the same title, save tree, input, bindings, shader pack, settings, machine, GPU and driver. Use the established 4K foreground display with 2560×1440 output, 1712×960 DLSS Quality, Ray Reconstruction and real frames. Verify settings, strict pipeline waits, no competing builds or runs, and no external input before starting.
2. Start from copies of the same private seed. Preserve the original untrained seed separately. Give each arm a separate absolute cache path on the same storage. In each scratch cache start without old warm manifests. Warm the game with that arm's **final cache path**, identical score environment and compiler flags. Retain warmup output separately. The [manifest identity](../crates/larp-gpu/src/pipeline/manifest.rs) includes the blob directory, executable, compiler and host settings, post-processing, replacements, samplers, runtime modules and relevant environment. Copying a warmed folder to a new path changes its key. `LARP_WAIT_PIPELINES` is keyed. Per-run input, data and bindings paths are excluded, so their contents are checked separately. Shader preparation alone supplies no proof of a warm gameplay manifest.
3. Keep exactly one active `pipelines/blobs/warm-manifest-v2-*.bin` in each dedicated cache. Both configurations must cover the same sorted title pipeline keys. Start each score with identical `created-pipelines.bin`, `created-shaders.bin`, `drawn-pipelines.txt`, `quad-pipelines.txt` and DirectStorage data and index files. If training discovers more title pipelines, use the common expanded title history to warm both arms again. Freeze the resulting private caches separately. Restore each arm to its own original path before **every** scored process. Avoid hard links to mutable cache files. The auditor reads the caches and never edits them.
4. Run consecutive **ABBA** or **BAAB** blocks. Each process needs a fresh run directory. Keep rejected sessions and their reason. A changed manifest, shader key catalog or blob catalog during a score makes that run unscorable. New history files are reported and the original common history must be restored before the next launch. A new scored block requires a complete counterbalanced set. Avoid selecting individual fast repeats.

## Private runner

The new private runner lives at `$HOME\PuffinLab\run_variants.py`. It leaves the older runners untouched. Use the repository root as the working directory and the lab Python environment with `blake3`. The runner has no implicit launch command. Only `warm` and `score` invoke Puffin. Reserve them for a coordinated gameplay decision.

For a campaign named `mesh01`, create a new directory at `$HOME\PuffinLab\variants\mesh01`. Keep these inputs private.

| Relative location | Contents |
|---|---|
| `plan.json` | The two exact maps. An isolated early-count trial uses `{"A":{},"B":{"LARP_MESH_EARLY_COUNTS":"1"}}`. |
| `stage` | One dedicated copy of the executable, DLLs, shader pack and runtime directories used by all arms. |
| `cache-A`, `cache-B` | Independent copies of the same seed, without previous warm manifests. Each contains `shaders`, `pipelines` and `dstorage`. |

Use real copies. The runner rejects shared files, directory aliases and reparse points in the experiment stage and active cache. It creates a fresh `$HOME\PuffinLab\runs\<name>` per process, copies the original private data seed and bindings, checks the saved picture settings and verifies the effective directories through `puffin.exe config`. It pins the plan, runner, executable, environment, runtime, settings, save and route in `profile.json`. Use a separate campaign for each route. `--route` accepts `waterfront`, `boardwalk` and `walk`, with waterfront the default.

The unscored `warm` mode uses the exact score profile and enables no compilation probes or captures. A successful warmup records `warm.json`. It cannot produce a score. Once both arms are trained, synchronize the six common history files described above, then use `seal` with the A warmup first and B second. This offline check requires matching successful training, common input history, different warmed compiler catalogs and at least one changed title mapping. It writes only the new campaign's `seal.json`. Preserve the sealed private cache copies separately. The runner never restores caches automatically.

```powershell
$lab = "$HOME\PuffinLab"
$python = "$lab\venv\Scripts\python.exe"
$runner = "$lab\run_variants.py"
& $python -IB $runner warm mesh01 A M01WarmA
& $python -IB $runner warm mesh01 B M01WarmB
# Synchronize common histories and check the warm evidence before sealing.
& $python -IB $runner seal mesh01 M01WarmA M01WarmB
# Preserve the frozen copies. Restore the active arm before each score.
& $python -IB $runner score mesh01 A M01S01 --gpu-utc-offset-minutes 0
```

Each `score` verifies the exact sealed arm before launching. The runner calls the auditor under the same sanitized child environment before launch and after exit. Each call exclusively writes a JSON receipt and a binary manifest copy in the run directory. The individual audit must pass. Complete the block in the declared order, for example B, B, A after the first A. The GPU offset is local CSV time minus UTC in minutes. Determine it for the session. Save the result outside the score folders.

```powershell
& $python -IB $runner compare mesh01 M01S01 M01S02 M01S03 M01S04 --gpu-utc-offset-minutes 0
```

The offline comparison verifies campaign provenance again. Each process pair contributes one signed B-minus-A change. The report includes individual FPS, present-time tails, memory, card telemetry and frame-weighted workload.

### Operator checks

Keep the 1440p screen off and use the primary 3840×2160 screen at (0,0). Keep the existing undervolts, clocks, fan curves, power settings and driver intact. The runner never changes display modes, repositions windows, forces focus or tunes hardware. It checks primary pixel geometry and the game's visible window bounds every quarter second. It stops the isolated child on an observed geometry violation or lost route focus. A `stop` file in that new run directory also invalidates the launch. The display API cannot establish the physical power state of a secondary screen.

The profile fixes Series X, 2560×1440 output, DLSS Quality M, hardware RT and Ray Reconstruction, Reflex Boost, full textures, 125% draw scale, 100% crowd and traffic, the saved 60 fps cap, eight subrender workers, disabled VSync and no mods. The child overrides saved frame generation to off. The runner checks the RTX 5070 Ti, effective settings, swap chain, expected M and F feature creation and script actions. It records PID, primary geometry, competing game, build and profiler process names and campaign fingerprint in `guard.jsonl`. Missing guard evidence, gaps of two seconds or more across the route, a changed profile or a conflicting observation reject a score. Sampling cannot detect every external workload, every short focus change or unlogged driver setting. Keep benchmark windows isolated.

The input script records aggregate mouse activity at each metered right-stick step. Between the first and last steps, Puffin counts nonzero relative motion events already received by its captured mouse handler, including opposite movements that cancel, and capture releases. Cursor fallback paths count accepted displacements. The lab requires its established dedicated raw-input thread and captured native mouse look at all six boundaries. Unchanged counters, matching frame and present IDs, and all six observations are mandatory for warmup and scoring. The runner validates after exit. It never monitors devices or filters input. This check records no coordinates, directions, keys or buttons. It cannot establish that a controller or keyboard stayed idle, or detect movement outside the observed interval or input path.

## Evidence and limits

* The auditor independently checks the `VICMAN02` header, filename, strictly sorted keys, BLAKE3 trailer and existence of each referenced blob. It checks cache keys and file lengths without reading all driver payloads. Same-size payload rewrites and driver-internal caches remain outside this inventory. Both startup and render cache checkpoints must be warm. The active manifest log must name the current file and match its entry count.
* The ordinary score checks still cover interval continuity, lost work, pipeline waits, queue order, foreground display, thermal and power events, and telemetry gaps. Additional gates require the NVIDIA sun-tile guard, complete script actions, 110 seconds and the individual segment durations within 0.5 seconds, at least 20 complete frame-budget windows, at least 20 order reports and at least 1,000 draws per frame. A maximum-to-minimum draw density ratio above 1.05 rejects the entire comparison. These are workload admission checks. Similar draw volume cannot establish equivalent pictures or behavior.
* A changed manifest identity alone can follow from the cache path. The auditor also requires distinct shader catalogs and at least one changed graphics blob mapping for a common title key. This cannot show which stages ran, how often they ran or whether shader output matched. Check those questions independently with replay, counters and visual regression. The comparison provides no native parity evidence.
* The runner's metadata, monitor change log, and before/after snapshot times are trusted local evidence. Monitor observations cannot establish focus between polls. A missing receipt, timeline gap, unrelated instrument, unexpected score-folder file, failure or manual `INVALID.txt` excludes a run. Preserve the reason and rerun a full block only when the engineering decision warrants it.

## Offline checks

```powershell
& $python -IB -m unittest discover -s scripts/tests -p test_translation_variants.py
& $python -IB $runner self-test
```

Thirteen focused synthetic tests cover pairing and rejection paths. Six private self-tests exercise isolated settings, display geometry, profile selection, cache sealing and a simulated watcher. Stored B01–04 logs passed the route, change-only display, settings, warm-log and NVIDIA guard parsers. Their active manifests grew from 87,870 to 87,872 entries across launches. They lack the new mouse activity records, heartbeat and compiler receipts. No scored compiler comparison or live validation of the private runner has occurred.
