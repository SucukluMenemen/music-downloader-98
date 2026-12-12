# Windows x64 ZIP releases

Extract the complete ZIP and launch `MusicDownloader98.exe`. Keep `engine/` and its `_internal/`, `tools/`, and `ThirdParty/` folders together. The standard ZIP stores settings in the user's application-data folder. The portable ZIP has an empty `portable.mode` file beside the launcher; it stores settings and its default Music folder under `Data/` beside the launcher. Use a writable extraction folder. Removing the flag switches back to user-profile settings; it does not migrate data. The standard app uses Windows DPAPI for credentials. Portable passwords and tokens are session-only. Windows x64 and Microsoft Edge WebView2 Evergreen Runtime are required. No Python, Rust, FFmpeg, aria2, or Deno installation is required to run the extracted release.

## Build and verification

Build natively on Windows x64 in PowerShell 7 with Visual Studio C++ Build Tools, Rust stable/MSVC, Python 3.13 x64 and WebView2 installed:

```powershell
python -m venv .venv
.venv/Scripts/python.exe -m pip install -r requirements.txt pyinstaller==6.17.0
pwsh -NoProfile -File packaging/windows/build.ps1
```

The builder uses two Cargo jobs by default, honors `CARGO_BUILD_JOBS=1`, and runs locked release builds. It freezes the Python engine with PyInstaller onedir, collects yt-dlp extractors/EJS, keyring backends and pywin32 COM dependencies, then stages helper executables and any accompanying DLLs. It copies collected MSVC runtime DLLs beside the launcher. Python's onedir `_internal` is preserved intact. WebView2 and Windows system DLLs remain operating-system prerequisites.

Pinned upstream ZIPs are verified against committed SHA-256 values before any contents are staged: Gyan FFmpeg 7.1.1 static full build, aria2 1.37.0 x64 and Deno 2.6.1 x64. `helpers.lock.json` records upstream URLs and hashes transcribed from Microsoft's version-specific winget manifests. A mismatch fails closed; delete the named cached archive and investigate rather than changing the expected hash blindly. `work/windows-helper-cache/` can be reused between builds. Tool documentation/licenses and source references accompany the engine in `ThirdParty/`. Review FFmpeg/aria2 source-distribution obligations before publishing; the script collects upstream notices and source links, not a complete corresponding-source archive for every linked codec library.

Before creating each ZIP, a smoke-enabled release launcher runs from the staged folder with the actual frozen engine. Tests isolate HOME/USERPROFILE/APPDATA/LOCALAPPDATA and restrict PATH to Windows system directories. Every bundled tool must execute successfully; the engine must answer settings/status requests; the real WebView2 UI must report success within 120 seconds. Portable engine protocol testing uses a disposable `MD98_PORTABLE_DIR`; launcher testing uses its real marker and removes test-created `Data/` afterward. This validates bundled dependency discovery without borrowing development tools from PATH. The final archives contain the regular launcher, with smoke commands compiled out:

- `dist/MusicDownloader98-windows-x64.zip`
- `dist/MusicDownloader98-windows-x64-portable.zip`

These are unsigned folder distributions, not installers. SmartScreen/reputation, antivirus, display scaling, real service authentication/downloads, Rockbox devices and audible playback require separate Windows checks. Building on macOS cannot establish Windows compatibility. Staged smoke failures stop packaging; no release files are uploaded or pushed.
