#Requires -Version 5.1
# Local-only, bounded log tails. Never export configs, saves, cache payloads or memory dumps.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDir,
    [ValidateRange(1,13)][int]$Samples = 7,
    [ValidateRange(1,15)][int]$Interval = 5,
    [string]$AppDir,
    [string]$InstallDir
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$OutputDir = (Resolve-Path -LiteralPath $OutputDir).ProviderPath
$app = Get-Process -Name 'puffin-legacy' -ErrorAction SilentlyContinue | Select-Object -First 1
if (!$InstallDir -and $app -and $app.Path) { $InstallDir = Split-Path (Split-Path $app.Path) }
if (!$InstallDir) {
    $InstallDir = (Get-ItemProperty -LiteralPath 'HKCU:\Software\Puffin' -Name InstallDir -ErrorAction SilentlyContinue).InstallDir
}
if (!$InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA 'Puffin' }
if (!$AppDir) {
    $AppDir = Join-Path $env:APPDATA 'app.puffin.launcher'
    foreach ($base in $InstallDir,'F:\UserData\larp-launcher') {
        if (Test-Path -LiteralPath "$base\launcher-config.json" -PathType Leaf) { $AppDir = $base; break }
    }
}
$cfg = $null
try { $cfg = Get-Content -LiteralPath "$AppDir\launcher-config.json" -Raw -Encoding UTF8 | ConvertFrom-Json } catch {}
$data = Join-Path $AppDir 'data'
$cache = Join-Path $AppDir 'cache'
if ($cfg.paths.dataDir -match '^[A-Za-z]:[\\/]') { $data = $cfg.paths.dataDir }
if ($cfg.paths.cacheDir -match '^[A-Za-z]:[\\/]') { $cache = $cfg.paths.cacheDir }
if (!$app -and $cfg.paths.larpExe -match '^[A-Za-z]:[\\/]') { $InstallDir = Split-Path $cfg.paths.larpExe }
$mesh = Join-Path $InstallDir 'legacy\meshemu'
$logs = [ordered]@{
    'launcher.log' = "$AppDir\logs\launcher.log"
    'stalls.log' = "$data\stalls.log"
    'crashes.log' = "$data\7952987A\crashes.log"
    'meshemu.log' = "$mesh\meshemu.log"
    'convert.log' = "$mesh\convert.log"
}
$report = New-Object System.Collections.Generic.List[string]
function Add-Report([string]$Line) { $report.Add($Line) }
# A missing module or inaccessible counter must not prevent archiving the logs.
function Read-Counter([string]$Class,[string]$Filter) {
    $params = @{ ClassName = $Class; ErrorAction = 'Stop' }
    if ($Filter) { $params.Filter = $Filter }
    try { Get-CimInstance @params }
    catch { Add-Report "Unavailable $Class" }
}
function Add-TextEntry([string]$Name,[string]$Text) {
    $entry = $archive.CreateEntry($Name)
    $writer = New-Object System.IO.StreamWriter($entry.Open())
    try { $writer.Write(($Text -replace '(?i)[A-Z]:[\\/]+Users[\\/]+[^\\/\r\n"]+','%USERPROFILE%')) }
    finally { $writer.Dispose() }
}
function Read-LogTail([string]$Path,[int]$Limit) {
    $stream = [IO.File]::Open($Path,'Open','Read',([IO.FileShare]::ReadWrite -bor [IO.FileShare]::Delete))
    try {
        $stream.Position = [Math]::Max([long]0,($stream.Length - $Limit))
        $reader = New-Object IO.StreamReader($stream)
        try {
            if ($stream.Position) { $null = $reader.ReadLine() }
            $reader.ReadToEnd()
        } finally { $reader.Dispose() }
    } finally { $stream.Dispose() }
}
Add-Report "UTC $([DateTime]::UtcNow.ToString('o')) engine=$($cfg.launch.engineBuild)"
foreach ($gpu in (Read-Counter Win32_VideoController)) {
    Add-Report "GPU $($gpu.Name), driver $($gpu.DriverVersion)"
}
foreach ($cpu in (Read-Counter Win32_Processor)) { Add-Report "CPU $($cpu.Name)" }
foreach ($name in 'puffin-legacy.exe','d3d12.dll','meshemu\tools\meshemu-conv.exe') {
    $file = "$InstallDir\legacy\$name"
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        try {
            $sha = Get-FileHash -LiteralPath $file -Algorithm SHA256 -ErrorAction Stop
            Add-Report "$name SHA256 $($sha.Hash)"
        } catch { Add-Report "$name SHA256 unavailable" }
    }
}
if (!$app) { $Samples = 1; Write-Host 'No active Legacy process. Collecting recent logs.' }
for ($i = 1; $i -le $Samples; $i++) {
    Write-Host "Reading sample $i of $Samples"
    $mem = Read-Counter Win32_PerfFormattedData_PerfOS_Memory
    Add-Report "UTC $([DateTime]::UtcNow.ToString('o')) freeRAM_MB=$($mem.AvailableMBytes) committed=$($mem.CommittedBytes) limit=$($mem.CommitLimit) pagesInPerSec=$($mem.PagesInputPersec)"
    $running = Get-Process -Name 'puffin-legacy','meshemu-conv' -ErrorAction SilentlyContinue
    foreach ($proc in $running) {
        $id = $proc.Id
        Add-Report "  $($proc.ProcessName) PID=$id CPU_seconds=$($proc.CPU) private=$($proc.PrivateMemorySize64) resident=$($proc.WorkingSet64) handles=$($proc.HandleCount) responds=$($proc.Responding)"
        if ($proc.ProcessName -eq 'puffin-legacy') {
            $usage = Read-Counter Win32_PerfFormattedData_GPUPerformanceCounters_GPUProcessMemory -Filter "Name LIKE 'pid_$($id)[_]%'"
            foreach ($u in $usage) { Add-Report "  GPU $($u.Name) dedicated=$($u.DedicatedUsage) shared=$($u.SharedUsage)" }
            $io = Read-Counter Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$id"
            Add-Report "  processReadBytesPerSec=$($io.IOReadBytesPersec) processWriteBytesPerSec=$($io.IOWriteBytesPersec)"
        }
    }
    foreach ($name in $logs.Keys) {
        $stat = Get-Item -LiteralPath $logs[$name] -ErrorAction SilentlyContinue
        if ($stat) { Add-Report "  $name length=$($stat.Length) written=$($stat.LastWriteTimeUtc.ToString('o'))" }
    }
    if ($i -lt $Samples) { Start-Sleep -Seconds $Interval }
}
foreach ($file in 'drawn-pipelines.txt','created-pipelines.bin','quad-pipelines.txt') {
    $item = Get-Item -LiteralPath "$cache\legacy\pipelines\$file" -ErrorAction SilentlyContinue
    if ($item) { Add-Report "  $file bytes=$($item.Length) modified=$($item.LastWriteTimeUtc.ToString('o'))" }
}
foreach ($log in 'Application','System') {
    try {
        $events = Get-WinEvent -FilterHashtable @{LogName=$log; StartTime=(Get-Date).AddHours(-12); Id=1000,1001,1002,4101,13,14,153,2004} -MaxEvents 200 -ErrorAction SilentlyContinue
    } catch { Add-Report "Unavailable $log events"; continue }
    foreach ($event in $events) {
        if ($event.ProviderName -in 'nvlddmkm','Display','Microsoft-Windows-Resource-Exhaustion-Detector' -or $event.Message -match 'puffin-legacy|meshemu-conv') {
            Add-Report "Event $($event.TimeCreated.ToUniversalTime().ToString('o')) $($event.ProviderName) $($event.Id)"
        }
    }
}
$output = Join-Path $OutputDir ("Puffin-Legacy-{0}.zip" -f (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
$count = 0
$archive = [IO.Compression.ZipFile]::Open($output,[IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($name in $logs.Keys) {
        if (!(Test-Path -LiteralPath $logs[$name] -PathType Leaf)) { Add-Report "Missing $name"; continue }
        try {
            $limit = if ($name -eq 'launcher.log') { 8MB } else { 2MB }
            Add-TextEntry $name (Read-LogTail $logs[$name] $limit)
            $count++
        } catch { Add-Report "Could not read $name. $($_.Exception.Message)" }
    }
    Add-TextEntry 'report.txt' ($report -join [Environment]::NewLine)
} finally { $archive.Dispose() }
Write-Host "Saved $count log files and a report to $output"
if (!$count) { Write-Warning 'No logs found. Run this on the PC and Windows account used to play Legacy.' }
