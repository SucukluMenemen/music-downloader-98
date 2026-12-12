# Native x64 release packaging. Requires preinstalled .venv dependencies; see README.md.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
if (!$IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'Build natively on Windows x64 using PowerShell 7.'
}
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Set-Location $repo
$python = Join-Path $repo '.venv/Scripts/python.exe'
if (!(Test-Path $python)) { throw 'Create .venv and install requirements.txt plus pyinstaller==6.17.0.' }
if (!$env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '2' }
$env:CARGO_TARGET_DIR = Join-Path $repo 'src-tauri/target'
function Invoke-Checked([string]$Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program failed with exit code $LASTEXITCODE" }
}
$work = Join-Path $repo ('work/windows-package-' + [guid]::NewGuid().ToString('N'))
$dist = Join-Path $repo 'dist'
New-Item -ItemType Directory -Force -Path $work, $dist | Out-Null
$cache = Join-Path $repo 'work/windows-helper-cache'
$normal = Join-Path $work 'release.exe'
$smoke = Join-Path $work 'smoke.exe'
try {
    Invoke-Checked $python @('-m', 'PyInstaller', '--noconfirm', '--clean', '--onedir', '--name', 'md98',
        '--distpath', (Join-Path $work 'frozen'), '--workpath', (Join-Path $work 'pyinstaller'), '--specpath', $work,
        '--paths', 'app', '--collect-all', 'yt_dlp_ejs', '--collect-submodules', 'yt_dlp.extractor',
        '--collect-submodules', 'keyring.backends', '--collect-submodules', 'win32com',
        '--hidden-import', 'pythoncom', '--hidden-import', 'pywintypes', '--hidden-import', 'win32timezone',
        '--hidden-import', 'mutagen.mp3', '--hidden-import', 'mutagen.flac', '--exclude-module', 'webview',
        '--exclude-module', 'imageio_ffmpeg', 'app/desktop.py')
    Invoke-Checked 'cargo' @('build', '--manifest-path', 'src-tauri/Cargo.toml', '--release', '--locked', '-j', $env:CARGO_BUILD_JOBS)
    Copy-Item (Join-Path $env:CARGO_TARGET_DIR 'release/music-downloader-98.exe') $normal
    Invoke-Checked 'cargo' @('build', '--manifest-path', 'src-tauri/Cargo.toml', '--release', '--locked', '--features', 'ui-smoke', '-j', $env:CARGO_BUILD_JOBS)
    Copy-Item (Join-Path $env:CARGO_TARGET_DIR 'release/music-downloader-98.exe') $smoke
    $base = Join-Path $work 'base'
    New-Item -ItemType Directory -Path $base | Out-Null
    Copy-Item (Join-Path $work 'frozen/md98') (Join-Path $base 'engine') -Recurse
    Invoke-Checked $python @('packaging/windows/helpers.py', (Join-Path $base 'engine/tools'), $cache)
    # Python's bundled MSVC runtime also satisfies the Tauri launcher on clean Windows.
    Get-ChildItem (Join-Path $base 'engine') -Recurse -File | Where-Object { $_.Name -match '^(vcruntime|msvcp).*\.dll$' } | ForEach-Object {
        $target = Join-Path $base $_.Name
        if (Test-Path $target) {
            if ((Get-FileHash $target).Hash -ne (Get-FileHash $_.FullName).Hash) { throw "Conflicting runtime DLL: $($_.Name)" }
        } else { Copy-Item $_.FullName $target }
    }
    Copy-Item 'packaging/windows/README.md' (Join-Path $base 'README.md')
    foreach ($variant in @('windows-x64', 'windows-x64-portable')) {
        $container = Join-Path $work $variant
        New-Item -ItemType Directory -Path $container | Out-Null
        $stage = Join-Path $container 'MusicDownloader98'
        Copy-Item $base $stage -Recurse
        if ($variant.EndsWith('-portable')) { New-Item -ItemType File -Path (Join-Path $stage 'portable.mode') | Out-Null }
        Copy-Item $smoke (Join-Path $stage 'MusicDownloader98.exe')
        Invoke-Checked $python @('packaging/windows/staged_test.py', $stage)
        # Never ship smoke commands or test-created portable settings.
        Copy-Item $normal (Join-Path $stage 'MusicDownloader98.exe') -Force
        if (Test-Path (Join-Path $stage 'Data')) { Remove-Item (Join-Path $stage 'Data') -Recurse -Force }
        $zip = Join-Path $dist ('MusicDownloader98-' + $variant + '.zip')
        Compress-Archive -Path $stage -DestinationPath $zip -Force
        Write-Host "Built $zip"
    }
} finally {
    Remove-Item $work -Recurse -Force
}
