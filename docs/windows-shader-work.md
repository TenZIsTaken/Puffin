# Work inside the five leading stats01 draw pairs

## Decision

Try moving arithmetic closer to its first consumers in large mesh shaders. Keep the experiment separate from the [root interface](windows-indexed-srvs.md) and [single final index export](../crates/larp-shader/src/emit/bitcode/mesh_indices.rs). These address different costs. The new [scheduling pass](../crates/larp-shader/src/emit/bitcode/opt/mesh_schedule.rs) is **off by default**. Two of three measured mesh sources have a smaller estimated peak of simultaneous live values under the new schedule. The third retains byte-identical code. There is no measured register, occupancy, latency or frame-time result for this candidate yet.

## Recovering the work

Use the first five named graphics pairs in the ordered `heaviest` rows of [stats01](windows-gpu-statistics.md), build `c5a200bb2360-20261215213957`. In the table, geometry is the vertex or mesh program, followed by its pixel program. Pair frames count complete windows in which that specific pair appeared. All other counts are from a **different aggregation by final pixel program**. Its reporting windows can differ, and other geometry can feed the same pixel program. These are reported query samples only. Missing windows are censored. Primitives include culled primitives on this adapter.

| Geometry + pixel prefixes | Pair frames | Final-stage frames | Samples | Mesh invocations | Vertex invocations | Primitives from MS | Pixel invocations |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 4d13d75c + 0fb6c60a | 3,175 | 2,768 | 875 | 5,360,000 | 0 | 1,788,205 | 12,656,425 |
| b7a81f5b + 43e24028 | 3,019 | 2,821 | 17,072 | 48,460,032 | 0 | 29,112,796 | 61,317,727 |
| 7affbd5b + 7c649c42 | 3,432 | 3,432 | 222 | 0 | 666 | 0 | 818,380,800 |
| adc5c689 + 64ea0f34 | 2,042 | 2,042 | 1,862 | 4,210,944 | 0 | 1,872,066 | 10,806,466 |
| 25ebc920 + 1cd9bc63 | 3,432 | 3,432 | 222 | 0 | 74,592 | 0 | 137,022,780 |

The [analysis](../scripts/translation_wave_work.py) matches ten original containers from the private seed to key-verified VSH5 records from the frozen probe. The key includes the version, host settings, compiler digest, shader rule and exact input bytes. The three mesh-associated pixel programs have both ordinary and quad-mask entries. Stats01 does not distinguish the active variant per draw. The 7c649c42 base is inactive. The replacement logged at 22:02:12 UTC matches the checked digest prefix `104f3b4fe5710bbb`. Keep [retired programs](../crates/larp-gpu/src/retired_shaders.rs) disabled. Presence in a cache alone cannot identify a particular PSO or prove any driver instruction sequence.

The pinned build digest is reproducible with the frozen `probe-src` version of `shader_cache::build`. The 52 normalized `larp_shader::sources()` entries plus `shader_cache.rs` yield BLAKE3 `b3fd309d2ff6f26c0037562b7dd0d77e2aaa46f84ead817ccae39e2168c11044` before host settings. Use loop limit 1,048,576, view limit 999,999, title limit 606,782, wave32 true, max wave 32, float bits 0, NVIDIA true, the 59 switches in frozen declaration order from `runs/stats01/run.json` and mask 32,767. This gives `72551d8ee738f92ebe9dbd78951c60d6f03a7fb81f89df22f742f0d21c629bdf`. Build version 2 keys with wave32 true, diagnostics false and the frozen rules digest. Only 1cd9bc63 among the ten has a nonzero rule digest, for `BalancedRemat`. The current source has changed since the capture.

## Static work and opportunity

SDK disassembly provides control flow, SSA definitions, uses and shader intrinsics. The rows below count static sites, regardless of whether branches execute or loops repeat. Raw reads are `rawBufferLoad`. Samples count `sample*` calls, excluding gathers, texture loads and LOD queries. Wave counts exclude quad operations. The peak is the largest set of live SSA values at any instruction boundary, with phi operands used on their incoming edges, handles omitted and aggregates expanded into extracted results. Compare changes within each model. The compiler uses a separate scalar estimate with different aggregate and handle rules.

| Stage | Blocks | Raw reads | Samples | Wave calls | Peak live values |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4d13 MS | 186 | 204 | 17 | 2 | 144 |
| 0fb6 PS | 21 | 11 | 3 | 0 | 39 |
| b7a8 MS | 49 | 50 | 0 | 1 | 72 |
| 43e2 PS | 34 | 26 | 11 | 0 | 59 |
| 7aff VS | 1 | 0 | 0 | 0 | 14 |
| 7c64 PS replacement | 67 | 79 | 19 | 0 | 57 |
| adc5 MS | 312 | 394 | 66 | 2 | 167 |
| 64ea PS | 55 | 39 | 3 | 3 | 52 |
| 25eb VS | 22 | 0 | 0 | 0 | 15 |
| 1cd9 PS | 193 | 85 | 42 | 5 | 135 |

The quad-mask variants agree on these measures except 64ea's peak, which rises to 54. The three mesh shaders use 128 threads and already predicate the long vertex region. They request exact output counts late. Each contains three static index stores including a pre-clear and guarded updates. A missing final write would leave a stale triangle if the pre-clear were simply deleted. The separate final-index pass tracks the last selected value, starting with a degenerate triangle. Keep all out-of-range and missing-export protections. No reduction of thread counts or motion of wave reads follows from the counters.

The two larger meshes carry many values through loops in the vertex region, well before the index stores. The compiler's existing automatic cross-block sinking for high-pressure graphics shaders is gated on pixel stage in [`gfx_reg`](../crates/larp-shader/src/emit/bitcode/opt.rs). The common late pressure pass handles integer lifetime splitting and scheduling within a block. The offline model first delays arithmetic to the nearest common dominator of its users, counting phi operands at predecessor exits and rejecting entry to a new loop. It then compares this unrestricted input lifetime cost with a limit of at most one newly live input per move. No instruction duplication, load motion or hardware execution is involved.

| MS | Original peak | Unbounded input cost | Bounded input cost | Maximum live at loop tails, original → bounded | Bounded moves |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4d13 | 144 | 128 | 131 | 108 → 97 | 95 |
| b7a8 | 72 | 102 | 71 | No loops | 22 |
| adc5 | 167 | 170 | 159 | 145 → 137 | 180 |

Even 4d13's unrestricted peak improvement came with a worse loop tail, from 108 to 111. B7a8 is a counterexample to unconditional motion. Its short body has comparatively little pressure and substantial mesh invocation counts under its final pixel group. Retain its current schedule.

## Compiler experiment

`LARP_MESH_SCHEDULE=1` enables the trial. `report` also prints before and candidate peak, backward edge count, proposed moves and retention. Keep diagnostics out of scored runs. This pass needs both DEAD and REUSE. It runs after existing arithmetic, load and local lifetime optimizations. It requires a non-pixel module with exactly one reachable `setMeshOutputCounts`, reducible control flow and at most 14 reverse-order edges. The edge cap leaves convergence room in the existing 16-round dataflow solver.

Only scalar arithmetic, comparisons, conversions, selects and listed pure math intrinsics can move. The pass visits users first, including branch conditions and phi edges, and stops outside loops absent from the source. It changes instruction order only. Loads, wave operations, derivatives, outputs, barriers, operands and branches stay fixed. Keep the original for estimates below 80. For larger stages require a peak decrease of at least four, no increase in the sum of block peaks and no increase in live-out count at any loop tail. Restore original bodies on rejection. All cutoffs are engineering heuristics for this experiment.

The SDK batch in `tests/mesh-abi-02.log` passed the five scheduler tests and the five graphics source pairs in both ordinary and masked forms. The paired interface comparison used dense rows plus adaptive indexing with mesh passes disabled. The separate ordinary-layout geometry checks isolated final indices alone, scheduling alone and both together, comparing stage metadata and SDK validity. They did not run an integrated indexed and scheduled draw.

| MS | Compiler estimate | Schedule-only moves | With final indices | Scheduling alone changed bytes |
| --- | ---: | ---: | ---: | --- |
| 4d13 | 141 → 128 | 95 | 94 moves, same peak | Yes |
| b7a8 | 71 → 71 | 0 | 0 moves, same peak | No |
| adc5 | 168 → 160 | 180 | 179 moves, same peak | Yes |

The two retained deltas match the independent archived model. Both models concern intermediate code. The driver can reorder work, merge values, use different register classes or introduce spills. Late arithmetic can lengthen dependency chains. Neither model measures instruction stalls, physical register count or throughput.

## Reproduction and next decision

Use the configured Windows SDK shell, Python with `blake3`, and the private frozen lab. The script invokes only `dxc -dumpbin` and removes each temporary shader file when done. The saved structural report is `tests/stats01-wave-work.json` in the lab. Five [Python checks](../scripts/tests/test_translation_wave_work.py) passed. Set `LARP_TEST_SHADER_RECORDS`, `LARP_TEST_GRAPHICS_PAIRS` and `LARP_DXIL` as in the [paired test instructions](windows-indexed-srvs.md).

```powershell
$lab = "$HOME\PuffinLab"
& "$lab\venv\Scripts\python.exe" -B scripts/tests/test_translation_wave_work.py
& "$lab\venv\Scripts\python.exe" -B scripts/translation_wave_work.py $lab
$env:LARP_TEST_GRAPHICS_MODE = "adaptive"
$env:LARP_MESH_SCHEDULE = "report"
cargo test --locked -p larp-shader --features host --lib -- mesh_schedule
cargo test --locked -p larp-shader --features host --lib -- profiled_graphics_pairs --ignored --nocapture --test-threads=1
```

At the next [substantial batch](windows-native-goal.md), first compare actual draws with unchanged resources and outputs, independent of the root ABI. Require matching geometry, counts, depth, color and motion outputs across held-out inputs, including invalid counts and divergent branches. Collect per-stage physical registers, spills, active waves, stalls and marked draw time under scheduling alone, final indices alone and both. Use instrumented and uninstrumented controls. Preserve the fallback if physical pressure or dependency latency worsens. Investigate 1cd9's long pixel loops separately. Its existing rematerialization profile and 135-value peak make loop-dependent live ranges a more useful target than enabling a mesh pass there. Continue the independent [fullscreen replay](../scripts/native/fullscreen/README.md) for 7c64. Native parity remains open.
