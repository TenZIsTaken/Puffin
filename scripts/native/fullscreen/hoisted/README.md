# Vertex-stage grading experiment

This experiment asks whether moving invariant grading work to the three vertices improves the existing [fixed-layout synthetic reference](../README.md). Both graphics pipelines issue one draw over the same resources. The new pixel shader keeps the original spatial ramps at pixel frequency. No image, per-pixel intermediate, UV grid, lookup table or final color is precomputed. The default list mode isolates the arithmetic change. The optional strip mode compares the complete candidate with the bindless pixel replacement.

## Stage contract

The [vertex shader](vertex.hlsl) preserves the synthetic triangle's four position components, perspective-correct `tc0` and `tc1`. It loads two texels from the parameter texture, reads two raw words and constructs the six gradient stops with the original `max` and nested `mad` expressions. Each vertex computes the same words. The [shared signature](surface.hlsli) appends six flat `uint4` values, 96 bytes per vertex. Float values cross the stage boundary as their original bits. Only the masked layer number uses integer arithmetic.

| TEXCOORD | xyz | w |
| --- | --- | --- |
| 2 | yA | main row 41.w |
| 3 | yMid | main row 42.w |
| 4 | yC | main row 43.w |
| 5 | xA | main row 47.x |
| 6 | xMid | exposure scale |
| 7 | xC | frame word at byte 1520, masked with 31 |

The [pixel shader](pixel.hlsl) uses the remaining ramp coefficients from rows 44, 46 and 48. It retains the nested saturation, original pixel UVs, product order `(gradY * sceneRGB) * gradX`, implicit gradients and the entire subsequent grading path. The [generator](generate.py) takes the fixed helper declarations and grading tail from the digest-checked [reference](../../../fullscreen_reference.py). Only the two moved uniform raw loads are deleted from that tail. The local exposure `(4,0)` texel stays in the filmic pixel branch. This avoids interpolating through saturation thresholds and makes no assumption that UVs can be reconstructed from pixel coordinates.

In list mode both arms use the same 23-SRV table and three root CBVs. Table and b0 visibility includes the VS. b1, b2 and the three samplers remain pixel-only. t0 and t1 are the reference's aligned raw views after rebasing, t3 is the scene and t4 is the parameter texture. The VS requires the same rebased bytes as the original fixed PS. Texture and raw data can be read by both nonpixel and pixel stages. There is no synchronization between individual invocations and no extra dispatch. Additional vertex output traffic, interpolation inputs, code generation and register pressure could outweigh the savings.

## Reproduction

Use a fresh private directory and the same isolated SDK environment as the existing comparator. The generator emits source and DXIL. It does not launch a device workload. The following example uses the smaller odd-size grid to check padding first.

```powershell
$src = 'scripts\native\fullscreen'
$new = "$src\hoisted"
$out = "$HOME\PuffinLab\tests\hoisted-01"
python -IB "$new\test_hoisted.py"
if ($LASTEXITCODE) { throw 'CPU checks failed' }
python -IB "$new\generate.py" $out --size small --seed 517
if ($LASTEXITCODE) { throw 'Generation failed' }
cl.exe /nologo /std:c++20 /W4 /WX /EHsc /O2 /utf-8 /Fo"$out\original.obj" /Fe"$out\original.exe" "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
if ($LASTEXITCODE) { throw 'Original comparator failed to compile' }
cl.exe /nologo /std:c++20 /W4 /WX /EHsc /O2 /utf-8 /Fo"$out\hoisted.obj" /Fe"$out\hoisted.exe" "$out\hoisted.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
if ($LASTEXITCODE) { throw 'Hoisted comparator failed to compile' }
foreach ($mode in 'legacy','filmic') {
    & "$out\hoisted.exe" --check "$out\$mode.fsh"
    if ($LASTEXITCODE) { throw 'Pack check failed' }
}
```

Only in a coordinated offscreen batch, run both exact preflights. Retain stderr and the adapter, driver, executable and compiler identities separately.

```powershell
foreach ($mode in 'legacy','filmic') {
    & "$out\original.exe" --run "$out\$mode.fsr" | Set-Content -Encoding utf8 "$out\$mode-original.json"
    if ($LASTEXITCODE) { throw 'Original image gate failed' }
    & "$out\hoisted.exe" --run "$out\$mode.fsh" | Set-Content -Encoding utf8 "$out\$mode-hoisted.json"
    if ($LASTEXITCODE) { throw 'Hoisted image gate failed' }
    python -IB "$new\verify.py" $out $mode "$out\$mode-original.json" "$out\$mode-hoisted.json"
    if ($LASTEXITCODE) { throw 'Cross-check failed' }
}
```

For timing, use `--size full` in a fresh directory, pass both matching preflights, then append an even block count from 8 through 128 to the hoisted `--run` command. Preserve that result separately. Pass its JSON as the final argument to the verifier with the same `--blocks N`. The original JSON must remain the untimed preflight. Retain all order and noise controls. Use repeated independent processes and held-out seeds. The inherited direct-queue timestamps cover PSO and root selection, bindings and draw. They exclude the clear, readback, descriptor publication, resource creation, input upload and raw rebasing. Check all of those costs separately before considering a production change.

## Offset triangle strip

Use the same commands in a fresh directory and append `--strip` to **both** `generate.py` and `verify.py`. The filenames remain the same. This emits a separate `FST1` comparator. Its control uses the original bindless pixel replacement with the synthetic table and raw shifts. Its candidate uses the fixed layout and hoisted pair. A difference in timing includes the effect of both changes. The companion `FSR1` list preflight still supplies an independent original image digest.

The observed grading invocation used topology 5 and `DrawInstanced(3,1,3,0)`. The rejected capture established a command shape only. The [strip adapter](strip_case.py) uses this invocation with a synthetic slot-zero vertex buffer of six `R32G32_FLOAT` values. The final three pairs are (0,0), (2,0), (0,2). They reproduce the original synthetic UVs, clip positions and varyings. The first three pairs are (0,0), (1,0), (0,1). A new strip begins at primitive zero even when the absolute vertex offset is odd. Both triangles have clockwise winding. Back-face culling makes an erroneous reversal fail the synthetic coverage test. The real cull state remains unknown.

The wrong-offset control changes just the start vertex to zero in each arm. Both draws must cover the upper-left triangle, leave the other half clear and agree byte for byte. The reader checks the expected center test at every pixel outside diagonal ties. Both normal draws must still cover the grid and match the companion output. Vertex setup and the extra controls run outside the timed region.

`FST1` stores the original strip VS, original bindless PS, hoisted PS and hoisted strip VS, followed by a little-endian 32-bit length and the exact 48-byte vertex buffer before the unchanged 26 resource records. The result includes the vertex data digest, topology, stride, both argument lists and the wrong-offset coverage and digest. A list result cannot satisfy this gate.

## Evidence

* The CPU oracle compares a per-channel DWORD implementation to a six-register model over finite synthetic coefficients, clipped ramps and perspective UVs. It perturbs every transported lane. This model rounds via Python arithmetic and binary32 storage. It cannot certify GPU contraction, interpolation, special values, sample precision or output equivalence.
* The generator checks the static distribution of load sites and outputs. The fixed PS and the combined new pair should have identical counts for sampling, typed, raw and texture reads. The two texture and two raw loads moved to VS execute at a different frequency. Operation counts include untaken branches.
* The [scratch adapter](adapter.py) requires the exact reviewed comparator source and writes no changes to it. `FSH1` is the same little-endian mode, grid and seed header as `FSR1`, followed by four length-prefixed containers in fixed VS, fixed PS, hoisted PS, hoisted VS order. The 26 records are byte-identical to the companion `FSR1`. Each pack ends with its own SHA-256. Use only trusted, locally generated packs.
* The companion must match the original replacement to the fixed PS. The new comparator checks every RGBA16F bit including alpha against that fixed control. Challenge C changes the scene, D raises only the gradient floor in b0 at byte 800. Both must change the output. The [verifier](verify.py) binds all four program digests, pack identities, the two control challenges, original output hash and every timed block to the comparison. It reports block-level A/A noise and balanced A/B observations within one process.

## Limits on title use

This is a synthetic binding and execution study. `FS_PROBE_2` lacks immutable resource identities, raw shifts, payloads, exact vertex inputs and PSO reconstruction. A changed image and an exact same-list CBV twin cannot supply those missing inputs. Keep this pair out of the game and all replacement directories.

An independent replay needs exact original execution first, including invocation, vertex fetch, texture read, three vertex constant rows, sampling, target bytes and coverage. The synthetic vertex function cannot substitute for the reviewed runtime VS. For a real candidate retain its position and texture-coordinate expressions and prove that its added root mappings do not overlap original stage bindings. Require a valid immutable t4 view and fully visible t0 and t1 ranges through the last vertex and pixel use. Account for any shader-stage barrier expansion, root visibility and live binding construction. Preserve the depth-dependent serial 3D LUTs, transfer function, noise coordinates and implicit derivatives. Compare complete outputs at actual resolution and format across held-out captures. This experiment alone cannot establish a gameplay result or native parity.
