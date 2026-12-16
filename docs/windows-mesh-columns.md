# Linking the mesh and pixel programs together on D3D12

One mesh stage can feed several different pixel programs. The relevant question for each pair is which values a particular consumer actually reads. The three leading mesh sources from [stats01](windows-shader-work.md) have no undeclared generic outputs on these pairs. Removing whole elements by declaration alone would change none of them.

## Experiment

Use a Windows replay build with diagnostics off and `LARP_MESH_COLUMNS=1`. The [planner](../crates/larp-shader/src/emit/mesh_link/columns.rs) derives a concrete prediction from already-selected bytecode. Each generic output needs a unique consumer at the same register and starting column, with compatible width and data type. Reads must be a subset of the written components. Keep system semantics and primitive outputs intact. Remove unused generic vertex elements. For partial reads retain the original component order at the same column base. The paired lowering rewrites both store and read instructions. An attempted read from a deleted column fails. Inspect the emitted signatures against the original prediction. Retain original mesh limits and the full primitive declaration.

The [pipeline builder](../crates/larp-gpu/src/pipeline/mesh_prune/columns.rs) rejects replacements, incompatible modes, retries and unpromoted paths. It verifies both complete binding records before choosing a pair. A refusal during compilation keeps both original programs. A driver refusal retries the original bytecode under the corresponding original blob key. Cache by both source and both bytecode digests, mask, translation modes and variant. Limit retained entries to 8,192 and shader payload to 64 MiB. These are caps on this experimental cache, excluding map overhead. A full cache prevents retention only. The independent path for Metal remains separate. The environment switch is part of warm manifest identity.

## Results on 16 December

Control is the nine compiler settings from render03 B. The test uses the archived original sources, including the ordinary and quad-mask pixel variants. The [independent audit](../scripts/translation_mesh_link_audit.py) checks signatures, metadata, exact remaining operands and ordered effects. It permits an unused integer export declaration to disappear if all calls to it are gone. The adc5 case additionally requires two adjacent export regions with the identical predicate and single-entry structure. The first audit rejected these differences. Ten CPU checks cover the permitted forms and mutations. Both variants gave the same geometry results.

| Mesh + pixel | Vertex scalars removed | Declared bytes removed per 128-vertex group | Static mesh operations before → after |
| --- | ---: | ---: | ---: |
| 4d13 + 0fb6 | 0 | 0 | Unchanged |
| b7a8 + 43e2 | 2 | 1024 | 1037 → 1024 |
| adc5 + 64ea | 4 | 2048 | 8538 → 8516 |

The b7a8 values were COLOR1.w and TEXCOORD10.z. The adc5 values were TEXCOORD0.zw, TEXCOORD5.x and TEXCOORD6.z. Retained pixel operations correspond exactly after changing read locations. The independent result is in `tests/columns-audit-02.json`. The [driver test](../crates/larp-gpu/src/pipeline/created/driver.rs) accepted all 19 selected states including six b7a8 and one adc5 with the new pairs. The original 29 indexed stages and one grading twin remained available. Zero fallback stages. See `tests/archived-driver-columns01/B.log`.

Static counts do not establish the driver's final instruction schedule, mesh storage allocation, register occupancy, image fidelity or speed. Require hardware interpolation checks, actual draws, held-out coverage, whole-image comparisons and controlled timing before considering adoption.

## Reproduce the compiler check

Use the private isolated SDK shell and a new output directory. The driver test uses the larger nine-pair selection in [pipeline anticipation](windows-pipeline-anticipation.md) and the same private shader pack. The separate SDK test below uses exactly three pairs.

~~~powershell
$lab = "$HOME\PuffinLab"
$env:LARP_TEST_SHADER_RECORDS = "$lab\seed\cache\pipelines\created-shaders.bin"
$env:LARP_TEST_GRAPHICS_PAIRS = "4d13d75c51c8ffca+0fb6c60a7fb33330,b7a81f5b96f4ca93+43e24028d4a1faef,adc5c689b0552cc2+64ea0f3428db6a24"
$env:LARP_TEST_COLUMN_DIR = "$lab\tests\columns-repro"
$plan = Get-Content "$lab\variants\render03\plan.json" -Raw | ConvertFrom-Json -AsHashtable
foreach ($key in $plan.B.Keys) { [Environment]::SetEnvironmentVariable($key, $plan.B[$key], "Process") }
cargo test --locked -p larp-shader --features host --lib -- mesh_link::columns sources_completeness
cargo test --locked -p larp-shader --features host --lib -- archived_column_pairs --ignored --nocapture --test-threads=1
& "$lab\venv\Scripts\python.exe" -B scripts/translation_mesh_link_audit.py $env:LARP_TEST_COLUMN_DIR
~~~
