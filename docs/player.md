# Listening in Music Downloader 98

Choose **Library** in the tab strip or the **View** menu. No streaming login is needed. The player reads the selected download folder, including existing tracks and their embedded artwork. Switch to another tab and playback continues in the bottom bar.

Use the **standard** package to see your existing Downloads, Library and listening activity on this computer. The **portable** package starts with its own `Data/Music` folder. Each operating system has its own Tauri executable. Both editions bundle the Python download engine and use Rust for playback.

On macOS and Linux, Soulseek connects when a download needs it. To sign in at launch instead, enable **Settings → Soulseek account → Connect when the app opens**. Windows defaults to connecting at launch. Scheduled downloads can also use saved credentials. You can decline a credential request and continue playing local music. **Connect** retries the saved Soulseek login. The portable edition keeps credentials only for the current session.

## Find and play music

- **Songs** starts with the newest files. Search by title, artist or album. The menu at the upper right also sorts by play count, last played, artist, album and title.
- **Artists** includes the contributing artists listed in a track’s metadata. **Albums** uses the album title and album artist. Tracks without an album are still in Songs and Artists.
- **Playlists** shows local M3U and M3U8 files, including the ones written by Downloads. Open one to play its original order, including repeated songs. References outside the library and missing files are skipped. The **Online playlists** tab connects to Spotify and accepts playlist links for downloading.
- **Starred** remembers the stars you select. **Recently played** and **Most played** use listening in this player. A play counts once after 30 seconds or half the track, whichever is shorter. Seeking forward does not earn credit for skipped time.
- Select a song or use **Play all** or **Shuffle**. A completed Downloads group and its individual tracks also have Play buttons. Selecting a different sort or typing a search leaves the playing queue alone.
- Use **•••** or right-click a song to play it next, queue it, add it to a personal playlist, browse the artist or album, or show the file. **My playlists** are local to the app. In playlist order, the song menu can move or remove entries. Playlist actions leave the music files and connected accounts untouched.
- The **Up next** button opens a queue where you can jump to, move or remove upcoming songs. **Clear** keeps the current song and previous tracks. **Stop & clear** ends the listening session. **Save as playlist** creates a personal playlist in playback order, keeping the first occurrence of each song.
- Click the cover or full-screen icon for Now Playing. Repeat cycles through off, all and one. Click the title to find the current track. On restart the saved queue returns paused. The app checkpoints progress about every ten seconds during playback and on pause.

| Shortcut | Action |
| --- | --- |
| Space | Play or pause when outside a text field or focused control |
| Left / right | Seek by five seconds |
| Command or Ctrl + left / right | Previous or next track |
| Command or Ctrl + up / down | Change player volume |
| Command or Ctrl + F | Focus Library search |
| S | Star or unstar the current song |
| F / Escape | Enter or leave full screen, or dismiss an open panel |

The native Rust decoder supports MP3, FLAC, WAV, Ogg Vorbis, AIFF and compatible AAC/ALAC files. Album art is read from the file. A colored record represents missing or unreadable art. If you add music outside the app, use the refresh arrow beside Library. The player does not scan unrelated folders.

## What survives a restart

**Downloads** keeps completed entries and unfinished work. On first launch with an older profile it reconstructs groups from History and local playlists. An older history record cannot supply every original item or a previous transfer offset. Recovered groups show what could be matched on disk. Expand a group with **+**. Use **History** to sync a saved source again if needed.

New jobs are saved during downloads and when the engine shuts down. **Resume unfinished** retries interrupted songs, rechecking local files first. It does not resume a partial network transfer at an exact byte. A link that was still resolving has a **Retry link** action. Interrupted upgrade jobs require a new explicit upgrade. Existing automatic sync and wishlist settings continue to apply separately. **Clear finished** clears rows from Downloads without deleting songs, saved history or personal playlists.

The profile contains `downloads.json` for job snapshots and `listening.json` for stars, play counts, personal playlists and player state. The portable build keeps both under `Data`. Track identifiers derive from the path relative to the music folder, so moving a portable folder together preserves them. Renaming or moving individual files can break those associations. Keep a backup of your profile as well as your music. Saved source links, filenames and listening activity can be private. Do not share the profile in a bug report.

## Verification

Run the offline Python suite and the queue tests from the project root.

```sh
.venv/bin/python -m unittest discover -s tests -v
node --test tests/play-queue.test.js
cargo test --manifest-path src-tauri/Cargo.toml --locked -j 2
```

The native UI checks use a disposable profile, generated MP3s with embedded covers, and a clocked mixer instead of a physical sound device. They test browsing, searching, stars, personal playlists, seeking, full screen, playback across tabs, count updates and song transitions. The regular shipping executable has no test mixer or UI test commands.

Two opt-in Rust tests use local files. For the physical-device test, point `MD98_AUDIO_FIXTURE` to an audio file longer than one second. For a read-only decoder check, point `MD98_AUDIO_INDEX` to a trusted local standard-profile library index. Run with the selected variable set.

```sh
cargo test --manifest-path src-tauri/Cargo.toml --locked device_smoke -- --ignored
cargo test --manifest-path src-tauri/Cargo.toml --locked library_decoders -- --ignored
```

The device test uses zero player volume. The decoder check opens each indexed path, decodes a sample and seeks one second into the track. Neither test checks speaker quality. Before distributing, listen on each target system and verify headphone switching and full-screen shortcuts with normal permissions.
