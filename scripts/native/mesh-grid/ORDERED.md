# Overlapping primitive order in grouped mesh dispatches

This optional offscreen check supplements the [additive grid](GROUPED.md). The archived and y-indexed mesh modules, PSO resource layout and full input pack are unchanged. The separate [pixel shader](ordered.hlsl) consumes the mesh outputs using flat interpolation. It writes to RGBA32_FLOAT. Alpha accumulates the exact hit count. RGB encodes the sequence of material values seen at each sample.

## Why order is observable

Only the bias-zero input is used. Its first two groups are degenerate. Its third emits one visible triangle, its fourth emits two. All visible triangles cover the same 18,055 pixels. Their leading vertices are either 0 (A) or 1 (B), with distinct TEXCOORD3.x position and TEXCOORD1 normal components. The original row produces AAB, while the proven typed redirection produces ABABABAB. Other outputs provide color, zeros, alpha and validity checks. Pixel checker patterns independently invert the green and blue selectors.

The blend equations are `RGB = source + previous * 0.5` and `alpha = source + previous`. The source RGB channels are exact quarters. At every step, including in a 22-hit trial, the largest possible numerator is `3 * (2^22 - 1)`, less than 2^24, and its divisor is a power of two. The all-typed 32-hit case remains in the additive executable because this order encoding could lose early bits. No floating tolerance is allowed.

[ordered.py](ordered.py) executes the original shader on every lane of this input, checks both original and redirected paths, validates all triangles and exported attributes used in shading, and blends in primitive order. Every intermediate must survive an exact binary32 round trip. [ordered.hpp](ordered.hpp) separately reads the packed geometry, encodes first-vertex IDs as chronological bits and computes each final channel by integer numerators over binary powers. The two predictions must match across 11 images before a device is created.

Masks 5 and 10, 1 and 8, and 2 and 4 reverse the same nonidentical row sequences. Each reversal must preserve all alpha values and change **each RGB component at every active pixel**. The two control images retain their original equality. Every arm must match all four channel bits at all pixels, including background, across all 11 cases. The expected aggregate SHA-256 over the concatenated lowercase image hashes is `f3b4a0bffd5cca0747ecaa5d2360809d054b40a224e6c6189add8713198a3e55`.

## Private reproduction

Use the same authenticated inputs and SDK shell as the grouped fixture and a fresh directory. Retain shader, source and executable hashes, stdout, stderr and process exit status.

~~~powershell
& "$lab\venv\Scripts\python.exe" -IB "$src\ordered.py" $inputs $control --dxc (Get-Command dxc.exe).Source > oracle.log
if ($LASTEXITCODE) { throw 'Original shader interpretation failed' }
dxc.exe -T ps_6_6 -E main -Ges -O3 -WX -Fh ordered_pixel.hpp -Vn ordered_pixel -Fo ordered_pixel.dxil "$src\ordered.hlsl"
if ($LASTEXITCODE) { throw 'Order PS build failed' }
cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /DGRID_GROUPED=1 /DGRID_ORDERED=1 /Foordered.obj /Feordered.exe "$src\mesh_grid.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
if ($LASTEXITCODE) { throw 'C++ build failed' }
.\ordered.exe --cpu $inputs $control $batch > preflight.log
if ($LASTEXITCODE) { throw 'CPU preflight failed' }
$expected = @(Get-Content oracle.log | Where-Object { $_ -match '^ordered[=_]' })
$cpu = @(Get-Content preflight.log | Where-Object { $_ -match '^ordered[=_]' })
if ($expected.Count -ne 12 -or ($expected -join "`n") -cne ($cpu -join "`n")) { throw 'Order predictions differ' }
~~~

Require the original-to-grouped MS audit and matching PS input register layout before scheduling `.\ordered.exe --gpu $inputs $control $batch`. Expect 152 workgroups and 223 triangles including 169 active ones per arm, 22 readback hashes and 5,767,168 checked DWORDs. An unsupported blend mode, rejected PS linkage or differing raster order fails the experiment. This verifies distinguishable overlapping colors on the tested inputs only. It cannot resolve permutations of identical symbols or establish behavior for other PSOs, interpolated lighting, depth tests, UAV writes or performance.
