# Run in PowerShell 7 from any directory; see README.md.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location $repo
if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $repo 'target' }
foreach ($command in @('cargo', 'node', 'ffmpeg')) { Get-Command $command -ErrorAction Stop | Out-Null }
function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}
foreach ($file in (Get-ChildItem 'app/ui/*.js') + (Get-Item 'tests/webview.js')) {
    Invoke-Checked 'node' @('--check', $file.FullName)
}
Invoke-Checked 'cargo' @('test', '--workspace', '--locked', '-j', $env:CARGO_BUILD_JOBS)
Invoke-Checked 'cargo' @('build', '-p', 'music-downloader-98', '--locked', '--features', 'ui-smoke', '-j', $env:CARGO_BUILD_JOBS)
Invoke-Checked 'cargo' @('build', '-p', 'xtask', '--locked', '-j', $env:CARGO_BUILD_JOBS)
$profile = Join-Path ([System.IO.Path]::GetTempPath()) ('md98-native-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $profile | Out-Null
Invoke-Checked (Join-Path $env:CARGO_TARGET_DIR 'debug/xtask.exe') @('seed-music', (Join-Path $profile 'Music/Downloader'))
$names = @('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME', 'MD98_TEST_AUDIO')
$previous = @{}
foreach ($name in $names) { $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
$process = $null
try {
    foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $profile, 'Process') }
    $env:MD98_TEST_AUDIO = '1'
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
