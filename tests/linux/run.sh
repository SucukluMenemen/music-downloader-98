#!/usr/bin/env bash
# Run from any directory. Install the prerequisites first; see README.md.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$repo/target"}
for command in cargo node ffmpeg timeout xvfb-run dbus-run-session; do
  command -v "$command" >/dev/null || { echo "Missing prerequisite: $command" >&2; exit 1; }
done
for f in app/ui/*.js tests/webview.js; do node --check "$f"; done
cargo test --workspace --locked -j "$CARGO_BUILD_JOBS"
cargo build -p music-downloader-98 --locked --features ui-smoke -j "$CARGO_BUILD_JOBS"
cargo build -p xtask --locked -j "$CARGO_BUILD_JOBS"
profile=$(mktemp -d "${TMPDIR:-/tmp}/md98-native.XXXXXXXX")
trap 'rm -rf -- "$profile"' EXIT
"$CARGO_TARGET_DIR/debug/xtask" seed-music "$profile/Music/Downloader"
export HOME="$profile" USERPROFILE="$profile" APPDATA="$profile/config"
export XDG_CONFIG_HOME="$profile/config" XDG_DATA_HOME="$profile/data" XDG_CACHE_HOME="$profile/cache"
export XDG_RUNTIME_DIR="$profile/runtime"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
export MD98_TEST_AUDIO=1
# A successful process exit alone is insufficient: require the JS completion signal.
# timeout kills the process group if startup or the JS bridge stalls.
timeout --kill-after=10s 120s xvfb-run -a -s '-screen 0 1280x900x24' \
  dbus-run-session -- "$CARGO_TARGET_DIR/debug/music-downloader-98" 2>&1 | tee "$profile/webview.log"
grep -F 'Webview smoke: "ok"' "$profile/webview.log" >/dev/null
