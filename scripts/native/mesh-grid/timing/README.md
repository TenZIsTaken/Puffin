# Grouped mesh publication on a D3D12 direct list

This experiment asks when replacing K ordinary mesh commands with one Y-indexed dispatch pays for its 32-word publication and the return to the ordinary PSO. It uses the exact archived b7a8 original and grouped modules, the 48 [admitted fixtures](../GROUPED.md) and the original additive count PS. It tests a synthetic consumer of a translated shader. It cannot establish eligibility of real command runs, material output, production overlap order, native parity or end-to-end speed.

## Work and controls

Each interval reads one immutable device-local input set. [Base](../geometry/base.hpp) supplies the original mesh-visible eight-DWORD b0, three bounded SRV ranges in one table, resident resources, additive PSO and completion checks. Its second signature slot holds the grouped signature, which differs only in b0 size. All three PSOs use the same pixel program. The generated geometry headers included by Base supply no shaders to these PSOs.

The direct seed command establishes actual ordinary state on pixel 0 before both clocks. The 96 packets write pixel 2. A final ordinary command inside both clocks changes only the viewport and consumes the terminal row on pixel 4. This charges deferred signature restoration. All eight R32_FLOAT pixels, including the five guards, must match the exact CPU prediction on every interval. There are no color clears, queries for pipeline statistics, readbacks, fences or heap changes inside the timing intervals. Every arm uses the same change of viewport and terminal dispatch.

| Arm | Publication in the timed interval | Final state |
|---|---|---|
| direct, again | Identical instructions, eight words per active row on the original signature | Already ordinary |
| cached | Same, skipping the setter only if all eight words match | Already ordinary |
| wide | Original MS, 32-word signature, zero tail once, eight words per active row | Restore once |
| group | Gather all 32 words from four source pointers per packet, then DispatchMesh(4,K,1) | Restore once |
| burst | Same grouped dispatch, enter and restore for each packet | 96 restorations |

Each switch binds the PSO, signature and SRV table. Each restoration also writes the last active eight-word record. Cost receipts include the terminal dispatch. Switch counts are the number of calls **each** to SetPipelineState, SetGraphicsRootSignature and SetGraphicsRootDescriptorTable. Grouped arms gather 3,072 DWORDs per interval, including initialized inactive rows for partial packets. The gather reads the actual eight-word b0 arrays, never the oracle's flattened records. Input decoding, eligibility decisions, pointer selection, allocation and cross-list synchronization are outside timing. Real implementation costs for those remain unknown.

* **plain** repeats the original four-row alternating stream, 384 rows per interval.
* **mixed** uses the independently validated redirected typed lookup and cycles the eight complete four-row masks, 384 rows.
* **short** uses the same redirected resources and cycles prefixes of one, two and three rows, 192 rows.

The entire 256×256 input oracle runs on CPU first. The tiny device viewport projects the same integral coordinates onto a 1×1 area in multiples of 1/256 pixel. [plan.hpp](plan.hpp) proves its center lies strictly inside every live triangle and checks the degenerates. Counts stay below 2²⁴. Pure MS timing without any observable output would permit dead-code elimination. Even this one-pixel raster can be limited by serial blending, so examine the low-coverage cases separately. The additive consumer cannot observe permutation of overlapping fragments. The CPU trace replays every published word and dispatch against the pinned grouped records, checks terminal state and setter totals, and rejects active-word, unused-tail, dispatch-size, terminal-value and state corruption. The gather checks all 256 address combinations using four distinct sentinel rows.

## Build and verify

Run in a fresh native x64 SDK shell with MSVC 14.44 and the same reviewed headers as [geometry](../geometry/README.md). Use the existing protected lab inputs and run the grouped interpreter and DXIL audit before admitting different archives. No device is created by the commands below.

~~~powershell
$lab = "$HOME\PuffinLab"
$src = (Resolve-Path scripts/native/mesh-grid/timing).Path
$py = "$lab\venv\Scripts\python.exe"
$work = Join-Path $lab 'tests/timing-grid-repro'
$inputs = @("$lab\tests\mesh-grid-01\inputs.bin",
            "$lab\tests\mesh-sharedcontrol01\b7a81f5b96f4ca93.packed.dxil",
            "$lab\tests\mesh-batch-01\b7a81f5b96f4ca93.batch.dxil")
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
Push-Location $work
try {
    cl.exe /nologo /W4 /WX /permissive- /std:c++20 /EHsc /O2 /utf-8 /I"$lab\tests\geometry-01" /FAs /Fatiming.asm /Fotiming.obj /Fetiming.exe "$src\timing.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'timing build' }
    & $py -IB "$src\listing.py" timing.asm
    if ($LASTEXITCODE) { throw 'assembly review required' }
    & $py -IB "$src\test_report.py"
    if ($LASTEXITCODE) { throw 'receipt controls' }
    & .\timing.exe --cpu @inputs > cpu.log
    if ($LASTEXITCODE) { throw 'CPU preflight' }
    & $py -IB "$src\report.py" cpu.log --mode cpu
    if ($LASTEXITCODE) { throw 'independent CPU audit' }
} finally {
    Pop-Location
}
~~~

[listing.py](listing.py) checks the reviewed optimized MSVC listing. The gather loads pointers at offsets 0, 8, 16 and 24. It copies sixteen bytes at a time to every offset through 112. Both grouped loops call it inside the 40-byte packet stride over 3,840 bytes, then set 32 words and issue the selected Y count. The ordinary pair shares a loop. The validator pins normalized instructions of the recording and query paths, including the measured call between QPC reads. A compiler or source change can require a new assembly review. Retain the actual build log, listing, executable digest and command. A listing alone does not authenticate a linked executable.

In an approved isolated hardware window, run **one** full measurement. Route both streams to a single UTF-8 file in original order and retain the child exit code. The verifier expects the exact RTX 5070 Ti adapter line after CPU admission, a 1 GHz direct queue and 10 MHz QPC. A verification-only run uses `--gpu` and `--mode gpu`.

~~~powershell
& "$work\timing.exe" --measure @inputs 2>&1 > "$work\measure.log"
if ($LASTEXITCODE) { throw 'device comparison' }
& $py -IB "$src\report.py" "$work\measure.log" --detail > "$work\report.json"
if ($LASTEXITCODE) { throw 'incomplete or inconsistent receipt' }
~~~

Each arm runs a statistics check before and after measurement. Require exact mesh invocations, generated primitives including degenerates, pixel invocations, image bits and completion. Both six-sweep blocks put each arm in each slot and after every other arm once per workload and bias. The second block reverses each order. CPU uses QPC around recording. GPU uses adjacent direct-queue timestamps around the corresponding commands. Timings exclude fence waits, submission and initialization. Readbacks are disjoint within a list and reused only after its fence. All observations are retained, including noisy A/A pairs. No clock subtraction or CPU/GPU summation is justified.

## First private observation

`tests/timing-grid-01/gpu-01.log` SHA-256 `bd4e43f2104919ea3de7d0419322525b1fd19d74d44cd75be7c74653042e5c79` passed with 144 verification intervals, 864 timed intervals, 8,064 exact pixel checks and 169 completed lists. For each profile, sum each arm across the four biases within one sweep, divide paired sums, then take the median over twelve sweeps. Smaller ratios mean lower duration.

| Profile | CPU A/A | CPU group/direct | CPU group/cached | CPU burst/direct | GPU group/direct | GPU group/direct at bias 0 |
|---|---:|---:|---:|---:|---:|---:|
| plain | 1.006 | 0.546 | 0.522 | 2.522 | 1.0000 | 1.080 |
| mixed | 1.021 | 0.584 | 0.721 | 2.650 | 1.0002 | 1.066 |
| short | 0.989 | 1.044 | 1.158 | 4.924 | 1.0016 | 1.074 |

The two complete blocks favor long, full groups on CPU even against cached setters. The short group/cached block ratios were 1.150 and 1.239. Per-packet restoration was costly in every profile. CPU A/A varied substantially across sweeps, particularly on short streams. GPU time at biases 1–3 scales closely with overlap, about 3.10 ns per covered sample. This is consistent with a single-destination blend bottleneck and leaves the mesh mechanism unresolved. Low-fill bias 0 showed GPU regressions, especially for per-packet switching. These data support investigating long homogeneous runs only. They provide no basis for enabling the transformation in gameplay.
