# Native Linux verification

Run on Ubuntu 24.04 with a normal user account. No VM, device, credentials, or downloaded music fixture is required. GitHub Actions executes the same script on its Ubuntu runner.

1. Install Python 3.13 with venv support, Rust stable (including Cargo), Node.js 22, and the system dependencies:

   ```sh
   sudo apt-get update
   sudo apt-get install -y libasound2-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev patchelf ffmpeg xvfb xauth dbus-x11
   ```

2. In the repository root, prepare the engine environment:

   ```sh
   python3 -m venv .venv
   .venv/bin/python -m pip install -r requirements.txt
   ```

3. Run `bash tests/linux/run.sh`. Compilation defaults to two jobs; use `CARGO_BUILD_JOBS=1 bash tests/linux/run.sh` for a smaller machine.

The script syntax checks JavaScript, runs `cargo test --locked`, builds the `ui-smoke` feature, runs offline Python tests, then launches the actual Tauri/WebKit application under Xvfb and a private D-Bus session. The smoke must exit successfully within 120 seconds and emit `Webview smoke: "ok"`. It checks the Python bridge, empty queue, pause control, settings, theme selection and native window decorations. Settings, cache, history and WebKit data use a disposable profile that is removed on exit. Rust and Python installation caches stay in their normal locations; compilation runs before the profile switch.

Handoff checklist:

- [ ] Record Linux distribution, CPU architecture, Python, Cargo and WebKitGTK versions.
- [ ] Run the script and retain the terminal output; confirm the generated-tone audio test did not skip (FFmpeg is required).
- [ ] Confirm the final Webview completion marker and zero exit status.
- [ ] On a desktop session, inspect scaling, menus, theme contrast, resize/minimize/close and folder selection manually using a disposable profile.
- [ ] Check packaged helper/bundle launch separately before release.

The offline tests and UI interactions do not require external service calls; this script does not enforce a network sandbox. Dependency installation and first compilation require network access. The smoke uses the source `.venv` engine fallback, not a packaged helper. It does not validate real downloads, keychain unlock prompts, device sync/eject, distribution packages, Wayland behavior, or audible speaker output. Native execution has to be confirmed on Linux; shell syntax checks on macOS cannot establish a passing Linux run.

## Linux x64 AppImage build

Build on Ubuntu 24.04 x86_64 after the locked release Cargo build. This targets Ubuntu 24.04 or compatible newer Linux systems with glibc 2.39+, a working graphical session, the host GPU stack, and WebKit sandbox support. It is not a build for older distributions. AppImage extraction works without FUSE (`APPIMAGE_EXTRACT_AND_RUN=1 ./MusicDownloader98-linux-x64.AppImage`).

Install the extra packaging prerequisites:

```sh
sudo apt-get install -y ffmpeg aria2 patchelf binutils file curl zip unzip libglib2.0-bin
.venv/bin/python -m pip install pyinstaller
# Install Deno with the CI setup action, or put its native x64 executable on PATH.
cargo build --release --locked --manifest-path src-tauri/Cargo.toml
bash packaging/linux/build.sh
```

The existing WebKitGTK development/runtime packages listed above are also required. The script expects `.venv` populated from `requirements.txt`; it does not install dependencies or rebuild Rust. It downloads version 1.9.1 of official appimagetool and verifies the release asset's pinned SHA-256, and downloads the license matching the installed Deno version. Both require network access.

Outputs:

- `dist/MusicDownloader98-linux-x64.AppImage`
- `dist/MusicDownloader98-linux-x64-portable.zip`, containing a `Music Downloader 98 Portable/` directory with the same AppImage and an empty sibling `portable.mode` marker. Extract the entire folder before launching. The application stores portable data in the sibling `Data` directory; normal AppImage launches use the normal user configuration location.

The AppDir places the PyInstaller onedir engine at `usr/lib/music-downloader-98/engine`. It includes FFmpeg, ffprobe, aria2c and Deno in `engine/tools`. The explicit ELF dependency closure is copied to `usr/lib`; glibc/the ELF interpreter and host graphics-driver interfaces are intentionally excluded. WebKit subprocesses, injected bundle, GIO modules, image loaders, schemas, MIME data and icons are relocated explicitly. AppRun sets the loader and WebKit paths, and refreshes the image-loader cache for the actual mount location. PyInstaller's loader, private extension modules and wheel libraries retain their original layout and search paths. Static binaries also stay untouched. A library manifest and relevant Ubuntu copyright notices are included in the bundle.

The packaging build fails on missing linked libraries. It runs `status`, `get_settings`, `music_catalog` and `song_cover` against the frozen engine using a disposable HOME/XDG profile. It checks all four helpers, creates and probes a tone with the staged FFmpeg tools, embeds artwork and verifies the returned JPEG thumbnail. It repeats the checks after extracting the final AppImage, then verifies ZIP integrity. The check keeps engine stdin open until replies arrive and reports engine errors on failure. Test the packaged GUI, portable data routing, desktop integration, display server, real downloads and accounts on Linux before release.
