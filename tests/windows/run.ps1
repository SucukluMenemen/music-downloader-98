# Run in PowerShell 7 from any directory after preparing .venv; see README.md.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location $repo
if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $repo 'src-tauri/target' }
$python = Join-Path $repo '.venv/Scripts/python.exe'
if (!(Test-Path $python)) { throw 'Create .venv and install requirements.txt first.' }
foreach ($command in @('cargo', 'node', 'ffmpeg')) { Get-Command $command -ErrorAction Stop | Out-Null }
function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}
foreach ($file in @('app/ui/app.js', 'app/ui/themes.js', 'app/ui/bridge.js', 'tests/webview.js')) {
    Invoke-Checked 'node' @('--check', $file)
}
Invoke-Checked 'cargo' @('test', '--manifest-path', 'src-tauri/Cargo.toml', '--locked', '-j', $env:CARGO_BUILD_JOBS)
Invoke-Checked 'cargo' @('build', '--manifest-path', 'src-tauri/Cargo.toml', '--locked', '--features', 'ui-smoke', '-j', $env:CARGO_BUILD_JOBS)
$profile = Join-Path ([System.IO.Path]::GetTempPath()) ('md98-native-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $profile | Out-Null
$names = @('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'PYTHONUTF8', 'MD98_TEST_AUDIO')
$previous = @{}
foreach ($name in $names) { $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
$process = $null
try {
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $profile, 'Process') }
    $env:PYTHONUTF8 = '1'
    Invoke-Checked $python @('-m', 'unittest', 'discover', '-s', 'tests', '-p', 'test_*.py', '-v')
    $env:MD98_TEST_AUDIO = '1'
    Invoke-Checked $python @('tests/seed_player.py', (Join-Path $profile 'Music/Downloader'))
    $stderr = Join-Path $profile 'webview.stderr.log'
    $stdout = Join-Path $profile 'webview.stdout.log'
    $binary = Join-Path $env:CARGO_TARGET_DIR 'debug/music-downloader-98.exe'
    $process = Start-Process -FilePath $binary -WorkingDirectory $repo -PassThru -RedirectStandardError $stderr -RedirectStandardOutput $stdout
    if (!$process.WaitForExit(120000)) { throw 'Webview smoke timed out after 120 seconds.' }
    $process.Refresh()
    Get-Content $stderr
    if ($process.ExitCode -ne 0) { throw "Webview exited with code $($process.ExitCode)" }
    if (!(Select-String -Path $stderr -SimpleMatch 'Webview smoke: "ok"' -Quiet)) { throw 'Missing JS smoke completion signal.' }
} finally {
    if ($null -ne $process -and !$process.HasExited) { & taskkill /PID $process.Id /T /F | Out-Null }
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process') }
    Remove-Item -Recurse -Force $profile
}
