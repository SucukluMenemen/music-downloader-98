[![Music Downloader 98 for macOS, Windows and Linux](docs/site/images/cover.webp)](https://sucuklumenemen.github.io/music-downloader-98/)

Paste a track, album or playlist link from Spotify, Apple Music, YouTube or Deezer. **Music Downloader 98** finds matching songs, adds tags and artwork, and saves them to your music folder.

## Download

| Platform | Standard | Portable |
| --- | --- | --- |
| **macOS 15+** · Apple Silicon | [ZIP][mac] | [Portable ZIP][mac-p] |
| **Windows x64** · WebView2 | [ZIP][win] | [Portable ZIP][win-p] |
| **Linux x64** · Ubuntu 24.04 build | [AppImage][linux] | [Portable ZIP][linux-p] |

**Standard** uses your existing music folder, settings and history. **Portable** starts fresh in its own `Data` folder. Extract the entire ZIP before opening the app.

[Release notes and installation](https://github.com/SucukluMenemen/music-downloader-98/releases/latest) · [SHA-256 checksums](https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/SHA256SUMS.txt) · [Windows v1.1](https://github.com/SucukluMenemen/music-downloader-98/releases/tag/v1.1)

## Listen offline

Browse by artist or album, star favorites and build playlists. Shuffle or go full screen. Reopen the app to pick up where you left off, with your downloads and queue intact.

For an **iPod running Rockbox**, open [iPod & Tools → Sync to iPod](docs/site/images/ipod.webp). Pick playlists and check free space before copying new or changed songs.

<p>
  <img src="docs/site/images/albums.webp" width="49%" alt="Library with album covers in the macOS Dark theme">
  <img src="docs/site/images/player.webp" width="49%" alt="Full-screen player with Pacific Drive by Sunset Arcade">
</p>

[Website](https://sucuklumenemen.github.io/music-downloader-98/) · [Player guide][player] · [Seven themes][themes] · [Build and test][build]

The [v2 desktop app][source] is one Rust program built with Tauri, with its own Soulseek client and a SQLite library. Its source is on `tauri-desktop`. The original Windows app remains on `main`.

*Only download music you have permission to save.*

[mac]: https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/MusicDownloader98-macOS-arm64.zip
[mac-p]: https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/MusicDownloader98-macOS-arm64-portable.zip
[win]: https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/MusicDownloader98-windows-x64.zip
[win-p]: https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/MusicDownloader98-windows-x64-portable.zip
[linux]: https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/MusicDownloader98-linux-x64.AppImage
[linux-p]: https://github.com/SucukluMenemen/music-downloader-98/releases/latest/download/MusicDownloader98-linux-x64-portable.zip
[player]: https://github.com/SucukluMenemen/music-downloader-98/blob/tauri-desktop/docs/player.md
[themes]: https://github.com/SucukluMenemen/music-downloader-98/blob/tauri-desktop/app/ui/THEMES.md
[build]: https://github.com/SucukluMenemen/music-downloader-98/blob/tauri-desktop/docs/desktop.md
[source]: https://github.com/SucukluMenemen/music-downloader-98/tree/tauri-desktop
