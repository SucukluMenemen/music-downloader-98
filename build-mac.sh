#!/bin/bash
# Local Apple Silicon or Intel build for the current host architecture.
set -eu
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:$PATH"
export PYINSTALLER_CONFIG_DIR="$PWD/build/cache"
cargo build --manifest-path src-tauri/Cargo.toml --release --locked -j 2
./build-engine.sh
out=${MD98_DIST:-dist}
mkdir -p "$out"
stage=$(mktemp -d build/stage.XXXXXX)
app="$stage/Music Downloader 98.app"
contents="$app/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp src-tauri/target/release/music-downloader-98 "$contents/MacOS/MusicDownloader98"
ditto dist/md98 "$contents/Resources/engine"
.venv/bin/python packaging/mac_tools.py "$contents/Resources/engine/tools"
# The Finder version must be numeric. About retains the full SemVer suffix.
version=$(.venv/bin/python -c 'import tomllib; print(tomllib.load(open("src-tauri/Cargo.toml","rb"))["package"]["version"].split("-")[0])')
cat > "$contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>MusicDownloader98</string>
<key>CFBundleName</key><string>Music Downloader 98</string>
<key>CFBundleIdentifier</key><string>com.sucuklumenemen.musicdownloader98</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleVersion</key><string>$version</string>
<key>CFBundleShortVersionString</key><string>$version</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSRemovableVolumesUsageDescription</key><string>Sync selected music and playlists to a Rockbox device.</string>
</dict></plist>
PLIST
codesign --force --sign - "$app"
codesign --verify --deep --strict "$app"
.venv/bin/python tests/mac_bundle.py "$app"
archive="MusicDownloader98-macOS-$(uname -m).zip"
ditto -c -k --keepParent --norsrc -X "$app" "$stage/$archive"
portable="$stage/Music Downloader 98 Portable"
mkdir "$portable"
touch "$portable/portable.mode"
mv "$app" "$portable/"
printf '%s\n' 'Keep this folder together in a writable location. Data contains your settings, history and music. Quit before moving the folder. Passwords and tokens are session-only. When updating, preserve Data.' > "$portable/README.txt"
ditto -c -k --keepParent --norsrc -X "$portable" "$out/${archive%.zip}-portable.zip"
# Never merge an older bundle's stale libraries into the signed app.
if [[ -e "$out/Music Downloader 98.app" ]]; then
    mv "$out/Music Downloader 98.app" "$stage/previous.app"
fi
mv "$portable/Music Downloader 98.app" "$out/"
mv "$stage/$archive" "$out/$archive"
codesign --verify --deep --strict "$out/Music Downloader 98.app"
