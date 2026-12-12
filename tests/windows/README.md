# Native Windows verification

Run in PowerShell 7 on Windows with Python 3.13, Node.js 22, Rust stable/MSVC, Visual Studio C++ Build Tools, Microsoft Edge WebView2 Runtime, and FFmpeg on PATH. No VM, device, credentials, or downloaded music fixture is required. GitHub Actions executes the same script on its Windows runner, which supplies the compiler tools and WebView2.

1. In the repository root, prepare the Python engine:

   ```powershell
   python -m venv .venv
   .venv/Scripts/python.exe -m pip install -r requirements.txt
   ```

2. Run `pwsh -NoProfile -File tests/windows/run.ps1`. Compilation defaults to two jobs. Set `$env:CARGO_BUILD_JOBS = '1'` first for a smaller machine.

The script syntax checks JavaScript, runs `cargo test --locked`, builds the `ui-smoke` feature, runs offline Python tests, then starts the real Tauri/WebView2 application. The app must exit successfully within 120 seconds and emit `Webview smoke: "ok"`. It checks the Python bridge, empty queue, pause control, settings, theme selection and native window decorations. The temporary HOME/USERPROFILE/APPDATA/LOCALAPPDATA profile is removed and the original process environment restored afterward. Rust and Python installation caches stay in their normal locations; compilation runs before the profile switch. Timeout cleanup targets the test application's process tree.

Handoff checklist:

- [ ] Record Windows build, CPU architecture, Python, Cargo and WebView2 versions.
- [ ] Run the script and retain terminal output; confirm generated-tone audio tests did not skip (FFmpeg is required).
- [ ] Confirm the Webview completion marker and zero exit status.
- [ ] Inspect display scaling, native title bars, theme contrast, resize/minimize/close, folder picker and confirmation dialogs manually with a disposable profile.
- [ ] Check packaged helper/bundle launch separately before release.

The offline tests and UI interactions do not require external service calls; this script does not enforce a network sandbox. Dependency installation and first compilation require network access. The smoke uses the source `.venv` engine fallback, not a packaged helper. It does not validate real downloads, credential prompts, device sync/eject, installers, or audible speaker output. Windows native execution must be confirmed on Windows; static review on macOS cannot establish a passing Windows run. If WebView2 is absent, install Microsoft's Evergreen Runtime before running.

## Release ZIP handoff

After native source checks pass, run the [Windows release builder](../../packaging/windows/README.md). It stages the frozen onedir engine plus checksum-verified bundled helpers and exercises both standard and portable layouts with an isolated user profile and system-only PATH before creating ZIPs. Retain its logs and test both extracted ZIPs on a clean Windows x64 machine with WebView2. Check that only the portable variant has `portable.mode`, portable settings stay under `Data/`, the regular variant uses APPDATA, and neither archive contains smoke commands, fixture downloads, or test credentials. Confirm engine `_internal` DLLs and helper notices survive extraction. No native release execution is claimed until this Windows run succeeds.
