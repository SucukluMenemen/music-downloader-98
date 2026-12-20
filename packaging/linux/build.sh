#!/usr/bin/env bash
# Ubuntu 24.04 x64. Needs Rust, the WebKitGTK build packages, ffmpeg, aria2 and deno; see the workflow.
set -euo pipefail
repo=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
cd "$repo"
[[ $(uname -s) == Linux && $(uname -m) == x86_64 ]] || { echo 'Requires Linux x86_64' >&2; exit 1; }
for tool in ffmpeg ffprobe aria2c deno patchelf ldd readelf curl zip unzip file glib-compile-schemas; do
    command -v "$tool" >/dev/null || { echo "Missing prerequisite: $tool" >&2; exit 1; }
done
target=${CARGO_TARGET_DIR:-$repo/target}
cargo build -p music-downloader-98 --release --locked -j "${CARGO_BUILD_JOBS:-2}"
cargo build -p xtask --release --locked
xtask="$target/release/xtask"
binary="$target/release/music-downloader-98"
mkdir -p build/linux dist
stage=$(mktemp -d "$repo/build/linux/stage.XXXXXXXX")
appdir="$stage/MusicDownloader98.AppDir"
private="$appdir/usr/lib/music-downloader-98"
mkdir -p "$appdir/usr/bin" "$private" "$appdir/usr/share/applications"
install -m755 "$binary" "$appdir/usr/bin/music-downloader-98"
"$xtask" helpers "$private/tools" --cache build/linux/helper-cache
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
"$xtask" bundle-libs "$appdir"
# Preserve distro dependency license notices, plus helper release/source records.
"$xtask" licenses "$appdir"
cp -a "$private/ThirdParty" "$appdir/usr/share/doc/music-downloader-98/helpers"
rm -rf "$private/ThirdParty"
cp "$appdir/bundled-libraries.txt" "$appdir/usr/share/doc/music-downloader-98/"
"$xtask" check "$private/tools" "$appdir/AppRun"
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
extracted="$stage/extracted/squashfs-root"
"$xtask" check "$extracted/usr/lib/music-downloader-98/tools" "$extracted/AppRun"
portable="$stage/portable/Music Downloader 98 Portable"
mkdir -p "$portable"
cp dist/MusicDownloader98-linux-x64.AppImage "$portable/"
touch "$portable/portable.mode"
rm -f dist/MusicDownloader98-linux-x64-portable.zip
(cd "$stage/portable" && zip -9 -r "$repo/dist/MusicDownloader98-linux-x64-portable.zip" \
    'Music Downloader 98 Portable')
unzip -t dist/MusicDownloader98-linux-x64-portable.zip
echo 'Built dist/MusicDownloader98-linux-x64.AppImage and dist/MusicDownloader98-linux-x64-portable.zip'
