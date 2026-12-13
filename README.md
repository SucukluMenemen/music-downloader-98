# Music Downloader 98

Desktop app (Windows 98 look) that takes a Spotify or YouTube Music link — track, album or playlist — and downloads every song.

## Tauri desktop preview

**Library** plays local music with artwork, artist and album browsing, personal playlists, stars, play counts, shuffle, repeat and a full-screen player. Downloads now survives restarts. Earlier playlists are recovered from saved History and local files. See the [player and queue guide](docs/player.md).

The desktop port shares the original interface and Python audio engine. Rust hosts the window, native folder picker, confirmation dialogs and private engine process. No HTTP service runs for desktop commands. Spotify browser login still uses its temporary loopback callback. Select **Settings → Appearance** for macOS Light or Dark, or choose any of the five original themes. See the [theme guide](app/ui/THEMES.md).

[Build, test and platform notes](docs/desktop.md) cover standard and portable packages for Apple Silicon, Windows x64 and Linux x64. Start with the [five-minute test drive](docs/testing.md).

## Original Windows download
Get **MusicDownloader98-win64.zip** from [Releases](../../releases/latest), unzip it anywhere and double-click
`MusicDownloader98.exe`. No Python needed. aria2c is included; if ffmpeg or Deno are missing, the app offers a
button in Settings that installs them with winget.

![Downloads](docs/downloads_win98.png)

| Your Spotify playlists | iPod (Rockbox) & smart playlists |
|---|---|
| ![Playlists](docs/playlists_win98.png) | ![iPod & Library](docs/library_win98.png) |
| **Discover** (Wood theme) | **Settings** |
| ![Discover](docs/discover_wood.png) | ![Settings](docs/settings_win98.png) |
| **History** (Dark theme) | **80s Hi-Fi theme** |
| ![History](docs/history_dark.png) | ![80s Hi-Fi](docs/downloads_hifi.png) |
| **2007 Portable theme** | |
| ![2007 Portable](docs/downloads_portable.png) | |

*Screenshots use demo data.*

**Start it:** double-click **Music Downloader 98** on the desktop (or run `pythonw app\main.py`).

## How a song is found
1. **Soulseek** — searches the network with your account, prefers FLAC, else MP3 ≥ 256 kbps, checks the song length matches, tries up to 4 users.
2. **YouTube** — finds the best match (prefers official "Topic" uploads with the right length), downloads with **aria2c**, converts to 320 kbps MP3 with ffmpeg.
3. **FrostWire** — runs FrostWire's `telluride.exe` on the same video if step 2 fails.

Files go into one sorted library: `Music\Downloader\<Artist>\<Album or Singles>\[NN - ]Title.ext` (tagged).
Each album/playlist also gets a playlist file, `Music\Downloader\Playlists\<name>.m3u8`, copied to MusicBee's
playlist folder (`Music\MusicBee\Playlists`) so it shows up in MusicBee for iPod sync. Songs already anywhere in
the library are skipped but still listed in the playlist.

## More
- **Queue:** paste several links at once (separated by spaces) or add more while one runs; they download one after another.
- **Checker:** when a link finishes, every file is checked (exists, readable, right length); failures get one automatic retry, then a report line shows what's missing.
- **Album art:** each new song gets its cover embedded (600x600 JPEG, iPod friendly).
- **History tab:** every finished link, with *Sync / retry missing* (fetches only new or missing songs), *Playlist* and *Forget*.
  Tools → *Sync all saved playlists* does all of them; the setting *When the app opens, sync all saved playlists* does it on start.
- **Tools → Upgrade MP3s to FLAC (Soulseek):** looks for a FLAC of every MP3 in the library, replaces the MP3 and updates the playlists.
- History and the library list are in `history.json` / `library.json` next to the settings file.

## Settings tab
- **Soulseek account:** type your username and password there. Close Nicotine+ / SoulseekQt while the app is connected (Soulseek allows one login per account).
- **Spotify (optional):** public links work without anything. For private playlists or playlists over 100 songs: create an app at developer.spotify.com, add redirect URI `http://127.0.0.1:8765/callback`, paste the Client ID, Save, click *Log in to Spotify*.
- Passwords and Spotify tokens are encrypted with Windows (DPAPI), only your Windows user can read them.

## Files
- `app/main.py` — window; `app/musicdl/` — resolver (links), soulseek, youtube, engine (queue); `app/ui/` — Win98 skin.
- Settings and log: because Python is from the Microsoft Store, they live in
  `%LOCALAPPDATA%\Packages\PythonSoftwareFoundation.Python.3.11_qbz5n2kfra8p0\LocalCache\Roaming\MusicDownloader98\` (Help → Open log file).

## Installed for this
`pip install yt-dlp[default] aioslsk pywebview mutagen httpx`, plus `winget install Gyan.FFmpeg DenoLand.Deno` (Deno is needed by yt-dlp for YouTube).
