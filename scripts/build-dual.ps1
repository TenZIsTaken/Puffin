<#
.SYNOPSIS
Build a portable Windows launcher with Original and Optimized engines.
.DESCRIPTION
Requires the normal Windows release tools, tar.exe, and complete Git history.
The Original engine is built without replay from a clean archive of the
baseline revision. The launcher and Optimized replay engine come from HEAD.
The shared Windows packager checks the shader files, each build identity and
the Optimized settings in both the launcher and the replay engine. It writes
only puffin-win64-dual.zip and SHA256SUMS.txt to a new directory.
.PARAMETER OutputDir
New output directory, default dist\dual. Existing installs are never rotated.
.PARAMETER TargetDir
Dedicated Cargo output, default target\dual. Original uses its own child target.
.PARAMETER OriginalExe
Package three previously built executables instead of compiling. Provide
OriginalExe, OptimizedExe and LauncherExe together. Each must carry its build ID.
.PARAMETER ShaderDir
Compiled replacement files for a staged package. Defaults to target\shader-replace.
.EXAMPLE
.\scripts\build-dual.ps1
#>
[CmdletBinding(DefaultParameterSetName = 'Build')]
param(
    [string]$OutputDir,
    [Parameter(ParameterSetName = 'Build')][string]$TargetDir,
    [Parameter(ParameterSetName = 'Staged', Mandatory)][string]$OriginalExe,
    [Parameter(ParameterSetName = 'Staged', Mandatory)][string]$OptimizedExe,
    [Parameter(ParameterSetName = 'Staged', Mandatory)][string]$LauncherExe,
    [Parameter(ParameterSetName = 'Staged')][string]$ShaderDir
)

$ErrorActionPreference = 'Stop'
$repo = (Get-Item -LiteralPath (Join-Path $PSScriptRoot '..')).FullName
$baseline = 'e079c48d7306151ae7f31cd0c9ade0e506c7391b'
$head = & git --no-replace-objects -C $repo rev-parse --verify HEAD
if ($LASTEXITCODE -ne 0 -or $head -cnotmatch '^[0-9a-f]{40}$') { throw 'Cannot resolve HEAD.' }
& git --no-replace-objects -C $repo merge-base --is-ancestor $baseline $head
if ($LASTEXITCODE -ne 0) { throw "Original $baseline unavailable. Fetch the full Git history before building." }

function Resolve-DualPath([string]$Path) {
    $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
}

function Get-DualBuildId([string]$Path) {
    $file = Get-Item -LiteralPath $Path -Force
    if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a regular executable at '$Path'."
    }
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    $text = [Text.Encoding]::GetEncoding(28591).GetString($bytes)
    $ids = @([regex]::Matches($text, 'PUFFIN-BUILD-ID:([0-9a-f]{12}-[0-9]{14});') |
        ForEach-Object { $_.Groups[1].Value } | Select-Object -Unique)
    if ($ids.Count -ne 1) { throw "Missing or ambiguous Puffin release ID at '$Path'." }
    $ids[0]
}

if (-not $OutputDir) { $OutputDir = Join-Path $repo 'dist\dual' }
if (-not $TargetDir) { $TargetDir = Join-Path $repo 'target\dual' }
$TargetDir = Resolve-DualPath $TargetDir
$package = @{
    OutputDir = Resolve-DualPath $OutputDir
    # These persist in both native settings tables. Tauri compresses the web
    # assets, so UI labels and minified JS are unsuitable binary markers.
    OptimizedSettings = @(
        'puffin_frame_warp', 'frame_warp_reach', 'rain_fix', 'perf_alerts',
        'hdr_peak_brightness', 'hdr_black_level', 'hdr_brightness', 'hdr_paper_white'
    )
    # The launcher sets these for Optimized Play and shader preparation.
    # Require the same switch names in the engine that consumes them.
    OptimizedProfile = @(
        'LARP_PSO_LOOKAHEAD', 'LARP_PSO_BACKGROUND', 'LARP_PSO_RESIDENCY',
        'LARP_LAZY_DRAWN_REPLAY', 'LARP_THIN_PACKED',
        'LARP_PSO_EARLY', 'LARP_PSO_ADAPTIVE', 'LARP_PSO_LEAD',
        'LARP_PSO_MASK_PRELOAD', 'LARP_PSO_STREAM_PRIME', 'LARP_PSO_URGENCY',
        'LARP_SUBMIT_COMPACT', 'LARP_HEAP_STREAM_WRITE', 'LARP_STREAM_BORROW',
        'LARP_THIN_BALANCE'
    )
}
if (Test-Path -LiteralPath $package.OutputDir) { throw "Choose a new -OutputDir. '$OutputDir' already exists." }
$packager = Join-Path $PSScriptRoot 'build-release.ps1'

if ($PSCmdlet.ParameterSetName -eq 'Staged') {
    $package.OriginalExe = Resolve-DualPath $OriginalExe
    $package.OptimizedExe = Resolve-DualPath $OptimizedExe
    $package.LauncherExe = Resolve-DualPath $LauncherExe
    if ($ShaderDir) { $package.ShaderDir = Resolve-DualPath $ShaderDir }
    $package.OriginalId = Get-DualBuildId $package.OriginalExe
    $package.OptimizedId = Get-DualBuildId $package.OptimizedExe
    $launcherId = Get-DualBuildId $package.LauncherExe
    if (-not $package.OriginalId.StartsWith($baseline.Substring(0,12) + '-')) {
        throw "Original must be built from $baseline."
    }
    if (-not $launcherId.StartsWith($head.Substring(0,12) + '-')) {
        throw "Launcher must be built from $head."
    }
    # Allow compiling the long-running replay engine before launcher-only work.
    $optimized = $package.OptimizedId.Substring(0,12)
    & git --no-replace-objects -C $repo merge-base --is-ancestor $optimized $head
    if ($LASTEXITCODE -ne 0) { throw "Unknown Optimized revision $optimized." }
    & git --no-replace-objects -C $repo diff --quiet $optimized $head -- .cargo Cargo.toml Cargo.lock rust-toolchain.toml apps crates shaders
    if ($LASTEXITCODE -ne 0) { throw "Optimized engine inputs changed since $optimized. Rebuild before packaging." }
    & $packager -DualPackage $package -BuildId $launcherId -SkipInstaller -SkipBuild
    return
}

$stamp = [DateTime]::UtcNow.ToString('yyyyMMddHHmmss')
$package.OriginalId = $baseline.Substring(0,12) + '-' + $stamp
$package.OptimizedId = $head.Substring(0,12) + '-' + $stamp
$package.OriginalTarget = Join-Path $TargetDir 'original'
$package.OriginalExe = Join-Path $package.OriginalTarget 'x86_64-pc-windows-msvc\release\puffin.exe'
$scratch = Join-Path $TargetDir ('.baseline-' + [guid]::NewGuid().ToString('N'))
$package.OriginalSource = Join-Path $scratch 'src'
$archive = Join-Path $scratch 'original.tar'
try {
    [void][IO.Directory]::CreateDirectory($package.OriginalSource)
    & git --no-replace-objects -C $repo archive --format=tar "--output=$archive" $baseline
    if ($LASTEXITCODE -ne 0) { throw 'Cannot export the Original revision.' }
    & tar.exe -xf $archive -C $package.OriginalSource
    if ($LASTEXITCODE -ne 0) { throw 'Cannot extract the Original source.' }
    & $packager -DualPackage $package -BuildId $package.OptimizedId -SkipInstaller -TargetDir $TargetDir
} finally {
    if (Test-Path -LiteralPath $scratch -PathType Container) {
        $resolved = (Resolve-Path -LiteralPath $scratch).ProviderPath
        if ($resolved -eq $scratch -and (Split-Path -LiteralPath $resolved) -eq $TargetDir) {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
}
