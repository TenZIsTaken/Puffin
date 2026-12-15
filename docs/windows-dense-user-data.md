# Compact user-data rows in translated shaders

## Why change the interface

The console register layout can leave large holes between the words actually read by a shader. The translated DXIL reads those physical words from a root constant buffer. Its original size rounds the highest index plus one to four words. The binder zeros padding and compares the whole block, and the first setter under a new signature sends the entire block. The hardware cost of a word depends on the driver, root signature and shader. Reduced storage alone cannot quantify that cost.

A preliminary read of the frozen VSH5 cache sampled all entries in shards 00, 20, 40, 60, 80, a0, c0 and e0. Each key-bound digest verified. The 660 entries had 85 distinct user-data layouts. One recurring layout had a table at 9, a constant at 14, the NVIDIA zero word at 17 and packed SRV shifts at 18. That requires 20 words for four values. Shader cache entries are unweighted, can include several variants of one shader and do not imply actual draws.

## Candidate

Use `LARP_DENSE_USER_DATA=1` only in isolated experiments. This switch changes the compiler and pipeline cache identities independently of the [runtime programs](windows-frame-programs.md). The usual shader source hash also changes with this build, so prime even the control before comparing warm gameplay. Keep private caches for each arm.

[Lowering](../crates/larp-shader/src/emit/lower.rs) enumerates live user inputs in original register order after resolving phis and before lane pairing, cleanup and final metadata. The [relocation pass](../crates/larp-shader/src/emit/bitcode/user_rows.rs) validates every use of the specific user-buffer handle and the matching single-use load, extract and optional row addition. It requires sorted unique indices below 64 and an actual reduction in padded size. Unknown expressions, missing words, shared loads or other unaccounted handle uses leave the entire original representation intact. The compiler changes only the row and component, physical host index and declared buffer extent. Source slots, kinds and offsets are preserved.

NVIDIA graphics loads retain their runtime addition of the original zero word. Its own read stays at a fixed row. Both loads and extracts are updated even if the same value is requested repeatedly. `USER_GROUP_BASE` remains discoverable by kind for split dispatches. Replacements and lean compilation through the unpromoted interface keep their original layouts. The Metal path is excluded. Linked mesh and pixel shaders still have to pass the existing exact interface checks. Physical indices used in debug capture selectors must refer to the selected translation.

## Paired check on 15 December 2026

Run the following in the configured SDK shell. Use a clean environment, no title or live device, and a frozen, private pipeline cache. The ignored test changes simulated target settings for its process. Run it alone.

```powershell
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
$env:LARP_TEST_SHADER_RECORDS = "$HOME\PuffinLab\seed\cache\pipelines\created-shaders.bin"
cargo test --locked -p larp-shader --features host --lib -- user_rows sources_includes
cargo test --locked -p larp-shader --features host --lib -- frozen_shader_pairs --ignored --nocapture --test-threads=1
```

The [test](../crates/larp-shader/src/emit/bitcode/user_rows_tests.rs) streamed 19,044 records and selected distinct containers by the first BLAKE3 byte before translation. It requested NVIDIA and a maximum wave size of 32. It checked both outputs through the Windows SDK validator and required identical host metadata after removing the expected physical relocation and emitted bytecode. Unchanged sizes required byte-identical DXIL. Unsupported inputs had to fail identically. The sample digest in record order was `1d2200168dcb893f665b9dfdd58ce406ced398038d06b093c08769be142d28bb`.

The first attempt failed on seven vs six inputs. Freed space affected the retry that selects promoted resources. Retaining the original pre-packing promotion budget corrected the discrepancy. Both groups were reused to test the fix and count as development data.

| Prefix | Inputs | Failed in both | Smaller | Original DWORDs | Packed DWORDs | Compute shaders | With NVIDIA zero |
|---|---:|---:|---:|---:|---:|---:|---:|
| 00 | 73 | 1 | 70 | 1,280 | 424 | 10 | 60 |
| 01 | 73 | 0 | 69 | 1,308 | 452 | 11 | 60 |

The validator accepted all 290 resulting modules. Five focused CPU tests passed, including a full-register oracle on 256 sparse layouts. There is no game performance, GPU accuracy, stability or native equivalence result here. The next evidence should cover unseen shader hashes, linked and unpromoted variants, the same source words through isolated GPU readback, and real mesh/pixel passes under the actual driver. Include full-resolution temporal image comparisons for flashing and stale input regressions. No promotion on a visual discrepancy.

The historical `v072_cache_compat` source snapshot was already stale at c5a200b. Its pinned translator digest starts with `634856ef` and the pre-change source digest computed with its length-prefixed normalized input algorithm starts with `ed21d239`. Preserve that test and its history. No claim of cache compatibility with a previous translator is made.

## Held-out compiler and offscreen results

With the production compiler fixed at 4ee5e47, the preselected A4 and A5 groups had digest `ab137206d752381e50bd9ab432b306816b9b643127429d366138174f271029f8` in source order. Run each check alone after the SDK and private input setup above.

```powershell
$env:LARP_TEST_SHADER_SAMPLE = 'holdout'
cargo test --locked -p larp-shader --features host --lib -- frozen_shader_pairs --ignored --nocapture --test-threads=1
cargo test --locked -p larp-shader --features host --lib -- sparse_and_packed_readback --ignored --nocapture --test-threads=1
```

| Prefix | Inputs | Failed in both | Smaller | Original DWORDs | Packed DWORDs | Compute shaders | With NVIDIA zero |
|---|---:|---:|---:|---:|---:|---:|---:|
| A4 | 65 | 0 | 64 | 1,216 | 380 | 9 | 55 |
| A5 | 78 | 0 | 71 | 1,356 | 396 | 10 | 62 |

All 286 modules passed validation. The 21 unpromoted pairs with second hash byte below 32 were byte-identical including metadata. These static counts have no draw weights. A4 and A5 are now observed data for future changes.

The [driver check](../crates/larp-shader/src/emit/bitcode/user_rows_gpu_tests.rs) used five synthetic input layouts, each compiled both ways through the actual relocation code and DXIL emitter. Three included dynamic row addressing. Each compute pipeline processed 32 full, partial and repeated bindings into distinct 256-byte records using a root UAV. Every word matched the original register model including reversed reads and sentinels, across 320 dispatches and 20,480 words. There was no presentation. This does not test real game outputs, graphics stages, PSO linking or the title binder.
