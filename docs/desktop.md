# Music Downloader 98 desktop

## Running locally

Use stable Rust and the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/) for the host. Install FFmpeg including ffprobe, yt-dlp, Deno and optionally aria2. Use a separate library folder for initial testing. Use only material you have permission to download.

The whole app is one Rust program: the window (Tauri), the download engine and Soulseek client (`core/`), and one SQLite database for the library, playlists, history, the download queue and settings. yt-dlp, FFmpeg, aria2c and Deno stay separate programs that the app runs. To build it from source on a Mac, run these commands from the repository root.

```sh
brew install ffmpeg deno aria2 yt-dlp
cargo run -p music-downloader-98 --locked -j 2
```

For a local Mac app run `./build-mac.sh`. Open **dist/Music Downloader 98.app**. The build also produces a lossless ZIP in `dist` for the build Mac’s processor architecture. Extract the ZIP before launching. The release profile optimizes the Rust executable for size. Local symbol names are stripped from staged media binaries before signing, so debugging those binaries requires matching symbols from the build environment. The build copies FFmpeg, ffprobe, Deno, aria2c and their dependent libraries from Homebrew, relocates their library references and signs the copies, and adds the pinned standalone yt-dlp checked against `packaging/helpers.lock.json`. Homebrew is a build dependency. The app can run by itself. Explicit path settings override the packaged defaults. The build tests every helper, MP3 encoding and the app's own engine (`--engine-check`) with a system-only PATH.

This is an ad hoc signed local release build for the current Mac architecture. The build saves available upstream notices and the Homebrew version inventory under Contents/Resources/ThirdParty. Before publishing, review redistribution requirements for the exact builds, prepare corresponding source and notices where required, sign, notarize and test on a clean machine.

On Linux use the same source commands after installing WebKitGTK 4.1 development files, ALSA development headers (libasound2-dev) and media tools. Desktop integration uses a system keyring, xdg-open, wl-copy or xclip, and findmnt plus udisksctl for device unmounting. On Windows use WebView2, MSVC and the following PowerShell commands.

```powershell
winget install Gyan.FFmpeg DenoLand.Deno yt-dlp.yt-dlp
cargo run -p music-downloader-98 --locked -j 2
```

Avoid running two copies against the same settings or library. The app uses macOS Keychain, Windows DPAPI or a Linux keyring for passwords. Its database (`md98.sqlite`), log and settings live under the MusicDownloader98 folder in Application Support, APPDATA or XDG_CONFIG_HOME (default ~/.config). On first start it copies the older JSON files (settings, library, history, downloads, listening, iPod plays) into the database and leaves those files untouched.

Local listening, browsing and ordinary preference changes do not request credentials. The account connection reads its saved login on demand. A denied request leaves the stored reference intact. Use **Settings → Soulseek account → Connect** to retry. The **Connect when the app opens** preference defaults to off on macOS and Linux and on for Windows. Enabled automatic downloads can still initiate account access.

## Release workflow

**Help → About Music Downloader 98** shows the version, build revision when available, platform, edition, theme, shortcuts and helper availability. **Copy app info** leaves out account details, paths and library activity.

The [desktop workflow](../.github/workflows/desktop.yml) runs checks on pushes and pull requests. A manual **Run workflow** builds all packages for inspection without modifying any release. When a GitHub release or prerelease is published from a revision containing the workflow, native runners build and test these artifacts.

| Target | Standard | Portable |
| --- | --- | --- |
| macOS 15 or newer, Apple Silicon | App ZIP | App folder ZIP |
| Windows x64 | Folder ZIP | Folder ZIP |
| Linux x64, Ubuntu 24.04 baseline | AppImage | AppImage folder ZIP |

After all three jobs pass, the workflow checks archive integrity, checks for portable markers and generates SHA256SUMS.txt. Only the release upload job gets write access. It attaches the six packages and checksums to that published release. For a draft prepared with the complete set of six verified files plus checksums, publication skips the redundant build. Existing assets aren't overwritten. Use a fresh release tag. The workflow does not create tags or publish drafts. Repositories with immutable releases must attach the manual build artifacts to the draft before publishing. See [GitHub's release guidance](https://docs.github.com/en/code-security/concepts/supply-chain-security/immutable-releases).

Run the manual build on the intended revision before publishing. Review license notices, corresponding-source availability and signing for the actual packaged binaries before distributing them.

## Portability

The Mac app contains macOS executables and writes settings and history to the user profile. The ZIP is a transport format for that app. Windows requires a separate Windows build with matching engine and helper binaries. The [original Windows v1.1 release](https://github.com/SucukluMenemen/music-downloader-98/releases/tag/v1.1) predates the Tauri port.

The portable variant has an empty `portable.mode` file next to the executable, AppImage or Mac app. Keep the enclosing folder writable and move it as a unit. The app stores music under `Data/Music`, playlists under `Data/Music/Playlists`, and the index, settings, log and history in `Data`. The library and playlist paths move with the folder. Portable mode uses bundled tools and a fixed library location. External tool and MusicBee folder overrides are disabled. Passwords and Spotify tokens are session-only. Settings, usernames, history, file paths and logs can still be sensitive. This is not a guarantee of zero OS caches or temporary files. Removing the marker switches to the normal user profile without copying any data. Each OS requires its own executable.

See the [test drive](testing.md) for a quick check and a removable-drive test.

## Feature coverage

The [local player](player.md) uses Rust, Rodio and the default system audio output. The core indexes local tracks, reads embedded art, and keeps the listening profile and Downloads queue in the database. Playback uses a track ID resolved against that index. The music folder is never exposed as a web server.

The queue, resolver, Soulseek client, yt-dlp downloads, file checks, tagging, history, Spotify playlists, discovery, upgrades, library tools and Rockbox sync live in the `core` library (`md98-core`), which has no window code so another front end could reuse it. The window calls it in the same process through a fixed list of operations (`core/src/api.rs`). Every helper program runs with its own empty input, no console window, and in a group that is stopped with the app.

The Soulseek client logs in, searches, downloads with resume, and shares the download folder (browse and upload requests, slots and a speed limit). It tries to open its port on the router with UPnP. It does not take part in Soulseek's distributed search network. MusicBee playlist export needs an existing destination directory. Linux helper installation uses the distribution package manager manually. The macOS themes use native window controls with HTML content.

## Verification

```sh
cargo test --workspace --locked -j 2
cargo build -p music-downloader-98 --locked -j 2 --features ui-smoke
HOME="$(mktemp -d)" target/debug/music-downloader-98
```

The last two commands run the Mac webview smoke check with a temporary home. Rebuild without the feature for ordinary use. `cargo run -p md98-core --example smoke` drives the engine without a window against the current profile; add `--slsk "Artist - Title"` to log in to Soulseek and search.

`cargo run -p xtask -- check <tools-dir> <app>` runs every bundled helper, seeds two test songs with covers, and starts the app's engine with `--engine-check` in an empty profile with only system folders on PATH.

The [Linux runner](../tests/linux/README.md) and [Windows runner](../tests/windows/README.md) execute the native webview and require a completion signal as well as a successful exit. The GitHub Actions matrix invokes them on the corresponding operating systems.

## Further development

1. The [original playback concepts](player-options.html) use generated audio. The desktop app does not load the demo or touch the music library for this preview.
2. Measure cold start, large library scans and queue refresh with representative data, and move the largest measured bottleneck first. Keep device writes and deletion behind fixture tests.

Before release, run the three-OS workflow, verify account-based sources and matching against authorized tracks, check a real Rockbox volume with removal disabled, and test a clean installation. Confirm Windows WebView2 and Linux WebKit operation on their respective native runners. No workflow replaces a physical device test.
