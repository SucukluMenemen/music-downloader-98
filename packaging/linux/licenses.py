"""Collect notices for the distro packages actually copied into the AppImage."""
from pathlib import Path
import shutil
import subprocess
import sys

appdir = Path(sys.argv[1])
sources = (appdir / "bundled-libraries.txt").read_text().splitlines()
sources.extend(shutil.which(name) for name in ("ffmpeg", "ffprobe", "aria2c", "deno"))
packages = set()
for source in filter(None, sources):
    result = subprocess.run(["dpkg-query", "-S", source], capture_output=True, text=True)
    if result.returncode == 0:
        for line in result.stdout.splitlines():
            packages.add(line.split(": ", 1)[0].split(":", 1)[0])
destination = appdir / "usr/share/doc/music-downloader-98/licenses"
for package in sorted(packages):
    notice = Path("/usr/share/doc") / package / "copyright"
    if notice.exists():
        shutil.copyfile(notice, destination / (package + ".copyright"))
(destination / "helper-sources.txt").write_text(
    "FFmpeg: https://ffmpeg.org/ (Ubuntu build; see ffmpeg.copyright)\n"
    "aria2: https://github.com/aria2/aria2 (GPL-2.0; see aria2.copyright)\n"
    "Deno: https://github.com/denoland/deno (MIT; DENO-LICENSE.txt)\n"
    "Ubuntu source packages: https://archive.ubuntu.com/ubuntu/pool/\n")
