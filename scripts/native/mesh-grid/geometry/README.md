# Native b7a8 geometry comparison

This experiment compares four implementations of one observable task. Decode the four meshlets in each of the eight [mesh-grid inputs](../README.md), emit their triangles, and add one to a single-sample R32_FLOAT surface for every covered sample. The original and shared-prefix mesh shaders are unchanged archived programs. Both native shaders are independent Shader Model 6.6 implementations of the geometry needed by this consumer. All four use the same counting pixel program, root arguments, device-local buffers, descriptors, viewport, rasterizer, blend state and command counts.

The [native source](geometry.hlsl) loads the mesh directory and resolves direct and typed group selection. It uses the actual packed counts and primitive offsets, 7-bit triangle indices, 16-bit remap, vertex stream header and packed 24/24/16-bit fields, scale, origin, and two table-selected matrices. It specializes to the pinned layout, formats and transform choices. Neither the expected coordinates nor the CPU image enter a GPU input. The 128-thread variant assigns at most one vertex and one primitive per lane. The 32-thread variant loops over the live indices in strides of 32. Keep both measurements. Choosing a winner from these data requires independent confirmation on held-out work.

## Isolated build and preflight

Use a fresh native x64 Windows SDK shell, the SDK compiler used by the earlier fixture, and the verified private [pack](../pack.py). Keep generated headers, shader binaries and measurements outside the checkout.

~~~powershell
$lab = "$HOME\PuffinLab"
$src = (Resolve-Path scripts\native\mesh-grid\geometry).Path
$work = Join-Path $lab 'tests\geometry-repro'
$ms = 'b7a81f5b96f4ca93.packed.dxil'
$inputs = @("$lab\tests\mesh-grid-03\inputs.bin",
            "$lab\tests\mesh-sharedcontrol01\$ms",
            "$lab\tests\mesh-sharedtrial01\$ms")
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
Push-Location $work
try {
    dxc.exe -T ps_6_6 -E main -Ges -O3 -WX -Fh count.hpp -Vn count_pixel "$src\..\count.hlsl"
    if ($LASTEXITCODE) { throw 'Counting PS' }
    foreach ($width in 32,128) {
        foreach ($check in 0,1) {
            $name = @("native$width", "audit$width")[$check]
            dxc.exe -T ms_6_6 -E main -Ges -O3 -WX -D "LANES=$width" -D "CHECK=$check" -Fh "$name.hpp" -Vn $name "$src\geometry.hlsl"
            if ($LASTEXITCODE) { throw $name }
        }
    }
    cl.exe /nologo /W4 /WX /permissive- /std:c++20 /EHsc /O2 /utf-8 /I. /Fogeometry.obj /Fegeometry.exe "$src\geometry.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'Host build' }
    & .\geometry.exe --cpu @inputs
    if ($LASTEXITCODE) { throw 'CPU admission' }
} finally {
    Pop-Location
}
~~~

The executable verifies SHA-256 of the pack, original, shared-prefix module and counting PS. It reports the four new DXIL digests. The [edge oracle](../oracle.hpp) and separately pinned [scanline results](../scanline.py) must agree on all pixels. The 256 × 256 viewport remains unchanged. The smaller scissor spans pixels 120 through 135 on each axis. Every nondegenerate triangle must cover the entire tile. All pixels outside the scissor must remain zero.

In a coordinated device window, use **one** of the following commands. The measurement includes the complete device preflight.

~~~powershell
& "$work\geometry.exe" --gpu @inputs
& "$work\geometry.exe" --measure @inputs
~~~

Reject a nonzero exit, partial log, missing pass footer, wrong adapter, reversed clock or unresolved interval. Keep failed attempts. The fence guards every descriptor, buffer and readback. The device check runs both instrumented native kernels for every case, comparing output counts, every clip-position bit, every ordered triangle index and all unwritten sentinels. Then it exercises the four ordinary kernels on all four workloads with separate pipeline-statistics queries. It verifies invocation counts for each lane width, primitive counts including degenerates, pixel invocations and the entire target. This strict pixel-count check is specific to the original counting shader and hardware. It can reject another device's query semantics. No statistics or audit UAV writes occur during timing.

## Work and interpretation

| Workload | Calls per case and arm | DispatchMesh per call | Samples retained |
|---|---:|---|---|
| full | 1 | (4, 1, 1) | Full target |
| tile | 1 | (4, 1, 1) | Dense 16 × 16 tile |
| small_draws | 128 | (4, 1, 1) | Dense tile |
| sustained | 1 | (4, 128, 1) | Dense tile |

The two larger tile cases repeat exactly the same work. The admitted mesh programs use only group ID x, so y replicates the four input groups. Peak accumulation is 416 × 128 = 53,248, exactly representable in binary32. Distinguish repeated small draws from sustained mesh throughput. The small scissor reduces fragment work without changing projection, target size or the number of emitted triangles.

Each of four measured sweeps visits all eight cases and all four workloads, rotating their order. A Williams square puts every arm in every position once per case and workload and balances predecessor effects. The direct queue records timestamps immediately around the dispatch commands. Clears, readbacks, resource creation, queries for pipeline statistics, CPU recording and fence waits are outside those timestamps. All 512 measured images must match their oracle. Keep every tick count. For each arm and workload, sum the eight case durations within each sweep and report the four sums, their median and the queue frequency. Do not pool different workloads. Very short intervals can be dominated by timestamp resolution and pipeline boundaries.

The full image visits 32,432,890 samples across eight cases. High overdraw can conceal substantial geometry cost. The tile changes raster cost and locality. Neither experiment renders the original material. The constant pixel shader allows the driver to discard unconsumed exports, while the native shaders explicitly omit the attributes. The actual retained work can differ. Only the instrumented native variants export vertex and index arrays for direct GPU readback. The archived programs have the prior CPU interpreter checks and hardware raster evidence. Matching additive coverage cannot establish all vertex values, winding, primitive order or attribute equality. The [interpolant test](../README.md) separately checks retained attributes between two translated programs. These measurements support a component comparison for these fixed inputs only.

## Independent receipt check

Retain the child exit code and complete combined stdout and stderr as UTF-8. Require a successful exit separately. With the same paths as the build, run these checks offline.

~~~powershell
python -IB "$src\test_report.py"
python -IB "$src\report.py" "$work\cpu.log" $inputs[0] --mode cpu
python -IB "$src\report.py" "$work\measure.log" $inputs[0] --detail
~~~

The default mode requires all four measured sweeps. Use **--mode device** only for a verification-only receipt. The [validator](report.py) pins the six mesh binaries and pixel shader by their reported SHA-256, plus the RTX 5070 Ti adapter string and the 1 GHz direct queue clock for this experiment. A different compiler output or hardware needs separate review. It decodes the supplied pack, reconstructs packed triangle indices and screen positions, runs the integer scanline oracle, and checks every expected count, image status, dispatch shape, order, timestamp difference and total. It checks placement and predecessor balance independently of schedule construction. The receipt records comparison results from the host. It does not contain GPU readback bytes, driver identity, or proof of the child process exit status.

Each reported ratio divides the two named arms' sums within the same sweep, then takes the median of the four paired ratios. A value above one means the numerator took longer. Keep the four raw ratios with the arm sums. The duration GCD describes the observed tick spacing only. Counts below one microsecond flag potentially sensitive intervals and exclude no data. Keep these diagnostic workloads separate from gameplay comparisons.
