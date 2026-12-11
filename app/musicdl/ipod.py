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


def _ipod_path(library, drive, src):
    return os.path.join(drive, "Music", os.path.relpath(src, library))


def plan(library, playlists_dir, drive):
    """What's on the iPod now and what a sync would do, per playlist and song, plus space."""
    dest_root = os.path.join(drive, "Music")
    files = library_files(library, playlists_dir)
    songs_all = [f for f in files if f.lower().endswith(AUDIO_EXT)]
    state = {}                                  # normcase(src) -> "on" | "new" | "changed"
    need = 0
    for src in files:
        dst = _ipod_path(library, drive, src)
        st = "on" if _same(src, dst) else ("changed" if os.path.exists(dst) else "new")
        if src.lower().endswith(AUDIO_EXT):
            state[os.path.normcase(src)] = st
        if st != "on":
            need += os.path.getsize(src)
    on_ipod, ipod_songs = 0, {}
    for dirpath, _, names in os.walk(dest_root):
        for n in names:
            p = os.path.join(dirpath, n)
            on_ipod += os.path.getsize(p)
            if n.lower().endswith(AUDIO_EXT):
                ipod_songs[os.path.normcase(p)] = p
    free = shutil.disk_usage(drive).free
    pl_on_ipod = {os.path.splitext(n)[0] for n in os.listdir(os.path.join(drive, "Playlists"))
                  if n.lower().endswith((".m3u8", ".m3u"))} if os.path.isdir(os.path.join(drive, "Playlists")) else set()
    lists, in_lists = [], set()
    for name, songs in playlist_songs(playlists_dir).items():
        songs = [s for s in songs if os.path.exists(s)]
        rows = []
        for s_ in songs:
            in_lists.add(os.path.normcase(s_))
            rows.append({"name": os.path.splitext(os.path.basename(s_))[0], "folder": os.path.basename(os.path.dirname(os.path.dirname(s_))),
                         "state": state.get(os.path.normcase(s_), "new"), "size": os.path.getsize(s_), "key": os.path.normcase(s_)})
        lists.append({"name": name, "count": len(songs), "size": sum(r["size"] for r in rows),
                      "on": sum(r["state"] == "on" for r in rows), "copy": sum(r["state"] != "on" for r in rows),
                      "copy_size": sum(r["size"] for r in rows if r["state"] != "on"),
                      "on_ipod": name in pl_on_ipod, "songs": rows})
    loose = [f for f in songs_all if os.path.normcase(f) not in in_lists]
    loose_rows = [{"name": os.path.splitext(os.path.basename(f))[0], "folder": os.path.basename(os.path.dirname(os.path.dirname(f))),
                   "state": state[os.path.normcase(f)], "size": os.path.getsize(f), "key": os.path.normcase(f)} for f in loose]
    lib_on_ipod = {os.path.normcase(_ipod_path(library, drive, f)) for f in songs_all}
    extra = sorted(os.path.relpath(p, dest_root) for k, p in ipod_songs.items() if k not in lib_on_ipod)
    total = sum(os.path.getsize(s) for s in files)
    return {"need": need, "free": free, "fits": need <= free, "library": total, "capacity": free + on_ipod,
            "on_ipod": on_ipod, "ipod_songs": len(ipod_songs), "playlists": lists,
            "loose": {"count": len(loose_rows), "on": sum(r["state"] == "on" for r in loose_rows),
                      "copy": sum(r["state"] != "on" for r in loose_rows), "size": sum(r["size"] for r in loose_rows),
                      "copy_size": sum(r["size"] for r in loose_rows if r["state"] != "on"), "songs": loose_rows},
            "extra": extra, "only_on_ipod_playlists": [{"name": n, "count": _count(os.path.join(drive, "Playlists"), n)}
                                                       for n in sorted(pl_on_ipod - {l["name"] for l in lists})]}


def _count(folder, name):
    for ext in (".m3u8", ".m3u"):
        try:
            with open(os.path.join(folder, name + ext), encoding="utf-8-sig", errors="replace") as f:
                return sum(1 for l in f if l.strip() and not l.startswith("#"))
        except OSError:
            pass
    return 0


def _copy(src, dst, cancelled, on_bytes):
    """Copy in chunks (so progress moves and Cancel works mid-song). A half-copied song is never left:
    it's written as .part and renamed only when complete."""
    tmp = dst + ".part"
    try:
        with open(src, "rb") as fi, open(tmp, "wb") as fo:
            while True:
                if cancelled():
                    raise InterruptedError
                b = fi.read(1 << 20)
                if not b:
                    break
                fo.write(b)
                on_bytes(len(b))
        shutil.copystat(src, tmp)
        os.replace(tmp, dst)
    except BaseException:
        try:
            os.remove(tmp)
        except OSError:
            pass
        raise


def sync(library, playlists_dir, drive, log, progress=lambda **k: None, delete_extra=False,
         cancelled=lambda: False, only_playlists=None, loose=True, drop_playlists=()):
    """Mirror the library (or only the songs of the chosen playlists) to <drive>\\Music.
    Returns (copied, skipped, deleted)."""
    dest_root = os.path.join(drive, "Music")
    files = library_files(library, playlists_dir)
    if only_playlists is not None:
        chosen = {os.path.normcase(s) for n, songs in playlist_songs(playlists_dir).items() if n in only_playlists for s in songs}
        if loose:                               # also songs that aren't in any playlist
            chosen |= {os.path.normcase(f) for f in files} - {os.path.normcase(s) for songs in playlist_songs(playlists_dir).values() for s in songs}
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
    copied, done_bytes = 0, [0]
    songs = [(s, d) for s, d in need if s.lower().endswith(AUDIO_EXT)]
    progress(done=0, total=len(songs), bytes=0, bytes_total=size, current="")

    def on_bytes(n):
        done_bytes[0] += n
        progress(bytes=done_bytes[0])
    for src, dst in need:
        if cancelled():
            break
        os.makedirs(os.path.dirname(dst), exist_ok=True)
        is_song = src.lower().endswith(AUDIO_EXT)
        if is_song:
            progress(current=os.path.splitext(os.path.basename(src))[0])
        try:
            _copy(src, dst, cancelled, on_bytes)
        except InterruptedError:
            break
        if is_song:
            copied += 1
            progress(done=copied)
    deleted = 0
    if delete_extra and not cancelled():
        keep = {os.path.normcase(os.path.join(dest_root, os.path.relpath(s, library))) for s in files}
        for dirpath, dirs, names in os.walk(dest_root):
            for n in names:
                p = os.path.join(dirpath, n)
                if n.lower().endswith(AUDIO_EXT) and os.path.normcase(p) not in keep:
                    os.remove(p)
                    deleted += 1
    for name in drop_playlists if not cancelled() else ():      # playlists taken off the iPod
        for ext in (".m3u8", ".m3u"):
            try:
                os.remove(os.path.join(drive, "Playlists", name + ext))
            except OSError:
                pass
    if playlists_dir and os.path.isdir(playlists_dir) and not cancelled():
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
