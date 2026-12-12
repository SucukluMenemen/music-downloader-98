# Music Downloader 98 test drive

## First five minutes

1. Open Settings. In the regular app choose an empty folder such as Music/MD98 Test and save. Check the detected FFmpeg, Deno and aria2c entries. FrostWire is optional. Leave device removal, quality upgrades, file sharing and automatic sync off.
2. Select macOS Light, macOS Dark and Windows 98. Check resizing, scrolling and opening Settings in each. Quit normally and reopen. The last theme and download location should return.
3. Paste a public YouTube link for a short track you own or have permission to download. Click Download. Check the progress, open the output folder, play the MP3 and check the title and artist. For a music video, the uploader’s title formatting can affect the tags.
4. Paste the same link again. Expect an existing-file skip and a single copy on disk. Try a malformed link. The app should show an error and keep your input so you can correct it.
5. Paste two permitted links separated by a space. Pause and resume while a track is active. Check that the queue finishes. Network requests and conversion can take time to stop. If possible, try a short playlist. Open its M3U8 and check the order. Under History, sync again and check for duplicate files.

## Portable check

1. Quit the regular app. Extract the portable ZIP to a writable folder and keep the whole extracted folder together. Open the application inside it. Check the Portable title, the explanation in Settings and the fixed Data/Music destination.
2. Change theme and save a track. Quit. Move or rename the entire folder, keeping portable.mode and Data alongside the app. Reopen, check the theme and History, then play the track and open the saved playlist. Each should still work. Passwords and login tokens must be entered again.
3. Reopen the regular app. Its settings and library should be unchanged. To update a portable installation, extract the new package into its own folder and copy your existing Data folder over while both apps are closed. Back up Data before updating.

## Useful bug reports

Include the operating system, regular or portable package, selected theme, public link or link type, exact steps, expected result and actual result. Include the relevant lines from Log. Remove private playlist URLs, personal paths, usernames, credentials and tokens first. A screenshot helps with layout problems.

Leave destructive library tools and physical device sync for a separate test with backed-up copies.
