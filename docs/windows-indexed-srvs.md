# Replacing promoted SRV tables with heap indices

## Architecture

The experimental `LARP_INDEXED_SRVS=1` pass with [dense rows](windows-dense-user-data.md) converts **all emitted promoted SRV views together per stage** when they fit the original root budget. This includes every actual member of a bundle. Raw shifts keep their own word. On mesh shaders the strongest opportunity is eliminating individual descriptor table setters. On pixel shaders it includes avoiding construction and copying of consecutive descriptor bundles at the cost of a larger constant payload. Measure mesh and pixel variants separately against dense rows alone. The narrower single-entry alternatives below are offline models only.

First compare direct draws and direct mesh dispatches under matched PSOs. Investigate [indirect packets](windows-root-packets.md) separately. Their current model covers draws and indexed draws only.

## Adaptive coverage and stage policy

At cc54f4b, `LARP_DENSE_USER_DATA=1` with `LARP_INDEXED_SRVS=adaptive` first tries the entire stage. If that fails the budget test it can move the complete independent prefix while keeping the entire consecutive bundle. Bit 8 of each moved input's register field identifies this layout. Every other prefix, missing marker or mixed encoding is rejected. The optional packed-bias design below remains a model.

On 16 December the same five archived source pairs covered nine of ten ordinary stages, up from seven with all-or-nothing indexing. The 7c64 pixel source moved ten independent views and kept ten bundled (root cost 35 → 29). The adc5 mesh source moved two and kept fourteen (28 → 14). The other eight ordinary costs matched the table below. In stats01 the replacement for 7c64 was active. Treat these as source examples. The [paired mesh study](windows-mesh-indices.md) gives reproduction steps and separately exercises forced relinking.

At f21e9d1, each stage remembers its actual quad, promotion, effect strip and device decisions. A refused replacement can leave one stage unpromoted. Preserve that choice through cache selection, shedding, retranslation and mesh/pixel linking. An unsupported or unknown tier suppresses indexing alone, preserving other promotions and the sibling stage. Software preparation queries its own device. Validate retained metadata against reloaded code and isolate cache keys by the effective device decision. Tests cover synthetic device decisions, links and changed metadata. Cross-device, driver and live replacement behavior still require independent validation.

## Implemented variant at 0f9d646

Use `LARP_DENSE_USER_DATA=1` and `LARP_INDEXED_SRVS=1` together. Compare against the ordinary translation and against compact words alone. Each arm needs a separately warmed private cache. The compiler hash covers both switches and the implementation source. The existing VSH5 user-data representation carries a new kind and register. Only the entire ordered suffix is accepted. The shader cache and the host pipeline builder validate this mapping. The original promotion cost still controls retry. The signature builders omit the corresponding table ranges. SM 6.6 and a positive binding tier 3 query are required for a live indexed stage. The existing unpromoted retry remains available.

The first development sample failed at record 2037. DXIL requires declaration flag bit 4 only when raw bindings remain. After removing the last such table, the annotated heap handle still has raw properties, but the declaration flag must clear. There are unit checks for retaining it with root SRV, root UAV and table UAV bindings. Keep the failed log.

### Reproduction in a configured SDK shell

Use the same isolated cache, data and target directories as the [dense checks](windows-dense-user-data.md). The tests simulate NVIDIA wave size 32 in dedicated processes. Use a clean environment with no global overrides.

```powershell
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
$env:LARP_TEST_SHADER_RECORDS = "$HOME\PuffinLab\seed\cache\pipelines\created-shaders.bin"
$env:LARP_TEST_SHADER_SAMPLE = 'indexed-holdout'
$env:LARP_TEST_GRAPHICS_PAIRS = '4d13d75c51c8ffca+0fb6c60a7fb33330,b7a81f5b96f4ca93+43e24028d4a1faef,7affbd5bbaa830f3+7c649c422f6208e4,adc5c689b0552cc2+64ea0f3428db6a24,25ebc92075b62822+1cd9bc634417a981'
cargo test --locked -p larp-shader --features host --lib -- frozen_shader_pairs --ignored --nocapture --test-threads=1
cargo test --locked -p larp-shader --features host --lib -- profiled_graphics_pairs --ignored --nocapture --test-threads=1
cargo test --locked -p larp-shader --features host --lib -- indexed_srv_heap_readback --ignored --nocapture --test-threads=1
```

| Source prefixes | Paired successes | Matching failures | Lean identical | Indexed stages | Individual tables | Bundles | Members | User words before → after |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 00, 01 development | 145 | 1 | 16 | 106 | 277 | 22 | 175 | 2,588 → 1,320 |
| C2, C3 held out | 128 | 0 | 18 | 94 | 301 | 19 | 110 | 2,240 → 1,148 |

For development use `LARP_TEST_SHADER_SAMPLE=indexed`. The held-out input digest was `30fdda0441b11d6808c94d225fda1315809ea97e784d702c72f29f48a0a401b2`. The SDK accepted both modules for every successful pair. The checks compare all other binding metadata after undoing physical relocation, assert that total root cost never grows and require identical code for unchanged layouts. The results are unweighted.

The [graphics pair check](../crates/larp-shader/src/emit/bitcode/indexed_links_tests.rs) selected the first five distinct draw pairs in stats01 by source digest. All regular and quad-masked variants passed. None of these five required a mesh relink or declared-output pruning. These are original translations. In particular the profile used a replacement for 7c649c422f6208e4.

| First stage prefix | Pixel prefix | Unmasked separate stage DWORD costs before → after | Moved indices, first and pixel |
|---|---|---|---|
| 4d13d75c | 0fb6c60a | 28 → 17 and 34 → 21 | 3 and 1 |
| b7a81f5b | 43e24028 | 26 → 13 and 35 → 24 | 1 and 5 |
| 7affbd5b | 7c649c42 | 15 → 6 and 35 → 27 | 1 and 0 |
| adc5c689 | 64ea0f34 | 28 → 16 and 35 → 26 | 0 and 5 |
| 25ebc920 | 1cd9bc63 | 21 → 10 and 36 → 20 | 3 and 0 |

The [D3D12 fixture](../crates/larp-shader/src/emit/bitcode/indexed_srvs_gpu_tests.rs) checked 64 dispatches across two heaps and four compiled compute variants. All 4,096 words matched the independent input model, including four bias values, typed uint4 reads, null slots, descriptor bounds and sparse bundle holes. No real shader bodies, graphics execution, title binder, descriptor recycling, resource aliasing or frame timings were tested by that fixture. Require independent verification of these before promotion.

## Archived evidence on 15 December 2026

Run from the repository root using Python 3 with `blake3` available. The private lab environment already has it.

```powershell
$py = "$HOME\PuffinLab\venv\Scripts\python.exe"
& $py -IB scripts/translation_indexed_srvs.py "$HOME\PuffinLab\seed\cache\shaders" --offset 0
& $py -IB scripts/translation_indexed_srvs.py "$HOME\PuffinLab\seed\cache\shaders" --offset 16
& $py -IB -m unittest discover -s scripts/tests -p test_translation_indexed_srvs.py
```

The [reader](../scripts/translation_indexed_srvs.py) decodes VSH5 with an independent implementation of the [cache format](../crates/larp-gpu/src/shader_cache.rs). It verifies BLAKE3 over each key and full body and requires a complete record. The sample fingerprint is SHA-256 over the concatenation of each 32-byte key and 32-byte digest in hexadecimal key order. Ten [focused tests](../scripts/tests/test_translation_indexed_srvs.py) passed, including malformed entries, row boundaries, bundle gaps, all-or-nothing conversion, the 64-word limit and a bias decoder across every contiguous allocation of root, raw SRV and raw UAV pairs within 16 fields.

* Offset 0 selected shards 00, 20, 40, 60, 80, a0, c0 and e0. The 660 entries match the [dense-row sampling strategy](windows-dense-user-data.md). Fingerprint `db3a9f2586114a83afefe3e060058396307e40987fa0dc945b95f0024273e020`.
* Offset 16 selected disjoint shards 10, 30, 50, 70, 90, b0, d0 and f0. There were 726 entries. Fingerprint `b854d7ce3e5e30248dc10244cfaedeb5a68262dd25acd7072025227b21ccdfba`.

Entries are unweighted translations, potentially several variants of the same shader. Cache keys do not establish an active draw, linked stage pair, replacement selection, descriptor churn or a legal packet boundary. The [archived stats01 measurements](windows-gpu-statistics.md) establish live mesh work, including the `4d13d75c51c8ffca` and `0fb6c60a7fb33330` pair. They do not identify this pair's eligibility. The promoted-view diagnostics include bundle members and other bindings. They cannot supply a single-table hit rate.

## All promoted table SRVs in one stage

Use `graphics_all_tables` and each stage's `all_tables_per_stage` fields. Require a nonempty user block and at least one emitted table SRV. Let N count emitted SRVs, T count individual tables plus one for a bundle of at least two, W be the original padded width, and L be one past the last physical user word after dense packing. Accept exactly when `round4(L + N) ≤ min(64, W + T)`. The bias word remains in L. No field shares bits. This is a block-size test. Still check the complete PSO root signature including all other stages and parameters.

| Offset | Stage | With users and SRV tables | Accepted | Singles removed | Bundles removed | Indices | Also fit dense-only budget |
|---:|---|---:|---:|---:|---:|---:|---:|
| 0 | Vertex | 10 | 10 | 16 | 1 | 18 | 7 |
| 0 | Pixel | 260 | 205 | 228 | 134 | 1246 | 47 |
| 0 | Mesh | 215 | 215 | 462 | 5 | 500 | 126 |
| 0 | Compute | 85 | 58 | 620 | 5 | 642 | 34 |
| 16 | Vertex | 6 | 6 | 11 | 1 | 13 | 4 |
| 16 | Pixel | 325 | 266 | 278 | 191 | 1732 | 49 |
| 16 | Mesh | 231 | 229 | 497 | 4 | 521 | 127 |
| 16 | Compute | 66 | 38 | 375 | 2 | 382 | 25 |

Graphics totals were **430 of 485** and **501 of 562**. Only 180 in each sample also fit if W is replaced by the dense-only width. Every candidate in the samples would have L equal to its live word count under the size gate. The archive cannot verify the compiler's instruction-level relocation checks. The largest accepted graphics block contained 20 words, with up to 15 and 16 indices respectively. These observations are specific to these samples. Never hardcode those limits.

| Offset | Accepted graphics stages | Original constants | Dense constants | Indexed constants | Root DWORDs saved vs original | Additional root DWORDs vs dense |
|---:|---:|---:|---:|---:|---:|---:|
| 0 | 430 | 8348 | 2676 | 4448 | 4746 | 926 |
| 16 | 501 | 9796 | 3116 | 5408 | 5370 | 1310 |

The last two columns include removal of T descriptor tables. These are sums across accepted cached stages, without draw weights. Pixel shaders alone account for 922 and 1,311 extra DWORDs compared with dense rows. Mesh changed by +5 and −1, vertex by −1 and 0. Of the pixel stages accepted, 117 and 160 had only a bundle. For these, spending multiple indices removes one table parameter. Splitting the ablation by stage and tracking actual bundle cache hits, copied descriptors, changed constant spans and driver time should distinguish the tradeoff.

### Implementation and correctness checks

* Freeze the original order, raw shift positions, register numbers, bundle membership, promotion retry budget and user-data provenance. Enumerate the emitted records after filtering in [Lower::run](../crates/larp-shader/src/emit/lower.rs). The index destination is L plus the ordinal in sorted emitted-register order. A register hole is absent from this count. The old [bundle resolver](../crates/larp-gpu/src/draw.rs) initializes holes with nulls to create a consecutive descriptor range. Preserve true emitted nulls and all shaped-null fallbacks. A sparse register test exercises this distinction even though neither accepted graphics sample had a bundle hole.
* Bind each view once through `promoted_table_view_slot` in the original order, before its shift and heap index are consumed. For converted SRVs bypass only contiguous-run search, bundle allocation, cache and descriptor publication. Keep source slot ownership, texture readiness, live tracking, held resources and stale-view diagnostics for every view. A direct reference to the source makes its entire lifetime observable. Test updates and reuse through the last GPU reader. Preserve the UAV bundle, sampler tables and root SRVs unchanged. One accepted pixel stage in offset 0 also had a raw table UAV.
* The [emission pass](../crates/larp-shader/src/emit/bitcode/indexed_srvs.rs) must handle the outputs of both joined-entry and loaded-entry paths of `Lower::handle`. Preserve the exact DXIL shape, component type, unsigned flag, raw-buffer feature and original resource properties. Both [Shader::finish](../crates/larp-shader/src/emit/shader.rs) and [HostShader::user_data_dwords](../crates/larp-shader/src/emit/mod.rs) must see the enlarged extent. Preserve NVIDIA's runtime zero addition on every new load. Keep the original list for bias calculation and host resolution while removing converted SRVs from DXIL declarations and PSV bindings. Audit [bound-handle and loop optimizations](../crates/larp-shader/src/emit/bitcode/opt.rs) for changes to hoisting, load counts and registers.
* Per-stage indices must reach both generic and [compiled binders](../crates/larp-gpu/src/draw/bind_program.rs) before the constant setter. Validate the `USER_INDEXED_SRV` tail. Zero every padded word. Avoid routing a new user-data code to generic host-word fallback. Null descriptors use their actual shaped slot. A failed resolver is still an error. Reject unknown metadata, wrong widths, overflow or mixed layouts before issuing any commands. Keep `list_ctx` even when the last conventional table disappears. Ensure both [pipeline signatures](../crates/larp-gpu/src/pipeline/host.rs) and [offline signatures](../crates/larp-shader/src/emit/host.rs) omit the converted parameters.
* Keep [shader cache keys](../crates/larp-gpu/src/shader_cache.rs), variant identities, DXIL reload after shedding, pipeline blobs and [manifest inputs](../crates/larp-gpu/src/pipeline/manifest.rs) distinct via [translator switches and sources](../crates/larp-shader/src/lib.rs). Preserve [replacement selection](../crates/larp-gpu/src/pipeline.rs), lean fallback and [linked metadata equality](../crates/larp-gpu/src/pipeline/mesh_prune.rs). Select a matching PSO before any draw. Never replay partial binding side effects on fallback.

The [SM 6.6 dynamic resource specification](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_DynamicResources.html) requires the direct-indexing flag and heap-before-signature order. Gate on shader model 6.6 and resource binding tier 3. The current device check explicitly tests the shader model. Require a positive tier query for the experiment. `root_flags` already requests direct indexing and `draw.rs` invalidates both root bindings on heap changes. Maintain those semantics. Direct resource access gives the driver volatile descriptors and data. Existing `table_srv_range_flags` can retain static data and explicitly preserve buffer bounds. Compare out-of-bounds and edge reads, and measure the effect of losing static binding optimizations. A descriptor cannot be repurposed while the GPU is using it.

## Alternative using single-entry tables only

| Offset | Stage | Entries | Entries with singles | Single SRVs | Raw singles | Float Texture2D singles | Views in bundles | One raw in shift word |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 0 | Vertex | 44 | 10 | 16 | 15 | 0 | 2 | 10 |
| 0 | Pixel | 300 | 91 | 248 | 100 | 125 | 2672 | 49 |
| 0 | Mesh | 218 | 215 | 462 | 461 | 0 | 38 | 212 |
| 0 | Compute | 98 | 89 | 1114 | 613 | 211 | 1090 | 9 |
| 16 | Vertex | 44 | 6 | 11 | 11 | 0 | 2 | 6 |
| 16 | Pixel | 366 | 109 | 290 | 115 | 142 | 3161 | 67 |
| 16 | Mesh | 234 | 231 | 501 | 496 | 0 | 52 | 227 |
| 16 | Compute | 82 | 68 | 899 | 497 | 166 | 1067 | 11 |

The last column counts entries with at least one separate raw table and room for a single 21-bit index. That gives **271 of 316** graphics entries with singles in the first sample and **300 of 346** in the second. Mesh alone contributed 212 and 227. Exclude compute from a graphics trial. This alternative leaves all bundles intact.

### Four-word rounding changes the budget

[HostShader::user_data_dwords](../crates/larp-shader/src/emit/mod.rs) rounds the highest physical index plus one to four words. [Shader::finish](../crates/larp-shader/src/emit/shader.rs) rounds the declared byte size to 16. A PSO uses the same rounded count for its root constants. Removing one table buys one DWORD. Appending one index after a fully occupied four-word row costs four, a net increase of three. The [packet model](../scripts/translation_root_packets.py) adds one word per index to the logical payload. Its root budget assumption needs this adjustment for the actual compiler.

For every eligible stage with an existing block, take the largest subset of k separate tables that fits without increasing that stage's cost. With original width W, append position P and one optional index stored in the bias word, require `max(W, round4(P + k − packed)) − W ≤ k`. The script excludes stages already over 64 DWORDs. None with singles exceeded the usual 28/36/64 stage budgets. Shared system SRVs affect combined PSO costs, so validate the final root signature separately.

| Offset | Graphics singles | Append after padding | Fill tail first | Dense then tail | Dense plus one packed index |
|---:|---:|---:|---:|---:|---:|
| 0 | 726 | 204 | 533 | 529 | 640 |
| 16 | 802 | 204 | 547 | 573 | 700 |

These are counts of tables across all graphics stages under the **all** shape model. Each entry is optimized independently. The broader combined policy may pack a typed or texture index, whereas the narrow alternative only packs a raw SRV. The tail starts immediately after the highest live word. Dense estimates apply the size gate from [pack_user_rows](../crates/larp-shader/src/emit/bitcode/user_rows.rs) and assume that every eligible relocation passes its instruction checks. Real compaction can reject a layout. Avoid assigning holes without proving every physical read. A recurring four-word live layout ending at index 18 has one tail slot in a 20-word block, then no free slot once compacted to four words. Keep the smaller block and seek unused bits first.

### Optional shared field for one index

[The binding planner](../crates/larp-shader/src/emit/abi.rs) assigns up to 16 raw bias pairs. [Lower::view_shift](../crates/larp-shader/src/emit/lower.rs) extracts a two-bit field and reconstructs a byte bias of 0, 4, 8 or 12. The low fields belong to promoted constant-offset root SRVs at `t_reg − 128`. The high fields are `15 − t_reg` for raw table SRVs, including bundled members, and `15 − raw_uav_shift_base − u_reg` for raw table UAVs. Retain even the converted table's original pair. Reject negative, saturated, duplicate or overlapping fields. Require exactly one existing shift input and a contiguous unused interval between low and high fields.

For 21 bits, the lowest free bit after all low fields is `offset`. Require `offset + 21 ≤ 2 × first_high_field`, using 16 if absent. In the simple contiguous case at most five pairs can be occupied. Build the bias word exactly as today. For the chosen slot, check heap membership and descriptor liveness, verify the destination mask is zero, then OR in `slot << offset`. The shader reads `(word >> offset) & 0x1fffff`. A fresh per-bind word prevents stale slot bits. The oracle exercises both current heap sizes and the last representable index. An in-range number alone provides no proof of descriptor ownership or type.

[HostHeap](../crates/larp-gpu/src/descriptor/host.rs) probes 1,000,000 or 2,097,152 slots. C02 logged 1,000,000. Twenty-one bits cover both. Reject unknown or larger heaps. Use the exact absolute slot returned by `promoted_table_view_slot`, before `host.gpu_handle(slot)`. No pointer truncation, guest table offset, title-only clamp, list encoding, `BYTES_IN_HEAP` tag or sampler index belongs in this field. Dynamic single slots and staged slots lie above the title's null slot. Preserve the full heap limit clamp. Preserve shaped null descriptors for missing, retired or incompatible views. The generic terminal null is only a final bounds guard.

## Decision at the next substantial batch

First verify candidate and ordinary translations on unseen inputs, including masked, linked, lean and replacement exclusions. Check declaration and metadata consistency with the SDK validator. Independently bind identical resources through both PSOs and compare exact GPU results across every bias, sentinels before and after buffers, shaped nulls, conflicting views, heap switches, descriptor recycling after fences, aliasing, reset and subsequent ordinary draws. Reject the variant on any mismatch, new drop or instability.

Measure changed descriptor setters and changed constant **ranges** together. [Sent::constants](../crates/larp-gpu/src/draw.rs) writes the span between the first and last changed words. A lone table change can simply become a lone constant call. Combining several changes can widen that span. Count actual direct versus already indirect mesh dispatches, intervening preparation commands and legal adjacent runs before extending the packet model. `host_signature_made` currently caches only kind and stride with no root arguments. Keep existing GPU-generated mesh arguments, clamping, epochs, query boundaries and ordering intact. Measure GPU time, invocation counts, resource residency, CPU binding, queue gaps, real frame tails and visual equivalence under the [batched testing policy](windows-native-goal.md). No game, hardware or Cargo test ran for this analysis.
