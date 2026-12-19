#Requires -Version 7.2
<#
.SYNOPSIS
Compare first-use and cached mesh draws with native D3D12 on one mesh-capable GPU.
Run in an x64 MSVC shell with dxc.exe. Supply the staged legacy directory,
the v1.2 meshemu source directory and a new, short work path.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$EngineDir,
    [Parameter(Mandatory)][string]$MeshSource,
    [Parameter(Mandatory)][string]$Work
)
$ErrorActionPreference = 'Stop'
$EngineDir = (Resolve-Path -LiteralPath $EngineDir).Path
$tests = (Resolve-Path -LiteralPath "$MeshSource\tests").Path
$Work = [IO.Path]::GetFullPath($Work)
if (Test-Path -LiteralPath $Work) { throw "Choose a new test directory. Already exists: $Work" }
$null = New-Item -ItemType Directory -Path $Work
$emu = "$Work\emu"
$native = "$Work\native"
$null = New-Item -ItemType Directory -Path $native, "$emu\meshemu\tools"

# No prior conversions, precache, or draw exclusion lists.
foreach ($name in 'd3d12.dll', 'meshemu\tools\meshemu-conv.exe', 'meshemu\tools\dxcompiler.dll',
                  'meshemu\batch.txt', 'meshemu\corner.txt', 'meshemu\wave-reads-all.txt') {
    Copy-Item -LiteralPath "$EngineDir\$name" -Destination "$emu\$name"
    $digest = (Get-FileHash -LiteralPath "$emu\$name").Hash
    "$digest  $name" | Add-Content -LiteralPath "$Work\inputs.sha256"
}

function Build-MeshHarness {
    $shaders = @{ ms_simple='kMs'; ms_game='kMsGame'; ps_simple='kPs'; ps_wide='kPsWide' }
    foreach ($name in $shaders.Keys) {
        $profile = $name.Substring(0, 2) + '_6_6'
        dxc.exe -nologo -T $profile -E main "$tests\$name.hlsl" -Fh "$name.h" -Vn $shaders[$name]
        if ($LASTEXITCODE) { throw "DXC failed for $name" }
    }
    # Use Windows SDK WRL instead of optional ATL. Log actual adapter identity,
    # require fence completion, and count pixels while still mapped.
    $cpp = Get-Content -LiteralPath "$tests\harness.cpp" -Raw
    $cpp = $cpp.Replace('#include <atlbase.h>', @'
#include <wrl/client.h>
template<class T> struct CComPtr : Microsoft::WRL::ComPtr<T> {
    operator T*() const { return this->Get(); }
    bool operator!() const { return !this->Get(); }
};
'@)
    $cpp = $cpp.Replace('fac->EnumAdapters1(i, &a)', 'fac->EnumAdapterByGpuPreference(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, IID_PPV_ARGS(&a))')
    $cpp = $cpp.Replace('adapter = a; break;', 'adapter = a; printf("GPU %ls LUID %08x:%08x\n", d.Description, d.AdapterLuid.HighPart, d.AdapterLuid.LowPart); break;')
    $cpp = $cpp.Replace('WaitForSingleObject(ev, 10000);', 'if (WaitForSingleObject(ev, 10000) != WAIT_OBJECT_0) return 1;')
    $cpp = $cpp.Replace('readback->Unmap(0, nullptr);', '').Replace('printf("covered pixels:', 'readback->Unmap(0, nullptr); printf("covered pixels:')
    $cpp = $cpp.Replace('fwrite(px, 1, W * H * 4, f);', 'if (!f || fwrite(px, 1, W * H * 4, f) != W * H * 4) return 1;')
    Set-Content -LiteralPath harness.cpp -Value $cpp -Encoding utf8
    cl.exe /nologo /O2 /EHsc /std:c++17 /D_CRT_SECURE_NO_WARNINGS harness.cpp /Fe:harness.exe d3d12.lib dxgi.lib
    if ($LASTEXITCODE) { throw 'Harness build failed' }
    foreach ($dir in $native, $emu) { Copy-Item -LiteralPath harness.exe -Destination $dir }
}

function Invoke-MeshDraw($dir, $dll, $mode, $label) {
    $output = & "$dir\harness.exe" $dll gpu $mode "$Work\$label.rgba" 2>&1
    $exit = $LASTEXITCODE
    $output | Set-Content -LiteralPath "$Work\$label.txt"
    if ($dir -eq $emu) {
        # Require a fresh log even if another draw on the same pair just passed.
        Move-Item -LiteralPath "$emu\meshemu\meshemu.log" -Destination "$Work\$label.log"
    }
    if ($exit -or (Get-Item -LiteralPath "$Work\$label.rgba").Length -ne 262144) { throw "$label failed. $output" }
    $device = $output -match '^GPU .* LUID '
    if ($device.Count -ne 1 -or !($output -match '^covered pixels: [1-9]\d* / 65536')) { throw "$label invalid. $output" }
    return $device[0]
}

$saved = @{}
foreach ($key in Get-ChildItem Env: -Name | Where-Object { $_ -match '^(MESHEMU|HARNESS)_' }) {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key)
}
$saved['HARNESS_MS_GAME'] = $env:HARNESS_MS_GAME
$saved['HARNESS_WIDE'] = $env:HARNESS_WIDE
Push-Location -LiteralPath $Work
try {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $null) }
    Build-MeshHarness
    $adapter = $null
    foreach ($variant in 'simple', 'simple-wide', 'game', 'game-wide') {
        $env:HARNESS_MS_GAME = if ($variant.StartsWith('game')) { '1' } else { $null }
        $env:HARNESS_WIDE = if ($variant.EndsWith('wide')) { '1' } else { $null }
        foreach ($case in 'cold', 'direct', 'indirect', 'indirect3', 'multi', 'batch') {
            $mode = if ($case -eq 'cold') { 'direct' } else { $case }
            $id = "$variant-$case"
            $ref = Invoke-MeshDraw $native "$env:SystemRoot\System32\d3d12.dll" $mode "native-$id"
            $actual = Invoke-MeshDraw $emu "$emu\d3d12.dll" $mode "emu-$id"
            if (!$adapter) { $adapter = $ref; Write-Host $adapter }
            if ($ref -ne $adapter -or $actual -ne $adapter) { throw "$id changed adapters" }
            $log = Get-Content -LiteralPath "$Work\emu-$id.log" -Raw
            if ($log -notmatch 'mesh PSO .* -> (emulated|corner)|Puffin Legacy: direct corner PSO (built|loaded)' -or
                $log -match 'skipped|-> null:|converter protocol unavailable|converter unresponsive') {
                throw "$id did not emulate all mesh draws"
            }
            $conversions = [regex]::Matches($log, 'Puffin Legacy: pair \S+ conversion exit (\d+) ')
            if ($conversions.Count -ne [int]($case -eq 'cold') -or
                ($conversions.Count -and $conversions[0].Groups[1].Value -ne '0')) {
                throw "$id unexpected conversion state"
            }
            $hash = (Get-FileHash -LiteralPath "$Work\native-$id.rgba").Hash
            if ($hash -ne (Get-FileHash -LiteralPath "$Work\emu-$id.rgba").Hash) { throw "$id pixel mismatch" }
            "$hash  $id" | Add-Content -LiteralPath "$Work\verified.sha256"
        }
    }
    Write-Host 'Matched 4 first-use and 20 warm draws exactly (256 x 256 RGBA8).'
} finally {
    Pop-Location
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}
