# Compiled terminal draw commands

This is a separate Windows executable for the [procedural strip scene](../README.md). It compares ten ways to render the same 4,096 resolved rows. No title files, captures, display, driver settings or Puffin runtime are involved. It requires native Windows with an NVIDIA hardware adapter as the high-performance preference and the same SM 6.6 and tier 3 checks as the original comparison.

* Split binds 8 VS and 12 PS words and four raw SRVs per draw. Combined binds 20 shared words and the same four raw SRVs.
* Native keeps the independent instancing and material hoist. It publishes the same logical input and evaluates the uniform material in the VS.
* Seven runs use the exact Combined PSO, shaders and root object. The one prebuilt command signature consumes a 128-byte record consisting of 20 constants, four aligned 64-bit GPU addresses and a four-word DrawInstanced command. Each arm has a separate upload allocation. Each ExecuteIndirect consumes 1, 2, 4, 8, 16, 32 or 64 records. Five ordinary setters restore the last draw's entire root state after **every** run, including the tail. This costs 4,096 / run length indirect calls and five times that many root setters. The packet upload is always 524,288 bytes.

## Reproduce privately

In the SDK-enabled Windows x64 shell, use a fresh directory. The generated headers must be from the same records.hlsl. The commands below rebuild them. The existing private eight matching headers can also be reused by supplying their directory to the compiler.

~~~powershell
$src = (Resolve-Path scripts/native/draw-record).Path
$out = Join-Path $HOME 'PuffinLab/tests/terminal-01'
New-Item -ItemType Directory -Path $out -ErrorAction Stop | Out-Null
Push-Location $out
try {
    $modes = 'split', 'shared', 'indexed', 'native'
    foreach ($mode in 0..3) {
        foreach ($stage in 'vs', 'ps') {
            $vertex = [int]($stage -eq 'vs')
            $name = $stage + '_' + $modes[$mode]
            dxc.exe -T ($stage + '_6_6') -E main -Ges -O3 -WX -D "MODE=$mode" -D "VERTEX=$vertex" -Fh "$name.hpp" -Vn $name -Fo "$name.dxil" "$src\records.hlsl"
            if ($LASTEXITCODE) { throw "DXC failed on $name" }
        }
    }
    cl.exe /nologo /W4 /WX /std:c++20 /O2 /EHsc /utf-8 /I. /Foterminal.obj /Feterminal.exe "$src\terminal\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'C++ build failed' }
    Get-FileHash "$src\*.hpp", "$src\records.hlsl", "$src\terminal\*", .\*.dxil, .\*.hpp, .\terminal.exe
    .\terminal.exe --cpu 26783812 > cpu.log
    if ($LASTEXITCODE) { throw 'CPU preflight failed' }
    python -IB "$src\terminal\check.py" cpu.log --mode cpu --seed 26783812
    if ($LASTEXITCODE) { throw 'CPU receipt failed' }
} finally {
    Pop-Location
}
~~~

Keep stdout as ASCII or UTF-8, stderr separate. PowerShell 7.4+ preserves redirected native stdout. Retain all tool versions, source and binary hashes, logs and exit statuses. Use matching independently recorded PCI identity, direct frequency and QPC frequency. The example is for the lab machine.

~~~powershell
$clock = '--adapter','10de:2c05','--hz','1000000000','--qpc','10000000'
& "$out\terminal.exe" --gpu 26783812 > "$out\gpu.log"
if ($LASTEXITCODE) { throw 'Device proof failed' }
python -IB "$src\terminal\check.py" "$out\gpu.log" --mode gpu --seed 26783812 @clock > "$out\gpu.json"
if ($LASTEXITCODE) { throw 'Device receipt failed' }
~~~

Only for a scheduled measurement after preflight, use a fresh output for each run. Each invocation also executes the untimed preflight before warming the timestamp path.

~~~powershell
& "$out\terminal.exe" --measure 26783812 1 > "$out\measure.log"
if ($LASTEXITCODE) { throw 'Trial failed' }
python -IB "$src\terminal\check.py" "$out\measure.log" --mode measure --blocks 1 --seed 26783812 @clock > "$out\measure.json"
if ($LASTEXITCODE) { throw 'Trial receipt failed' }
~~~

## What is checked

The CPU decodes the exact argument layout in ordinary memory using a synthetic high address that carries into the upper word. Real packets use the current bank allocation. No mapped upload data is read back on the CPU. The GPU preflight checks pipeline statistics, all color channels and untouched guards, and every clear. Immediately after each restoration it draws once onto a separate target without changing any root parameter. The witness image must contain exactly the final tile of each run. That extra raster work is confined to preflight. Every warm and timed measurement repeats the full primary image comparison.

The checker independently regenerates all images, including the inherited draws, checks actual readback hashes, scene order, calls, allocation sizes, serial fences, counts and clocks. It preserves every observation including losses and coarse timestamps. Exit codes 51 to 53 indicate signal, wait or retirement failure with potentially pending work. Discard incomplete trials as measurements and retain their failure records.

One block uses ten successive scenes, rotating a balanced sequence so every arm appears in every position and every distinct directed neighboring pair appears once. Ratios pair observations on the same scene. CPU and thread-cycle intervals include dynamic publication, allocator and list reset, recording, all restorations, close, query resolution recording and submission through fence signal. A separate interval extends through confirmed queue completion. GPU timestamps cover binding, drawing and restoration. Warmup, CPU oracles, clears, readbacks, hashing and signature creation are outside timed observations.

This is deliberately favorable to contiguous runs. It excludes state recognition, list cuts, changing signatures, table changes, queries, live resource resolution, alias handling, vertex/index setup, GPU-written arguments and real mesh draws. Disjoint pixels cannot establish ordering of overlapping draws. These measures cannot establish runtime eligibility, performance on actual gameplay or native parity.
