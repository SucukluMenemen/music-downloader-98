"""Sync the library to an iPod running Rockbox. Rockbox plays plain files, so this is a mirror copy:
Music\\<Artist>\\<Album>\\... goes to <iPod>\\Music\\..., and the playlists go to <iPod>\\Playlists
with their paths pointing at the iPod's copies. Only new or changed files are copied."""
import ctypes
import os
import shutil
import string

AUDIO_EXT = (".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav")


def find_rockbox():
    """Drive letters (e.g. 'E:\\') that hold a .rockbox folder."""
    found = []
    mask = ctypes.windll.kernel32.GetLogicalDrives()
    for i, letter in enumerate(string.ascii_uppercase):
        if mask & (1 << i) and letter not in "AB":
            root = f"{letter}:\\"
            if ctypes.windll.kernel32.GetDriveTypeW(root) in (2, 3) and os.path.isdir(os.path.join(root, ".rockbox")):
                found.append(root)
    return found


def _same(src, dst):
    try:
        a, b = os.stat(src), os.stat(dst)
    except OSError:
        return False
    return a.st_size == b.st_size and abs(a.st_mtime - b.st_mtime) < 3      # FAT keeps 2 s precision


def library_files(library, playlists_dir):
    pl_dir = os.path.normcase(os.path.abspath(playlists_dir)) if playlists_dir else ""
    files = []
    for dirpath, dirs, names in os.walk(library):
        dirs[:] = [d for d in dirs if not d.startswith(".") and os.path.normcase(os.path.abspath(os.path.join(dirpath, d))) != pl_dir]
        for n in names:
            if n.lower().endswith(AUDIO_EXT) or n.lower() in ("cover.jpg", "folder.jpg"):
                files.append(os.path.join(dirpath, n))
    return files


def playlist_songs(playlists_dir):
    """{playlist name: [song paths]} from the .m3u8 files."""
    out = {}
    for name in sorted(os.listdir(playlists_dir)) if os.path.isdir(playlists_dir) else []:
        if name.lower().endswith((".m3u8", ".m3u")):
            with open(os.path.join(playlists_dir, name), encoding="utf-8-sig", errors="replace") as f:
                out[os.path.splitext(name)[0]] = [
                    l if os.path.isabs(l) else os.path.abspath(os.path.join(playlists_dir, l))
                    for l in f.read().splitlines() if l and not l.startswith("#")]
    return out


def plan(library, playlists_dir, drive):
    """What a full sync needs vs. what's free, plus each playlist's size (to choose from when full)."""
    dest_root = os.path.join(drive, "Music")
    files = library_files(library, playlists_dir)
    need = sum(os.path.getsize(s) for s in files if not _same(s, os.path.join(dest_root, os.path.relpath(s, library))))
    on_ipod = 0
    for dirpath, _, names in os.walk(dest_root):
        on_ipod += sum(os.path.getsize(os.path.join(dirpath, n)) for n in names)
    free = shutil.disk_usage(drive).free
    lists = []
    for name, songs in playlist_songs(playlists_dir).items():
        songs = [s for s in songs if os.path.exists(s)]
        lists.append({"name": name, "count": len(songs), "size": sum(os.path.getsize(s) for s in songs)})
    total = sum(os.path.getsize(s) for s in files)
    return {"need": need, "free": free, "fits": need <= free, "library": total,
            "capacity": free + on_ipod, "playlists": lists}


def sync(library, playlists_dir, drive, log, progress=lambda done, total: None, delete_extra=False,
         cancelled=lambda: False, only_playlists=None):
    """Mirror the library (or only the songs of the chosen playlists) to <drive>\\Music.
    Returns (copied, skipped, deleted)."""
    dest_root = os.path.join(drive, "Music")
    files = library_files(library, playlists_dir)
    if only_playlists is not None:
        chosen = {os.path.normcase(s) for n, songs in playlist_songs(playlists_dir).items() if n in only_playlists for s in songs}
        files = [f for f in files if os.path.normcase(f) in chosen]
    need = []
    for src in files:
        dst = os.path.join(dest_root, os.path.relpath(src, library))
        if not _same(src, dst):
            need.append((src, dst))
    free = shutil.disk_usage(drive).free
    size = sum(os.path.getsize(s) for s, _ in need)
    if size > free:
        raise RuntimeError(f"Not enough space on the iPod: {size / 1e9:.1f} GB to copy, {free / 1e9:.1f} GB free.")
    log(f"iPod sync: {len(need)} file(s) to copy ({size / 1e9:.2f} GB), {len(files) - len(need)} already there.")
    copied = 0
    for src, dst in need:
        if cancelled():
            break
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        tmp = dst + ".part"
        shutil.copy2(src, tmp)
        os.replace(tmp, dst)
        copied += 1
        progress(copied, len(need))
    deleted = 0
    if delete_extra and not cancelled():
        keep = {os.path.normcase(os.path.join(dest_root, os.path.relpath(s, library))) for s in files}
        for dirpath, dirs, names in os.walk(dest_root):
            for n in names:
                p = os.path.join(dirpath, n)
                if n.lower().endswith(AUDIO_EXT) and os.path.normcase(p) not in keep:
                    os.remove(p)
                    deleted += 1
    if playlists_dir and os.path.isdir(playlists_dir):
        _playlists(library, playlists_dir, drive, only_playlists)
    return copied, len(files) - len(need), deleted


def _playlists(library, playlists_dir, drive, only=None):
    """Copy .m3u8 files to <drive>\\Playlists, rewriting each entry to /Music/... on the iPod."""
    out_dir = os.path.join(drive, "Playlists")
    os.makedirs(out_dir, exist_ok=True)
    lib = os.path.normcase(os.path.abspath(library))
    for name in os.listdir(playlists_dir):
        if not name.lower().endswith((".m3u8", ".m3u")):
            continue
        if only is not None and os.path.splitext(name)[0] not in only:
            continue
        src = os.path.join(playlists_dir, name)
        with open(src, encoding="utf-8-sig", errors="replace") as f:
            lines = f.read().splitlines()
        out = []
        for line in lines:
            if line and not line.startswith("#"):
                p = line if os.path.isabs(line) else os.path.abspath(os.path.join(playlists_dir, line))
                if os.path.normcase(p).startswith(lib):
                    line = "/Music/" + os.path.relpath(p, library).replace("\\", "/")
            out.append(line)
        with open(os.path.join(out_dir, os.path.splitext(name)[0] + ".m3u8"), "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(out) + "\n")
