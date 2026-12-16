# Fixed bindings across observed shader programs

The 16 December 2026 census supports a broader experiment. **Replace complete indexed SRV suffixes with separate fixed tables** where the final stage and pair budgets allow. Keep an existing unindexed bundle intact. Compare mixed raw and texture programs as well as pure raw programs. Only the [reconstructed mesh loop](../scripts/native/mesh_bind/README.md) has a hardware result for this specific binding comparison. This census measures static applicability.

## Evidence and selection

The [selector](../scripts/translation_observed_programs.py) checks the original private route reports and the VICPSHD1 seed. It rejects missing sources, ambiguous 16-hex BLAKE3 prefixes and disagreement between the observed stage and the container. It preserves full digests and ordered graphics pairs, including mesh-only draws, compute and warm02 RT suffixes.

| Route profile | Build | Window frames / segment | Named events |
|---|---|---:|---:|
| stats01, intrusive counters | c5a200bb2360-20261215213957 | 3,432 / 3,523 | 56 |
| warm02, no pipeline counters | c5a200bb2360-20261215213210 | 3,608 / 3,716 | 49 |

The 64 distinct events name 97 sources. The two last-stage reports and stats01 query rows add 40 sources. Those summaries overlap event costs and stay separate. Rank the 41 shared events by the smaller of the two products of reported ms per observed frame and observed frames divided by all window frames. Preserve missing rows as censored. Exclude the known grading replacement pair 7aff+7c64 from eligibility. A profile key alone cannot identify the active variant, exact PSO, or hardware time attributable to a particular stage.

## Findings

The [layout audit](../scripts/translation_observed_layout.py) checked 137 ordinary and 71 quad modules. Each of the 1,192 index words had one resolved heap producer and one matching uniform SRV annotation. It traces b0 rows and lanes with the NVIDIA USER_ZERO dependency for graphics and static rows for compute. Natural-loop membership uses CFG back edges to dominators. Sites include dimension queries. Counts exclude unrelated heap chains, samplers, t252 list reads and promoted root views. Do not add quad and ordinary counts to estimate execution.

| Ordinary stage | Indexed modules / selected | Indexed views / table views | Dependent sites | Sites in loops |
|---|---:|---:|---:|---:|
| Compute | 26 / 26 | 433 / 782 | 6,153 | 2,390 |
| Mesh | 36 / 37 | 77 / 105 | 1,268 | 416 |
| Pixel | 53 / 71 | 347 / 982 | 3,679 | 162 |
| Vertex | 3 / 3 | 8 / 38 | 61 | 12 |

Selected shared events below use shortened IDs. The time column ranks the whole event. Sites and projected root DWORDs use the ordinary forms.

| Rank | Event | Reported ms / window frame | Sites / in loops | Adaptive → singles |
|---:|---|---:|---:|---|
| 1 | 4d13 + 0fb6 | 0.283 | 41 / 33 | 17+21 → 16+18 |
| 3 | 25eb + 1cd9 | 0.212 | 4 / 0 | 10+20 → 9+20 |
| 4 | be6c | 0.194 | 447 / 0 | 61 → 59 |
| 5 | 5cf0 | 0.169 | 135 / 118 | 40 → 41 |
| 6 | adc5 + 64ea | 0.160 | 85 / 77 | 14+26 → 16+23 |
| 7 | ef54 + 94d2 | 0.134 | 197 / 0 | 13+31 → 14+34 |
| 20 | a53a | 0.068 | 365 / 213 | 53 → 52 |
| 22 | 5a51 | 0.066 | 386 / 208 | 57 → 56 |

Prioritize 5cf0 with 75 and 28 loop sites on its first two raw views, and adc5 with 40 and 15 plus 22 on its pixel partner. Test be6c separately for texture-heavy use outside natural loops. Two views feed 176 and 48 sites. Use a53a and 5a51 for compute trials without root growth. The busy 1cd9 pixel program already keeps 41 fixed SRVs in one bundle.

Restricting the **entire indexed group** to raw shape 11 leaves 51 ordinary modules, including just one compute program, 2,537 of 11,161 sites and 566 of 2,980 loop sites. Allowing mixed stages to stay adaptive reaches at least one raw-only stage in 21 of 40 matched events across both forms, seven with loop use. Only eight qualify on every indexed stage. Mixed programs contain much of the raw work.

## Constraints for a trial

The index suffix of user data maps to the **prefix** of the sorted table list. Bit 8 in its register words indicates a retained bundle. For adc5 the first two entries are indexed and the last 14 already occupy one table. Subtract the current padded user width, add the padded prefix width and charge one root DWORD per restored singleton. Preserve the carried cost of all other bindings. Reinstating an original bundle costs one parameter for that bundle. Its contiguous range still needs CPU publication and descriptor lifetime checks.

Both forms must fit the 28 geometry, 36 pixel and 64 compute stage budgets and the combined 64-DWORD limit. Singles fit 39 of 40 shared non-replacement events, 17 without stage growth. For 5bd9+3989 the ordinary pair costs only 14+38 but exceeds the pixel cap. Restoring the original partition fits 40, including 20 without growth. Quad 64ea costs 27 versus 23 ordinary. Keep PSO retries and decline paths.

Before deployment require [matching accesses and shifts](windows-mesh-bind.md), original descriptor identity and null behavior, compatible indirect commands, actual host admission, exact output and matched CPU and GPU measurements. These static sites do not measure trips, lane participation, compiler scheduling, driver stalls or expected gains.

## Reproduce privately

Use the lab Python with blake3 and SDK 10.0.26100.0 x64. In a clean shell use the [nine adaptive switches](windows-mesh-bind.md) with LARP_MESH_BIND and LARP_DRAW_RECORDS unset. For an independent export use a fresh absolute directory.

~~~powershell
python -IB scripts/translation_observed_programs.py $lab $fresh
$env:LARP_TEST_SHADER_RECORDS = "$lab/seed/cache/pipelines/created-shaders.bin"
$env:LARP_TEST_OBSERVED_IDS = "$fresh/sources.txt"
$env:LARP_TEST_OBSERVED_DIR = "$fresh/adaptive-01"
cargo test --locked -p larp-shader --lib --features host -- observed_bindings --ignored --nocapture --test-threads=1
~~~

The auditor pins the original archive including the exact SDK log with elapsed time. Use it directly on the archived evidence. A new run needs a separately reviewed receipt. Require Wave32 NVIDIA limits 999999 and 606782, 208 validated modules, zero declines and identical per-module BLAKE3 digests for a reproduction.

~~~powershell
python -IB scripts/translation_observed_layout.py "$lab/tests/observed-01" $dxc "$fresh/layout-audit.json"
python -IB scripts/tests/test_translation_observed_programs.py
python -IB scripts/tests/test_translation_observed_layout.py
~~~

Private observed-01 SHA-256 receipts follow. The scripts pin both profile files, the seed, selection, settings, layout, validator transcript and SDK binaries. The audit records module SHA-256 and BLAKE3 values.

| File | SHA-256 |
|---|---|
| sources.txt | 436f0668dc3b25d0420b13e1a4dbd1826ee9775bb285011a2a675b394c8db0a1 |
| selection.json | 8648435d5f62ea062a3b37dcd75f98575b34b0a6c3c165cb0e54c251129b1d3e |
| adaptive-01/layout.tsv | b5d8b81f75e7b2ef6b5fead8801dcbfe9dfb8c2e49acaf07c6a2325f3942a2c7 |
| layout-audit-01.json | 235d604fa8c78416503d2e47d28bb72a59f3349f69054bb3e7288b4b75c26e59 |
