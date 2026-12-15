# Run a portable installation with its existing data and cache. All overrides
# belong to the child process. Use -WhatIf to check the paths without launching.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory, Position = 0)]
    [string] $Runtime,
    [string] $GameDir,
    [switch] $PipelinesOnly
)

$ErrorActionPreference = 'Stop'
$exe = Get-Item -LiteralPath $Runtime
if ($exe.Name -notin 'puffin.exe', 'vodka.exe' -or $exe.PSIsContainer) {
    throw 'Specify the portable runtime executable (puffin.exe or vodka.exe).'
}
$root = $exe.DirectoryName
if (!$GameDir) { $GameDir = Join-Path (Split-Path $root -Parent) 'game' }
$title = Get-Item -LiteralPath (Join-Path $GameDir 'game_scarlett_master.exe')
foreach ($dir in 'data', 'cache', 'shader-replace', 'dlss', 'streamline') {
    if (!(Test-Path -LiteralPath (Join-Path $root $dir) -PathType Container)) {
        throw "Missing portable folder $root\$dir"
    }
}
if (!(Test-Path -LiteralPath "$root\cache\pipelines\drawn-pipelines.txt" -PathType Leaf)) {
    throw 'This profile needs draw history. Play once with the normal launcher first.'
}

$start = New-Object System.Diagnostics.ProcessStartInfo
$start.FileName = $exe.FullName
$start.WorkingDirectory = $root
$start.UseShellExecute = $false
$start.Arguments = 'run "' + $title.FullName + '" --execute --console series-s'
$vars = $start.EnvironmentVariables
$vars['LARP_GAME_DIR'] = $title.DirectoryName
$vars['LARP_DATA_DIR'] = "$root\data"
$vars['LARP_CACHE_DIR'] = "$root\cache"
$vars['LARP_SHADER_REPLACE'] = "$root\shader-replace"
$vars['LARP_DLSS_PATH'] = "$root\dlss"
$vars['LARP_STREAMLINE_DIR'] = "$root\streamline"
$vars['LARP_RT'] = 'hardware'
$vars['LARP_LAZY_PIPELINES'] = '1'
$vars['LARP_LAZY_DRAWN_REPLAY'] = '1'
$vars['LARP_MEM_LOG'] = '1'
$vars['LARP_LOG'] = 'info'
$vars['LARP_LOG_FILE'] = Join-Path $root ('low-memory-{0:yyyyMMdd-HHmmss}.log' -f (Get-Date))
if (!$PipelinesOnly) {
    $vars['LARP_FRAME_GENERATION'] = 'off'
    $vars['LARP_FRAME_RATE'] = '30'
    $vars['LARP_RESOLUTION'] = '1920x1080'
    $vars['LARP_UPSCALER'] = 'dlss'
    $vars['LARP_UPSCALER_SCALE'] = '0.6666666666666666'
    $vars['LARP_TEXTURE_DETAIL'] = '2 levels down'
    $start.Arguments += ' --stream-budget 1280'
}
$start.Arguments += ' -- -skipToIIS'
Write-Host "Log $($vars['LARP_LOG_FILE'])"
if ($PSCmdlet.ShouldProcess($start.FileName, $start.Arguments)) {
    $child = [System.Diagnostics.Process]::Start($start)
    try {
        $child.WaitForExit()
        if ($child.ExitCode -ne 0) { throw "Runtime exited with code $($child.ExitCode)" }
    } finally {
        $child.Dispose()
    }
}
