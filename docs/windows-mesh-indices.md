# Single final mesh index export

The opt-in `LARP_MESH_FINAL_INDICES=1` pass replaces repeated writes to the same primitive slot with its final triangle. The exact-count path initializes a degenerate triangle and conditionally overwrites it. The [pass](../crates/larp-shader/src/emit/bitcode/mesh_indices.rs) tracks the latest three index values per lane. At control-flow joins it creates phi instructions for differing components. One final export runs under the original unsigned primitive count guard. Missing writes still emit the degenerate triangle. The last selected write wins on overlap.

The original count call and guards, vertex and primitive attributes, extra slots beyond the group size and inactive lanes retain their semantics. Require a one-dimensional group, a single count instruction, an acyclic region through one return, recognized write addresses and explicit count guards. Reject side entrances, unsupported extra writes or changed call shapes before mutation. Unpromoted, paired-lane and Metal paths stay out. [Scheduling](windows-shader-work.md) is independently selectable.

## Evidence on 16 December 2026

* [CPU path comparison](../crates/larp-shader/src/emit/bitcode/mesh_indices_tests.rs) checked 2,560 combinations across 32 lanes, 16 write masks and five counts. It also rejected six perturbed programs and an empty case without applying partial changes. The first negative fixture wrongly assumed the empty program contained a branch. Keep `mesh-abi-01.log` with the corrected `mesh-abi-02.log`.
* All three mesh sources in the leading five stats01 pairs triggered merging. Module sizes for 4d13, b7a8 and adc5 were 46,951 → 46,923, 12,856 → 12,820 and 81,520 → 81,488 bytes. Original, merged, scheduled and combined forms passed SDK validation with equal host metadata. Byte counts cannot establish machine instructions or performance.
* The [D3D12 test](../crates/larp-shader/src/emit/bitcode/mesh_indices_gpu_tests.rs) compares an [independent HLSL reference](../crates/larp-shader/src/emit/bitcode/reference_mesh.hlsl), the original emitter and the transformed emitter. A CPU model predicts coverage on eight tiles using the top-left edge convention. Every channel matched exactly across three programs × twelve cases × 32 × 16 pixels, or 73,728 channels of RGBA32_FLOAT. Cases include zero, partial, full and clamped counts, missing, alternating and overlapping writes. Reference DXIL SHA-256 `2d4d15e18e0c833580f9fad5c044bef137722ef8a9cdb1547637597d5046f8a6`. Log `mesh-device-01.log`. This synthetic test shares the target and pixel program. It cannot establish correctness of arbitrary game bodies, actual PSOs or scheduling. It collected no timings.
* The [catalog reader](../scripts/translation_link_candidates.py) joined the frozen creation records to the stats01 shader cache. Of 9,050 unique two-stage mesh and pixel pairings and 6,166 mesh sources, five mesh keys were unclassified. Fifty had fewer cached output elements than the original. Four pairs with reductions of 20 → 1, 23 → 2 and 22 → 1 were selected before testing. Both masks and each mixture of promoted and unpromoted shaders produced 32 mandatory links. All 128 base and linked module checks passed and retained metadata. See `link-catalog-01.log` and `link-mixed-01.log`. Creation records do not supply draw frequencies. These are compiler tests, with no driver linking, actual replacement execution, Metal execution or declared-output pruning claim.

## Reproduction

In the private isolated SDK shell described in [the dense row study](windows-dense-user-data.md), use a fresh process per test with unrelated switches absent. Keep the raw shader records and local compiler outputs private.

```powershell
$lab = "$HOME\PuffinLab"
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
$env:LARP_TEST_SHADER_RECORDS = "$lab\seed\cache\pipelines\created-shaders.bin"
$env:LARP_TEST_GRAPHICS_PAIRS = '4d13d75c51c8ffca+0fb6c60a7fb33330,b7a81f5b96f4ca93+43e24028d4a1faef,7affbd5bbaa830f3+7c649c422f6208e4,adc5c689b0552cc2+64ea0f3428db6a24,25ebc92075b62822+1cd9bc634417a981'
$env:LARP_TEST_GRAPHICS_MODE = 'adaptive'
$env:LARP_TEST_MESH_PASSES = '1'
$env:LARP_MESH_SCHEDULE = 'report'
cargo test --locked -p larp-shader --features host --lib -- mesh_indices::tests mesh_schedule indexed_srvs::tests sources_includes --test-threads=3
cargo test --locked -p larp-shader --features host --lib -- profiled_graphics_pairs --ignored --nocapture --test-threads=1
```

For the separate coverage check, choose a fresh output file.

```powershell
$env:LARP_TEST_NATIVE_MESH = "$HOME\PuffinLab\tests\mesh-ref-repro.dxil"
dxc.exe -T ms_6_6 -E main -O3 -Fo $env:LARP_TEST_NATIVE_MESH crates/larp-shader/src/emit/bitcode/reference_mesh.hlsl
if ($LASTEXITCODE) { throw 'native compilation failed' }
cargo test --locked -p larp-shader --features host --lib -- native_mesh_coverage --ignored --nocapture --test-threads=1
```

For the mandatory relinks, use the SDK validator and input file above, again in a clean shell.

```powershell
$lab = "$HOME\PuffinLab"
& "$lab\venv\Scripts\python.exe" -B scripts/translation_link_candidates.py $lab
$env:LARP_TEST_SHADER_RECORDS = "$lab\seed\cache\pipelines\created-shaders.bin"
$env:LARP_TEST_GRAPHICS_PAIRS = '052e365ca656d85f+345231746a0ecdbf,052e365ca656d85f+89d5a095bc21a6dd,2475023fb5517763+fbea37db116d7554,3c2a9ba9910ad06f+e68d618069143449'
$env:LARP_TEST_REQUIRE_LINK = '1'
$env:LARP_MESH_SCHEDULE = '1'
$env:LARP_MESH_FINAL_INDICES = '1'
$env:LARP_DENSE_USER_DATA = '1'
$env:LARP_INDEXED_SRVS = 'adaptive'
cargo test --locked -p larp-shader --features host --lib -- profiled_graphics_pairs --ignored --nocapture --test-threads=1
```

### Combined compiler run

For `mesh-stack-01.log`, add `LARP_TEST_GRAPHICS_STACK=1`, `LARP_TEST_GRAPHICS_MODE=adaptive` and `LARP_MESH_EARLY_COUNTS=1` to the mandatory relink environment. First use the five leading pairs from the first command block with `LARP_TEST_REQUIRE_LINK` absent. Then use the four relink pairs with `LARP_TEST_REQUIRE_LINK=1`. Use a separate process for each. Both passed on 16 December. The combined geometry programs kept the same host metadata as adaptive indexing. All non-mesh programs in the five pairs retained their exact adaptive bytes. The three mesh modules changed from 46,707 → 46,667, 12,768 → 12,736 and 81,356 → 81,320 bytes. The mixed-stage checks additionally required a real link, both for ordinary and unpromoted interfaces.
