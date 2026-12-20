# Windows x64 ZIP releases

Extract the complete ZIP and launch `MusicDownloader98.exe`. Keep `tools/` and `ThirdParty/` beside it. The standard ZIP stores settings in the user's application-data folder. The portable ZIP has an empty `portable.mode` file beside the launcher; it stores settings and its default Music folder under `Data/` beside the launcher. Use a writable extraction folder. Removing the flag switches back to user-profile settings; it does not migrate data. The standard app uses Windows DPAPI for credentials. Portable passwords and tokens are session-only. Windows x64 and Microsoft Edge WebView2 Evergreen Runtime are required. No Rust, FFmpeg, yt-dlp, aria2 or Deno installation is required to run the extracted release.

## Build and verification

Build natively on Windows x64 in PowerShell 7 with Visual Studio C++ Build Tools, Rust stable/MSVC and WebView2 installed:

```powershell
pwsh -NoProfile -File packaging/windows/build.ps1
```

The builder uses two Cargo jobs by default, honors `CARGO_BUILD_JOBS=1`, and runs locked release builds. The program links the C runtime statically (`.cargo/config.toml`), so no Visual C++ runtime is needed. `cargo run -p xtask -- helpers` stages the helper programs and any accompanying DLLs into `tools/`.

Pinned upstream files are verified against committed SHA-256 values before any contents are staged: Gyan FFmpeg 7.1.1 full build, aria2 1.37.0 x64, Deno 2.6.1 x64 and the standalone yt-dlp.exe. `packaging/helpers.lock.json` records upstream URLs and hashes. A mismatch fails closed; delete the named cached file and investigate rather than changing the expected hash blindly. `work/windows-helper-cache/` can be reused between builds. Tool documentation, licenses and source references go in `ThirdParty/`. Review FFmpeg/aria2 source-distribution obligations before publishing; the build collects upstream notices and source links, not a complete corresponding-source archive for every linked codec library.

Before creating each ZIP, the staged folder is checked with `xtask check`: every bundled tool must run, and the app's own engine (`--engine-check`) must find the bundled helpers and index two generated songs with covers, in an empty profile with PATH limited to Windows system folders. Then a smoke-enabled launcher opens the real WebView2 window, which must report success within 120 seconds. Test-created `Data/` is removed afterward. The final archives contain the regular launcher, with smoke commands compiled out:

- `dist/MusicDownloader98-windows-x64.zip`
- `dist/MusicDownloader98-windows-x64-portable.zip`

These are unsigned folder distributions, not installers. SmartScreen/reputation, antivirus, display scaling, real service authentication/downloads, Rockbox devices and audible playback require separate Windows checks. Staged smoke failures stop packaging; no release files are uploaded or pushed.
