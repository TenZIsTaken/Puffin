# Differential rasterization of archived mesh programs

Test the [shared prefix](../../../docs/windows-mesh-shared-prefix.md) on two unmodified b7a8 mesh modules. The HLSL pixel shader returns one. Addition into a zeroed, single-sample R32_FLOAT target counts every covered primitive at every pixel. This avoids losing overlapping triangles behind the frontmost surface. Both mesh stages use the same player-independent synthetic data, the same pipeline state and the same pixel program. There are no title launches, timings, shader-cache writes or display windows.

## Preflight

* [pack.py](pack.py) reruns the [bounded interpreter](../../translation_mesh_exports.py) on the approved pair. It requires the same resource digest, view dimensions and allocation bounds as the interpreted input. It checks for dependencies from rounded floating-point arithmetic into branches, raw addresses, resource selection and mesh counts. A texture coordinate can depend on float rounding. That read uses a typed, bounded Texture1D. This check is specific to the two pinned, SDK-validated modules and eight input sets.
* The private pack contains only generated resources and expected counts. Its SHA-256 is `9a36eee03458daaf94108b4cd50de8c69be9245b533aad2fba4d3fd22cd20aea`. [mesh_grid.cpp](mesh_grid.cpp) checks that digest and the two full DXIL hashes before creating a device. Never substitute arbitrary inputs or modules. Any compiler change producing new shader bytes requires renewed verification.
* The resource heap has Texture1D descriptors at slots 0 and 10, a typed float4 buffer at 1, raw SRVs at 2 through 9 and raw descriptor ranges at 11, 12 and 13 for t3, t252 and t255 in space 1. All retain buffer bounds checks. Both pinned modules declare t255 without creating a handle, so slot 13 holds an explicit null raw SRV. Two b0 rows are supplied through eight root DWORDs. The [CPU preflight](oracle.hpp) checks table entries, descriptor roles, group header locations, mesh counts, vertex stream spans, in-range indices and clip-coordinate inputs before submission.
* The [scanline model](scanline.py) intersects nonhorizontal edges with pixel centers using integer ratios and half-open intervals. The C++ implementation uses doubled coordinates and signed edge functions with the top-left rule. Both require exact agreement on all 256 × 256 counts. The projected positions land on integer coordinates. Four cases use the direct header path and four use the typed path, with four groups per case. Of 1,802 triangles per arm, four are intentionally degenerate. The four expected peak counts are 3, 159, 321 and 416. Each count is exactly representable as binary32.

## Reproduce in an isolated directory

Use x64 Visual Studio and Windows SDK 10.0.26100.0 with DXC. Supply the private `mesh-sharedcontrol01` and `mesh-sharedtrial01` archives under `$lab\tests`. The pack command uses `dxc -dumpbin` to read the approved modules. Only `count.hlsl` is compiled. No device is used through `--cpu`.

~~~powershell
$lab = "$HOME\PuffinLab"
$src = (Resolve-Path scripts\native\mesh-grid).Path
$work = Join-Path $lab 'tests\mesh-grid-repro'
$before = Join-Path $lab 'tests\mesh-sharedcontrol01'
$after = Join-Path $lab 'tests\mesh-sharedtrial01'
$ms = 'b7a81f5b96f4ca93.packed.dxil'
New-Item -ItemType Directory -Path $work -ErrorAction Stop | Out-Null
& "$lab\venv\Scripts\python.exe" -B scripts/tests/test_translation_mesh_grid.py
if ($LASTEXITCODE) { throw 'Python verification failed' }
Push-Location $work
try {
    & "$lab\venv\Scripts\python.exe" -B "$src\pack.py" $before $after inputs.bin
    if ($LASTEXITCODE) { throw 'Pack or CPU verification failed' }
    dxc.exe -T ps_6_6 -E main -Ges -O3 -WX -Fh count.hpp -Vn count_pixel "$src\count.hlsl"
    if ($LASTEXITCODE) { throw 'Pixel shader build failed' }
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /Fomesh_grid.obj /Femesh_grid.exe "$src\mesh_grid.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'Fixture build failed' }
    & .\mesh_grid.exe --cpu inputs.bin "$before\$ms" "$after\$ms"
    if ($LASTEXITCODE) { throw 'C++ verification failed' }
} finally {
    Pop-Location
}
~~~

In a coordinated correctness window after the preflight succeeds, run the same executable and files.

~~~powershell
& "$work\mesh_grid.exe" --gpu "$work\inputs.bin" "$before\$ms" "$after\$ms"
if ($LASTEXITCODE) { throw 'Device comparison failed' }
~~~

The device path requires native Windows, a high-performance NVIDIA adapter reporting fixed wave32, Shader Model 6.6, binding tier 3, mesh shader support, a blendable R32_FLOAT target, and mesh statistics that include culled primitives. It alternates which arm goes first. Each list uploads both textures and retains all buffers, descriptors, signatures, state and readbacks until its fence completes. Per case the two query slots and two target footprints are disjoint. Both arms must generate the expected counts, produce pixel invocations and match every CPU pixel bit including the clear background.

The test can reveal differences in primitive count, coverage, overlap and vertex position under these inputs. Other vertex attributes are checked in the CPU interpreter. The unmodified mesh modules are paired with a simple counting pixel shader, so the driver's compiler can remove unused exports. The check does not establish full draw fidelity, gameplay performance or parity with a native workload.
