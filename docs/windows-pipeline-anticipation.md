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
2. During play, a newly used depth-tested color base with a pixel shader may nominate its own unseen mask variant. The last 32 nominations retain weak references for up to 12 seconds. A sampler can offer a disk warmup from a fresh grant only at idle, no more often than every 500 ms. Stop at 64 attempts or 2 seconds of accumulated warmup work. A running call can exceed that soft time budget. Ordinary warmup releases an unrequested host object and can pass over work already on disk. A concurrent real request or recording hint may instead retain the result. There is no speculative draw.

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

For direct engine ablations preserve the launcher's environment, paths, driver settings and starting cache. Set `LARP_PSO_EARLY=0` to remove early binds, `LARP_PSO_MASK_PRELOAD=0` to omit the startup selector and `LARP_PSO_COMPANIONS=0` to omit live disk warmups. The latter require `LARP_PSO_ADAPTIVE=1`, strict mask waits and automatic preload mode. With companions off, keep `LARP_PSO_LEAD=1` to observe the base-to-mask lead. Disable both companion sources and early binds before comparing legacy and adaptive admission. The switch `LARP_THIN_BALANCE` controls the independent list scheduler. These are runtime options, so changing them alone leaves the warm manifest identity intact.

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
