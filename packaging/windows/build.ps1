# Native x64 release packaging. Needs Rust (MSVC), Visual Studio C++ Build Tools and WebView2; see README.md.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'Build natively on Windows x64 using PowerShell 7.'
}
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location $repo
if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = Join-Path $repo 'target' }
function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}
function Invoke-Xtask([string[]]$Arguments) {
    Invoke-Checked 'cargo' (@('run', '-q', '-p', 'xtask', '--release', '--locked', '--') + $Arguments)
}
$work = Join-Path $repo ('work/windows-package-' + [guid]::NewGuid().ToString('N'))
$dist = Join-Path $repo 'dist'
New-Item -ItemType Directory -Force -Path $work, $dist | Out-Null
$normal = Join-Path $work 'release.exe'
$smoke = Join-Path $work 'smoke.exe'
try {
    Invoke-Checked 'cargo' @('build', '-p', 'music-downloader-98', '--release', '--locked', '-j', $env:CARGO_BUILD_JOBS)
    Copy-Item (Join-Path $env:CARGO_TARGET_DIR 'release/music-downloader-98.exe') $normal
    Invoke-Checked 'cargo' @('build', '-p', 'music-downloader-98', '--release', '--locked', '--features', 'ui-smoke', '-j', $env:CARGO_BUILD_JOBS)
    Copy-Item (Join-Path $env:CARGO_TARGET_DIR 'release/music-downloader-98.exe') $smoke
    $base = Join-Path $work 'base'
    New-Item -ItemType Directory -Path $base | Out-Null
    Invoke-Xtask @('helpers', (Join-Path $base 'tools'), '--cache', (Join-Path $repo 'work/windows-helper-cache'))
    Copy-Item 'packaging/windows/README.md' (Join-Path $base 'README.md')
    foreach ($variant in @('windows-x64', 'windows-x64-portable')) {
        $container = Join-Path $work $variant
        New-Item -ItemType Directory -Path $container | Out-Null
        $stage = Join-Path $container 'MusicDownloader98'
        Copy-Item $base $stage -Recurse
        $portable = $variant.EndsWith('-portable')
        if ($portable) { New-Item -ItemType File -Path (Join-Path $stage 'portable.mode') | Out-Null }
        Copy-Item $smoke (Join-Path $stage 'MusicDownloader98.exe')
        $tools = Join-Path $stage 'tools'
        $exe = Join-Path $stage 'MusicDownloader98.exe'
        # Engine, helpers and library from the staged folder, in an empty profile.
        $checkArgs = @('check', $tools, $exe)
        if ($portable) { $checkArgs += @('--music', (Join-Path $stage 'Data/Music')) }
        Invoke-Xtask $checkArgs
        if ($portable) { Remove-Item (Join-Path $stage 'Data') -Recurse -Force }
        # The real WebView2 window must report success within 120 seconds.
        $profile = Join-Path $work ('profile-' + $variant)
        New-Item -ItemType Directory -Path $profile | Out-Null
        $music = if ($portable) { Join-Path $stage 'Data/Music' } else { Join-Path $profile 'Music/Downloader' }
        Invoke-Xtask @('seed-music', $music, '--ffmpeg', (Join-Path $tools 'ffmpeg.exe'))
        $names = @('HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'XDG_CONFIG_HOME', 'XDG_DATA_HOME', 'XDG_CACHE_HOME')
        $previous = @{}
        foreach ($name in $names + @('PATH', 'MD98_TEST_AUDIO')) { $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process') }
        $process = $null
        try {
            foreach ($name in $names) { [Environment]::SetEnvironmentVariable($name, $profile, 'Process') }
            $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
            $env:MD98_TEST_AUDIO = '1'
            $stderr = Join-Path $profile 'webview.stderr.log'
            $process = Start-Process -FilePath $exe -WorkingDirectory $profile -PassThru -RedirectStandardError $stderr -RedirectStandardOutput (Join-Path $profile 'webview.stdout.log')
            if (!$process.WaitForExit(120000)) { throw 'Staged webview timed out after 120 seconds.' }
            $process.Refresh()
            Get-Content $stderr
            if ($process.ExitCode -ne 0 -or !(Select-String -Path $stderr -SimpleMatch 'Webview smoke: "ok"' -Quiet)) { throw "Staged webview failed ($($process.ExitCode))." }
        } finally {
            if ($null -ne $process -and !$process.HasExited) { & taskkill /PID $process.Id /T /F | Out-Null }
            foreach ($name in $previous.Keys) { [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process') }
        }
        # Never ship smoke commands or test-created portable settings.
        Copy-Item $normal $exe -Force
        if (Test-Path (Join-Path $stage 'Data')) { Remove-Item (Join-Path $stage 'Data') -Recurse -Force }
        # The test run's browser data; WebView2 lets go of it a moment after the app closes.
        $web = "$exe.WebView2"
        for ($i = 0; (Test-Path $web) -and $i -lt 60; $i++) {
            Remove-Item $web -Recurse -Force -ErrorAction SilentlyContinue
            if (Test-Path $web) { Start-Sleep -Milliseconds 500 }
        }
        if (Test-Path $web) { throw 'The test browser data could not be removed from the package.' }
        $zip = Join-Path $dist ('MusicDownloader98-' + $variant + '.zip')
        Compress-Archive -Path $stage -DestinationPath $zip -Force
        Write-Host "Built $zip"
    }
} finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
