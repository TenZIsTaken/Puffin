# Isolated compute selector replay

The opt-in [compiler passes](../crates/larp-shader/src/emit/bitcode/opt/selector.rs) replace
26-way integer decisions with a private 32-word lookup. `LARP_SCALAR_SELECTOR=1`
targets two masked scalar programs. `LARP_WAVE_SELECTOR=1` targets the two
paired regions in a third program on NVIDIA wave32. Each physical invocation
represents two logical lanes. A successful vote implies both have resolved
their results on every participating thread. All later paths must preserve
those results. Disabled lanes retain their initial values and cannot use an
arbitrary carried word as an address.

## Reproduce the private export

Use a clean PowerShell with the Windows SDK tools on PATH and `$lab` pointing
at the private lab. Keep all output there. The three-line ASCII ID file
contains `5cf00dc39042edaf`, `940c2635dc1312f4`, `be6ce5d849d51127` in that
order. Leave both selector switches unset. The ignored test calls the
[exporter](../crates/larp-shader/src/emit/bitcode/opt/selector/fixture_tests.rs)
before the ordinary switch checks.

```powershell
$run = Join-Path "$lab/tests" ("selector-" + [guid]::NewGuid().ToString("N"))
$plan = Get-Content "$lab/variants/render04/plan.json" -Raw | ConvertFrom-Json
foreach ($p in $plan.B.psobject.properties) {
    if ($p.Name -ne 'LARP_DRAW_RECORDS') {
        [Environment]::SetEnvironmentVariable($p.Name, $p.Value, 'Process')
    }
}
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
$env:LARP_TEST_SHADER_RECORDS = "$lab/seed/cache/pipelines/created-shaders.bin"
$env:LARP_TEST_OBSERVED_IDS = "$lab/tests/selector-ids-01.txt"
$env:LARP_TEST_OBSERVED_DIR = "$run-control"
$env:LARP_TEST_SELECTOR_DIR = "$run-export"
cargo test --locked -p larp-shader --lib --features host -- observed_bindings --ignored --test-threads=1 --nocapture
```

Require a passing test, all three full shaders validated, no declines and
`complete.txt` in the fresh export. The harness imports the first scalar
graph and both paired graphs in their original instruction order, resolves
external operands from raw input records, then applies the production
planners to the isolated graphs. It requires all three programs to agree
on every lookup value. It validates and signs all four kernels before writing.
The additional `routes` transformation and surrounding shader work are excluded.

The [independent reference](../scripts/native/selector/prepare.py) derives
its constants from the original scalar programs and checks the paired graph
against the reviewed full-program wave trial. Reuse that private trial.

```powershell
$out = "$run-native"
$trial = "$lab/tests/wave-trial-03"
$prepare = "scripts/native/selector/prepare.py"
$source = "scripts/native/selector/native.hlsl"
python -IB $prepare "$run-control" $trial $out
$options = '-T','cs_6_6','-E','main','-HV','2021','-Ges','-WX','-O3','-Qstrip_reflect','-I',$out
dxc.exe @options -Fo "$out/scalar.native.dxil" -Fc "$out/scalar.asm" $source
dxc.exe @options -D PAIRED=1 -Fo "$out/wave.native.dxil" -Fc "$out/wave.asm" $source
python -IB $prepare "$run-control" $trial $out --seal "$run-export"
```

Stop on any failed command or seal mismatch. The seal covers the marker,
table and six distinct signed kernels. The first native attempt duplicated
the scalar program. Keep it excluded.

## Audit and scope

The private `selector-fixture-01` and `selector-native-02` dumps use compute
6.6, 64 threads per group, WaveSize 32, raw t0 and u0 in space 1. Comparing
`dxc -dumpbin` bodies after numbering SSA values and labels by first use
matched all 89 scalar decision instructions in both original programs and
both 339-instruction paired regions. The matching replacement sequences
contain 3, 9 and 19 instructions. Counts include branches and PHIs.

| Complete isolated body | Original | Transformed | Independent HLSL |
| --- | ---: | ---: | ---: |
| Scalar | 102 | 16 | 13 |
| Paired | 735 | 85 | 86 |

Dispatch in x only. Bind the first payload byte after each 64-DWORD guard.
Scalar invocations read and write one word. Paired invocations read 12
words and write eight, auxiliary A/B then primary A/B for each region.
Input words 0–1 and 4–5 hold the two pairs of keys, 2–3 the enable bits,
6–7 the disabled second keys and 8–11 the second primary and auxiliary
carries. Bit 31 of word 2 suppresses both regions and all writes. Compare
the complete seeded output including skips and guards against the
[CPU oracle](../scripts/native/selector/oracle.hpp).

Both Puffin wave arms issue three four-word reads before checking the skip.
The independent HLSL reads four words first, then six more only on the active
path. It omits the unused disabled keys and the ordinary address clamps.
Even the maximum x dispatch keeps these buffer offsets below the clamp.
Keep these differences in timing comparisons. The fixture excludes textures,
surrounding waves, real input frequencies and whole-shader register pressure.
These static counts establish neither GPU speed nor game performance.
