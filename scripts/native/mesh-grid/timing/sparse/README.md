# Sparse additive raster for grouped b7a8 commands

The [centered trial](../README.md) generated about 3.10 ns per covered sample at all three high-overlap biases, consistent with a single-pixel blend bottleneck. This companion holds the two original verified DXILs, input pack, count shader, three PSOs, grouped publications, masks and restoration checks fixed. It reduces overlap by sampling an edge of the projected geometry. The 384-packet interval provides four times as many repetitions as the centered trial. Compare arms **within** the same experiment. Work and raster state differ between experiments.

## Geometric proof

The original CPU preflight validates all four groups on direct and typed paths, and the 48 grouped coverage hashes. The sparse sample coordinates were chosen by integer geometry search on those inputs before device work. Each has a nonzero direct and redirected result and no live triangle touches a tested sample on an edge. [sparse.hpp](sparse.hpp) reconstructs the ordered primitive indices and vertices from the pack and uses signed integer edge determinants. Independently, [verify.py](verify.py) decodes the packed group and stream addresses, intersects edges with a horizontal line using rational arithmetic and tests the point strictly between intersections. It checks all eight inputs and both the sparse and centered samples. Zero-area primitives are excluded from coverage and retained in primitive counts.

| Bias | Sample in original 256×256 viewport units | Group hits 0 to 3 | Direct row | Redirected typed row |
|---|---|---|---:|---:|
| 0 | (128,128) | 0,0,1,2 | 3 | 8 |
| 1 | (136,32) | 0,0,0,3 | 3 | 12 |
| 2 | (146,32) | 0,0,0,5 | 5 | 20 |
| 3 | (152,44) | 0,0,0,1 | 1 | 4 |

All ordinary rows still dispatch the same four workgroups. The selected typed path redirects each group to the original fourth group only in the already admitted mixed and short profiles. The count PS is still live. The result cannot verify primitive order, shading, all exported attributes or time spent solely in mesh instructions.

## Rejected raster and independent diagnosis

The first build translated a 1×1 viewport to place the desired geometric point at the center of output pixel (2,0). The CPU oracle and assembly audit passed. `sparse-grid-01/gpu-01.log` (SHA-256 `c782918e025e802de4b6058d5b955e08d9a4fad67c40d97ea3bae916a68aed2e`) failed its first noncentral preflight on job 1, arm again. The body pixel held zero instead of 4,608. No timing intervals were admitted.

[diagnose.py](diagnose.py) derives a separate executable without a measurement branch. It reports eight raw words per image, expected values, MS invocations, generated primitives and PS invocations for every arm and job. All eight variants were specified before collecting `sparse-probe-01/gpu-01.log` (SHA-256 `6ee99bf35ab84dc25ac9a1c87276d5ec6c46bb6c5b55964942f045eab7458f20`). Exit 3 means the matrix completed with mismatches. [probe_report.py](probe_report.py) independently verifies their classification. The file is diagnostic evidence only.

| Probe | Viewport and body scissor | Rejected out of 72 |
|---|---|---:|
| center | Original centered 1×1, whole target | 0 |
| fraction | Translated 1×1, whole target | 54 |
| crop | Same translation, one pixel | 54 |
| wider | Expand only X to an integral left origin, one pixel | 0 |
| taller | Expand only Y to an integral top origin, one pixel | 54 |
| margin | Fixed 16×16, one pixel | 0 |
| integral | Per-bias dimensions for two integral origins, one pixel | 0 |
| full | Original scale of 256×256, one pixel | 0 |

All 576 observations retained expected mesh invocation and primitive counts, both terminal and seed pixels and all five guards. The 162 mismatches were exactly the three failing variants at biases 1 through 3 across all six arms. The body generated zero PS invocations in each failure. For example, bias 1 placed the X bounds at 1.96875 and 2.96875. Its sample center was inside while the full pixel cell was not. The pattern agrees with limiting raster work by integer viewport bounds. It does not establish a specific hardware or driver mechanism. Expanding only Y had no effect, and expanding only X preserved the same geometric sample and restored coverage. The evidence excludes a grouped-only failure and a blend-only error.

## Fixed-margin protocol

[margin.py](margin.py) keeps the original and rejected fixtures intact. It requires the pinned source versions and a new directory outside the checkout. The fixed plan is byte-identical to the 384-packet sparse plan. The body uses a single 16×16 viewport with origin (2.5 − x/16, 0.5 − y/16), exactly representable for all four points. Each sample is at least two pixels from all viewport edges. The rasterizer scissor includes only pixel (2,0). The full scissor is restored for the centered terminal dispatch **inside** both clocks on every arm. The common centered seed establishes ordinary state before the clocks. All arms use the same source records and physical geometry, heap and raster state at a given job. Every run publishes all four rows per grouped call even for a short prefix. The verified count never approaches the integer precision limit of binary32.

Keep the original [grouped](../../GROUPED.md) SDK and shader proof prerequisites and the [centered](../README.md) generated headers. In an isolated x64 SDK shell, run the CPU checks first.

~~~powershell
$lab = "$HOME\PuffinLab"
$py = "$lab\venv\Scripts\python.exe"
$s = (Resolve-Path scripts/native/mesh-grid/timing/sparse).Path
$w = Join-Path $lab 'tests/margin-grid-repro'
$inputs = @("$lab\tests\mesh-grid-01\inputs.bin",
            "$lab\tests\mesh-sharedcontrol01\b7a81f5b96f4ca93.packed.dxil",
            "$lab\tests\mesh-batch-01\b7a81f5b96f4ca93.batch.dxil")
& $py -IB "$s\test_sparse.py"
if ($LASTEXITCODE) { throw 'offline controls' }
& $py -IB "$s\margin.py" $w
if ($LASTEXITCODE) { throw 'source guards' }
Push-Location $w
try {
    cl.exe /nologo /W4 /WX /permissive- /std:c++20 /EHsc /O2 /utf-8 /I"$lab\tests\geometry-01" /FAs /Famargin.asm /Fomargin.obj /Femargin.exe margin.cpp /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'build' }
    & $py -IB "$s\check_listing.py" margin.asm
    if ($LASTEXITCODE) { throw 'review changed measured assembly' }
    & .\margin.exe --cpu @inputs > cpu.log
    if ($LASTEXITCODE) { throw 'CPU preflight' }
    & $py -IB "$s\margin_report.py" cpu.log $inputs[0] --mode cpu
    if ($LASTEXITCODE) { throw 'independent preflight' }
} finally {
    Pop-Location
}
~~~

[check_listing.py](check_listing.py) requires the exact optimized x64 gather, measured loop, query code, centers and scissor constants from the reviewed MSVC listing. Both grouped loops gather all 128 bytes at each 40-byte packet stride. Relative to the centered version, the trial changes loop extents and terminal addressing for 384 packets, plus the common scissor restore. Retain hashes and child status separately. The listing does not authenticate the linked binary.

In a scheduled hardware window only, use the same merged UTF-8 receipt procedure as the centered test. Require the child to exit 0 separately. `--measure` includes both verification blocks. [margin_report.py](margin_report.py) checks the raw eight DWORDs for every recorded image before comparing work, schedules and timestamps. Missing, partial, mislabeled or reordered rows fail. The independent host timings charge publication, dispatch and ordinary state restoration. They exclude the cost of runtime eligibility, collecting row pointers, command submission and queue waits.

~~~powershell
& "$w\margin.exe" --measure @inputs > "$w\gpu.log" 2>&1
if ($LASTEXITCODE) { throw 'device failed' }
& $py -IB "$s\margin_report.py" "$w\gpu.log" $inputs[0] --detail > "$w\report.json"
if ($LASTEXITCODE) { throw 'receipt rejected' }
~~~

To inspect the historical refusals offline, use `verify.py` for the 1×1 version and `probe_report.py` for the matrix. `prepare.py` supports packet counts 96, 384 and 1,536 for reproducing the original experiment. Only 384 has a reviewed assembly listing. The fixed-margin build has no other packet count. The failed hardware experiment must remain rejected.

~~~powershell
& $py -IB "$s\verify.py" "$lab\tests\sparse-grid-01\cpu.log" $inputs[0] --mode cpu
& $py -IB "$s\check_listing.py" "$lab\tests\sparse-grid-01\sparse.asm" --mode sparse
& $py -IB "$s\probe_report.py" "$lab\tests\sparse-probe-01\gpu-01.log" $inputs[0] --status 3
~~~

## Observations

`margin-grid-01/gpu-01.log` (SHA-256 `09a25e9068f75633adad609454f87f98f8d5770be436645851b3d264a9888085`) completed with exit 0, 144 pre/post checks, 864 measured intervals, 169 completed lists and 8,064 exact raw pixel words. There were no sub-microsecond samples. The observed duration GCD was one QPC tick and 32 direct-queue ticks. The table shows median paired duration ratios over twelve sweeps, summing the four bias intervals for each arm within each sweep. Lower is faster.

| Profile | CPU A/A | CPU group/direct | CPU group/cached | CPU burst/direct | GPU A/A | GPU group/direct | GPU burst/direct |
|---|---:|---:|---:|---:|---:|---:|---:|
| plain | 1.0048 | 0.4868 | 0.4534 | 2.4316 | 1.0002 | 0.9968 | 1.4023 |
| mixed | 0.9939 | 0.4752 | 0.6122 | 2.4608 | 0.9993 | 0.9973 | 1.3003 |
| short | 0.9898 | 0.9931 | 1.1587 | 5.0814 | 1.0000 | 1.0008 | 1.9871 |

Across the two complete counterbalanced blocks, CPU group/direct was 0.498 and 0.509 for plain, 0.433 and 0.474 for mixed, 0.940 and 1.019 for short. Even the slowest grouped/direct CPU sweep on each full profile was below 0.70. In contrast, grouped GPU duration on mixed reached 1.242 in one sweep and 1.038 in the second block. Retain all observations. GPU savings are unproven. The plain direct median increased from 14.8 µs to 241.5 µs from bias 0 to bias 3 while covered samples dropped from 4,611 to 1,952 and generated primitives increased from 7,685 to 639,392. Single-pixel blending no longer explains the dominant cost at every bias. The measurements still include mesh execution, rasterization, command processing and the terminal draw.

Prioritize long compatible four-row runs with one restoration, subject to independent command ordering, side-effect, lifetime and material proofs. The short stream offers no reliable host advantage over ordinary cached setters. Rebinding at every packet was costly on both clocks. This is a component test of two translated programs with synthetic resources. It establishes neither whole-game performance nor parity with an independent native renderer.
