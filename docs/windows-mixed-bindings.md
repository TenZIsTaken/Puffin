# Mixed binding of frequently read buffers

The [observed layout census](windows-observed-layout.md) found 2,980 static access sites inside loops using indexed SRVs in the 137 ordinary shaders. The earliest views often carry a large share of those accesses. Keeping every view in a separate descriptor table would also increase CPU work for rarely used resources. The experimental layout keeps up to four early raw buffers fixed and leaves later views indexed. Run it only with `LARP_HOT_TABLES=loops` and the nine adaptive flags from [the mesh experiment](windows-mesh-bind.md). Leave `LARP_MESH_BIND` unset.

## What changes

The [compiler](../crates/larp-shader/src/emit/bitcode/indexed_srvs/hot.rs) selects a prefix of the original single tables. Each handle must be a distinct, consecutive raw view with at least four cyclic loads, and the group must have at least twelve before optimization. It keeps the largest eligible prefix that fits the original promotion budget. The actual root cost can grow relative to adaptive. The geometry, pixel and compute limits remain 28, 36 and 64 DWORDs. The register assignment, original raw shifts and any remaining physical bundle are unchanged. If the whole indexed group moves back to single tables the index words vanish. Otherwise each surviving index word records the same prefix length above bit 8. The cache rejects inconsistent partitions.

The [host planner](../crates/larp-gpu/src/pipeline/host.rs) walks fixed tables, indexed views and any final bundle in the original order. Physical b0 reads, descriptor indices, shape checks and register numbers are verified against actual driver inputs. A valid shader alone does not prove that a runtime descriptor resolves to the intended bytes.

## 16 December evidence

The [offline comparison](../scripts/translation_hot_tables.py) checks the original signed-off inventory, shader containers, raw and typed reads, shape, loop membership and data dependencies. Of 208 ordinary and quad variants, 182 matched byte for byte. For 12 more the remaining operations had an identical schedule after accounting for the binding change. The other 14 reorder pure scalar operations within a basic block. All 26 kept the checked data flow and order of operations with effects.

| Ordinary stage | Programs changed | Fixed views | Affected static sites | Inside loops |
|---|---:|---:|---:|---:|
| Compute | 15 | 41 | 2,751 | 1,841 |
| Mesh | 9 | 25 | 423 | 411 |
| Pixel | 1 | 1 | 9 | 9 |
| Total | 25 | 67 | 3,183 | 2,261 |

The 84fa pixel program also changed in its quad variant. Count it once. The 64ea pixel program retained its original bundle decision. The program set touches 15 of 40 matched events after excluding the known grading replacement. Some translations never reach the device. In particular, 6d7fe7745ab9c6d8 uses installed compute code in both configurations. Its BLAKE3 code and interface receipts match. Exclude that program from runtime savings. The 2,261 count describes translated shader text only. It does not weight branch execution, loop trips, frequency, latency or instruction overlap.

* The [driver preflight](../crates/larp-gpu/src/pipeline/created/driver.rs) admitted ten graphics pipeline states from nine pairs and fourteen translated compute states in both arms. Each matched its archived bytes and binding plan. The fifteenth compute state used the identical installed replacement. No fallback was required.
* The [synthetic device test](../crates/larp-shader/src/emit/bitcode/indexed_srvs_gpu_tests.rs) matched 21,504 DWORDs over 224 dispatches, including 128 single-descriptor mutations. It uses direct, indexed and mixed layouts, two heaps, explicit nulls, bounds and typed accesses, and a two-trip loop of twelve live raw sites.
* On the 5cf0 compute shader the first two views account for 103 loop sites and the root grows from 40 to 42 DWORDs. ADC5 grows from 14 to 16 for 55 sites. The 4d13 root shrinks from 17 to 16. The [earlier isolated mesh timings](windows-mesh-bind.md) are separate. This experiment has no gameplay score.

## Reproduction

Use a private copy of the staged assets with the same SDK and device limits as the [census](windows-observed-layout.md). Run `observed_bindings` in a new process with the same source list, changing only the additional hot-table switch. Select an unused output folder. Use `cargo test --locked -p larp-shader --lib --features host -- indexed_srv_heap_readback --ignored --nocapture --test-threads=1` in the isolated SDK environment with WARP unset for the independent synthetic readback.

~~~powershell
$base = "$lab/tests/observed-01"
python -IB scripts/translation_hot_tables.py $base "$base/loops-01" --out "$base/new-audit.json"
~~~

The retained loops-01/layout.tsv SHA-256 is `28d82c90d1f8c0b8121dff7f092e6287f2241d85b7a12fc363494450889ed7df`. The loops-audit-01.json SHA-256 is `a4e84475453a2b647a572ca0b0d1a22b0fd2ec54cfa3d98db1b4a5ac1066a704`. Use tests/hot-driver-01 for graphics and hot-driver-02 for compute. The first compute run correctly rejected the installed code. Keep that failure separate. The second requires the exact installed file for 6d7f in each arm.

For a new driver check, set LARP_TEST_LAYOUT_DIR to each arm's export, LARP_TEST_PSO_CACHE to the same sealed seed and LARP_SHADER_REPLACE to a fresh matching stage. Use the Agility exports in [the mesh instructions](windows-mesh-bind.md). Choose the 15 changed ordinary compute IDs via LARP_TEST_COMPUTE_IDS and require LARP_TEST_EXPECT_COMPUTE_REPLACEMENTS=6d7fe7745ab9c6d8. Use archived_compute_layout in its own process. Use archived_graphics_driver with LARP_TEST_GRAPHICS_PAIRS naming each unique observed pair that contains a changed ordinary stage. Compare both arms with independent caches and unchanged settings. Keep the trial opt-in until real frames, image comparisons, CPU setter costs and GPU counters justify it.
