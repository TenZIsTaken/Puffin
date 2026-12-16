# Guarded pixel record reads

**Keep this pass disabled.** On the recorded synthetic workload the guarded shader took longer than the scalar control in all six permutations for both view-length groups. These measurements cover a hot 256 × 128 pixel workload on one 10de:2c05 Wave32 device. They cannot establish game timing, memory savings, wave occupancy or whole-application parity.

## What runs

The [Rust fixture](../../../crates/larp-shader/src/emit/bitcode/opt/guarded_stride/fixture_tests.rs) emits two SDK-validated pixel shaders through the production compiler, disabling only the guarded pass for the control. A separate [native HLSL implementation](native.hlsl) uses the actual bias to tighten its bound. The [shared selector harness](../select-raw/README.md) uses [stride-specific inputs and a second CPU oracle](fixture.hpp) when built with `PUFFIN_STRIDE`. Keep its six length and digest checks intact.

All three arms use the same oversized fullscreen triangle and `R32G32B32A32_UINT` render target. Pixel-visible `b0` holds four DWORDs. The directly indexed heap has a null descriptor at slot 0, a bounded 32,768-word RAW index SRV at slot 1, and four bounded RAW views on one 4,096-word allocation at slots 2–5. Each view repeats with byte biases 0, 4, 8 and 12.

| Cases | Timing domain | DWORDs in the view |
|---|---|---|
| 0–3 | `long_views` | 4,096 |
| 4–7 | `long_views` | 4,095 |
| 8–11 | `short_views` | 23 |
| 12–15 | `short_views` | 22 |

Each pixel executes one to eight iterations. Its index selects an 84-byte record with a wrapping 32-bit product. The scalar arm reads offsets 4 through 76 in steps of 4, wrapping before the unsigned clamp and bias. Every word contributes to a four-channel integer digest. The candidate uses four 4-word reads and one 3-word read only if the entire range including the maximum 12-byte bias fits the view and clamp. Otherwise it retains all 19 scalar reads. The resulting 92-byte requirement admits only base zero in a 23-word view and no base in a 22-word view.

Both timing domains contain mixed addresses. The left half stays in bounds on the long views. The right half includes boundary pairs, saturated offsets and indices that wrap into valid data. Every eighth column discards, while a final fine horizontal derivative still requires each discarded pixel’s value for its neighbor. A zero clear before every verification draw fixes the discarded outputs. Neither domain isolates one branch.

## Reproduce in a separate workspace

Start in the checkout in a fresh PowerShell 7.4+ native Windows x64 developer shell with Cargo, DXC and MSVC on PATH and no inherited `LARP_*` overrides. The recorded setup used Windows SDK 10.0.26100.0 and MSVC 14.44.35207. Use two unused private paths. Preserve the original logs and inputs.

```powershell
$root = (Get-Location).Path
$src = Join-Path $root 'scripts/native/guarded-stride'
$runner = Join-Path $root 'scripts/native/select-raw/replay.cpp'
$env:LARP_TEST_GUARDED_STRIDE = "$HOME/PuffinLab/tests/guarded-new-inputs"
$dest = "$HOME/PuffinLab/tests/stride-new-build"
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
foreach ($key in 'MESH_FINAL_INDICES','MESH_SCHEDULE','MESH_EARLY_COUNTS','DENSE_USER_DATA',
                 'BOUNDED_STRIDE_LOADS','PACKED_RECORDS','TABLE_FORWARD','MESH_SHARED_PREFIX') {
    [Environment]::SetEnvironmentVariable("LARP_$key",'1','Process')
}
$env:LARP_INDEXED_SRVS = 'adaptive'
$env:LARP_GUARDED_STRIDE = 'report'
cargo test --locked -p larp-shader --features host --lib -- guarded_stride_device_inputs --ignored --nocapture --test-threads=1
if ($LASTEXITCODE) { throw 'emission' }
$null = New-Item -ItemType Directory -Path $dest -ErrorAction Stop
Push-Location $dest
try {
    dxc.exe -T ps_6_6 -E pixel -Ges -O3 -WX -Fh native.hpp -Vn native_shader "$src/native.hlsl"
    if ($LASTEXITCODE) { throw 'PS' }
    dxc.exe -T vs_6_6 -E fullscreen -Ges -O3 -WX -Fh vs.hpp -Vn vertex_shader "$src/native.hlsl"
    if ($LASTEXITCODE) { throw 'VS' }
    cl.exe /nologo /W4 /WX /permissive- /std:c++20 /EHsc /O2 /utf-8 /DPUFFIN_STRIDE=1 /I. /Foreplay.obj /Fereplay.exe "$runner" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'build' }
    & ./replay.exe --cpu $env:LARP_TEST_GUARDED_STRIDE
    if ($LASTEXITCODE) { throw 'CPU' }
} finally { Pop-Location }
```

The private `guarded-emit-01` receipt shows 4,486 control bytes, 4,982 candidate bytes, 19 slow reads and five fast reads. The compiler's modeled peak rose from 29 to 30. The independent CPU checks must agree on 524,288 UINT4 pixels. Investigate any digest difference before using changed binaries.

For a separately scheduled device run, use `--gpu` for correctness alone or `--measure` for the complete experiment on a quiet GPU. Capture standard output without re-encoding it.

```powershell
$log = Join-Path $dest 'measure.log'
if (Test-Path -LiteralPath $log) { throw 'choose an unused log path' }
& "$dest/replay.exe" --measure $env:LARP_TEST_GUARDED_STRIDE > $log
if ($LASTEXITCODE) { throw 'GPU' }
python -IB scripts/translation_select_timing.py --stride $log
```

The [timing auditor](../../translation_select_timing.py) checks the device, shader identities for control and candidate, distinct native hash, schedule, timestamp order and both verification receipts. Compare the reported native hash with the archived one separately. The runner verifies 48 full images before and after timing, including 32,768 pixel invocations, three vertices and one primitive per verification draw. Each of six blocks uses a different permutation of the arms across all 16 cases and rotates the first case by five. Each timestamp interval covers 32 draws with the same input. The 9,216 timed draws have no intervening clears, statistics queries or readbacks. These intervals exclude CPU recording and provide no individual draw distribution.

## Recorded experiment

The private `stride-hw-01/measure-01.log` recorded a 1 GHz timestamp frequency. Each row retains 48 intervals, including all outliers. Units are microseconds per draw, calculated from integer timestamp differences divided by 32 and converted with the recorded frequency.

| Domain | Arm | Minimum | Median | Mean | Maximum |
|---|---|---:|---:|---:|---:|
| Long | Scalar | 2.774 | 2.938 | 3.062750 | 9.490 |
| Long | Guarded | 3.329 | 3.522 | 3.621021 | 8.745 |
| Long | Native | 3.418 | 3.733 | 3.721833 | 3.862 |
| Short | Scalar | 1.999 | 2.1065 | 2.208292 | 7.192 |
| Short | Guarded | 2.223 | 2.5475 | 2.662542 | 10.128 |
| Short | Native | 2.228 | 2.8155 | 2.784354 | 3.218 |

The aggregate guarded time exceeded control by 18.23% on long views and 20.57% on short views. Each block ratio sums the eight intervals per arm within its domain before division. Keep the short-view 10.128 µs guarded interval in block 0, case 13. Both scalar means were lower than this independently implemented HLSL reference. The data do not identify the underlying hardware cause or predict effects on other workloads.

| Original artifact | SHA-256 |
|---|---|
| `replay.exe` | `484fb9f204ca93c7e3aa4be04dba75762cc695bfa2f540249c59efd05928ec0a` |
| Native PS, 5,872 bytes | `7fe28ef1953deca4fd2073eef3b55bf4acae3c2e7ca2739d8b19b63aac904734` |
| Each 48-image verification | `714e2ac3544c1d6170df814b5e01e0ff0bef3064a4b3a4d1f3758f732b2b5002` |
| `measure-01.log` | `d395f443e0c06900b69c8b1257caff972394091a4e34ac2975d8512d569928fb` |

Run the [offline tests](../../tests/test_translation_select_timing.py) without a GPU. The optional log test pins the original private file and compares every block ratio and mean with independently summed raw ticks. Omit the environment variable for synthetic tests only. Use the auditor above for a newly collected log.

```powershell
$env:PUFFIN_STRIDE_LOG = "$HOME/PuffinLab/tests/stride-hw-01/measure-01.log"
python -IB scripts/tests/test_translation_select_timing.py -v
```
