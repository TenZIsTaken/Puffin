# Packed record traversal on D3D12

This standalone correctness check isolates the byte selection and 60-byte record loads studied in [the mesh analysis](../../../docs/windows-packed-records.md). It uses generated data and a single 128-thread compute group. There are no title inputs, timing queries, window, swap chain, cache writes or changes to the game.

## Implementation

* [The CPU oracle and generator](oracle.hpp) create deterministic raw buffers from an unsigned 32-bit seed. The oracle indexes individual bytes and chooses DWORD fields directly. Each early exit leaves the rest of the trace untouched.
* [The scalar HLSL control](records.hlsl) includes the signed correction, packed width, per-field address clamp and independent 256-trip watchdog. The native version loads one index word for up to four iterations, selects bytes with constant shifts and uses direct, contiguous `Load2`, `Load3` and `Load4` operations. Neither version crosses a gap to fill a vector.
* [The fixture](fixture.cpp) uses three raw SRV descriptors for indices, records and jobs, and a separate raw UAV for the result. It keeps the input address biases independent and starts each live SRV 16 bytes into its allocation. Shortened descriptors end before the physical data does. Null SRVs have a description and no backing resource. All resources and descriptors survive until the fence completes.

Each lane receives an index byte origin, record byte bias, equality exit and two mode bits for entry and field selection. For a lane that enters, an equality exit of zero or above 256 reaches the watchdog. The first 32 lanes pair every combination of 0, 4, 8 and 12 byte biases with both field selection modes. They traverse a permutation of all 256 record IDs. Further lanes include random sequences, inactive work and tails of one, two or three valid packed bytes.

Every visit has 16 output words, consisting of the selected byte followed by 15 record fields. The two synthetic selection paths use the last field as flags. Zero flags permit vector loads so a shortened view exercises partially present vectors. Untouched fields, inactive lanes and post-exit visits must keep their sentinel. The test compares every bit including special floating-point bit patterns stored as unsigned integers.

There are 25 cases per seed. One uses the complete data, 18 truncate the last record at successive DWORD boundaries across all four record biases, three truncate the index stream, and two replace one SRV at a time with a null view. The last flips one bit of the first packed byte. The oracle requires the first trace entry to change and all later entries to remain identical. Both shaders must reproduce the changed result. A mismatch prints the first failing case, arm, lane, iteration and column and exits unsuccessfully.

## Reproduce

Use an x64 Visual Studio developer shell with C++20, the Windows SDK and DXC. From the checkout, choose a fresh directory outside the repository. Only run the DXIL you compile here. Shader files supplied to the executable are trusted.

```powershell
$src = (Resolve-Path 'scripts/native/packed').Path
$work = Join-Path $HOME 'PuffinLab/packed-reproduction'
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
Push-Location $work
try {
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /Fo"packed.obj" /Fe"packed.exe" "$src\fixture.cpp" /link d3d12.lib dxgi.lib
    if ($LASTEXITCODE) { throw 'C++ build failed' }
    foreach ($seed in '0', '517', '4294967295') {
        & .\packed.exe --cpu $seed
        if ($LASTEXITCODE) { throw 'Oracle coverage failed' }
    }
    foreach ($mode in 0, 1) {
        dxc.exe -T cs_6_6 -E main -O3 -Ges -WX -D "NATIVE=$mode" -Fo "sm66-$mode.dxil" "$src\records.hlsl"
        if ($LASTEXITCODE) { throw 'Shader build failed' }
    }
    Get-FileHash sm66-*.dxil
    & .\packed.exe --gpu 517 sm66-0.dxil sm66-1.dxil
    if ($LASTEXITCODE) { throw 'Packed record comparison failed' }
} finally {
    Pop-Location
}
```

## Compare Puffin's emitted programs

The [ignored Windows test](../../../crates/larp-shader/src/emit/bitcode/opt/packed/device_tests.rs) builds the same synthetic traversal in Puffin IR. It starts with scalar raw reads of float fields and bitcasts their values for lossless comparison. Every translated index and field access retains the original wrapping guard and the ordinary address clamp before optimization. Two independent zero-entry counters implement the equality exit and watchdog. The last record field determines the path within each lane's selected mode. Branches separate groups of reads. Within each group the trace stores follow its reads so the test needs no motion across a store.

Both arms run the normal module optimizer with the same pass mask. Only the candidate sets the module's packed-record flag. This tests the pass in a compute wrapper while production eligibility remains restricted to mesh shaders. The generator checks that the simplifier recognizes the original loop, that both optimized modules still read 27 static DWORDs across all paths and that the candidate makes fewer raw read calls. This count includes four job words and one index word. The generator then uses the same ordinary compute cleanup, validates the two distinct containers with the Windows SDK and writes a fresh directory. The read counts describe IR before that last cleanup. Inspect the signed containers separately when attributing the emitted code.

Use the same checkout, developer shell, `$work` directory and newly compiled executable as above. Set `LARP_DXIL` to the absolute path to the x64 SDK `dxil.dll` if automatic SDK discovery is unavailable. Run the filtered test in its own process with the default optimizer settings. Generation models an NVIDIA target with 32-lane waves.

```powershell
$env:LARP_TEST_PACKED_DEVICE = Join-Path $work 'compiler'
try {
    cargo test --locked -p larp-shader --lib --features host packed_record_device_programs -- --ignored --nocapture --test-threads=1
    if ($LASTEXITCODE) { throw 'Program generation failed' }
    $base = Join-Path $env:LARP_TEST_PACKED_DEVICE 'base.dxil'
    $packed = Join-Path $env:LARP_TEST_PACKED_DEVICE 'packed.dxil'
    Get-FileHash $base, $packed
    & "$work\packed.exe" --compiler 517 $base $packed
    if ($LASTEXITCODE) { throw 'Compiler comparison failed' }
} finally {
    Remove-Item Env:LARP_TEST_PACKED_DEVICE
}
```

Both modes bind four contiguous raw descriptors in one version 1.0 descriptor table. The compiler mode uses `t0` indices, `t1` records and `t2` jobs in space 2, then `u0` trace in space 1. HLSL uses space 0 throughout. Use the matching mode for each pair. The generated data, descriptor bounds, dispatch dimensions, sentinel fills, readback, CPU oracle and all 25 cases are identical. Passing both comparisons at one seed establishes bit equality on the visited cases via that common oracle. This test cannot establish production mesh eligibility, mesh output equivalence or speed.

## HLSL evidence on 16 December 2026

CPU coverage passed for all three seeds. The offscreen RTX 5070 Ti check passed at seed 517. Both shaders matched all 13,107,200 words per arm across 598,150 active visits and all 25 cases. The deliberate substitution was detected. The first check used `cs_6_0`, which emitted legacy buffer loads. The second used `cs_6_6` to exercise DXIL raw-buffer loads with explicit masks and 4-byte alignment. Both passed. Private logs are `packed-device-01.log` and `packed-device-02.log` under `$HOME\PuffinLab\packed`.

| DXC 1.9.2602.17, SM 6.6 | SHA-256 |
| --- | --- |
| Scalar | `cb8f0bd585bad618c3473943381c616a9866fa8f69a3248b017d9547c1f0da23` |
| Native | `de926c5935d84e93d93573b7ae664e77f47831068f87380185bf2bce1854fc10` |

The HLSL exercise establishes synthetic record-load behavior on this device. It does not execute Puffin, validate the compiler pass, reproduce mesh scheduling or estimate throughput. The trace writes are intentionally intrusive. An independent real-input reference still needs the active resources, loop inputs, exit predicates and all live results captured under the original draw's ordering. Compare those against the original and candidate before measuring any isolated loop, then validate the complete draw independently.

## Puffin compiler evidence on 16 December 2026

The filtered generator passed SDK validation. The RTX 5070 Ti reproduced the CPU oracle in both arms at seed 517 across all 25 cases, 598,150 active visits and 13,107,200 output words per arm. The changed-byte control was detected. Private logs under `$HOME\PuffinLab\packed` are `compiler-01.log` for generation and `gpu-01\build.log` and `gpu-01\gpu.log` for the offscreen helper. The signed containers are under `compiler-01`.

| Program | IR read sites by width 1 / 2 / 3 / 4 | Sites | DWORDs | SHA-256 |
| --- | --- | ---: | ---: | --- |
| base.dxil | 23 / 0 / 0 / 1 | 24 | 27 | `844556526f28b5ecc259d353b7a6fb3e14a67434c5ac357f70765f8fffe9d9de` |
| packed.dxil | 4 / 2 / 1 / 4 | 11 | 27 | `7a012c4f8262f6f06726e678d4fa5bc45fc13604f21e815f0cb3ee7554e5b055` |

These counts describe static sites before the compute cleanup. The GPU comparison covers the resulting signed programs. Dynamic transactions, execution times and production mesh outputs remain unmeasured by this check.
