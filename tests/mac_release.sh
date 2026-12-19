#!/bin/bash
# Run only disposable, freshly extracted copies. Leave signed release packages intact.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
out=${MD98_DIST:-dist}
mkdir -p build
stage=$(mktemp -d "$PWD/build/check.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
cargo build -p music-downloader-98 --release --locked --features ui-smoke -j 2
cargo build -p xtask --release --locked
xtask="$PWD/target/release/xtask"
for variant in standard portable; do
    suffix=""
    root="$stage/$variant"
    folder="$root"
    if [[ "$variant" = portable ]]; then
        suffix="-portable"
        folder="$root/Music Downloader 98 Portable"
    fi
    ditto -x -k "$out/MusicDownloader98-macOS-$(uname -m)$suffix.zip" "$root"
    app="$folder/Music Downloader 98.app"
    codesign --verify --deep --strict "$app"
    cp target/release/music-downloader-98 "$app/Contents/MacOS/MusicDownloader98"
    codesign --force --sign - "$app"
    mkdir "$root/profile"
    library="$root/profile/Music/Downloader"
    if [[ "$variant" = portable ]]; then library="$folder/Data/Music"; fi
    "$xtask" seed-music "$library" --ffmpeg "$app/Contents/Resources/tools/ffmpeg"
    log="$root/webview.log"
    HOME="$root/profile" PATH=/usr/bin:/bin MD98_TEST_AUDIO=1 \
        "$app/Contents/MacOS/MusicDownloader98" > /dev/null 2> "$log" &
    pid=$!
    ( sleep 100; kill "$pid" 2>/dev/null ) &
    watchdog=$!
    status=0
    wait "$pid" || status=$?
    kill "$watchdog" 2>/dev/null || true
    cat "$log"
    if [[ $status -ne 0 ]] || ! grep -qF 'Webview smoke: "ok"' "$log"; then
        echo "Packaged webview check failed" >&2
        exit 1
    fi
    if [[ "$variant" = portable ]]; then
        test -f "$folder/Data/md98.sqlite"
        test -f "$folder/Data/app.log"
        test ! -f "$root/profile/Library/Application Support/MusicDownloader98/app.log"
    else
        test -f "$root/profile/Library/Application Support/MusicDownloader98/app.log"
        test ! -d "$folder/Data"
    fi
done
