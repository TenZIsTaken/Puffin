# Guide conversion reference inputs

This is the first dispatch of the proposed [reconstruction sequence](../../../docs/windows-reconstruction-reference.md). It uses synthetic textures with the fixed guide layout observed in `stats01`. The fixture does not establish a measured native baseline or validate an actual frame, RR history, the mask consumed by RR, NGX, sharpening or a complete application.

## Workload and guards

The [control implementation](../../../crates/larp-gpu/src/rr/convert.rs) compiled for oct24 normals, packed red-channel gloss from the same input, squared F0 and an unwritten diffuse value of 0.5 defines the output contract. The logged G-buffer pass was `29/28/28/28/34/28` at 1712 × 960. The first three G-buffer slots supply the four primary SRVs below. The optional input formats, dimensions, contents and camera pose are synthetic test choices. The available logs do not resolve the corresponding resources of an actual evaluation.

Every resource uses one mip, one plane, one sample and one slice. All SRVs use default component mapping. The table has six SRVs followed by five UAVs. All resources are distinct except the required alias of t1 and t2. Treat the output set as full-size textures and read back every active texel without padding.

| Register | Backing and view in DXGI numeric format | Use |
| --- | --- | --- |
| t0 | 27 with view 29 | RGBA8 sRGB diffuse |
| t1, t2 | 28 with view 28 | A single RGBA8 UNORM texture. Red carries gloss, GBA carry two 12-bit oct coordinates. |
| t3 | 28 with view 28 | RGBA8 UNORM specular |
| t4 | 54 or 41 | R16F or R32F distance. A null SRV uses 41. |
| t5 | 10 | Full-resolution RGBA16F radiance, or a null SRV |
| u0, u1, u2 | 10 | Linear diffuse, integrated specular, unit normal plus roughness |
| u3 | 54 | Distance from t4, or a null UAV |
| u4 | 61 | Luminance mask from t5, or a null UAV |

Root parameter 0 is 16 DWORD constants at b0 and parameter 1 is the table. The first four words encode width, height, float 0.5, and camera enabled. The next eleven float words encode right.xyz, projection scale X, up.xyz, scale Y, back.xyz, or all zeros with camera disabled. The synthetic enabled camera rotates the orthonormal axes and uses different positive scales. Word 15 is the bitwise OR of the following hit mode and 2 when t5 is present.

| Hit mode | Bit value | Exact mapping |
| --- | --- | --- |
| None | 0 | t4 and u3 are null |
| General | 1 | Floor of destination coordinate times source size divided by destination size in integer arithmetic, per axis |
| Full | 5 | 1712 × 960, identity |
| Half | 13 | 856 × 480, shift right one |

Reject dimensions outside 1..1712 by 1..960 when t4 exists, unsupported views, noncanonical aliasing, incompatible packing, extra features, changed root values, incomplete planes or flags inconsistent with the resources. The native dispatch requires exact coverage. It has no out-of-grid fringe.

## Independent kernels

[guides.hlsl](guides.hlsl) specializes feature flags and camera presence at compile time. It directly separates the oct24 nibbles, uses bounds from UNORM and the nonzero length of an octahedral direction, and chooses between an ordered and a refactored polynomial. The latter pairs roughness-dependent terms before combining them with the viewing cosine. This may change rounding. Both keep the fitted coefficients, specular remap, per-pixel camera and 32-bit arithmetic. No time or quality conclusion follows from the source.

Use entry `main` with DXC `-T cs_6_6 -O3 -Ges -WX`. Define `GUIDE_FLAGS` and `GUIDE_CAMERA` to exactly match b0 words 15 and 3. Combine each layout with `GUIDE_POLY=0` for the ordered evaluation or `1` for the refactored one.

| GUIDE_LAYOUT | Group threads | Pixels per thread | Dispatch groups |
| --- | --- | --- | --- |
| 0 | 8 × 8 | 1 | 214 × 120 × 1 |
| 1 | 16 × 8 | 1 | 107 × 120 × 1 |
| 2 | 8 × 8 | 2 × 2 | 107 × 60 × 1 |

Layout 2 shares one half-resolution distance load across the corresponding four destinations and two horizontal and vertical projection coordinates across each tile. Each destination retains separate guide and luminance evaluation. The other layouts use one lane per destination. All variants write optional outputs even for unwritten geometry.

## Reproducible fixture

From the checkout with Python 3.10 or later and a private existing output directory, run these CPU-only commands. Generation refuses to overwrite a file. Verification selects the profile from the file, checks its hash and canonical header and regenerates all input bytes and sample records.

```powershell
$pack = "$HOME\PuffinLab\tests\guide-fixtures\half.bin"
python -B scripts/native/reconstruction/test_guides.py
python -B scripts/native/reconstruction/guide_pack.py $pack --seed 517 --camera 1 --hit half --hit-format 54 --hdr 1 --samples 1024
python -B scripts/native/reconstruction/guide_pack.py $pack --verify
```

The Windows development fixture above uses flags 15 and camera 1. It has 33,757,856 bytes and whole-file SHA-256 `49304b69a5db8ec12933ed3d65a31035377c833e196d7febb9c95e21b5380938`. Its payload digest is `037ea16cad173967a25328dad22309b3fe8232cf0b0f2603a50ea621a182f7c9`. Keep packs, binaries and capture artifacts outside the checkout.

Use `--hit none`, `full`, `half` or a literal size such as `853x479`. The enabled hit format is 41 or 54. The absent plane sets size and format to zero. Camera and HDR switches each accept 0 or 1. The seed is an unsigned 32-bit integer. The SHAKE-256 streams are domain-separated per texture slot. Explicit overrides include all-zero RGB with varied alpha, octahedral seams, gloss extrema, sRGB transfer breakpoints, the green bias cap, signed zero and half subnormal hit values, negative HDR channels, NaN, infinity and luminance thresholds. These deliberately adversarial values do not model the fraction of unwritten pixels or texture locality in a title frame.

### Little-endian pack version 1

| Offset | Type | Meaning |
| --- | --- | --- |
| 0 | 8 bytes | ASCII `PRRGUID1` |
| 8 | 8 × u32 | Version 1, seed, hit width, height, hit format, HDR format or zero, count 1..4096, zero |
| 40 | 16 × u32 | b0 as raw bits |
| 104 | 5 × u32 | Byte lengths for t0, t1, t3, t4, t5 |
| 124 | u32 | Zero |
| 128 | Raw planes | In length order with tightly packed row-major texels. No copy of t2. |
| After planes | Count × 64 bytes | x, y as u32, then 14 binary32 values in u0.rgba, u1.rgba, u2.rgba, u3, u4 order. Inactive scalar outputs use positive zero. |
| Last 32 bytes | SHA-256 | Digest of all preceding bytes |

The [CPU model](guide_oracle.py) evaluates the decoded physical texels using binary64, a direct monomial sum, geometric octahedral folding and a full integer hit remap. The stored values are rounded to binary32 before target conversion. For diagnostics report maxima and counts outside these absolute bands, with non-finite decoded results always flagged.

| Output | Absolute band |
| --- | --- |
| u0 | RGB 0.002 for sRGB and half conversion, alpha exact |
| u1 | RGB max(0.001, 0.001 × abs(reference)), alpha exact |
| u2 | All channels 0.00055 |
| u3 | Exact for R16 input. For R32 use max(2⁻²⁵, abs(reference) × 2⁻¹¹). |
| u4 | 0.5 / 255 + 2⁻²⁰ |

Investigate every outlier. The independent device comparison requires equality of **every output byte** with the control. Even a single differing signed zero precludes acceptance. Discard no failed variant. Timing requires correct output first. A future native comparison additionally needs fresh held-out inputs, actual state and ownership evidence and the full temporal sequence described in the reconstruction plan.

## Reproduce the comparison

Use an x64 Visual Studio developer shell with the Windows SDK and DXC. In a fresh private directory with a verified pack use the checkout's two programs as follows.

~~~powershell
$src = (Resolve-Path scripts/native/reconstruction).Path
$t = "$HOME\PuffinLab\tests"
$pack = "$t\guide-fixtures\half.bin"
$out = "$t\guide-repro"
$py = "$HOME\PuffinLab\venv\Scripts\python.exe"
& $py -B "$src\guide_pack.py" $pack --verify
if ($LASTEXITCODE) { throw 'Regeneration failed' }
& $py -IB "$src\build.py" $out --flags 15 --camera 1
if ($LASTEXITCODE) { throw 'Build failed' }
& "$out\guide.exe" --cpu $pack
if ($LASTEXITCODE) { throw 'Control or fixture failed' }
& "$out\guide.exe" --gpu $pack
if ($LASTEXITCODE) { throw 'Inspect per-program refusals and device errors' }
~~~

[build.py](build.py) checks the normalized control source against bfe75e4. It embeds the exact control string and six independently compiled native kernels. The executable accepts data only. Its CPU path checks the header, digest, samples, control compilation with D3DCompile and detection of a one-byte change in the final pixel of each output. The Python regeneration check independently binds the expected input planes and sample answers to the seed.

[replay.cpp](replay.cpp) uses one physical adapter and a direct queue. Each dispatch starts with distinct invalid values in the outputs and brackets its writes with shader-resource to UAV transitions and the reverse. Fence completion protects staging, readback and object lifetimes. The reader strips pitch padding, rejects nonfinite half channels and mask bytes above 217, and counts mismatching pixels by plane. Exit 3 means at least one comparison refused a program. Exit 1 means a precondition or device call failed. Exit 2 means completion could not be established. No timing or live presentation occurs.

## Ordered arithmetic and conversion evidence on 16 December

The initial run in `tests/guide-01` rejected all six programs. Ordered polynomial layouts changed 241 specular pixels each and refactored layouts changed 522 each. Every layout changed two normal pixels. Diffuse, mask and hit bytes matched. The control itself exceeded the independent bands in 47 diffuse channels and seven mask samples. There were no nonfinite outputs or residual mask sentinels.

The [second implementation](guides_ordered.hlsl) follows the observed FXC instruction order including the oct fold's lower clamp and the distinct multiply and fused subtract in squared F0. Add `--ordered` to the build command, using a fresh directory. In `tests/guide-02` each layout produced byte-for-byte identical contents to the control across all five 1712 × 960 planes. Each reproduced the control outliers. Exit 3 and zero accepted programs remain the recorded result. No performance comparison was attempted.

The [transfer dispatch](transfer.hlsl) uses the same input views with separate outputs. It reads back the unrounded colors and luma, the stored half colors, the unrounded HDR inputs and mask, the stored mask and a repeated 2⁻²⁰ grid from zero through one. From a new working directory run the following with the existing absolute build and fixture paths.

~~~powershell
& "$out\guide.exe" --transfer $pack > transfer.log
if ($LASTEXITCODE) { throw 'Transfer dispatch failed' }
& $py -IB "$src\transfer.py" $pack transfer.bin --log transfer.log
~~~

The [independent reader](transfer.py) reproduced both archived output hashes after accounting for unwritten geometry. Report `tests/guide-02/analysis-02.json` has SHA-256 `1c5404ba2d2feb0577ec4f6610b0ddbfd51d773de5e852e8b1d645327daa57db`.

* The 47 diffuse outliers occurred at sRGB codes 250–253. The decoded values already exceeded the diagnostic band before the half store. Every half conversion matched nearest rounding.
* The seven mask outliers exceeded the band only after storage. Maximum pre-store disagreement from the binary64 luminance reference over the full image was 1.497 × 10⁻⁷ or less. The device produced 10,134 bytes different from ideal nearest-even conversion. Empirically, truncating the nonnegative input to 12 fractional bits then scaling by 255 and rounding nearest with ties down matched all 1,048,577 distinct sweep points and all 1,643,520 stored masks.

This is an observation about one fixture on this adapter and driver. Keep the original CPU diagnostic results. Further testing should use independent held-out inputs and verify a proposed device model without fitting to them. Do not change the game, substitute a fitted approximation for hardware conversion or infer anything about temporal reconstruction quality from these tests.
