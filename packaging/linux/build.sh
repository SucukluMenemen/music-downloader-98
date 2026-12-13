#!/usr/bin/env bash
# Ubuntu 24.04 x64; run after cargo build --release --locked.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || { echo 'Requires Linux x86_64' >&2; exit 1; }
for tool in ffmpeg ffprobe aria2c deno patchelf ldd readelf curl zip unzip file glib-compile-schemas; do
    command -v "$tool" >/dev/null || { echo "Missing prerequisite: $tool" >&2; exit 1; }
done
python="$repo/.venv/bin/python"
binary="${CARGO_TARGET_DIR:-$repo/src-tauri/target}/release/music-downloader-98"
[[ -x "$binary" && -x "$python" ]] || { echo 'Build Rust release and prepare .venv first' >&2; exit 1; }
mkdir -p build/linux dist
export PYINSTALLER_CONFIG_DIR="$repo/build/linux/pyinstaller-cache"
"$python" -m PyInstaller --noconfirm --clean --onedir --name md98 \
    --distpath build/linux/frozen --workpath build/linux/pyinstaller --specpath build/linux \
    --collect-all yt_dlp_ejs --collect-submodules yt_dlp.extractor \
    --collect-submodules keyring.backends --hidden-import mutagen.mp3 --hidden-import mutagen.flac \
    --exclude-module webview --exclude-module imageio_ffmpeg app/desktop.py
stage=$(mktemp -d "$repo/build/linux/stage.XXXXXXXX")
appdir="$stage/MusicDownloader98.AppDir"
engine="$appdir/usr/lib/music-downloader-98/engine"
mkdir -p "$appdir/usr/bin" "$engine/tools" "$appdir/usr/share/applications"
cp -a build/linux/frozen/md98/. "$engine/"
install -m755 "$binary" "$appdir/usr/bin/music-downloader-98"
for helper in ffmpeg ffprobe aria2c deno; do
    install -m755 "$(command -v "$helper")" "$engine/tools/$helper"
done
install -m755 packaging/linux/AppRun "$appdir/AppRun"
install -m644 src-tauri/icons/icon.png "$appdir/music-downloader-98.png"
ln -s music-downloader-98.png "$appdir/.DirIcon"
cat > "$appdir/music-downloader-98.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Music Downloader 98
Exec=music-downloader-98
Icon=music-downloader-98
Categories=AudioVideo;Audio;Music;Player;
Terminal=false
DESKTOP
cp "$appdir/music-downloader-98.desktop" "$appdir/usr/share/applications/"
# WebKit launches these subprocesses and loads the injected bundle by absolute
# build-time paths unless AppRun supplies the relocated locations explicitly.
webkit=/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1
[[ -d "$webkit" ]] || { echo "Missing WebKit runtime directory: $webkit" >&2; exit 1; }
cp -a "$webkit" "$appdir/usr/lib/webkit2gtk-4.1"
mkdir -p "$appdir/usr/lib/gio"
cp -a /usr/lib/x86_64-linux-gnu/gio/modules "$appdir/usr/lib/gio/"
for directory in /usr/lib/x86_64-linux-gnu/gdk-pixbuf-2.0; do
    [[ ! -d "$directory" ]] || cp -a "$directory" "$appdir/usr/lib/"
done
for directory in /usr/share/glib-2.0 /usr/share/mime /usr/share/icons/Adwaita \
                 /usr/share/icons/hicolor /usr/share/webkitgtk-4.1; do
    if [[ -d "$directory" ]]; then
        mkdir -p "$appdir$(dirname "$directory")"
        cp -a "$directory" "$appdir$(dirname "$directory")/"
    fi
done
glib-compile-schemas "$appdir/usr/share/glib-2.0/schemas"
"$python" packaging/linux/bundle_libs.py "$appdir"
# Preserve distro dependency license notices, plus helper release/source records.
mkdir -p "$appdir/usr/share/doc/music-downloader-98/licenses"
"$python" packaging/linux/licenses.py "$appdir"
deno_version=$(deno --version | head -n1 | awk '{print $2}')
curl --fail --location --retry 3 "https://raw.githubusercontent.com/denoland/deno/v$deno_version/LICENSE.md" \
    --output "$appdir/usr/share/doc/music-downloader-98/licenses/DENO-LICENSE.txt"
cp "$appdir/bundled-libraries.txt" "$appdir/usr/share/doc/music-downloader-98/"
"$python" packaging/linux/check_stage.py "$appdir"
# Fail if relocation left an unresolved linked library anywhere in the bundle.
while IFS= read -r candidate; do
        candidate="$appdir/$candidate"
        listing=$(LD_LIBRARY_PATH="$appdir/usr/lib" ldd "$candidate" 2>&1 || true)
        if grep -q 'not found' <<< "$listing"; then echo "$candidate: $listing" >&2; exit 1; fi
done < "$appdir/elf-files.txt"
tool="$repo/build/linux/appimagetool-x86_64.AppImage"
if [[ ! -x "$tool" ]]; then
    curl --fail --location --retry 3 \
        https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage \
        --output "$tool"
    chmod +x "$tool"
fi
echo 'ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0  '"$tool" | sha256sum --check --status
# The pinned tool ships a Zstandard-only mksquashfs. Larger blocks compress
# WebKit and the media libraries without dropping any codecs or helpers.
image="$repo/dist/MusicDownloader98-linux-x64.AppImage"
if APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tool" --comp zstd \
    --mksquashfs-opt=-b --mksquashfs-opt=512K \
    --mksquashfs-opt=-Xcompression-level --mksquashfs-opt=19 \
    "$appdir" "$stage/compact.AppImage"; then
    mv "$stage/compact.AppImage" "$image"
else
    echo "Retrying AppImage creation with the bundled compressor defaults" >&2
    APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tool" "$appdir" "$image"
fi
chmod +x dist/MusicDownloader98-linux-x64.AppImage
# Verify the actual SquashFS contents as well; no FUSE mount is needed in CI.
mkdir "$stage/extracted"
(cd "$stage/extracted" && "$repo/dist/MusicDownloader98-linux-x64.AppImage" --appimage-extract >/dev/null)
"$python" packaging/linux/check_stage.py "$stage/extracted/squashfs-root"
portable="$stage/portable/Music Downloader 98 Portable"
mkdir -p "$portable"
cp dist/MusicDownloader98-linux-x64.AppImage "$portable/"
touch "$portable/portable.mode"
rm -f dist/MusicDownloader98-linux-x64-portable.zip
(cd "$stage/portable" && zip -9 -r "$repo/dist/MusicDownloader98-linux-x64-portable.zip" \
    'Music Downloader 98 Portable')
unzip -t dist/MusicDownloader98-linux-x64-portable.zip
echo 'Built dist/MusicDownloader98-linux-x64.AppImage and dist/MusicDownloader98-linux-x64-portable.zip'
