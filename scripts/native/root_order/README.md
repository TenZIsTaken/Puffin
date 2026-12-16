# Root order transition differential

This isolated correctness check records three rows of 32 draws in one direct command list. It uses synthetic shaders and inputs on the same adapter required by the selector harness. It opens no window and collects no timings.

Build in a fresh private directory with an x64 MSVC developer shell and Windows SDK DXC available. Set `$src` from the repository before changing directories.

```powershell
$src = (Resolve-Path scripts/native/root_order).Path
Push-Location $out
try {
    dxc.exe -T vs_6_6 -E vs -Ges -WX -O3 -Fh vs.hpp -Vn vs_blob -Fo vs.dxil "$src\roots.hlsl"
    if ($LASTEXITCODE) { throw 'vertex shader' }
    foreach ($i in 0,1,2) {
        dxc.exe -T ps_6_6 -E ps -Ges -WX -O3 "-DPROGRAM=$i" -Fh "ps$i.hpp" -Vn "ps$i" -Fo "ps$i.dxil" "$src\roots.hlsl"
        if ($LASTEXITCODE) { throw 'pixel shader' }
    }
    cl.exe /nologo /W4 /WX /std:c++20 /EHsc /O2 /utf-8 /I. /Foreplay.obj /Fereplay.exe "$src\replay.cpp" /link d3d12.lib dxgi.lib bcrypt.lib
    if ($LASTEXITCODE) { throw 'replay build' }
    .\replay.exe --verify
    if ($LASTEXITCODE) { throw 'replay verification' }
} finally { Pop-Location }
```

* Row 0 switches among three original root layouts. Each distinct program requires a root set and all parameters.
* Row 1 keeps one sorted root object for three distinct PSOs. A mirror of the graphics `Sent::transition` rule refreshes both CBVs, four static SRVs and the one-view t252 table at every change in the original order. The shared volatile t255 SRV and the two b0 blocks retain their known values. The binder attempts t255 once per stage and applies changed constant subranges.
* Row 2 swaps the physical destinations of two valid VS SRV metadata entries in program zero only. The swap preserves descriptor kinds, bounds, visibility, synchronization and all writes. The CPU checker requires exactly 24 changed DWORDs in the specified positions.

Twenty uploads per row change the contents of a single default-heap buffer at unchanged GPU addresses. Every overwrite follows the prior draw and a transition to copy destination. All static-while-set parameters are explicitly set again after the transition back to read states. Descriptor heap entries stay immutable. Changes to the volatile address and table handle also occur within runs of one PSO. Every draw writes five UINT4 pixels exposing the register values and the PSO tag. CPU checks cover all 1,920 words after a fence and enforce the expected view and table setter mask at each draw.

The positive arms test the D3D12 binding contract on this synthetic graphics sequence. They do not exercise Rust code directly, establish correctness for other signatures or workloads, or estimate frame-time savings.
