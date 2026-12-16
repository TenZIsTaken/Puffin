# Dependent raw SRV selection

This Windows fixture checks a texture-dependent selection of one of eight 16-byte rows, repeated for 24 components plus an independent live read. All content is synthetic. The control and candidate come from the production bitcode pipeline. Only the selection transform differs. The third program is written independently in HLSL and compiled with DXC optimization. A Rust enumerator and a separate C++ word-address implementation check every integer component. The only supported GPU at present is the local 10de:2c05 Wave32 adapter.

## Reproduce

Use an isolated native x64 Windows SDK and MSVC shell with cargo and dxc on PATH. Start in the checkout, with no inherited LARP overrides and two unused private directories. Both programs are emitted with validation. Keep SDK/compiler identities and binary hashes alongside results. The six input digests live in fixture.hpp. Investigate any difference before using changed binaries.

```powershell
$root = (Get-Location).Path
$src = Join-Path $root 'scripts/native/select-raw'
$env:LARP_TEST_SELECT_RAW = "$HOME/PuffinLab/tests/selector-new-inputs"
$dest = "$HOME/PuffinLab/tests/selector-new-build"
$env:LARP_DXIL = Join-Path (Split-Path (Get-Command dxc.exe).Source) 'dxil.dll'
foreach ($key in 'MESH_FINAL_INDICES','MESH_SCHEDULE','MESH_EARLY_COUNTS','DENSE_USER_DATA',
                 'BOUNDED_STRIDE_LOADS','PACKED_RECORDS','TABLE_FORWARD','MESH_SHARED_PREFIX') {
    [Environment]::SetEnvironmentVariable("LARP_$key",'1','Process')
}
$env:LARP_INDEXED_SRVS = 'adaptive'
$env:LARP_SELECT_RAW = 'report'
cargo test --locked -p larp-shader --features host --lib -- selected_raw_device_inputs --ignored --nocapture --test-threads=1
if ($LASTEXITCODE) { throw 'emission' }
$null = New-Item -ItemType Directory -Path $dest -ErrorAction Stop
Push-Location $dest
try {
    dxc.exe -T ps_6_6 -E pixel -Ges -O3 -WX -Fh native.hpp -Vn native_shader "$src/native.hlsl"
    if ($LASTEXITCODE) { throw 'PS' }
    dxc.exe -T vs_6_6 -E fullscreen -Ges -O3 -WX -Fh vs.hpp -Vn vertex_shader "$src/native.hlsl"
    if ($LASTEXITCODE) { throw 'VS' }
    cl.exe /nologo /W4 /WX /permissive- /std:c++20 /EHsc /O2 /utf-8 /I. /Foreplay.obj /Fereplay.exe "$src/replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'build' }
    & ./replay.exe --cpu $env:LARP_TEST_SELECT_RAW
    if ($LASTEXITCODE) { throw 'CPU' }
} finally { Pop-Location }
```

The separate device decision uses a quiet GPU and a fresh log. Use `--gpu` alone for untimed verification. The timed mode first checks 48 complete rasters and their draw statistics, and repeats verification at the end. It draws one oversized triangle to an integer render target. A bounded descriptor table preserves out-of-view reads. A root SRV would change this contract.

```powershell
& "$dest/replay.exe" --measure $env:LARP_TEST_SELECT_RAW > "$dest/measure.log"
if ($LASTEXITCODE) { throw 'GPU' }
python -IB scripts/translation_select_timing.py "$dest/measure.log"
```

Each order contains all 16 cases, across all six permutations of control, candidate and native. Each timing covers 32 same-input draws. The timestamps exclude readbacks and the CPU cost of creating the command stream. Individual timed draws are not read back. Each draw writes the same output, and invocation checks are separate. Keep every interval. Inspect the eight entirely in-view cases separately from partially valid, entirely invalid and wrapped inputs. The check covers one small, hot, repeated working set. Pressure, data dependencies, clock changes and overdraw can differ in the full shader. No extrapolation to frame costs or full application parity.
