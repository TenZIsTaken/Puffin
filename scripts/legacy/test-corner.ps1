#Requires -Version 7.2
<#
.SYNOPSIS
Check Legacy's synchronous corner PSO and its GetCachedBlob round trip.
Pass the staged Legacy directory, the pinned v1.2 meshemu source directory
and a new work directory. Override -Proxy for an uninstalled candidate.
-BaselineProxy optionally adds the earlier Legacy proxy as a control.
-Indirect checks the engine's indirect DRAW record against a native
ExecuteIndirect(DISPATCH_MESH) with the same mesh group count.
-TwoStage exercises an indirect mesh dispatch requiring the compute fallback
on first use, after the single-pass pipeline was selected at creation.
-Record compares two direct-corner proxies with -Indirect. Measures CPU
recording only. Discard those lists and check a separate submitted draw.
Each invocation uses a fresh process and an offscreen 256x256 RGBA8 target.
Run from an x64 MSVC environment with dxc.exe and native mesh-shader support.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$EngineDir,
    [Parameter(Mandatory)][string]$MeshSource,
    [Parameter(Mandatory)][string]$Work,
    [string]$Proxy,
    [string]$BaselineProxy,
    [switch]$Indirect,
    [switch]$TwoStage,
    [switch]$Record,
    [ValidateRange(1,20)][int]$Repeats = 3
)
$ErrorActionPreference = 'Stop'
if ($Indirect -and $TwoStage) { throw 'Choose one indirect record type per run' }
if ($Record -and (!$Indirect -or !$BaselineProxy)) { throw '-Record requires -Indirect and a direct-corner -BaselineProxy' }
$EngineDir = (Resolve-Path -LiteralPath $EngineDir).Path
$tests = (Resolve-Path -LiteralPath "$MeshSource\tests").Path
$Work = [IO.Path]::GetFullPath($Work)
if (Test-Path -LiteralPath $Work) { throw "Test workspace already exists: $Work" }
if (!$Proxy) { $Proxy = "$EngineDir\d3d12.dll" }
$proxies = [ordered]@{ candidate = (Resolve-Path -LiteralPath $Proxy).Path }
if ($BaselineProxy) { $proxies.control = (Resolve-Path -LiteralPath $BaselineProxy).Path }
$null = New-Item -ItemType Directory -Path "$Work\native"
foreach ($arm in $proxies.Keys) {
    $null = New-Item -ItemType Directory -Path "$Work\$arm\meshemu\tools"
    foreach ($name in 'd3d12.dll','meshemu\tools\meshemu-conv.exe','meshemu\tools\dxcompiler.dll',
                      'meshemu\batch.txt','meshemu\corner.txt','meshemu\wave-reads-all.txt') {
        $src = if ($name -eq 'd3d12.dll') { $proxies[$arm] } else { "$EngineDir\$name" }
        Copy-Item -LiteralPath $src -Destination "$Work\$arm\$name"
        "$((Get-FileHash -LiteralPath "$Work\$arm\$name").Hash)  $arm\$name" | Add-Content "$Work\inputs.sha256"
    }
}

function Build-CornerHarness {
    # The stock synthetic mesh has no raw reads. The v1.2 corner VS declares
    # raw buffer usage, so DXIL validation needs a real SRV read to match it.
    Set-Content -LiteralPath ms_corner.hlsl -Value @'
// A meshlet per group. Fetch a permutation from vertex data so the corner
// shader genuinely requires a raw SRV, as in the streamed mesh workload.
ByteAddressBuffer tiles : register(t0);
cbuffer CB : register(b0) { float4 xform; uint groupsX; };
struct Vertex { float4 pos : SV_Position; float2 uv : TEXCOORD0; float3 c : TEXCOORD1; };
[outputtopology("triangle")]
[numthreads(128,1,1)]
void main(uint i : SV_GroupThreadID, uint3 g : SV_GroupID,
          out vertices Vertex verticesOut[64], out indices uint3 triangles[98]) {
    uint tile = tiles.Load(g.x * 4);
    uint num = (tile & 1) ? 90 : 98;
    SetMeshOutputCounts(64, num);
    if (i < 64) {
        uint2 base = uint2(tile%9, tile/9) * 7;
        float2 p = float2(base + uint2(i%8, i/8));
        verticesOut[i].pos = float4(p * xform.xy + xform.zw, 0.5, 1.0);
        verticesOut[i].uv = p / 64.0;
        verticesOut[i].c = float3(p, tile%9);
    }
    if (i < num) {
        uint q = i/2, v = (q/7)*8 + (q%7);
        triangles[i] = (i&1) ? uint3(v+1, v+9, v+8) : uint3(v, v+1, v+8);
    }
}
'@
    Set-Content -LiteralPath ps_color.hlsl -Value @'
struct Vertex { float4 pos : SV_Position; float2 uv : TEXCOORD0; float3 c : TEXCOORD1; };
float4 main(Vertex v) : SV_Target {
    return float4(frac(v.uv.x * 4), frac(v.c.y / 16), v.c.z / 9, 1);
}
'@
    # The pinned converter's validator supports 1.8. Keep normal DXIL validation on.
    foreach ($entry in @(
        @('ms_corner.hlsl','ms_6_6','ms_game.h','kMsGame'),
        @("$tests\ps_simple.hlsl",'ps_6_6','ps_simple.h','kPs'),
        @('ps_color.hlsl','ps_6_6','ps_wide.h','kPsWide')
    )) {
        dxc.exe -nologo -validator-version 1.8 -T $entry[1] -E main $entry[0] -Fh $entry[2] -Vn $entry[3]
        if ($LASTEXITCODE) { throw "DXC failed for $($entry[0])" }
    }
    # Reuse the pinned native readback harness with an SRV root descriptor,
    # X-only dispatch and a trailing optional CACHED_PSO stream subobject.
    $path = "$tests\harness.cpp"
    if ((Get-FileHash -LiteralPath $path).Hash -ne 'B30C6C1A3AD5319D185575C973584FE2C5F48CEFB9B244644E8E1CEA2B83064D') {
        throw 'Expected the pinned v1.2 harness'
    }
    $cpp = Get-Content -LiteralPath $path -Raw
    $cpp = $cpp.Replace('#include <atlbase.h>', @'
#include <wrl/client.h>
#include <chrono>
#include <cstddef>
template<class T> struct CComPtr : Microsoft::WRL::ComPtr<T> {
    operator T*() const { return this->Get(); }
    bool operator!() const { return !this->Get(); }
};
'@)
    $cpp = $cpp.Replace('#include "ms_simple.h"', '#define kMs kMsGame')
    $cpp = $cpp.Replace('GX = 9, GY = 9', 'GX = 81, GY = 1')
    $cpp = $cpp.Replace('argc != 5', 'argc != 7')
    $cpp = $cpp.Replace('fac->EnumAdapters1(i, &a)', 'fac->EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&a))')
    $cpp = $cpp.Replace('adapter = a; break;', 'adapter = a; printf("GPU %ls LUID %08x:%08x\n", d.Description, d.AdapterLuid.HighPart, d.AdapterLuid.LowPart); break;')
    $cpp = $cpp.Replace('SubObj<UINT> mask;', 'SubObj<UINT> mask; SubObj<D3D12_CACHED_PIPELINE_STATE> cached;')
    $cpp = $cpp.Replace('rsd.Desc_1_1 = {1, &p,', @'
D3D12_ROOT_PARAMETER1 params[2] = {p, {}};
    params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV;
    params[1].Descriptor = {0, 0, D3D12_ROOT_DESCRIPTOR_FLAG_DATA_STATIC};
    params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_MESH;
    rsd.Desc_1_1 = {2, params,
'@)
    $cpp = $cpp.Replace('CHECK(dev->CreatePipelineState(&sd, IID_PPV_ARGS(&pso)));', @'
sd.SizeInBytes = offsetof(MeshStream, cached);
    std::vector<unsigned char> cached;
    if (mode == "load") {
        FILE *file = fopen(argv[5], "rb");
        if (!file || fseek(file, 0, SEEK_END)) return 1;
        long bytes = ftell(file);
        if (bytes <= 0 || bytes > 64*1024*1024 || fseek(file, 0, SEEK_SET)) return 1;
        cached.resize(bytes);
        if (fread(cached.data(), 1, bytes, file) != bytes || fclose(file)) return 1;
        s.cached = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_CACHED_PSO, {cached.data(), cached.size()}};
        sd.SizeInBytes = sizeof(s);
    }
    auto begin = std::chrono::steady_clock::now();
    CHECK(dev->CreatePipelineState(&sd, IID_PPV_ARGS(&pso)));
    auto elapsed = std::chrono::steady_clock::now() - begin;
    printf("create_us=%lld\n", (long long)std::chrono::duration_cast<std::chrono::microseconds>(elapsed).count());
    if (mode == "save") {
        CComPtr<ID3DBlob> blob;
        CHECK(pso->GetCachedBlob(&blob));
        if (!blob || !blob->GetBufferSize()) return 1;
        FILE *file = fopen(argv[5], "wb");
        if (!file || fwrite(blob->GetBufferPointer(),1,blob->GetBufferSize(),file) != blob->GetBufferSize() || fclose(file)) return 1;
        printf("blob_bytes=%zu\n", blob->GetBufferSize());
    }
    D3D12_HEAP_PROPERTIES upload = {D3D12_HEAP_TYPE_UPLOAD};
    D3D12_RESOURCE_DESC data = {D3D12_RESOURCE_DIMENSION_BUFFER,0,GX*sizeof(UINT),1,1,1,DXGI_FORMAT_UNKNOWN,{1,0},D3D12_TEXTURE_LAYOUT_ROW_MAJOR};
    CComPtr<ID3D12Resource> tiles;
    CHECK(dev->CreateCommittedResource(&upload,D3D12_HEAP_FLAG_NONE,&data,D3D12_RESOURCE_STATE_GENERIC_READ,nullptr,IID_PPV_ARGS(&tiles)));
    void *mapped = nullptr;
    CHECK(tiles->Map(0,nullptr,&mapped));
    for(UINT i=0; i<GX; ++i) ((UINT*)mapped)[i] = (i * 29 + 7) % GX;
    tiles->Unmap(0,nullptr);
'@)
    $cpp = $cpp.Replace('cl->SetPipelineState(pso);', 'cl->SetPipelineState(pso); cl->SetGraphicsRootShaderResourceView(1, tiles->GetGPUVirtualAddress());')
    if ($Indirect -or $TwoStage) {
        # Use the proxy's actual API to obtain the count. The native arm uses
        # the pinned harness's DISPATCH_MESH record, also at byte offset 12.
        $cpp = $cpp.Replace('bool indirect = multi || three || batch || mode == "indirect";', 'bool indirect = true;')
    }
    if ($Indirect) {
        $cpp = $cpp.Replace('D3D12_COMMAND_SIGNATURE_DESC sd2 = {12, 1, &arg, 0};', @'
D3D12_COMMAND_SIGNATURE_DESC sd2 = {12, 1, &arg, 0};
        if (std::string(argv[6]) != "native") {
            using Corner = UINT (*)(ID3D12PipelineState*);
            auto corner = reinterpret_cast<Corner>(GetProcAddress(d3d, "MeshemuCorner"));
            const UINT vertices = corner ? corner(pso) : 0;
            if (!vertices) return 1;
            D3D12_DRAW_ARGUMENTS record = {vertices, GX, 0, 0};
            CHECK(argBuf->Map(0, nullptr, &p));
            memcpy(static_cast<unsigned char*>(p) + 12, &record, sizeof(record));
            argBuf->Unmap(0, nullptr);
            arg.Type = D3D12_INDIRECT_ARGUMENT_TYPE_DRAW;
            sd2.ByteStride = sizeof(record);
            printf("indirect_corner_vertices=%u\n", vertices);
        } else printf("indirect_native_groups=%u\n", GX);
'@)
    }
    if ($Record) {
        $cpp = $cpp.Replace('for (int frame = 0; frame < frames; frame++) {', @'
    if (std::string(argv[6]) != "native") {
        using Corner = UINT (*)(ID3D12PipelineState*);
        auto corner = reinterpret_cast<Corner>(GetProcAddress(d3d, "MeshemuCorner"));
        if (!corner) return 1;
        constexpr int rounds = 12, draws = 5400;
        long long total = 0;
        for (int r = -2; r < rounds; ++r) {
            cl->SetGraphicsRootSignature(rs);
            cl->SetGraphicsRootShaderResourceView(1, tiles->GetGPUVirtualAddress());
            struct { float xform[4]; UINT groupsX; } cb = {{1.8f/63, -1.8f/63, -0.9f, 0.9f}, GX};
            cl->SetGraphicsRoot32BitConstants(0, 5, &cb, 0);
            cl->OMSetRenderTargets(1, &rtv, FALSE, nullptr);
            auto t0 = std::chrono::steady_clock::now();
            for (int i = 0; i < draws; ++i) {
                if (corner(pso) != 294) return 1;
                cl->SetPipelineState(pso);
                cl->ExecuteIndirect(sig, 1, argBuf, 12, nullptr, 0);
            }
            auto elapsed = std::chrono::steady_clock::now() - t0;
            if (r >= 0) total += std::chrono::duration_cast<std::chrono::nanoseconds>(elapsed).count();
            CHECK(cl->Close());
            CHECK(alloc->Reset());
            CHECK(cl->Reset(alloc, nullptr));
        }
        printf("record_ns_per_list=%lld\n", total / rounds);
    }
    for (int frame = 0; frame < frames; frame++) {
'@)
    }
    $cpp = $cpp.Replace('WaitForSingleObject(ev, 10000);', 'if (WaitForSingleObject(ev, 10000) != WAIT_OBJECT_0) return 1;')
    $cpp = $cpp.Replace('readback->Unmap(0, nullptr);', '').Replace('printf("covered pixels:', 'readback->Unmap(0, nullptr); printf("covered pixels:')
    $cpp = $cpp.Replace('fwrite(px, 1, W * H * 4, f);', 'if (!f || fwrite(px, 1, W * H * 4, f) != W * H * 4) return 1;')
    Set-Content -LiteralPath harness.cpp -Value $cpp -Encoding utf8
    cl.exe /nologo /O2 /EHsc /std:c++17 /D_CRT_SECURE_NO_WARNINGS harness.cpp /Fe:harness.exe d3d12.lib dxgi.lib
    if ($LASTEXITCODE) { throw 'Harness build failed' }
    foreach ($arm in @('native') + @($proxies.Keys)) { Copy-Item -LiteralPath harness.exe -Destination "$Work\$arm" }
}

function Invoke-CornerDraw($arm, $variant, $mode, $run) {
    $dir = "$Work\$arm"
    $dll = if ($arm -eq 'native') { "$env:SystemRoot\System32\d3d12.dll" } else { "$dir\d3d12.dll" }
    $id = "$variant-$arm-$mode-$run"
    $log = "$Work\$id.log"
    $rgba = "$Work\$id.rgba"
    $blob = "$dir\$variant.blob"
    $output = @(& "$dir\harness.exe" $dll gpu $mode $rgba $blob $arm 2>&1)
    $status = $LASTEXITCODE
    $output | Set-Content "$Work\$id.txt"
    if ($arm -ne 'native') {
        Move-Item -LiteralPath "$dir\meshemu\meshemu.log" -Destination $log
    }
    if ($status -or (Get-Item -LiteralPath $rgba).Length -ne 262144) { throw "$id failed $output" }
    if ($Indirect) {
        $expected = if ($arm -eq 'native') { '^indirect_native_groups=81$' } else { '^indirect_corner_vertices=294$' }
        if (!($output -match $expected)) { throw "$id missing indirect path $output" }
    }
    $device = @($output -match '^GPU .* LUID ')
    $timer = @($output -match '^create_us=\d+$')
    if ($device.Count -ne 1 -or $timer.Count -ne 1 -or !($output -match '^covered pixels: [1-9]\d* / 65536')) {
        throw "$id invalid results $output"
    }
    if ($arm -ne 'native') {
        $text = Get-Content -LiteralPath $log -Raw
        if ($TwoStage -and ($text -notmatch 'late-built emulation' -or $text -notmatch 'ExecuteIndirect\(DispatchMesh\) emulated')) {
            throw "Missing mandatory first-use fallback for $id. See $log"
        }
        $event = if ($mode -eq 'load') { 'loaded' } else { 'built' }
        $marker = if ($arm -eq 'candidate' -or $Record) { "Puffin Legacy: direct corner PSO $event count=1" } else { 'mesh PSO .* -> corner' }
        if ($text -notmatch $marker -or $text -match 'skipped|skipping|-> null:|-> emulated|corner pipeline for .* failed') {
            throw "Unexpected PSO path for $id. See $log and $dir\meshemu\convert.log"
        }
        $conversions = [regex]::Matches($text, 'Puffin Legacy: pair \S+ conversion exit (\d+) ')
        if ($conversions.Count -ne [int]($mode -eq 'save') -or
            ($conversions.Count -and $conversions[0].Groups[1].Value -ne '0')) { throw "$id conversion mismatch" }
    }
    $recordNs = $null
    if ($Record -and $arm -ne 'native') {
        $sample = @($output -match '^record_ns_per_list=[1-9]\d*$')
        if ($sample.Count -ne 1 -or $text -notmatch '65536 indirect, 0 dropped') { throw "Incomplete recording run $id" }
        $recordNs = [long]$sample[0].Split('=')[1]
    }
    [pscustomobject]@{
        RecordNs=$recordNs
        Variant=$variant; Arm=$arm; Mode=$mode; Run=$run; Indirect=[bool]$Indirect; TwoStage=[bool]$TwoStage
        Adapter=$device[0]; CreateUs=[int64]$timer[0].Substring(10)
        BlobBytes=if ($arm -eq 'native') { 0 } else { (Get-Item -LiteralPath $blob).Length }
        SHA256=(Get-FileHash -LiteralPath $rgba).Hash
    }
}

$saved = @{}
foreach ($key in Get-ChildItem Env: -Name | Where-Object { $_ -match '^(MESHEMU|HARNESS)_' }) {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key)
}
$saved['HARNESS_WIDE'] = $env:HARNESS_WIDE
Push-Location -LiteralPath $Work
try {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $null) }
    Build-CornerHarness
    $adapter = $null
    $results = [Collections.Generic.List[object]]::new()
    foreach ($variant in 'uv', 'color') {
        $env:HARNESS_WIDE = if ($variant -eq 'color') { '1' } else { $null }
        $ref = Invoke-CornerDraw native $variant plain 0
        if (!$adapter) { $adapter = $ref.Adapter; Write-Host $adapter }
        if ($ref.Adapter -ne $adapter) { throw "Native adapter changed" }
        $results.Add($ref)
        for ($run=0; $run -le $Repeats; $run++) {
            $arms = @($proxies.Keys)
            $modes = if (!$run) { 'save' } elseif ($run % 2) { 'load','plain' } else { 'plain','load' }
            if (($run + [int]($variant -eq 'color')) % 2) { [array]::Reverse($arms) }
            foreach ($mode in $modes) {
                foreach ($arm in $arms) {
                    $draw = Invoke-CornerDraw $arm $variant $mode $run
                    if ($draw.Adapter -ne $adapter -or $draw.SHA256 -ne $ref.SHA256) {
                        throw "Adapter or pixel mismatch $variant $arm $mode $run"
                    }
                    $results.Add($draw)
                }
            }
        }
    }
    $results | Export-Csv -LiteralPath "$Work\results.csv" -NoTypeInformation
    $results | Where-Object Arm -ne native | Group-Object Arm,Mode | ForEach-Object {
        $times = @($_.Group.CreateUs | Sort-Object)
        $n = $times.Count
        $median = ($times[[int][math]::Floor(($n-1)/2)] + $times[[int][math]::Floor($n/2)]) / 2
        Write-Host "$($_.Name) $n exact frames, median CreatePipelineState $median us"
    }
    Write-Host 'Every RGBA8 readback matched native. Timings are local to this workload and driver cache state.'
} finally {
    Pop-Location
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}
