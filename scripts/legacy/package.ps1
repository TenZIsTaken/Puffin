#Requires -Version 7.2
<#
.SYNOPSIS
Assemble the private Windows three-engine installer from the sealed 2c3925e
portable package and a separate Legacy build. Never stage an installed folder.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Work,
    [Parameter(Mandatory)][string]$DualZip,
    [Parameter(Mandatory)][string]$RuntimeDir,
    [Parameter(Mandatory)][string]$MakeNSIS,
    [Parameter(Mandatory)][string]$SevenZip,
    [string]$Output,
    [string]$Downloads
)
$ErrorActionPreference = 'Stop'
$Work = (Resolve-Path -LiteralPath $Work).Path
if (!$Downloads) { $Downloads = $Work }
if (!$Output) { $Output = "$Work\package" }
$Output = [IO.Path]::GetFullPath($Output)
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
$stage = "$Output\payload"
$legacy = "$stage\legacy"
$setup = "$Output\Puffin-Setup.exe"
if (Test-Path -LiteralPath $Output) { throw "Choose a fresh output folder: $Output" }
function Assert-Hash([string]$Path, [string]$Hash) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Hash) { throw "Checksum mismatch for $Path" }
}
function Get-LegacyDependency([string]$Name, [string]$Url, [string]$Hash) {
    $path = Join-Path $Downloads $Name
    if (!(Test-Path -LiteralPath $path)) { Invoke-WebRequest -Uri $Url -OutFile $path }
    Assert-Hash $path $Hash
    return $path
}
Assert-Hash $DualZip 'aa452175f224e2eeace7aaefc60bcb014eb32f250506686e9c150a437f35941f'
$gtx = Get-LegacyDependency gtx10.zip 'https://github.com/cicicitroen/pascal-gtx10/releases/download/v1.2/GTX10-pack-v1.2.zip' 'eaedac5fe872ff2f51f99fcaa156b0f56f64a796d5b476aafbc995c620b4eba5'
$crt = Get-LegacyDependency crt.vsix 'https://download.visualstudio.microsoft.com/download/pr/45d3b8dd-bced-4b37-9974-142f748d710c/4aaf54db0bfc9435f7c3660e1a00237a4b556042bfeea64bde44c2e0194e6ee5/Microsoft.VC.14.44.17.14.CRT.Redist.X64.base.vsix' '4aaf54db0bfc9435f7c3660e1a00237a4b556042bfeea64bde44c2e0194e6ee5'
[IO.Compression.ZipFile]::ExtractToDirectory($DualZip, $stage)
$null = New-Item -ItemType Directory -Path $legacy,"$legacy\D3D12","$legacy\source"
Assert-Hash "$stage\puffin.exe" '3F0369D18C96690612BCD9675EF43CC0A652F9966C8E56D9F7C7AF8E71168C45'
Assert-Hash "$stage\puffin-optimized.exe" 'A5E3FCE43A85699723373C658986C97D6278B1826A80F1D415656C10A1472081'
Copy-Item -LiteralPath "$Work\launcher\release\larp-launcher.exe" -Destination "$stage\puffin-launcher.exe" -Force
Copy-Item -LiteralPath "$Work\target\x86_64-pc-windows-msvc\release\larp.exe" -Destination "$legacy\puffin-legacy.exe"
Copy-Item -LiteralPath "$Work\mesh\proxy\d3d12.dll" -Destination $legacy
# Only these exact publisher assets from a clean extraction. No prebuilt
# engine, proxy, controls from a live install, pipeline caches or skip lists.
$pack = "$Output\dependencies"
[IO.Compression.ZipFile]::ExtractToDirectory($gtx, $pack)
Copy-Item -LiteralPath "$pack\ambient-live-defaut.txt" -Destination "$legacy\ambient.txt"
Copy-Item -LiteralPath "$pack\controls-qwerty.ini","$pack\LICENSE-larp.txt" -Destination $legacy
Copy-Item -LiteralPath "$pack\bin\fsr","$pack\bin\meshemu" -Destination $legacy -Recurse -Exclude 'skip*','meshemu-conv.exe'
Copy-Item -LiteralPath "$Work\mesh\conv\target\release\meshemu-conv.exe" -Destination "$legacy\meshemu\tools" -Force
if (Get-ChildItem "$legacy\meshemu\skip*") { throw 'Unexpected skip list' }
$null = New-Item -ItemType Directory -Path "$legacy\shader-replace"
$shaders = @(Get-ChildItem -LiteralPath "$pack\bin\shader-replace" -File)
if ($shaders.Count -ne 155) { throw 'Incorrect v1.2 shader set' }
foreach ($file in $shaders) {
    $compiled = Join-Path "$Work\engine\target\shader-replace" $file.Name
    Assert-Hash $compiled (Get-FileHash $file.FullName).Hash
    Copy-Item -LiteralPath $compiled -Destination "$legacy\shader-replace"
}
$runtimes = @{
    'D3D12\D3D12Core.dll' = '70A6D47D335B4A15180544C01A35B84474522A369DC582D85FE057313A3AEAA0'
    'D3D12\LICENSE.txt' = 'C30B054818F141F016901BBB6260069BED3BDB0EE30BBAD52F389258EC1A50AF'
    'D3D12\LICENSE-CODE.txt' = '903DF5512F7D02609FED0C780A9B704F5A3EEB6E4D84EBE42A29845C81899A3C'
    'SDL3.dll' = '66844F10251CC1C10619ED5D8E4E3224F564900EE6D69BA87D63DE782ADDAE40'
    'sdl3-license.txt' = '1C040B8271B37E5076359F8FD54240E371114112924D2DF81EF87C7D6A1DFDFD'
}
foreach ($file in $runtimes.Keys) {
    Assert-Hash "$RuntimeDir\$file" $runtimes[$file]
    Copy-Item -LiteralPath "$RuntimeDir\$file" -Destination "$legacy\$file"
}
$archive = [IO.Compression.ZipFile]::OpenRead($crt)
try {
    foreach ($name in 'vcruntime140.dll','vcruntime140_1.dll','msvcp140.dll') {
        $member = $archive.GetEntry("Contents/VC/Redist/MSVC/14.44.35112/x64/Microsoft.VC143.CRT/$name")
        [IO.Compression.ZipFileExtensions]::ExtractToFile($member,"$legacy\$name")
    }
} finally { $archive.Dispose() }
Copy-Item -LiteralPath "$PSScriptRoot\README.md" -Destination "$legacy\README.md"
foreach ($item in 'pascal-v1.2.patch','mesh-v1.2.patch','streaming.patch','mesh-blob.patch',
                  'shader-compile.patch','corner.patch','recording.patch','rendering.patch',
                  'shadow-miss.patch','companions.patch','legacy-defaults.ini','build.ps1','package.ps1') {
    Copy-Item -LiteralPath "$PSScriptRoot\$item" -Destination "$legacy\source"
}
$files = @(Get-ChildItem -LiteralPath $stage -Recurse -File -Force)
$deletes = foreach ($item in $files) {
    $name = [IO.Path]::GetRelativePath($stage, $item.FullName)
    if ($name -notmatch '^[a-zA-Z0-9_.\\-]+$' -or $name.Contains('..')) { throw "Unexpected name $name" }
    'Delete "$INSTDIR\' + $name + '"'
}
# Remove only empty directories. Never recurse through writable mesh caches.
foreach ($dir in (Get-ChildItem -LiteralPath $stage -Recurse -Directory | Sort-Object FullName -Descending)) {
    $name = [IO.Path]::GetRelativePath($stage, $dir.FullName)
    if ($name.StartsWith('legacy') -or $name -eq 'shader-replace\nvidia-od') { $deletes += 'RMDir "$INSTDIR\' + $name + '"' }
}
$include = "$Output\uninstall-files.nsh"
Set-Content -LiteralPath $include -Value $deletes -Encoding ascii
& $MakeNSIS /V2 '/DVERSION=0.7.3' "/DPAYLOAD=$stage" "/DICON=$repo\launcher\src-tauri\icons\icon.ico" "/DOUTFILE=$setup" "/DUNINSTALL_FILES=$include" "$repo\scripts\puffin-setup.nsi"
if ($LASTEXITCODE -or (Get-Item -LiteralPath $setup).Length -lt 10MB) { throw 'Installer build failed' }
& $SevenZip x -y "-o$Output\verified" $setup
if ($LASTEXITCODE) { throw 'Installer extraction failed' }
$inventory = foreach ($file in $files) {
    $rel = [IO.Path]::GetRelativePath($stage, $file.FullName)
    $sha = (Get-FileHash -LiteralPath $file.FullName).Hash
    Assert-Hash "$Output\verified\$rel" $sha
    "$sha  $rel"
}
$inventory | Set-Content "$Output\installed-files.sha256" -Encoding ascii
Write-Output "Verified $($files.Count) files in $setup"
Get-FileHash -LiteralPath $setup
