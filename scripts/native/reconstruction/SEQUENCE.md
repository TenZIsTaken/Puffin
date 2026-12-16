# Two-frame reconstruction fixture

`sequence.hpp` builds the seven source images for two consecutive guide conversion, DLSS Ray Reconstruction (RR) and HDR RCAS evaluations. Each run uses the same 1712×960 input dimensions and 2560×1440 output dimensions. The scene, materials, flow, camera, lighting and jitter are synthetic. This exercises a real dependency between passes and between frames. It cannot establish title image quality, frame coverage, translation overhead or whole-game parity.

## CPU admission

From an x64 developer shell, set `$out` to a new, private build directory. Compile the standalone test with C++20. There are no device or NGX dependencies.

```powershell
$src = Resolve-Path scripts/native/reconstruction/sequence_cpu.cpp
cl /nologo /std:c++20 /O2 /EHsc /permissive- /W4 /WX "/Fo$out\sequence_cpu.obj" "/Fe$out\sequence_cpu.exe" "$src"
if ($LASTEXITCODE -ne 0) { throw 'Sequence test build failed' }
& "$out\sequence_cpu.exe" --cpu 20261216
if ($LASTEXITCODE -ne 0) { throw 'Sequence test failed' }
```

The seed is an unsigned 32-bit decimal number. Keep it fixed across corresponding arms. The CPU test decodes source bytes independently and checks camera and root bits, depth, materials, half-resolution hit distances, mask coverage, exact reprojection, lighting permutations and the four controls. Its 32 rejection checks include single-byte corruptions, truncations, invalid matrices and constants, invalid history and sequence order. Only a final `sequence=1 ... cpu=pass` line and exit 0 establish CPU success.

```cpp
auto clip = rrseq::make(seed, rrseq::Control::Reference);
rrseq::validate(clip, seed, rrseq::Control::Reference);
```

Validate the complete clip **before** creating input resources. Individual `validate(frame)` calls rederive all payload bytes from the declared fixture metadata but cannot prove the expected seed, control or submission order in isolation. Both operations are cold checks outside timing. Generation and validation are deterministic relative to the header. Retain source and executable digests together with the seed, control, resource hashes and actual evaluated parameters in a run receipt. Regeneration alone does not pin a build.

## Physical inputs

Each frame contains 46,840,320 tight little-endian bytes, top row first. The validator temporarily materializes one additional frame. These sizes describe CPU payload only. Count actual placed/default resources, pitch padding, uploads, readbacks, vendor workspaces and lifetimes separately.

| Field | DXGI resource → view | Binding | Meaning |
|---|---|---|---|
| albedo | 27 → 29 | t0 | sRGB RGB and linear alpha |
| normal | 28 → 28 | t1 and t2 | One physical image. R is gloss, GBA two low-first oct24 coordinates |
| specular | 28 → 28 | t3 | Inputs to the squared-F0 conversion |
| hit | 54 → 54 | t4 | 856×480, addressed at x/2 and y/2 rounded down |
| color | 10 → 10 | t5 and RR color | Linear HDR RGBA16F, alpha one |
| depth | 41 | RR depth | Reversed hardware depth |
| motion | 34 | RR motion | RG16F current-to-prior displacement in render pixels |

Use the camera-enabled guide with flags 15. Pass all 16 guide words, both row-major matrices and the four sharpen words unchanged. The constant camera looks down negative Z. Near and far are 1/8 and 128+1/8. Depth uses `(1025/8192)/distance - 1/1024`. The foreground panel lies at distance 2 and the wall at 16. Sky uses zero depth and exercises the unwritten G-buffer branch. The panel moves eight cells right and four up, giving displacement (−8,+4) on 199,680 foreground pixels in the second frame. Exactly 5,024 wall pixels become visible and 5,024 others become hidden. Sampling jitter changes within cell boundaries and is excluded from motion. The sky and wall remain stationary.

Apply the [packed RR configuration](../../../crates/larp-gpu/src/dlss/reconstruction/parameters.rs), quality 2, preset F, feature flags 0x4b, no external exposure, no specular motion, no separate roughness. Pre-exposure, exposure scale and both motion scales are one. Frame time is 1000/60 ms. Use internal sharpness zero as in `set_eval_common`. External RCAS uses strength 0.2 and zero padding. Only the vendor's actual output may supply the sharpen input.

## Temporal controls

Each clip starts with reset asserted on a fresh equivalent feature. Keep the same feature and its state through both evaluations of that clip. Retain resources and parameter storage through completion. Neither the input generator nor CPU checks prove actual NGX state continuity.

| Control | Frame 0 lighting | Frame 1 reset |
|---|---|---|
| Reference | ordinary | false |
| PriorChange | exchanged | false |
| WrongReset | ordinary | true |
| PriorChangeReset | exchanged | true |

The exchange permutes the complete HDR histogram exactly. On a 512×256 portion of the foreground it swaps paired equal-material samples 32 pixels apart. All three channels change by ±1/8 in the first frame only. Both values remain below four, so all five guide outputs should remain equal even where light changed. The bias mask still has intermediate and saturated responses elsewhere. The second frame's **entire input** is identical across controls except the declared reset bit. Histogram preservation does not guarantee identical internal exposure state for a spatially adaptive algorithm.

For each control compare both frames of both arms across all five guides, RR scratch and final RCAS, including alpha. Verify deterministic repeatability before timing. Require the changed prior to affect frame zero and to propagate to frame one without reset. Also require the wrong reset to change the second result and both reset variants to converge at frame one. Check scratch and sharpened output separately. If these sensitivities, equalities or vendor feature continuity are unproved, do not admit temporal timing. These checks distinguish history dependence from a single-frame bypass. They do not isolate which part of vendor history caused the difference.
