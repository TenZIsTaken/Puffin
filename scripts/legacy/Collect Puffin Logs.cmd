@echo off
setlocal
rem Avoid inheriting incompatible PowerShell 7 modules in Windows PowerShell.
set "PSModulePath=%SystemRoot%\System32\WindowsPowerShell\v1.0\Modules"
echo Puffin Legacy diagnostics. Saves a local ZIP with recent game logs and system load.
echo No uploads. No changes to your game, saves, settings or shader cache.
echo If the game is running, leave it open for the 30-second sample.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "%~dp0Puffin Diagnostics\Collect-Legacy.ps1" -OutputDir "%~dp0."
if errorlevel 1 echo Collection failed. Keep this window open to read the error.
pause
