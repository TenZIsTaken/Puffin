# Two mutually exclusive spatial filters

The [late compiler pass](../../../crates/larp-shader/src/emit/bitcode/opt/twin_filter.rs) is gated by `LARP_TWIN_FILTER=1` or `report`. It targets the reviewed NVIDIA wave32 pixel shader 1cd9bc634417a981 on native Windows. It is off by default. For a submission taking branch A, the second filter never runs. For !A and B, bypassing each intervening register merge produces the same arithmetic and read sequence. If both are false, both results are zero. Use one copy of the filter with the same two nested exits. Keep the gather in place. Only moved Boolean operations may be speculated. Reject ambiguous edges, escaping values, implicit derivatives, unproved resources, writes, differing flags and an increased estimated live peak.

The [independent disassembly verifier](../../translation_twin_filter.py) checks every path and the surrounding program. The plain and relocated versions dropped from 5,112 to 4,842 and 5,113 to 4,843 operations. Both moved from 193 blocks to 185. The removed region contains four texture loads, four constant loads, three raw reads and three explicit-LOD samples. A taken short path still has six reads and a long path has fourteen. The fallback has none. The other 31 files are identical. This transformation only saves dynamic work if lanes or the compiler can share execution.

## Private input and compilation

Start in the isolated Windows SDK shell with the private frozen shader archive and compiler profile. The unmodified archive uses render03 B with LARP_TEST_REQUIRE_LINK=1 and the eleven ordered pairs in the [journal](../../../docs/windows-native-journal.md) experiment pilot-dynamic-01. Keep the same profile for the candidate and add LARP_TWIN_FILTER=report. Set LARP_TEST_SHADER_RECORDS to the frozen created-shaders.bin, LARP_TEST_GRAPHICS_PAIRS to the original comma-separated list and LARP_TEST_RELOCATE_DIR to a new absolute output per build. Use `cargo test --locked -p larp-shader --features host --lib -- archived_relocate_pixel --ignored --nocapture --test-threads=1` for both builds. The isolated slice requires the pinned plain pair. Do not feed unreviewed modules to the assembler.

The [cutter](cut.py) preserves the instructions from the gather through the last two phis in the two actual private compiler outputs. It supplies controlled values for incoming expressions and four shared texture fields. The observed program has two extra outputs containing the OR of the gathered A/B masks and a nested path tag selected by the actual edges. The [template](shell.hlsl) only provides type and resource metadata for the new pixel shader. Its pixel body is discarded. Use its compiled fullscreen vertex shader. Neither the original inputs nor this fixture belong in any user cache.

```powershell
$lab = "$HOME\PuffinLab"
$py = "$lab\venv\Scripts\python.exe"
$src = (Resolve-Path scripts/native/twin-filter).Path
$a = "$lab\tests\pilot-dynamic-01"
$b = "$lab\tests\filter-archive-01"
$out = "$lab\tests\filter-new"
& $py -IB scripts/translation_twin_filter.py $a $b
if ($LASTEXITCODE) { throw 'disassembly proof failed' }
New-Item -ItemType Directory $out -ErrorAction Stop
Push-Location $out
try {
    dxc.exe -T vs_6_6 -E fullscreen -Ges -O3 -WX -Fh vs.hpp -Vn vertex_shader "$src/shell.hlsl"
    if ($LASTEXITCODE) { throw 'vertex failed' }
    dxc.exe -T ps_6_6 -E main -Ges -O3 -WX -Fo shell.dxil -Fc shell.txt "$src/shell.hlsl"
    if ($LASTEXITCODE) { throw 'template failed' }
    cl.exe /nologo /std:c++20 /W4 /WX /permissive- /utf-8 /O2 /EHsc /Foassemble.obj /Feassemble.exe "$src/assemble.cpp" /link dxcompiler.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'assembly tool failed' }
    & $py -IB "$src/cut.py" $a $b
    if ($LASTEXITCODE) { throw 'slice validation failed' }
    cl.exe /nologo /std:c++20 /EHsc /W4 /WX /permissive- /I. /utf-8 /O2 /Foreplay.obj /Fereplay.exe "$src/replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'device helper failed' }
    $r = Get-Content receipt.json -Raw | ConvertFrom-Json
    .\replay.exe $r.control.shader $r.folded.shader --time *> device.log
    if ($LASTEXITCODE) { throw 'comparison failed' }
    & $py -IB "$src/verify.py" device.log
    if ($LASTEXITCODE) { throw 'audit failed' }
} finally {
    Pop-Location
}
```

## 16 December 2026 decision

On the RTX 5070 Ti, tests/filter-slice-02 exercised four scalar input modes with the same structured field. For each 256 by 128 image, 6,073 lanes took neither path, 8,708 had only A, 5,992 only B and 11,995 both flags. Long-path counts were 0, 17,935, 20,638 and 26,604. Every compared output bit matched before and after timing. The tagged slice exposes branch behavior and can affect optimization. The exact instrumented shader hashes were 24f71902cd8549d90924da827f7e3524ccd59c56bdaa82a779d495a1c3be0854 and 0ed6c9a74fcafdf348124c4657ee41803835aa1584912e1218631f63014f72b7.

Aggregate per-draw mean 578.031 and 567.969 ns. Medians 558 and 557.5 ns. The candidate won 15 of 32 paired cells. The ratio of summed durations was 0.9031 in AB and 1.0691 in BA. The first two positions account for 312 ns of 322 ns total per-draw difference summed over all cells. Keep all samples. This is one process without an all-original timing arm, in-draw clock samples or full-shader execution. Further integration requires a stronger performance result, original workloads and an independent native comparison.
