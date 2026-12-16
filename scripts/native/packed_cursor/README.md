# Reusing packed index words on a mesh workload

This [offscreen D3D12 runner](replay.cpp) compares three ways to traverse the same four synthetic index streams. It isolates the cost of repeatedly fetching one DWORD for adjacent bytes in the [4d13 access pattern](../../../docs/windows-packed-records.md). It uses no game inputs, translated shaders or pipeline caches. The actual [Puffin transformation](../../../crates/larp-shader/src/emit/bitcode/opt/packed_cursor.rs) has its own SDK and instruction checks. This benchmark models its loop mechanism in HLSL.

| Arm | Traversal | Source |
| --- | --- | --- |
| A | Fixed bindings. Read a DWORD on every visit and shift by the low two bits of the counter times eight. | [Previous fixed singles](../mesh_bind/records.hlsl) compiled unchanged with INDEXED=0 |
| B | Fetch only when the low two bits are zero. Use the low byte, then carry the high bytes shifted right by eight. Keep the equality exit and 256 cap on the visit index. | [Cursor](records.hlsl), NATIVE=0 |
| C | An independently written outer loop advances by four visits. It loads one word, unrolls the four constant shifts and guards each partial tail. | [Native traversal](records.hlsl), NATIVE=1 |

The three arms use one fixed root signature, eight b0 DWORDs, the same sparse singleton raw views at t0 through t2 in space 2 and one result UAV at u0 in space 1. The raw views preserve buffer bounds and remain immutable through the last fence. The 16-bit source row addresses a 912-byte record. The four streams begin at offsets 24, 4, 64 and 44, with independent source and record bias fields of 0, 4, 8 or 12 bytes. In C the largest source word starts at 65535 × 912 + 64 + 252 + 12 = 59,768,248, below the clamp. Null and shortened views still observe normal descriptor bounds. B retains the clamp.

All arms decode the same unsigned byte and visit the same branch-dependent 60-byte records. The first two streams read t1 and the second two read t0. The long path includes repeated conditional fields. The shorter path conditionally loads a second group. Geometry is one degenerate triangle per 128-thread group. There is no pixel shader. The native comparison holds the record arithmetic, output and binding interface fixed, so it measures alternatives for index traversal only.

## Evidence required before timing

* [The original CPU oracle](../mesh_bind/oracle.hpp) supplies the exact three allocations, all 83 jobs, expected bits, guard regions and placement mutations from the [binding experiment](../mesh_bind/README.md). Cases 0–63 exercise every bias triple. Cases 64–74 trace individual visit fields with inactive lanes, partial tails, both watchdog outcomes, all byte values in every position, record swaps, wrong biases, moved and shortened views, shaped nulls and the maximum row. Cases 75–82 exercise the timed inputs. Their output uses a position-dependent, rolling unsigned checksum per lane and stream.
* [The independent reader](../../translation_packed_benchmark.py) regenerates input and oracle digests, binds all six binaries to the exact CPU receipt and checks the schedule. The CPU SHA-256 includes line endings. Keep the executable, generated headers, disassemblies, source revision, clocks and logs together in a private directory. Reject any unaccounted change.
* [The SDK checker](structure.py) independently disassembles all six signed programs. It pins both historical A binaries, checks the four loop regions, handles, offsets, masks, conditional B load, backedge carry and C's four-step induction and tail guards. It follows the native start on each incoming PHI edge. The 912-byte stride clears the low nibble, so OR with the low four or bias bits is exact where the aligned operand is proven. [Mutation checks](test_structure.py) exercise incorrect strides, masks, offsets, shifts, phase and unroll indices in memory. These checks cover the selected access structure. They do not establish every arithmetic expression, the generated hardware instructions or device performance.
* Require exact GPU outputs, including unchanged sentinel words, and expected MS invocations and primitives with zero AS, VS and PS invocations for every arm. The preflight compares 87,197,640 DWORDs. The timed checks compare 14,160,384 more. The log records expected hashes and counts. The executable performs the actual GPU comparison. A checksum collision cannot be excluded for the summary cases. The separate trace cases check each individual field.

## Reproduction

Use a fresh x64 Visual Studio SDK shell with Windows SDK 10.0.26100.0, DXC 1.9.2602.17, and the repository's Python dependencies. The CPU work below does not create a device. Use a new directory per compilation.

~~~powershell
$src = (Resolve-Path scripts/native/packed_cursor).Path
$audit = (Resolve-Path scripts/translation_packed_benchmark.py).Path
$py = "$HOME\PuffinLab\venv\Scripts\python.exe"
$out = "$HOME\PuffinLab\tests\cursor-reproduction"
New-Item -Path $out -ItemType Directory -ErrorAction Stop | Out-Null
Push-Location $out
try {
    foreach ($t in 0,1) {
        foreach ($i in 0,1,2) {
            $s = "ms$t$i"
            if ($i -eq 0) {
                $source = "$src\..\mesh_bind\records.hlsl"
                $def = 'INDEXED=0'
            } else {
                $source = "$src\records.hlsl"
                $def = "NATIVE=$($i-1)"
            }
            dxc.exe -T ms_6_6 -E main -Ges -WX -O3 -D"TRACE=$t" -D"$def" -Fh "$s.hpp" -Vn $s -Fo "$s.dxil" -Fc "$s.txt" "$source"
            if ($LASTEXITCODE) { throw $s }
        }
    }
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /Foreplay.obj /Fereplay.exe "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'C++ compilation failed' }
    & $py -IB "$src\structure.py" $out | Set-Content -Encoding ascii structure.json
    if ($LASTEXITCODE) { throw 'DXIL structure failed' }
    & $py -IB "$src\test_structure.py" $out
    if ($LASTEXITCODE) { throw 'Unexpected mutation acceptance' }
    .\replay.exe --cpu | Set-Content -Encoding ascii cpu.log
    if ($LASTEXITCODE) { throw 'CPU preflight failed' }
    $pin = (Get-FileHash cpu.log).Hash
    & $py -IB $audit cpu.log --mode cpu --cpu-sha256 $pin --out cpu.json
    if ($LASTEXITCODE) { throw 'CPU receipt failed' }
    $exe = (Get-FileHash replay.exe).Hash
    Get-FileHash replay.exe,cpu.log,ms*.dxil,structure.json
} finally {
    Pop-Location
}
~~~

On the RTX 5070 Ti with fixed 32-lane waves, mesh statistics and binding tier 3, use the trusted executable in a coordinated hardware window. Optional `--gpu` performs correctness checks only, with reader mode `verify`. A single `--time` run starts with the full correctness preflight. Use reader mode `measure` for it.

~~~powershell
Push-Location $out
try {
    if (Test-Path device.log) { throw 'Retain previous evidence' }
    if ((Get-FileHash replay.exe).Hash -ne $exe) { throw 'Binary changed' }
    .\replay.exe --time | Set-Content -Encoding ascii device.log
    if ($LASTEXITCODE) { throw 'GPU execution failed' }
    & $py -IB $audit device.log --mode measure --cpu-sha256 $pin --out device.json
    if ($LASTEXITCODE) { throw 'Device receipt failed' }
} finally {
    Pop-Location
}
~~~

## Interpreting the comparison

Each interval brackets root and PSO selection, four dispatches of 48 groups and the output transition to copy source. Readback transfers lie outside the interval and force the output dependency before the next position. A list fence precedes comparison. The two profiles alternate precedence across blocks. Both use each of the six orders twice. Each labeled comparison is adjacent to an AAA block in matching positions, once candidate first and once control first per order. Retain all ticks and outliers. Reject invalid timestamps and all-A physical position median ratios above 1.35. Compare each paired change and its sign by order against the positional controls. Reusing A in all positions may reduce state changes.

| Profile per dispatch | A lane index requests | B or C lane index requests |
| --- | ---: | ---: |
| Eight visits per stream | 196,608 | 49,152 |
| Skip every eighth lane, vary from one to 32 visits | 357,888 | 97,536 |

The counts sum n or ceil(n/4) across active lanes and traversals. They describe requested index DWORDs only. Record loads, hardware transactions, register pressure, driver scheduling and divergence can dominate timing. A comparison here does not establish an effect on the entire mesh shader, real draws, frame time or native parity.

The 16 December 2026 private CPU build in tests/cursor-native-01 produced executable SHA-256 `f64954c3851183a951893dd5295d6b784828339f6251b50fc3181c49b775d7ea` and CPU log SHA-256 `b3fb9397ac0dfc0d5feefdc497016e9cae84b879439d1b654d12b54b4e624fd4`. Six disassemblies passed and all 46 mutations were rejected. A, B and C had 494, 513 and 1,498 decoded operations in their timing variants and 30, 30 and 108 static raw read sites. C duplicates record sites in its four unrolled bodies. B retains four index sites with one conditional fetch per four visits.
