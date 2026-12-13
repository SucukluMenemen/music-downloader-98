#!/bin/bash
# Run only disposable, freshly extracted copies. Leave signed release packages intact.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
out=${MD98_DIST:-dist}
stage=$(mktemp -d "$PWD/build/check.XXXXXX")
trap 'rm -rf -- "$stage"' EXIT
cargo build --manifest-path src-tauri/Cargo.toml --release --locked --features ui-smoke -j 2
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
    cp src-tauri/target/release/music-downloader-98 "$app/Contents/MacOS/MusicDownloader98"
    codesign --force --sign - "$app"
    mkdir "$root/profile"
    library="$root/profile/Music/Downloader"
    if [[ "$variant" = portable ]]; then library="$folder/Data/Music"; fi
    .venv/bin/python tests/seed_player.py "$library"
    .venv/bin/python - "$app/Contents/MacOS/MusicDownloader98" "$root/profile" <<'PY'
import os
import subprocess
import sys
process = subprocess.run([sys.argv[1]], env=dict(os.environ, HOME=sys.argv[2], PATH="/usr/bin:/bin", MD98_TEST_AUDIO="1"),
                         text=True, capture_output=True, timeout=100)
print(process.stderr)
if process.returncode or 'Webview smoke: "ok"' not in process.stderr:
    raise SystemExit("Packaged webview check failed")
PY
    if [[ "$variant" = portable ]]; then
        test -f "$folder/Data/settings.json"
        test -f "$folder/Data/app.log"
        test ! -f "$root/profile/Library/Application Support/MusicDownloader98/app.log"
    else
        test -f "$root/profile/Library/Application Support/MusicDownloader98/app.log"
        test ! -d "$folder/Data"
    fi
done
