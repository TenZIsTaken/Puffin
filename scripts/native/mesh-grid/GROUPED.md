# Four-row mesh dispatch check

The separate `GRID_GROUPED` build of [mesh_grid.cpp](mesh_grid.cpp) compares the original archived b7a8 mesh program to a grouped variant that selects one eight-DWORD b0 record by GroupID.y. Both use the [ordinary synthetic scene](README.md), one 32-DWORD mesh-visible b0, the same resources, a single fixed SRV table and the additive count PS. The check does not time either path.

## Why the rows are distinguishable

At a fixed bias, the two original records differ only in bit 28 of word 3. They use identical resources and produce identical coverage. Keep that case. For the other cases, change only the shared typed lookup. Copy the existing fourth group index (3) into the x lane of the first four float4 elements. Keep the descriptor, size, non-x lanes, all mesh streams, geometry, table words and both b0 records unchanged.

The original reads one float4 at element GroupID.x on the typed path, reinterprets its x bits, and selects a header using its low 16 bits. Each lookup stays inside the first 64 bytes of a 256-byte view. [grouped.py](grouped.py) executes all lanes of the pinned original MS on both paths with and without that edit. Require the redirected groups to reproduce the original fourth group's resource selections, downstream read addresses, branch decisions, wave inputs, complete exports and mesh counts. The direct path must never consult the typed lookup. The interpreter checks each read and all output bounds. The separate shader comparison must still prove that each grouped b0 access remains local to the selected row.

For each bias, use the unchanged control and eleven redirected trials. The four full-width one-hot masks expose repeated or omitted row indices. Short prefixes of lengths 1, 2 and 3 with only the last active row typed distinguish permutations that would produce equal full-width sums. All 32 root words are defined in each trial. The ordinary path sets its unused tail once, then issues one eight-word update and one DispatchMesh(4,1,1) per active row. The grouped path publishes the same four records in a single update and issues DispatchMesh(4,K,1).

The independent integer scanline oracle predicts each image from the effective counts. The C++ edge-function oracle rereads the fourth group's original packed geometry and adds the appropriate integer coverage planes. The maximum is 2,048 and every integer is exactly representable in R32_FLOAT. Require all 48 CPU digest triples, 672 workgroups and 43,587 primitives per arm including 54 degenerate ones, and 6,291,456 pixel comparisons on the device. Both arms retain the same resources through the existing list fence.

## Private preflight

Use an SDK shell and a fresh private directory. The original pack, archived control, and independently audited grouped DXIL must be available. All paths below are private lab inputs.

~~~powershell
$lab = "$HOME\PuffinLab"
$src = (Resolve-Path scripts/native/mesh-grid).Path
$work = Join-Path $lab 'tests/grouped-repro'
$inputs = "$lab\tests\mesh-grid-01\inputs.bin"
$control = "$lab\tests\mesh-sharedcontrol01\b7a81f5b96f4ca93.packed.dxil"
$batch = "$lab\tests\mesh-batch-01\b7a81f5b96f4ca93.batch.dxil"
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
Push-Location $work
try {
    & "$lab\venv\Scripts\python.exe" -IB "$src\grouped.py" $inputs $control --dxc (Get-Command dxc.exe).Source > oracle.log
    if ($LASTEXITCODE) { throw 'Original interpreter failed' }
    dxc.exe -T ps_6_6 -E main -Ges -O3 -WX -Fh count.hpp -Vn count_pixel "$src\count.hlsl"
    if ($LASTEXITCODE) { throw 'Count PS failed' }
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /DGRID_GROUPED=1 /Fogrouped.obj /Fegrouped.exe "$src\mesh_grid.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'C++ build failed' }
    .\grouped.exe --cpu $inputs $control $batch > cpu.log
    if ($LASTEXITCODE) { throw 'CPU preflight failed' }
    $oracle = @(Get-Content oracle.log)
    $actual = @(Get-Content cpu.log | Where-Object { $_.StartsWith('grid=') })
    if ($oracle.Count -ne 48 -or ($oracle -join "`n") -cne ($actual -join "`n")) { throw 'Grid receipts differ' }
} finally {
    Pop-Location
}
~~~

After both shader and CPU preflights, a scheduled device check uses `& "$work\grouped.exe" --gpu $inputs $control $batch`. Retain both output streams, hashes and exit status. The additive result cannot establish physical order of overlapping primitives, retained interpolant bits on the device, real scene eligibility or performance.
