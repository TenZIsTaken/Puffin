# Sampling GPU pipeline activity on Windows

Use this diagnostic to distinguish a high volume of shader invocations from a slow stretch with relatively few invocations. A busy GPU percentage and a board power sample cannot distinguish either case. Run a separate [camera sweep](windows-frame-timing.md) for frame-rate comparisons with the GPU timers off.

## Reproduce

Use a fresh PowerShell session, an isolated copy of the save and cache, unchanged graphics settings and the ordinary Windows runtime. No extra build feature is needed. Set these variables for a diagnostic run only.

```powershell
$env:LARP_INPUT_SCRIPT = (Resolve-Path 'scripts/translation_orbit.txt').Path
$env:LARP_CARD_TIMES = 'stats'
$env:LARP_SUBMIT_TIMINGS = '1'
```

Leave `LARP_GPU_TIMING` unset to preserve queue overlap. Keep each play in its own log. Compare with `LARP_CARD_TIMES=1` to check how much the extra counter queries perturb timing. Use `rt` for a separate split by live and requested render targets. Keep the driver, adapter, workload, warmup, settings and other switches constant. Check drops, pending work, queue ordering, the [unsent intervals](windows-unsent-intervals.md) and [visual regressions](visual-regression.md).

```powershell
python -IB scripts/translation_gpu.py $log > route-gpu.json
python -IB scripts/translation_gpu.py $log --segment hold2 > hold2-gpu.json
python -IB scripts/translation_route.py $log
python -IB scripts/translation_stats.py $log
```

The first two commands accept `stats`, `rt` and ordinary timestamp reports. Each output describes complete GPU reporting windows inside the selected marker pair. The first available report only establishes a boundary. A short segment may have no complete window. The JSON includes UTC boundaries and frame denominators. GPU work counted when lists land can lag the CPU marker. Neither the exact executed frames nor display time can be inferred from these reporting windows.

## Read the result

* `graphics_ms_per_frame` and `compute_ms_per_frame` describe marked work on each queue. They can overlap. `unsent` partitions a different interval. The `heaviest` table mixes stretches, gaps and nested breakdowns. Do not sum the table. `draws_by_last_stage` groups pipeline stretches under their final shader.
* The runtime limits `heaviest`, `draws_by_last_stage` and `pipeline_counters.programs` to 40, 30 and 20 rows respectively **per report**. The script ranks by accumulated time in observed windows. Each entry's `frames` covers only the windows where it appeared. `ms_per_observed_frame` divides by those frames. Missing windows can bias this mean toward expensive scenes. Compare coverage or restrict the comparison to matched windows.
* A null `pipeline_counters` means the selected reports had no counters. The section reports the number of landed direct title lists with counter heaps, how many used the mesh-capable format, eligible marks, actual samples across all programs and how many samples appeared in printed rows. A list reused without recording also reuses its sample positions.
* A program's `ticks` and `stretches` include **all** its marks in the observed windows. `sampled_ticks` and `samples` cover just the measured subset. Divide sampled ticks by queue `hz` for seconds. `us_per_sample` includes query overhead, any following unmarked work and possible contention from other queues. Check sample counts and repeat on held-out scenes before prioritizing a shader.
* `vs`, `ps` and `cs` count sampled invocations of the corresponding shader stages. Only `mesh_samples` contribute to `amplification`, `mesh` and `primitives`. Zero mesh samples means those fields are unavailable. For example, compare `ps / samples` with `us_per_sample` on the same draw group across windows. Different mesh shaders can feed the same final pixel shader. Use the individual pipeline table for context.
* Zero samples can also mean a layer-owned helper list or no eligible draw. A stretch can contain barriers, copies, clears, failed binds or multiple consecutive draws. A nonzero missed-mark rate indicates some work was attributed to a previous mark. The printed rate rounds to tenths. Neither pipeline invocations nor queue time measure warp occupancy, ray counts, stall reasons or bytes transferred. Establish those with an independent GPU capture or vendor metrics. Keep counter runs separate from gameplay scores and [isolated replay](gpu-replay.md).

## Implementation and controls

[Direct3D 12 queries](https://learn.microsoft.com/en-us/windows/win32/direct3d12/queries) require pipeline statistics on direct command lists and paired begin/end calls on the same list. The probe excludes Wine, asynchronous compute lists, copy lists and standalone helper lists. It can count compute dispatches on a direct list. It queries [OPTIONS9](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_feature_data_d3d12_options9) once. `GPU pipeline counter support` logs mesh statistics capability and [whether the device includes culled primitives](https://microsoft.github.io/DirectX-Specs/d3d/MeshShader.html#culled-primitives-effect-on-msprimitives) as 1 for yes, 0 for no and −1 for unknown. Unsupported hardware uses basic counters. Heap creation failure falls back from extended to basic to timestamps only, with a warning. Use the actual number of mesh samples to interpret each group.

The sampler shifts its starting position per recording and measures every sixteenth timestamp stretch thereafter. A 4,095-mark list needs at most 256 query slots. At 112 bytes per extended result the maximum additional readback range is 28 KiB. This range follows both timestamp copies in the same mapped resource. The query heap itself consumes additional driver storage. The existing flight completion protects readback. No extra fence wait is inserted. Statistics resolution follows the final timestamp, so it can affect the next inter-list gap.

```powershell
cargo test --locked -p larp-gpu --lib cardzones
$env:LARP_CARD_TIMES = 'stats'
cargo test --locked -p larp-gpu --lib direct_dispatch_matches_invocation_count -- --ignored --nocapture
Remove-Item Env:LARP_CARD_TIMES
python -IB -m unittest discover -s scripts/tests -p 'test_translation_*.py'
```

On 2026-12-15 the ten ordinary cardzones tests passed. On the RTX 5070 Ti with driver 621.24, the separate direct-queue test measured 64 and 1,088 compute invocations for the two basic queries and 640 and 1,664 for the extended queries. Each count matched the dispatched threads for its selected mark. This verifies the query layouts and timing association on this device. It does not verify mesh counts on an actual mesh workload or establish a performance gain.

## First live statistics pass on 2026-12-15

The local `PuffinLab/runs/stats01` instrumented route covered 3,432 of 3,523 frames in complete GPU report windows. All 381,581 eligible direct title lists used extended queries, with `includes_culled=1`. Of 15,742,864 eligible marks, 983,761 had queries. The per-report top 20 rows account for 83,606 samples. No report showed missed marks. This build predates the twin byte counters.

| Marked work or interval | ms per observed frame |
| --- | ---: |
| Graphics queue work | 27.678 |
| Inter-list gap | 3.340 |
| Gap before sending | 1.515 |
| Gap after sending | 1.020 |
| Gap inside one submission | 0.806 |
| Ray Reconstruction | 2.866 |
| Ray-tracing structure builds | 0.636 |
| Depth and twin helper | 0.220 |
| Texture object uploads | 0.210 |

The table includes nested quantities. The estimated 0.665 ms of timestamp readback overlaps gaps. Of the gap before sending, 0.569 ms fell within deferred translation. Of the gap after sending, 0.729 ms was associated with a prior copy-queue wait. Subtracting the 0.202 ms explicitly reported for late sends leaves 0.528 ms even with at least 1 ms of lead. The independent `warm02` render-target diagnostic showed 0.940 ms and 0.660 ms respectively. A wait label cannot establish that copy execution caused the gap. Match the copy-queue completion timestamp to the direct queue before counting any of this as avoidable.

Of 105 one-second heap placement reports inside the same statistics windows, the arithmetic mean was 760.1 copies per frame over 12.6 sends. Of these 581.9 had a destination gap in the reported 4096-byte bucket, but just 0.06 touched both source and destination end to end. Disjoint scatter uploads merit a controlled trial. Copying intervening gaps could overwrite live bytes. Keep the late object and heap copy pairing switch constant because the scatter path excludes it.

For the same complete windows, 422 NVML GPM samples covered 106.44 of 106.74 seconds. Duration-weighted means were 91.42% graphics utilization, 45.98% SM utilization, 9.90% SM occupancy, 8.72% DRAM bandwidth utilization, 114.75 W and 2,884 MHz. These are device-wide measurements. Per-pass occupancy, instruction stalls and register pressure require a separate profile. Do not use this instrumented pass as a gameplay score.

* Mesh `4d13d75c51c8ffca` plus pixel `0fb6c60a7fb33330` occupied 0.306 ms per reported frame (3,175 frames). The final pixel shader group had 875 printed samples averaging 6,126 mesh invocations, 2,044 primitives including culled, and 14,464 pixel invocations. Its sampled and unsampled stretches averaged 69.61 and 63.21 µs.
* Pixel `b36c288fccc767b0` averaged 53,111 mesh invocations and 6,297 pixel invocations in 99 samples. Its one complete 125-frame first hold window cost 0.464 ms per frame. For short draws the query can be highly intrusive. Pixel `43e24028d4a1faef` averaged 20.93 µs in sampled stretches and 2.03 µs elsewhere. Sampling and query overhead can both affect those populations. Maintain the existing exclusions for retired replacement shaders.
* Vertex `7affbd5bbaa830f3` plus pixel `7c649c422f6208e4` occupied 0.230 ms per frame over all 3,432 frames. The 222 printed samples totalled 666 vertex and 818,380,800 pixel invocations, consistent with one 2560 × 1440 fullscreen triangle. The checked-in replacement is a candidate for independent native resource binding.
* The depth helper totalled 1,419 vertex and 777,384,960 pixel invocations across 2,781 sampled stretches. This is consistent with 473 fullscreen triangles at 1712 × 960. These counts alone cannot establish a paired stencil transfer.

## Original fullscreen draw inventory

The [standalone binding study](../scripts/native/fullscreen/README.md) compares a fixed native layout with the original hand-written pixel replacement on synthetic inputs. Its 16 additional `FSP1` hardware preflights exercised three promoted constant buffers, with and without 20 promoted typed SRVs. The measured full-resolution pilot used the fixed layout. All these results remain isolated from gameplay.

For a separate unscored capture, build with feature `replay` and select a new, absolute, private `LARP_FULLSCREEN_CAPTURE` directory ending in `.fsprobe`. The original draw must match both shader hashes, active pipeline and root, the expected replacement digest prefix, and the guarded target shape. `LARP_FULLSCREEN_AFTER` defaults to 120 already presented frames. Leave both unset on timing runs. The probe is one-shot, including failed or abandoned attempts.

Use `python -IB scripts/native/fullscreen/inventory.py <private-path.fsprobe>` to audit the target pair and the 26 shader table words where available. Recording-time CPU descriptor observations are hints. Cross-check the execution-time host view identities, shifts, texture subresources, constant and buffer ranges, samplers, exact vertex stage and pipeline before attempting independent replay. The current inventory cannot pass a replay or trial gate. A future replay must reproduce the original target first.

## Depth and stencil copies

Run `stats` to collect `depth twin recording traffic` in addition to sampled queries. The JSON field `depth_twin_traffic` sums all available reports in the selected windows. It is null for older builds and other modes. Check its `frames` against `frames_in_windows`. The counts describe **recording** on direct and compute lists. A discarded or replayed list, or a delayed submission, can make landed work differ from recorded work.

* `depth_in` and `stencil_in` count copy commands into UAV textures. Outputs run in reverse. A stencil transfer issues two commands through a staging buffer. Each `_bytes` field counts logical payload once per copy command. The results exclude row padding, cache effects and physical memory transactions. `copy_bytes_per_frame` sums those four payloads and divides by reporting frames.
* `compute_bytes` is the subset for compute lists. `paired_out` counts stencil commands on direct lists restoring both planes of a texture with a depth twin. It bounds opportunities to combine these copies with the depth draw. Some passes may lack a suitable view, pipeline or device capability. `plane_draws` and `plane_texels` count depth draws separately.
* `covered` and `trimmed` count requests already skipped or reduced by the existing list-local synchronization tracker. Their byte counts describe avoided payload. `unknown` counts unsupported shapes or formats excluded from these totals.

### Paired restore reference

On 2026-12-15 the first proposed fused depth and stencil shader passed FXC compilation for both depth modes. The RTX 5070 Ti returned false for `D3D12_FEATURE_DATA_D3D12_OPTIONS.PSSpecifiedStencilRefSupported`. Preflight stopped at the feature check before drawing or timing. [Shader-specified stencil reference](https://learn.microsoft.com/en-us/windows/win32/direct3d12/shader-specified-stencil-reference-value) therefore cannot replace the staging copies on this adapter. Another shortcut, a direct R8 texture copy to a D24S8 or D32S8 texture, lacks the [format compatibility required by CopyTextureRegion](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12graphicscommandlist-copytextureregion).

The current ignored hardware test compares two independent D3D12 implementations of a synthetic compute producer and restore. A writes one stencil value per pixel to an R8 texture, copies that texture through a buffer to the stencil plane and runs Puffin's depth draw. B writes the same values directly to a typed R8 buffer UAV with the device's row pitch. One copy restores stencil, followed by the same depth draw. Both use explicit legacy transitions and start and end in equivalent states. The test uses dedicated resources and excludes title command translation, enhanced barriers, queue overlap and descriptor allocation costs. Neither arm changes live rendering.

```powershell
cargo test --locked -p larp-gpu --lib --features replay host::twin_cost
cargo test --locked -p larp-gpu --lib --features replay paired_depth_stencil_matches_native -- --ignored --nocapture
```

Preflight checks six ABBA blocks using R16 integers to D24S8 and R32 floats to both D24S8 and D32S8. Each runs at 257 × 257 (mip 1, slice 1 of two levels and slices) and 1712 × 960 (mip 0, slice 0). The smaller grid includes every R16 integer and every R8 stencil code, with padding between rows. Floating-point depth includes 0, 1, 0.5, the smallest positive normal and the float immediately below 1. Stencil and D32 values must match CPU expectations exactly. The stencil seed varies between blocks. D24 conversion permits one code of rounding error against the CPU. Every depth readback must match the first A result bit for bit.

```powershell
$env:PUFFIN_TWIN_BLOCKS = '16'
cargo test --locked -p larp-gpu --lib --features replay paired_depth_stencil_matches_native -- --ignored --nocapture 2>&1 | Tee-Object -FilePath twin.log
Remove-Item Env:PUFFIN_TWIN_BLOCKS
python -IB scripts/twin_stats.py twin.log --blocks 16
```

Use an even count of at least eight to add timed 1712 × 960 blocks. Check the test exit code and keep one UTF-8 log per process. The validator requires all modes, both preflights per mode, four warm blocks, then A/A controls interleaved with A/B. Even blocks run ABBA and odd blocks run BAAB. Each timing includes the producer, restoration and transitions in direct-queue ticks and excludes clear, readback and CPU validation. The latter can still perturb GPU clocks and cache state. The script reuses the paired block bootstrap from `replay_stats.py` and always reports an inconclusive verdict because per-slot clock and VRAM telemetry are absent.

### Paired restore pilot on 2026-12-15

The replay-enabled debug test on the RTX 5070 Ti with driver 621.24 passed the six preflight cases. A second launch with `PUFFIN_TWIN_BLOCKS=8` passed all 264 checks, including 192 measured restores. The direct-queue frequency was 1 GHz. Each row covers eight A/A and eight A/B blocks at 1712 × 960. A and B columns are median microseconds in the A/B phase. The change column is the median of block differences divided by each block's A time.

| Input and target | A (µs) | B (µs) | Paired change | Block bootstrap 95% interval | A/A absolute p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| R16_UINT → D24S8 | 37.264 | 32.096 | −13.69% | −14.83% to −13.05% | 1.93% |
| R32_FLOAT → D24S8 | 37.904 | 31.776 | −15.83% | −17.36% to −14.80% | 5.47% |
| R32_FLOAT → D32S8 | 37.808 | 31.632 | −15.79% | −17.08% to −15.17% | 238.45% |

A 222.112 µs slot in the D32S8 A/A control remains in the results. With only eight blocks its effect determines the nearest-rank p95. The single measured process and missing per-slot telemetry leave every result inconclusive. The local source log is `PuffinLab/twin/trial01.log` (SHA-256 `a2144b44102ccd0d20d931d74f778ab9b604ad4ac11bc4f5169141e458f4d4ae`).

Production adoption would require compatible shader rewrites for every view using this twin, including loads, stores, dynamic indexing, row pitch and subresource offsets. It must also handle clears, input copies, shader barriers and cross-queue ownership. Check actual paired traffic, capture the producer and its state, verify the output, and compare held-out game runs before drawing any conclusions for Puffin.
