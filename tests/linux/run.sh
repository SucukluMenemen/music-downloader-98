#!/usr/bin/env bash
# Run from any directory. Install prerequisites and .venv first; see README.md.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-"$repo/src-tauri/target"}
python="$repo/.venv/bin/python"
for command in cargo node ffmpeg timeout xvfb-run dbus-run-session; do
  command -v "$command" >/dev/null || { echo "Missing prerequisite: $command" >&2; exit 1; }
done
[[ -x "$python" ]] || { echo 'Create .venv and install requirements.txt first.' >&2; exit 1; }
node --check app/ui/app.js
node --check app/ui/themes.js
node --check app/ui/bridge.js
node --check tests/webview.js
cargo test --manifest-path src-tauri/Cargo.toml --locked -j "$CARGO_BUILD_JOBS"
cargo build --manifest-path src-tauri/Cargo.toml --locked --features ui-smoke -j "$CARGO_BUILD_JOBS"
profile=$(mktemp -d "${TMPDIR:-/tmp}/md98-native.XXXXXXXX")
trap 'rm -rf -- "$profile"' EXIT
export HOME="$profile" USERPROFILE="$profile" APPDATA="$profile/config"
export XDG_CONFIG_HOME="$profile/config" XDG_DATA_HOME="$profile/data" XDG_CACHE_HOME="$profile/cache"
export XDG_RUNTIME_DIR="$profile/runtime" PYTHONUTF8=1
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
"$python" -m unittest discover -s tests -p 'test_*.py' -v
export MD98_TEST_AUDIO=1
"$python" tests/seed_player.py "$profile/Music/Downloader"
# A successful process exit alone is insufficient: require the JS completion signal.
# timeout kills the process group if startup or the JS bridge stalls.
timeout --kill-after=10s 120s xvfb-run -a -s '-screen 0 1280x900x24' \
  dbus-run-session -- "$CARGO_TARGET_DIR/debug/music-downloader-98" 2>&1 | tee "$profile/webview.log"
rg_command='Webview smoke: "ok"'
grep -F "$rg_command" "$profile/webview.log" >/dev/null
