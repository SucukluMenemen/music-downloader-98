#!/bin/bash
set -eu
cd "$(dirname "$0")"
.venv/bin/python -m PyInstaller --noconfirm --onedir --name md98 --specpath build \
    --collect-all yt_dlp_ejs --collect-submodules yt_dlp.extractor \
    --collect-submodules keyring.backends --hidden-import mutagen.mp3 --hidden-import mutagen.flac \
    --exclude-module webview --exclude-module imageio_ffmpeg app/desktop.py
