"""Copy the recursive ELF dependency closure, excluding host glibc/graphics drivers.

Keep the dynamic loader, glibc and GPU driver interface on the host. Everything
else required by GTK/WebKit, helpers and extension modules travels in usr/lib.
Ubuntu 24.04 is the minimum supported glibc baseline, not a universal Linux build.
"""
import fnmatch
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

HOST = ("ld-linux*", "libc.so.*", "libm.so.*", "libpthread.so.*", "libdl.so.*",
        "librt.so.*", "libresolv.so.*", "libutil.so.*", "libanl.so.*",
        "libnss_*.so.*", "libBrokenLocale.so.*", "libthread_db.so.*",
        "libGL.so.*", "libGLX.so.*", "libGLdispatch.so.*", "libEGL.so.*",
        "libGLES*.so.*", "libgbm.so.*", "libdrm*.so.*", "libvulkan.so.*")


def elf(path):
    try:
        with path.open("rb") as stream:
            return stream.read(4) == b"\x7fELF"
    except OSError:
        return False


def main(appdir):
    library = appdir / "usr/lib"
    private = library / "music-downloader-98/engine/_internal"
    queue = [path for path in appdir.rglob("*") if path.is_file() and elf(path)]
    seen = set()
    copied = []
    while queue:
        binary = queue.pop()
        if binary in seen:
            continue
        seen.add(binary)
        result = subprocess.run(["ldd", str(binary)], capture_output=True, text=True)
        if "not found" in result.stdout:
            raise RuntimeError(f"Unresolved ELF dependency for {binary}:\n{result.stdout}")
        for line in result.stdout.splitlines():
            match = re.search(r"(?:=>\s+)?(/\S+)\s+\(", line)
            if not match:
                continue
            source = Path(match.group(1))
            if any(fnmatch.fnmatch(source.name, pattern) for pattern in HOST):
                continue
            # PyInstaller supplies its own search path. Do not mix private
            # wheel libraries (including Pillow codecs) into the GTK runtime.
            if source.resolve().is_relative_to(private):
                continue
            target = library / source.name
            if not target.exists():
                shutil.copy2(source.resolve(), target)
                copied.append(str(source))
                queue.append(target)
    # RPATH supports WebKit children and direct helper execution as well as AppRun.
    for binary in seen:
        # Preserve the frozen loader's appended archive and the RPATHs of
        # extension modules and their private, sometimes symlinked libraries.
        if binary.name == "md98" or binary.is_relative_to(private):
            continue
        dynamic = subprocess.check_output(["readelf", "-d", str(binary)], text=True)
        if "(NEEDED)" not in dynamic:
            continue
        relative = os.path.relpath(library, binary.parent)
        old = subprocess.check_output(["patchelf", "--print-rpath", str(binary)], text=True).strip()
        paths = ["$ORIGIN", f"$ORIGIN/{relative}"]
        paths.extend(p for p in old.split(":") if p.startswith("$ORIGIN"))
        subprocess.run(["patchelf", "--set-rpath", ":".join(dict.fromkeys(paths)), str(binary)], check=True)
    (appdir / "bundled-libraries.txt").write_text("\n".join(sorted(copied)) + "\n")
    (appdir / "elf-files.txt").write_text("\n".join(str(p.relative_to(appdir)) for p in sorted(seen)) + "\n")
    print(f"Checked {len(seen)} ELF files; copied {len(copied)} shared libraries")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
