# Four-way synthetic grading comparison

This executable compares four reviewed pixel binaries on the same 2560 × 1440 synthetic fullscreen triangle. The fixed HLSL uses the same grading math with an independently arranged resource layout. It provides a reference for binding costs. The synthetic vertex program, tables, texture contents, sampler settings and RGBA16F target differ from a title capture. No timing here establishes whole-pass or gameplay parity.

| Arm | Pixel bindings |
| --- | --- |
| A | Original replacement, inline constants via the raw heap and t252 table words |
| B | Three promoted CBVs with the original 23 heap lookups |
| C | B's root prefix plus b131,space1 holding all 23 original words and one zero dword |
| D | Native fixed descriptor table with three CBVs and aligned independent raw starts |

[compare.cpp](compare.cpp) builds as a separate executable using the existing FSP1 parser, device selection, resource initialization and original PSOs from [replay.cpp](../replay.cpp). The previous FSR1, FSP1 and hoisted commands remain unchanged. All five shader digests and both synthetic input hashes are pinned. The [generator](generate.py) verifies that the FSR1 payloads use the reviewed seed 517, preserves the entire 26-resource byte stream and creates FSP1 inline packs with B. C and D are separately pinned sidecars. No shader installation or user cache access is needed.

The three dynamic raw buffers have 4, 12 and 8 bytes of prefix data. A, B and C use the same shifted SRVs and t253. D's aligned views name copies of the logical bytes in the same allocations. All inputs are immutable. The candidate packet occupies 96 bytes of a 256-byte upload allocation. Preparation, copying or resolving per-frame data is outside the comparison. C retains the b0 and t252 setters even though its shader does not read those arguments.

## Offline preparation

Use a Windows SDK x64 developer shell, Python 3.11 or newer and an isolated local directory. Set $full to the verified full-size FSR1 folder produced by pack.py with seed 517 and $trial to the reviewed compact.py SDK folder. These can be existing private test artifacts. Use a fresh $out folder.

~~~powershell
$src = 'scripts\native\fullscreen\standalone'
python -IB "$src\generate.py" $full $trial $out
if ($LASTEXITCODE) { throw 'Synthetic fixture generation failed' }
cl.exe /nologo /std:c++20 /W4 /WX /permissive- /O2 /EHsc /utf-8 /Fo"$out\compare.obj" /Fe"$out\compare.exe" "$src\compare.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
if ($LASTEXITCODE) { throw 'Build failed' }
foreach ($mode in 'legacy','filmic') {
    & "$out\compare.exe" --check "$out\$mode.fsr"
    if ($LASTEXITCODE) { throw 'CPU preflight failed' }
}
python -IB -m unittest discover -s $src -p test_standalone.py -v
~~~

The CPU reader refuses other variants, seeds, grids, shader bytes, resource data or sidecars. It tests rejection of mutations in all 24 dwords. No device is opened by --check.

## Device decision

Use --run only in a coordinated device session. Omitting the block count performs one correctness pass without timestamp queries. Keep output JSON separate and preserve stderr. The optional --reference argument to [verify.py](verify.py) requires the corresponding FSR1 untimed legacy.json and filmic.json receipts in $full. It checks equality with that earlier output on the same hardware.

~~~powershell
foreach ($mode in 'legacy','filmic') {
    $result = & "$out\compare.exe" --run "$out\$mode.fsr"
    if ($LASTEXITCODE) { throw "Device preflight failed for $mode" }
    $result | Set-Content -Encoding utf8 "$out\$mode-pre.json"
}
python -IB "$src\verify.py" $out "$out\legacy-pre.json" "$out\filmic-pre.json" --reference $full
~~~

Each preflight checks the GPU-visible original and altered tables, full shift buffer, both upload packets and zero padding. It then checks 16 images. The original must be finite, cover every pixel and contain at least 128 colors. Nominal images must agree in every bit. Four wrong-scene draws must change the baseline and match one another exactly. For C only the fourth lane changes while t252 stays correct. B and C also have to match for changes to dither, bloom jitter, display mode and the cross-row sRGB data. Bloom jitter is active only in filmic mode and the sRGB control only in legacy mode. Dither and display must affect both.

For a planned measurement, append an explicit 8, 16, 24 or 32 to each --run invocation and use distinct output filenames. Supply the same count with --blocks to verify.py. Every timed process repeats preflight before any timing, warms all four orders, alternates four-arm blocks with all-A controls, and repeats binding checks and the 16-image preflight afterwards. The four orders ABDC, BCAD, CDBA and DACB place each arm at every position and each ordered pair adjacently once. Every eight blocks balance which comparison runs first. Every timed and warm draw receives a full image check. Eight measured blocks require 112 checked images per branch.

Timestamp pairs include root and pipeline selection, setters and the draw. Clear, image copy, CPU checks, one-time uploads and packet generation are excluded. Readbacks and waits between draws can affect cache state, clocks and power. Clock samples bracket each block submission. Missing telemetry is reported. Keep the raw receipts. Percentages are medians of paired within-block C versus A, B or D changes. The all-A samples use the same labels to expose order effects. One process and one fixed synthetic input per branch cannot establish sustained performance or a real title improvement.
