# First-use pipeline waits on Windows

## Why the warm manifest did not prevent the stalls

The unscored `walk01` probe on 15 December 2026 ran on the 9800X3D and
RTX 5070 Ti with the Series X profile, 2560 × 1440 output, strict graphics
and quad waits, and full creation replay. The launch log showed

| Startup observation | Count |
| --- | ---: |
| Cached creation records / generated quad variants | 83,502 / 7,051 |
| Warm-manifest entries | 87,871 |
| Passed over via manifest / other on-disk check | 79,084 / 4 |
| Resident compute / graphics pipeline objects | 2,682 / 8,783 |
| Draw-history preload marks | 1,576 |
| Preloads refused for memory | 0 |
| Host loads using a cached blob | 11,465 |
| New creations without a blob / refused / damaged at the startup checkpoint | 0 / 0 / 0 |

The 90,553 queue entries include skipped jobs. In
[`Pending::make`](../crates/larp-gpu/src/pipeline/make.rs), a graphics job
with no retention requirement and no request or hint is eligible for
warming. [`manifest::warm_decision`](../crates/larp-gpu/src/pipeline/manifest.rs)
can skip even describing a job whose cached blob is indexed. A skipped
job is released with `warmed=true`. That flag says nothing about whether
the process holds a usable D3D12 pipeline state object (PSO).

A first demand can still require shader and root-signature work, disk
access and [a driver creation call](../crates/larp-gpu/src/pipeline/blobs.rs).
An absent, damaged or rejected blob can force an uncached call. The
startup checkpoint cannot distinguish these paths for later requests.
In particular, zero uncached creations at startup cannot establish the
cost or cache outcome of the first depth-tested draw.

The full `walk01` log contained 64 waits of at least 50 ms on 34 distinct
keys. All were depth-tested graphics with tier 0 and no prior draw. Of
these, 60 waits on 33 keys had `warmed=true`. Four threads waited on
the same remaining key. The earlier seed manifest named 33 of the 34
keys. Their existing files occupied approximately 2.75 MiB in total.
This measures local file lengths only. The post-run probe draw history
contained all 34 keys. It must be excluded from predictor training for
this test.

Summing the logged waits across recording threads yields 18,454 ms.
Merging overlapping intervals gives approximately 7,073 ms. The first
through sixth right-stick markers bracketed 57 waits on 31 keys. The
remaining seven waits happened **after** the final marker. One 959 ms
frame logged 3,864.5 ms of cumulative worker PSO waits and 937.3 ms of
deferred-list wait. These overlap. Neither metric can be subtracted
directly from frame time.

Keep `LARP_WAIT_PIPELINES=1` and `LARP_QUAD_VARIANT_WAIT=1` on both
arms. Disabling the manifest leaves the on-disk skip path. The broader
`LARP_PRELOAD_NO_DEPTH=all` policy also leaves unseen tier-0 geometry
outside the preload tiers. Loading every graphics PSO would discard
the current memory savings.

## Reproducible diagnostic

The [Rust exporter](../crates/larp-gpu/src/pipeline/make/anticipation.rs)
is test-only. It uses the real record decoder and key function without
opening a device, reading shader containers or writing the cache. Supply
a **frozen** `pipelines` directory from before any evaluation run. This
test must run in its own process because the cache location is global.
The output path must be new and outside the seed. Keep the TSV private.
It contains PSO key hashes and numeric identifiers for equal stage sets,
producer, pixel and graphics state. No title content belongs in the
repository.

```powershell
$lab = "$HOME\PuffinLab"
$python = "$lab\venv\Scripts\python.exe"
$env:LARP_TEST_PSO_CACHE = "$lab\seed\cache\pipelines"
$env:LARP_TEST_PSO_CATALOG = "$lab\seed-catalog.tsv"
cargo test -p larp-gpu --lib pipeline::make::anticipation -- --include-ignored --test-threads=1
& $python -IB -m unittest discover -s scripts/tests -p test_translation_anticipation.py
& $python -IB scripts/translation_anticipation.py "$lab\seed-catalog.tsv" "$lab\runs\walk01\launcher.log" --budget-mib 32
```

Use the last command separately for each log. Run the export and analysis
outside scored gameplay. The launch environment for benchmarks should
omit test-only variables. The two Rust tests and six Python tests passed.

| Frozen input | SHA-256 |
| --- | --- |
| `created-pipelines.bin` | `a47a6e4673ab3205c992742643c48702f3a402258d68827b19a3d443529bb6bf` |
| `drawn-pipelines.txt` | `e6c848d8fc4e94f44b6d379142c393ddcdf5497ef61460581d5c66cf1500aee4` |
| `quad-pipelines.txt` | `b375cf5224d3ab0e60b8f855f3eb2bfbdfc079cf08ce5d62073b6ffd58cde0c8` |
| Exported TSV | `a08fd58342a544a492b8b2dc1cf6c89ee86b61aead885c8becb0239b08b38ef2` |
| `walk01/launcher.log` | `6311b01c6ab955f1cf55ad14c898478a890388411cb94e5e2b84e6c6ad25f8cc` |

The frozen seed had 83,499 creation records, 1,453 draw keys and 130
quad-mask history entries. The export resolved 80,817 distinct base
graphics keys, including 17,388 depth-tested keys and 1,323 known bases.
Two walk keys were outside this base catalog. A missing base match can
also indicate a quad variant. All misses remain in the denominator.

## What the offline comparison tests

The [Python evaluator](../scripts/translation_anticipation.py) compares
fixed startup lists and two bounded reactive strategies. It never
changes runtime scheduling. Startup choices use only the seed.

* Cuts and siblings use existing `cut_limit` and `sibling_keys` logic in
  list order. Actual admissions can differ through memory gating, live
  creation races or special shader classifications.
* Related uses the existing Mac stage/state ranker without entry-point
  names. It is a metadata-only comparison.
* State distance ranks unseen depth-tested graphics by creation-record
  distance from the nearest known draw with the same graphics-state
  description. Ties follow creation order. No key from a test log
  enters this ranking.
* Each reactive strategy can propose up to eight distinct neighbors
  after a first observed stall completes. One requires matching state,
  the other prioritizes shared ordered shader sets or stages. Each
  spends its budget even on false positives and never reuses a slot.
  These triggers model a response to an already logged first-use
  stall. They cannot model earlier hints from actual asset streaming.

A key counts only when its first observed wait has enough lead. For
reactive plans the script adds one millisecond to the requested lead
because logged durations are truncated. Startup sets assume completion
before gameplay. To avoid double-counting, `exclusive_union_ms` is the
observed wait-interval union minus the union after removing all waits
on covered keys. A covered key can contribute zero if other waits
completely overlap it. This is retrospective coverage. Scheduling,
critical-path effects, driver work, startup time and retained PSO memory
are unmeasured.

### Observations

The exploratory walk workload motivated the distance comparison.
Six earlier strict waterfront captures supplied a disjoint check.
No wait key in either cohort had a prior draw in the frozen seed.
These captures differ in diagnostics and route progression. Their
observed waits are not repeated performance comparisons.

| Log | Waits ≥50 ms | Unique keys | Wait union ms | State distance hits at 512 |
| --- | ---: | ---: | ---: | ---: |
| walk01 | 64 | 34 | 7,072.663 | 7 |
| table01 | 24 | 13 | 2,144.738 | 4 |
| gpu01 | 12 | 7 | 911.025 | 0 |
| stats01 | 6 | 3 | 685.011 | 1 |
| V01 | 10 | 6 | 752.062 | 1 |
| V02 | 2 | 1 | 467.005 | 0 |
| V03 | 2 | 1 | 361.003 | 0 |

| Startup choice | Keys proposed | Walk hits / 34 | Walk exclusive ms | Waterfront hits / 31 | Waterfront exclusive ms |
| --- | ---: | ---: | ---: | ---: | ---: |
| Cuts | 33 | 0 | 0 | 2 | 546.014 |
| Siblings | 128 | 0 | 0 | 0 | 0 |
| Related | 512 | 1 | 0 | 5 | 102.463 |
| State distance | 128 | 3 | 409.000 | 0 | 0 |
| State distance | 256 | 4 | 802.001 | 0 | 0 |
| State distance | 512 | 7 | 1,218.125 | 6 | 934.424 |

Both reactive policies missed every key at 100 ms lead. Static state
distance had better absolute coverage at 512 proposals but used far
more slots than cuts. The coverage on the second cohort was zero at
128 and 256 slots. This does not justify a production preload change.

The evaluator reports the largest permissible **average incremental
cost per proposal** for the requested hypothetical budget. Under
32 MiB, 128 proposals allow 256 KiB per object, 256 allow 128 KiB and
512 allow 64 KiB. These are feasibility thresholds, not measured PSO
sizes or guarantees. The budgets include all proposed objects, even
those absent from the stall log. Absence can mean a short first use or
no use at all.

## Windows Optimized pipeline preparation

The dual launcher opts the Optimized Windows replay engine into this experiment. The original engine and cache stay separate. Keep the same cache root when changing packages. A new executable, driver or shader set may still need fresh driver work. Leave the existing lazy compilation choice unchanged when comparing builds.

* A graphics pipeline created by the title during play and a draw being recorded before execution can both provide an exact state early. Only the title, a recorded command or an existing pipeline object can supply the work. A shader match alone cannot supply blend, depth, format or mask state.
* A worker checks memory headroom outside the recording path. Admitted jobs run behind required work and ahead of ordinary preloads. The scheduler reserves worker capacity for demand and can decline predictions under pressure. A draw can take over queued work or wait for compilation already in progress. The launcher keeps the strict wait policy.
* Cache saves record up to 4,096 ranked graphics states in `puffin-residency-v1.bin` beside the Optimized pipeline cache. On the next launch, only entries in real draw history qualify. At most 256 expensive or repeatedly used states get earlier placement in the drawn queue. A previously observed first use can also suggest up to two upcoming live states. The profile neither creates new shader combinations nor pins resources against memory limits. Missing or malformed profiles start with no learned priorities.
* With lazy compilation enabled, selective replay includes drawn base states and recorded mask variants. Full startup preparation remains available. The launcher supplies `LARP_PSO_LOOKAHEAD`, `LARP_PSO_BACKGROUND`, `LARP_PSO_RESIDENCY`, `LARP_LAZY_DRAWN_REPLAY` and `LARP_THIN_PACKED` to Optimized. For isolated ablations, run the same core directly with the same environment, changing only the intended flag. Live prediction requires both lookahead and background scheduling.

Read the **last** log entry containing `pipeline residency: cumulative first graphics uses` per process. Entries are cumulative. `observed` counts sampled successful first graphics demands, capped at 16,384. `omitted` reports missed samples due to contention or the cap. `ready` means already published on entry. `priority` and `priority_ready` describe the learned subset. `record`, `stream` and `history` identify accepted hints associated with first uses. `hinted_ready` counts first uses with a hint and a published state. The log cannot establish which of those would have been ready anyway. `waited_50ms` counts sampled first demands taking at least 50 ms. Multiple waits can overlap within one frame. Use frame logs for freeze duration and frequency. Enable `LARP_PSO_HINT_TRACE=1` only for a separate diagnostic capture.

## Windows memory pressure and first use

The laptop trace at `8fff50b` found 47 new slow keys. All were undrawn. Only four sampled first uses had recording hints. The old rule stopped admission both for any streaming pressure and for less than 2 GiB available RAM. Pressure persists below the operating system budget. Even with no pressure, the free memory threshold could close admission. There is no evidence that relaxing either guard alone would have prevented a specific freeze.

The next Optimized build distinguishes a retained pipeline bind from the first nonempty recorded draw and from actual demand. A rejected bind can retry on recording. Neither signal writes draw history. A real request still promotes the existing job or makes it immediately, or waits for the owner. An unsuccessful speculative job with no demand leaves the normal path available to retry.

The sampling worker checks actual physical RAM, Windows commit and the local video budget independently of the texture placement counters. With adaptive admission enabled, no new work is admitted from a sample 64 ms old or older. An idle worker aims to refresh every 50 ms. A failed sample, pressure level 3 or higher, less than 1.5 GiB free physical RAM, less than 2 GiB commit headroom, or use above the streamer's target closes the lane. That target preserves the larger of 160 MiB and 1/32 of the budget, honoring a lower configured video budget too. Being 8 MiB below the DXGI limit is therefore still too close.

At soft pressure or with limited headroom, an imminent recording or bind can spend one fresh credit while the pipeline queue is idle or already making the same job. A tight grant allows at most four outstanding unconfirmed tight hints, including at most one bind. Actual demand or failed speculation returns the corresponding credit. Creating a previously unknown mask object at this stage also consumes one of 32 nonrenewable tickets. Lower-confidence live creation and history predictions require the larger grant. At least one worker is reserved for demand. These are limits on job count and sampled headroom. Driver allocations are opaque, so measure actual peaks separately.

Two earlier sources target exact quad-mask variants. A quad uses its own base's shaders and state, never another candidate's translated state.

1. In selective startup, retain all previously selected bases and variants. Among drawn bases without a recorded mask, rank those within 32 original creation positions of a masked record with an identical graphics description. Order by distance then original position. Offer at most 96 after normal work, subject to the high-headroom prediction gate. No extra shader containers are selected.
2. With the optional `LARP_PSO_COMPANIONS=1`, a newly used depth-tested color base with a pixel shader may nominate its own unseen mask variant. The last 32 nominations retain weak references for up to 12 seconds. In the laptop capture at `48726ed`, seven speculative disk builds saw no subsequent demand. This source is now off by default. Lead observation still measures the delay from base to mask demand.

### Earlier exact discovery on memory-constrained systems

With `LARP_PSO_STREAM_PRIME=1`, Optimized lazy replay keeps up to 32 weak references to title-created graphics states for 30 seconds after their resident stream hint failed. This lets the worker reconsider the **same object** after a new memory sample, before a bind or recording. It cannot help a state whose first signal comes just before demand. The sampler also considers an optional independent route and then refused startup masks. Startup masks can retry only during the first 16 attempts and the first 500 ms of accumulated speculative work. A single in-flight driver call can exceed that allowance.

All sources share a maximum of 64 attempts, one every 500 ms, and a soft two seconds of aggregate preparation work per process. Admission requires an idle queue, a fresh adaptive grant under the same RAM, commit and video-memory limits as recording, and an unclaimed object. The worker checks again under the queue lock. Disk preparation grants no speculative residency, can pass over a disk hit and releases unrequested PSOs. A concurrent real draw or accepted recording hint can instead keep the result. Failed speculation without demand leaves the strict retry available. A disk hit can still take substantial driver time.

### Optional independent route

To measure transfer between independent sessions, set `LARP_PSO_ROUTE_HISTORY` in an isolated Optimized engine run to the path of a **private copy** of an earlier donor's `drawn-pipelines.txt`. Leave it unset for ordinary runs. An alternative with several prior sessions is to export a separate list. Repeat either input option for additional sessions. Keep evaluation logs and post-drive caches out of these inputs.

```powershell
python -IB scripts/translation_pso_route.py --log D:\PriorA\launcher.log --drawn D:\PriorB\drawn-pipelines.txt --output D:\Private\route.txt
$env:LARP_PSO_ROUTE_HISTORY = 'D:\Private\route.txt'
```

The helper orders keys by number of stall logs, maximum individual stall, number of draw histories and key. It writes only 32-character lowercase hexadecimal keys, one per line, into a new file. Keep lists outside the checkout, installation and cache. The runtime rejects malformed lists and files over 2 MiB. After removing local draws it reserves up to the first 64 distinct keys from the existing 96-entry startup allowance. Absent keys can waste slots. A key can schedule only a matching **local title creation** or its exact local quad variant. Normal startup prediction checks apply, including the 4 GiB headroom gate for retaining a candidate. The donor supplies no shader, descriptor or driver data and cannot mark a key drawn. Live and skipped matches can use the same idle disk lane.

An exploratory forward split on the desktop used 17 earlier logs and seven draw lists captured before Play08. The pre-drive history had 1,496 keys. Play08 added 1,256 keys and had 28 distinct stalls of at least 50 ms. Draw lists alone selected 56 unseen keys, 47 subsequently demanded, two among the 28. The combined ranking selected 64 unseen keys, 59 demanded, five among the 28. All five were bases. Removing their recorded wait intervals from the merged union changes it by 510.015 ms out of 5,398.532 ms. The route was already known to the investigators. This is retrospective demand coverage only. It gives no measurement of live matches, scheduling lead, readiness, startup or gameplay savings. It cannot predict laptop results.

The same ordered list was frozen before a new desktop waterfront run on 17 December. Its starting history was identical. The run did **not** load the list. Offline replay found 10 of 64 proposals among 25 new keys in the full run. During 07:51:44.816300–07:53:34.805103 UTC, three of five distinct slow keys belonged to the list, at ranks 7, 8 and 40. They accounted for 419.811 ms of 561.811 ms exclusive wait-union coverage. All five were phase-created bases with cached driver loads and no uncached compile. The three covered loads took 155.834–214.811 ms with only 4.805–11.123 ms of bind lead. A disk passover alone cannot remove this cost. Validate actual early host retention in a separate paired test. The run had zero stream nominations, so it cannot establish the benefit of deferred stream preparation.

### Replaying archived first uses on D3D12

Use the ignored GPU library test `pipeline::make::lookahead::device::archived_route_first_demands` by exact name in a fresh process with `--ignored --exact --nocapture`. Supply the Optimized lazy replay and strict-wait settings, `LARP_DRIVER_CACHE_TRIM=0`, `LARP_TEST_PSO_CACHE` pointing to an isolated starting pipeline directory, and a new absolute `LARP_TEST_PSO_OUTPUT` outside it for every arm. Leave `LARP_TEST_PSO_TIGHT` unset. Pass `LARP_PSO_ROUTE_HISTORY` only for the treatment.

* `LARP_TEST_PSO_TARGETS` names a separate file of unique held-out base graphics keys in replay order, one lowercase 32-digit hexadecimal key per line, at most 64. The fixture opens it only **after** the phase fence and resident snapshot.
* Optional `LARP_TEST_PSO_BLOB_LIST` contains up to 128 unique content-addressed blob names in the same format. Supply an identical set in both arms. For the cached experiment take the union of the donor proposals and held-out states, look up driver names in the matching verified starting manifest and use only files present under the starting cache. Target blob availability cannot nominate work. The fixture copies the selected payloads and checks them before normal D3D12 validation. Compare load and build counts to confirm whether the test actually exercised cached loads.
* Verify the hardware test executable uses the same D3D12 runtime as the game. The desktop's first isolated process saw five driver refusals despite byte-identical translated shaders. With the launcher's Agility SDK exports and matching runtime, all five payloads loaded. Exclude rejected-load runs from cached timings and retain their diagnostics.
* To isolate cached driver work from shader translation, pass the same `LARP_TEST_PSO_SHADER_LIST` to both arms. Use at most 1,024 unique 64-digit lowercase hexadecimal cache names, one per line. Collect the union of names from the two cold-shader outputs, verify the files match the original seed, and supply only names. The fixture reads from the seed's sibling `shaders` directory, verifies the digest over each cache key and payload, copies to the fresh output and requires at least one shader hit and zero misses. Leave this variable unset for the separate cold-shader experiment.
* Record catalogue scan and phase time separately from serial first-use time. The test reconstructs only the donor candidates from local records, runs the production matcher and phase workers, checks that draw history stayed unchanged, then checks exact resident reuse and strict host publication. Ordinary startup contention, shared game state, concurrent draw waits, GPU rendering and frame delivery are outside this fixture.

### Reading the next capture

The cumulative lines can repeat at saves and exit. Use the last snapshot per process. For per-key timing on all uses, enable the existing trace only for an unscored diagnostic. Slow first graphics demands of at least 50 ms are logged by default in Optimized when lead observation is enabled.

| Log text | Interpretation |
| --- | --- |
| `pipeline opportunity: cumulative attempts` | Per-source attempt outcomes, including retries. A single key can account for multiple attempts. `vram` means the internal margin would be lost, `ram` means physical headroom and `commit` means available Windows commit. A single cause is reported per decision. |
| `pipeline opportunity: cumulative worker samples` | Independent counts of failed headroom checks across worker samples. `margin` means above the target, `budget` at or above the effective budget, `severe` pressure level 3 or 4. `tight_pressure` is the subset of tight grants under pressure. The counts overlap. Sampling depends on worker activity and does not estimate a fraction of gameplay time. |
| `pipeline opportunity: cumulative cold leads` | First successful graphics uses that were cold at entry. `seen`, `ms1`, `ms10` and `ms50` are nested counts of keys with a pre-demand opportunity at least 0, 1, 10 or 50 ms earlier. The timeline holds up to 4,096 active keys. Omitted offers and late races can undercount. Separate `predicted_masks` and `predicted_masks_ready` count first demands on startup mask candidates and the subset ready at entry. |
| `pipeline opportunity: first graphics demand` | Per-key first signal outcome and lead in µs for stream, bind, record and history. A rejected mask offer is tracked on its base until an exact variant exists. `source` and `accepted_us` describe admission. `base_us` with `base_seen=true` gives the separate lead from successful new depth base to variant demand. `title=phase` identifies creation during preload phases, not a usable gameplay cue. |
| `measured=true` on that line | The associated host creation has driver timing. `read_us`, `load_us` and `compile_us` aggregate blob reads, cached creation attempts and uncached creation attempts, including retries. `make_us` includes other work as well. The worker may have overlapped the measured wait. Never add these times to the frame. |
| `pipeline companions: cumulative disk preparation` | Compare nominations, exhausted budget, expired, missed, covered, attempted and issued jobs. An issued job can be overtaken by demand. Passovers and successful host builds are separated. `after_warm` alone does not demonstrate a new file, a successful driver load or a saved stall. |
| `pipeline forecast: cumulative second chances` | Compare stream, route and startup-mask nominations and actual disk admissions. `covered` includes stale references and states already claimed. Worker totals in the companions line span all sources. |
| `pipeline forecast: disk candidate` and `pipeline forecast: disk work completed` | Join by key. Selection precedes the final admission check. Completion records elapsed time and passover, build or failure. Look for `primed=true` on successful first use, including short waits, and verify driver receipts there. |
| `pipeline route: cumulative` | Distinct route slots, title matches, startup offers and first demands on route keys. Join `pipeline route: title match` to `pipeline route: first local demand` by key when lead tracing is active. Readiness on entry can come from other sources. Use paired identical starting histories to measure benefit. |

For direct engine ablations preserve the launcher's environment, paths, driver settings and starting cache. Set `LARP_PSO_EARLY=0` to remove early binds, `LARP_PSO_MASK_PRELOAD=0` to omit the startup selector and `LARP_PSO_STREAM_PRIME=0` to disable deferred forecasts and the independent route. Keep `LARP_PSO_COMPANIONS=0` for a baseline without live disk warming. With companions off, keep `LARP_PSO_LEAD=1` to observe base-to-mask lead. The disk paths require `LARP_PSO_ADAPTIVE=1` and automatic preload mode. Mask paths also require strict mask waits. Disable earlier sources before comparing legacy and adaptive admission. The switch `LARP_THIN_BALANCE` controls the independent list scheduler. These are runtime options, so changing them alone leaves the warm manifest identity intact.

## Draws that do not wait

`LARP_LATE_PIPELINES` is an opt-in switch of the Optimized engine. The strict waits stay on (`LARP_WAIT_PIPELINES=1`, `LARP_QUAD_VARIANT_WAIT=1`). With the switch, a draw that asks for a pipeline of the late class while it is being made does not wait for it:

* `variants`: a quad-mask variant is drawn with its base pipeline, whole, until the variant is made.
* `all`: also a base pipeline's draw is left out until the pipeline is made. The object is missing from the picture for that time.
* Unset or `off`: every draw waits, as before. Any other value is refused with a warning and means off.

The launcher manages the variable. Its setting **Keep playing while new objects load** sets `all` for Optimized play and it clears an inherited value otherwise, so `variants` needs a direct engine run.

The decision is [`late_decision`](../crates/larp-gpu/src/pipeline/make.rs). A pipeline is of the late class only when all of these hold. Each refusal has a name, printed as `late_class` on the `pipeline: stall on draw/dispatch` line.

| `late_class` | Waits because |
| --- | --- |
| `cull` | Culling programs are waited for before the question is asked. |
| `bulk` | Pipelines are being built in bulk (the menu hold and the render phases). The title shows a loading screen then. |
| `strict` | Not depth-tested geometry with a colour target. Compute and bake work is done once and carried on. A shadow map or the shadow cache keeps a dropped caster out for as long as it is kept, and a caster is also recognised by the title's name for its stage (`Shadow`), whatever its targets. The depth pass, lighting, composition and the interface are the frame itself. |
| `base` | A base pipeline, with only variants allowed. |
| `shape` | A pipeline, or a variant's base, whose state is a pass over the screen: the console's rectangle or quad topologies, or a vertex stage without an input layout (tiled lighting, water resolve, stars). Particle effects have that shape too and are let through by the title's name for their stage (`ptfx`): an effect that starts late is the mildest outcome. |
| `stores`, `untranslated` | The stage before the pixel stage stores to a buffer or a texture, or its translation is not known. The asking thread translates it if nothing has. |

The switch is runtime-only in the warm manifest, so it changes no cache identity. The worker that has a late pipeline gets the priority a waiting thread would give it. The pipeline enters the draw history at its first ask, left out or not, and is preloaded on later launches like any other.

Known limits of what is counted and drawn:

* A variant run with its base draws the pixels its mask turns off. A draw whose mask enables no pixel is drawn solid for the frames its variant is late. The engine's default profile, without the strict variant wait, does the same for every variant.
* A late draw made through an indirect execution is counted as `indirect`, with that path's warning once per signature, and not as dropped.
* The lead and residency counts of a late pipeline are written by the first draw that finds it made. A pipeline no draw asks for again has none.

Log lines:

| Log text | Interpretation |
| --- | --- |
| `pipelines: draws of depth-tested geometry go without a pipeline that is being made` | The mode at startup. |
| `pipelines late: draws left out or run without their mask` | Once a second while it happens: `left_out`, `unmasked` and the number of pipelines being made. |
| `pipeline: made late` | Once per pipeline, at the first draw that finds it made: `outcome` (`left_out` or `unmasked`), `late_ms` from the first draw that went without it to when it was made, `draws` that did, `geometry` and the shader hashes. |
| `late=true` on `pipeline opportunity: first graphics demand` | The first demand was answered late, not waited for. |

`LARP_PIPELINE_TEST_DELAY_MS=N` is for measurement only. A pipeline first asked for by a draw in play takes `N` ms longer to make. A driver keeps what it compiled, so a second run of a route loads in milliseconds what the first compiled in half a second. The delay stands in for the first run. [`scripts/translation_pairs.py`](../scripts/translation_pairs.py) refuses scored sessions with either variable.

What is not established: how a missing object looks in play, since the captures so far fell on a fade or showed nothing missing; whether any left-out draw feeds something kept across frames that the guards do not name; and the depth-pass and shadow pipelines of a new object, which still wait. The measurements are in the [journal](windows-native-journal.md).

## Next experiment

First verify exact draw-history replay under strict waits on a matched
route. Count replayed keys and verify that the corresponding stalls
disappear for draws that actually recur. Keep a separate, never-trained
holdout. For unseen states, instrument the time from creation or
recording to first demand, split blob read, cached driver creation,
fallback compilation and root-signature work, and measure incremental
private commit, both DXGI segments and startup time in paired batches.
Use [independent allocation accounting](windows-commit-map.md). Reject
any candidate that drops work, changes output, exceeds its measured
memory budget or shifts unacceptable latency to startup. Do not infer
a frame-rate improvement from the recorded waiting intervals.

## Urgent pipeline ownership on hybrid processors

The Optimized Windows replay profile enables `LARP_PSO_URGENCY=1`. On a native Windows host where the title placement policy publishes a spare processor mask, idle and speculative pipeline workers use that subset during gameplay. A worker taking requested work restores **its own prior mask**. Windows may still choose an efficiency core. No caller or driver-internal thread is pinned to a faster core. If a real wait joins a background build, the waiter can release the owner's restriction through its registered thread handle while the worker is still compiling. Existing priority donation stays in effect.

The worker publishes an owner and recording epoch under the queue lock. Priority and affinity use the same registered handle and epoch check. The guard drains any donation and restores background placement before accepting another job. Failed affinity changes leave the saved restriction available for retry. The handle carries set and limited query rights for [SetThreadAffinityMask](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-setthreadaffinitymask). Eligibility changes neither the object being built nor who owns its shader inputs. On ordinary homogeneous systems and with background placement disabled there is no new affinity intervention.

Read `pipeline placement: cumulative mask changes` once per process. `bound`, `requested` and `donated` count successful OS changes, not jobs or unique keys. A donation can win before a requested job starts. `failures` counts refused changes. On measured first graphics demands, `owner` is the initial queue class (`requested`, `background`) or `caller` for direct creation. `donated` records a successful waiter-driven mask release observed by publication. A false value does not rule out priority donation. `cpu_start`, `cpu_end`, `group_start`, `group_end`, `mask_start` and `mask_end` sample host build endpoints. Mask zero means unavailable. Ignore samples when `measured=false`. Endpoints do not describe processor residence across a driver call. Compare ETW scheduling samples separately when necessary.

For a direct-engine A/B test set only `LARP_PSO_URGENCY=0` or `1`. Preserve `LARP_BG_ECORES`, `LARP_THIN_CORES`, worker counts and priorities. To repeat the separate translator experiment, `LARP_THIN_AFFINITY=fast` or `all` changes placement after pool selection. Leave that diagnostic unset when evaluating pipeline owners. Compare the actual translator count, queue choices, draw density, game-thread delays, preparation, list resolution, driver timing and frame tails. Never sum overlapping worker intervals.

For the private offscreen handoff check run `pipeline::make::lookahead::device::strict_wait_releases_the_background_owner` alone with `--ignored --exact`, the Optimized replay environment, at least two eligible processors, `LARP_DRIVER_CACHE_TRIM=0`, `LARP_PIPELINE_WORKERS=2`, a private `LARP_TEST_PSO_CACHE`, a new absolute `LARP_TEST_PSO_OUTPUT` and the staged shader replacement directory. Leave tight admission simulation off. A test-only rendezvous in an owned build forces a strict request before driver entry. A separate test, `pipeline::make::urgency::tests::live_owner_recovers_exact_eligibility_only_for_demand`, exercises a narrower inherited mask, early and late donation, stale owners and restoration on a disposable thread.
