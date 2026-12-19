#Requires -Version 7.2
<#
.SYNOPSIS
Build the optional GTX 10 engine in a new work directory. This never rebuilds
or replaces either Puffin core. Run in an x64 MSVC + Windows SDK environment.
The caller supplies the clean dual ZIP to package.ps1 after this build.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Work,
    [string]$Downloads
)
$ErrorActionPreference = 'Stop'
$Work = [IO.Path]::GetFullPath($Work)
if (!$Downloads) { $Downloads = $Work }
$Downloads = [IO.Path]::GetFullPath($Downloads)
$null = [IO.Directory]::CreateDirectory($Downloads)
$null = [IO.Directory]::CreateDirectory($Work)
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$revision = '7f7278fa68ddddf5a6d8351b746b550484be6c8b'
function Get-VerifiedArchive([string]$Name, [string]$Url, [string]$Hash) {
    $path = Join-Path $Downloads $Name
    if (!(Test-Path -LiteralPath $path)) { Invoke-WebRequest -Uri $Url -OutFile $path }
    if ((Get-FileHash -LiteralPath $path).Hash -ne $Hash) { throw "Checksum mismatch for $Name" }
    return $path
}
$source = Get-VerifiedArchive v12.zip "https://codeload.github.com/cicicitroen/pascal-gtx10/zip/$revision" '1DF9922A805694526C7898CF672949AFD7DCFAD8E7CBE4CACC326BE1CBA6B118'
$engine = Join-Path $Work 'engine'
if (Test-Path -LiteralPath $engine) { throw "Choose a new work folder. Already exists: $engine" }
[IO.Compression.ZipFile]::ExtractToDirectory($source, "$Work\upstream")
Copy-Item -Recurse -LiteralPath "$Work\upstream\pascal-gtx10-$revision\larp" -Destination $engine
$mesh = Join-Path $Work 'mesh'
Copy-Item -Recurse -LiteralPath "$Work\upstream\pascal-gtx10-$revision\meshemu" -Destination $mesh
function Build-MeshRuntime {
    Push-Location -LiteralPath $mesh
    try {
        git apply --no-index "$PSScriptRoot\mesh-v1.2.patch"
        if ($LASTEXITCODE) { throw 'Mesh source does not match the patch' }
        foreach ($change in 'shader-compile.patch','corner.patch','recording.patch') {
            git apply --no-index "$PSScriptRoot\$change"
            if ($LASTEXITCODE) { throw "Mesh update failed at $change" }
        }
        Set-Location 'proxy'
        dxc.exe -nologo -T vs_6_0 -E main nullvs.hlsl -Fo nullvs.dxil
        if ($LASTEXITCODE) { throw 'DXC failed' }
        $bytes = [IO.File]::ReadAllBytes("$mesh\proxy\nullvs.dxil")
        Set-Content nullvs.h -Encoding ascii -Value ('static const unsigned char kNullVs[] = {' + ($bytes -join ',') + '};')
        foreach ($part in 'exports','genhooks') {
            ml64.exe /nologo /c /Fo "$part.obj" "$part.asm"
            if ($LASTEXITCODE) { throw "Assembly failed for $part" }
        }
        cl.exe /nologo /LD /O2 /EHsc /std:c++17 /W3 /D_CRT_SECURE_NO_WARNINGS proxy.cpp exports.obj genhooks.obj /Fe:d3d12.dll /link /DEF:d3d12.def /OPT:REF /OPT:ICF
        if ($LASTEXITCODE) { throw 'Mesh library build failed' }
        Set-Location "$mesh\conv"
        $env:RUSTFLAGS = $env:CARGO_ENCODED_RUSTFLAGS = $env:CARGO_TARGET_DIR = $null
        cargo build --release --locked
        if ($LASTEXITCODE) { throw 'Mesh converter build failed' }
        cargo test --release --locked
        if ($LASTEXITCODE) { throw 'Mesh converter tests failed' }
    } finally { Pop-Location }
}
function Invoke-LegacyBuild {
    Push-Location -LiteralPath $engine
    try {
        git apply --no-index "$PSScriptRoot\pascal-v1.2.patch"
        if ($LASTEXITCODE) { throw 'Pascal source does not match the patch' }
        foreach ($change in 'streaming.patch','mesh-blob.patch','rendering.patch','shadow-miss.patch','companions.patch') {
            git apply --no-index "$PSScriptRoot\$change"
            if ($LASTEXITCODE) { throw "Legacy update failed at $change" }
        }
        Copy-Item -LiteralPath "$PSScriptRoot\legacy-defaults.ini" -Destination 'apps\larp\src'
        $env:DXC = (Get-Command dxc.exe).Source
        $env:LARP_DXC_JOBS = '4'
        $env:CARGO_TARGET_DIR = "$Work\target"
        $env:CARGO_ENCODED_RUSTFLAGS = $null
        $env:RUSTFLAGS = "-C target-cpu=x86-64-v3 --remap-path-prefix=$HOME=/build -C link-arg=/PDBALTPATH:%_PDB%"
        $env:CARGO_PROFILE_RELEASE_LTO = 'thin'
        $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '4'
        cargo build --release --locked -p larp --target x86_64-pc-windows-msvc
        if ($LASTEXITCODE) { throw 'Legacy engine build failed' }
        cargo test --release --locked -p larp-gpu --lib --target x86_64-pc-windows-msvc -- pipeline::make:: pager::tests:: meshemu::tests:: indirect_drops::tests shader_replace::
        if ($LASTEXITCODE) { throw 'Legacy GPU tests failed' }
    } finally { Pop-Location }
}
$saved = @{}
foreach ($key in 'DXC','LARP_DXC_JOBS','CARGO_TARGET_DIR','CARGO_ENCODED_RUSTFLAGS','RUSTFLAGS','CARGO_PROFILE_RELEASE_LTO','CARGO_PROFILE_RELEASE_CODEGEN_UNITS','PUFFIN_BUILD_ID','PUFFIN_SOURCE_COMMIT') {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key)
}
try {
    Build-MeshRuntime
    Invoke-LegacyBuild
    $env:CARGO_TARGET_DIR = "$Work\launcher"
    $env:RUSTFLAGS = $env:CARGO_PROFILE_RELEASE_LTO = $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = $null
    $env:PUFFIN_BUILD_ID = "legacy-$([DateTime]::UtcNow.ToString('yyyyMMddHHmmss'))"
    $env:PUFFIN_SOURCE_COMMIT = 'local-legacy-v1.2-on-2c3925e'
    Push-Location "$repo\launcher"
    try {
        pnpm install --frozen-lockfile
        if ($LASTEXITCODE) { throw 'Launcher dependencies failed' }
        pnpm run build
        if ($LASTEXITCODE) { throw 'Launcher frontend failed' }
        Set-Location 'src-tauri'
        cargo test --release --locked
        if ($LASTEXITCODE) { throw 'Launcher tests failed' }
        cargo build --release --locked
        if ($LASTEXITCODE) { throw 'Launcher build failed' }
    } finally { Pop-Location }
} finally {
    foreach ($key in $saved.Keys) { [Environment]::SetEnvironmentVariable($key, $saved[$key]) }
}
