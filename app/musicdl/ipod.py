"""Sync the library to an iPod running Rockbox. Rockbox plays plain files, so this is a mirror copy:
Music\\<Artist>\\<Album>\\... goes to <iPod>\\Music\\..., and the playlists go to <iPod>\\Playlists
with their paths pointing at the iPod's copies. Only new or changed files are copied."""
import ctypes
import json
import os
import re
import shutil
import string
import subprocess
import sys
import unicodedata

AUDIO_EXT = (".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav")


def is_within(path, root):
    """Use path components and resolve symlinks, never string prefixes."""
    try:
        p, r = os.path.normcase(os.path.realpath(path)), os.path.normcase(os.path.realpath(root))
        return os.path.commonpath([p, r]) == r
    except (ValueError, TypeError):
        return False


def validate_drive(drive, library=None):
    root = os.path.abspath(os.fspath(drive))
    if (not os.path.ismount(root) or not os.path.isdir(os.path.join(root, ".rockbox"))
            or os.path.realpath(root) == os.path.abspath(os.sep)):
        raise ValueError("Select a mounted device containing a .rockbox folder.")
    if library and (is_within(root, library) or is_within(library, root)):
        raise ValueError("The library and iPod must be separate locations.")
    for folder in ("Music", "Playlists", ".rockbox"):
        if not is_within(os.path.join(root, folder), root):
            raise ValueError("The iPod contains an unsafe folder link.")
    return root


def find_rockbox():
    """Mounted volumes containing a .rockbox folder."""
    roots = []
    if os.name == "nt":
        mask = ctypes.windll.kernel32.GetLogicalDrives()
        for i, letter in enumerate(string.ascii_uppercase):
            if mask & (1 << i) and letter not in "AB":
                root = f"{letter}:\\"
                if ctypes.windll.kernel32.GetDriveTypeW(root) in (2, 3):
                    roots.append(root)
    else:
        for base in ("/Volumes", "/media", "/run/media", "/mnt"):
            try:
                for entry in os.scandir(base):
                    if entry.is_dir():
                        roots.append(entry.path)
                        if base in ("/media", "/run/media"):
                            try:
                                roots.extend(e.path for e in os.scandir(entry.path) if e.is_dir())
                            except OSError:
                                pass
            except OSError:
                pass
        if sys.platform.startswith("linux"):
            try:
                with open("/proc/self/mounts", encoding="utf-8") as mounts:
                    for line in mounts:
                        fields = line.split()
                        if len(fields) > 1:
                            root = fields[1]
                            for code, char in ((r"\040", " "), (r"\011", "\t"), (r"\134", "\\")):
                                root = root.replace(code, char)
                            roots.append(root)
            except OSError:
                pass
    found = []
    for root in dict.fromkeys(roots):
        try:
            found.append(validate_drive(root))
        except (ValueError, OSError):
            pass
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


def clean(name):
    """Rockbox's fonts have no emoji: drop emoji/symbols (keeps letters like ç ş ğ ı ö é)."""
    out = "".join(c for c in name if ord(c) <= 0xFFFF and unicodedata.category(c) not in ("So", "Cs", "Co", "Cn")
                  and c not in "\u200d\ufe0f\ufe0e")
    out = " ".join(out.split()).strip(" .-_")
    return out or "Untitled"


_PLAIN = str.maketrans("çÇğĞıİöÖşŞüÜâÂîÎûÛ", "cCgGiIoOsSuUaAiIuU")


def plain(name):
    """clean() with Turkish letters made plain, for names on the iPod: Rockbox sorts by raw bytes,
    so "Şebnem" would come after "Zeynep". Song tags keep the real letters."""
    return clean(name).translate(_PLAIN)


def _rel(library, src):
    """Path on the iPod, relative to its Music folder, with emoji removed from every part."""
    if not is_within(src, library):
        raise ValueError("Song path is outside the library.")
    parts = os.path.relpath(src, library).split(os.sep)
    parts = [plain(os.path.splitext(x)[0]) + os.path.splitext(x)[1] if i == len(parts) - 1 else plain(x)
             for i, x in enumerate(parts)]
    return os.path.join(*parts)


def _ipod_path(library, drive, src):
    target = os.path.join(drive, "Music", _rel(library, src))
    if not is_within(target, os.path.join(drive, "Music")):
        raise ValueError("Unsafe destination link on the iPod.")
    return target


def _ipod_playlists(drive):
    """{clean name: [file names on the iPod]} of the playlists already on it."""
    d = os.path.join(drive, "Playlists")
    out = {}
    for n in os.listdir(d) if os.path.isdir(d) else []:
        if n.lower().endswith((".m3u8", ".m3u")):
            out.setdefault(plain(os.path.splitext(n)[0]), []).append(n)
    return out


def plan(library, playlists_dir, drive):
    """What's on the iPod now and what a sync would do, per playlist and song, plus space."""
    drive = validate_drive(drive, library)
    dest_root = os.path.join(drive, "Music")
    files = library_files(library, playlists_dir)
    songs_all = [f for f in files if f.lower().endswith(AUDIO_EXT)]
    state = {}                                  # normcase(src) -> "on" | "new" | "changed"
    need = 0
    manifest = _load_manifest(drive)
    alias = duplicates(library, songs_all)
    for src in sorted(files, key=lambda f: f in alias):      # kept copies first
        if src in alias:                        # a duplicate goes over as the copy that's kept
            state[os.path.normcase(src)] = state.get(os.path.normcase(alias[src]), "new")
            continue
        dst = _ipod_path(library, drive, src)
        st = ("on" if _up_to_date(manifest, drive, src, dst) or _same(src, dst)
              else ("changed" if os.path.exists(dst) else "new"))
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
    pl_on_ipod = _ipod_playlists(drive)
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
                      "on_ipod": plain(name) in pl_on_ipod, "songs": rows})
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
            "extra": extra, "only_on_ipod_playlists": [{"name": n, "count": _count(os.path.join(drive, "Playlists"), os.path.splitext(pl_on_ipod[n][0])[0])}
                                                       for n in sorted(set(pl_on_ipod) - {plain(l["name"]) for l in lists})]}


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


MANIFEST = "md98_sync.json"      # in <iPod>\.rockbox: what each copy was made from
ART_VERSION = 1                 # bump to re-process every song's cover on the next sync


def _load_manifest(drive):
    try:
        with open(os.path.join(drive, ".rockbox", MANIFEST), encoding="utf-8") as f:
            m = json.load(f)
        if isinstance(m, dict) and isinstance(m.get("files"), dict):
            return m
    except (OSError, ValueError):
        pass
    return {"art": 0, "files": {}}


def _save_manifest(drive, m):
    path = os.path.join(drive, ".rockbox", MANIFEST)
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(m, f, ensure_ascii=False)
    os.replace(tmp, path)


def _key(drive, dst):
    return os.path.relpath(dst, drive).replace("\\", "/")


def _stamp(src):
    st = os.stat(src)
    return [st.st_size, int(st.st_mtime)]


def _up_to_date(manifest, drive, src, dst):
    """The iPod copy was made from this exact library file (the copy itself differs: its cover is
    made small for Rockbox, so size/date can't be compared directly)."""
    entry = manifest["files"].get(_key(drive, dst))
    return bool(entry) and entry[:2] == _stamp(src) and manifest.get("art") == ART_VERSION and os.path.exists(dst)


def _song_words(path):
    """(artist, title) guessed from <Music>/<Artist>/<Album>/<NN - >Title (n).ext, for spotting
    the same song under another name."""
    parts = path.replace("\\", "/").split("/")
    title = os.path.splitext(parts[-1])[0]
    title = re.sub(r"^\d{1,3}\s*-\s*", "", title)
    title = re.sub(r"\s*\(\d+\)$", "", title)
    artist = parts[-3] if len(parts) >= 3 else ""
    norm = lambda s: re.sub(r"[^\w]+", " ", unicodedata.normalize("NFKC", s).translate(_PLAIN).casefold()).strip()
    return norm(artist), norm(title)


def _length(path):
    try:
        import mutagen
        f = mutagen.File(path)
        return f.info.length if f else 0
    except Exception:
        return 0


def duplicates(library, songs):
    """{duplicate song: the copy to keep} for the same song saved more than once (Title (2).mp3,
    or the single and the album track). Same artist + title and lengths within 3 s; the copy
    kept is FLAC first, then an album over Singles, then without "(2)", then the bigger file."""
    groups = {}
    for s in songs:
        groups.setdefault(_song_words(os.path.relpath(s, library)), []).append(s)
    alias = {}
    for group in groups.values():
        if len(group) < 2:
            continue
        rank = lambda s: (not s.lower().endswith(".flac"), os.sep + "Singles" + os.sep in s,
                          bool(re.search(r"\(\d+\)$", os.path.splitext(s)[0])), -os.path.getsize(s))
        group.sort(key=rank)
        lengths = {s: _length(s) for s in group}
        kept = []
        for s in group:
            twin = next((k for k in kept if abs(lengths[k] - lengths[s]) <= 3), None)
            if twin:
                alias[s] = twin
            else:
                kept.append(s)
    return alias


def _ipod_art(dst, covers_done=None):
    """One small baseline cover inside the iPod's copy of a song: big or progressive covers make
    Rockbox run out of memory on Now Playing. (No cover.jpg: a Singles folder mixes albums, and
    Rockbox would show that one picture for all of them.)"""
    from . import art
    try:
        art.for_ipod(dst)
    except Exception:
        pass


def sync(library, playlists_dir, drive, log, progress=lambda **k: None, delete_extra=False,
         cancelled=lambda: False, only_playlists=None, loose=True, drop_playlists=()):
    """Mirror the library (or only the songs of the chosen playlists) to <drive>\\Music.
    Returns (copied, skipped, deleted)."""
    drive = validate_drive(drive, library)
    dest_root = os.path.join(drive, "Music")
    files = library_files(library, playlists_dir)
    if only_playlists is not None:
        chosen = {os.path.normcase(s) for n, songs in playlist_songs(playlists_dir).items() if n in only_playlists for s in songs}
        if loose:                               # also songs that aren't in any playlist
            chosen |= {os.path.normcase(f) for f in files} - {os.path.normcase(s) for songs in playlist_songs(playlists_dir).values() for s in songs}
        files = [f for f in files if os.path.normcase(f) in chosen]
    alias = duplicates(library, [f for f in library_files(library, playlists_dir) if f.lower().endswith(AUDIO_EXT)])
    files = list(dict.fromkeys(alias.get(f, f) for f in files))     # each song once
    if alias:
        log(f"iPod sync: {len(alias)} duplicate song(s) in the library are copied once.")
    targets = [_ipod_path(library, drive, src) for src in files]
    if len({os.path.normcase(p).casefold() for p in targets}) != len(targets):
        raise ValueError("Two library files have the same Rockbox destination name.")
    files = [f for f in files if f.lower().endswith(AUDIO_EXT)]     # covers are made from the songs
    manifest = _load_manifest(drive)
    fresh_art = manifest.get("art") != ART_VERSION
    need, fix = [], []
    for src in files:
        dst = _ipod_path(library, drive, src)
        if _up_to_date(manifest, drive, src, dst):
            continue
        if fresh_art and _same(src, dst):
            fix.append((src, dst))              # copied by an older version: only make its cover small
        else:
            need.append((src, dst))
    free = shutil.disk_usage(drive).free
    size = sum(os.path.getsize(s) for s, _ in need)
    if size > free:
        raise RuntimeError(f"Not enough space on the iPod: {size / 1e9:.1f} GB to copy, {free / 1e9:.1f} GB free.")
    log(f"iPod sync: {len(need)} file(s) to copy ({size / 1e9:.2f} GB), {len(files) - len(need)} already there.")
    covers_done = set()
    if fix:
        log(f"iPod sync: making the covers of {len(fix)} song(s) small enough for Rockbox.")
        progress(done=0, total=len(fix), bytes=0, bytes_total=0, current="Small covers")
        for i, (src, dst) in enumerate(fix, 1):
            if cancelled():
                break
            _ipod_art(dst, covers_done)
            manifest["files"][_key(drive, dst)] = _stamp(src) + [os.path.relpath(src, library)]
            progress(done=i)
            if i % 50 == 0:
                _save_manifest(drive, {**manifest, "art": 0})
    if not cancelled():
        manifest["art"] = ART_VERSION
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
        _ipod_art(dst, covers_done)
        manifest["files"][_key(drive, dst)] = _stamp(src) + [os.path.relpath(src, library)]
        if copied % 25 == 0:
            _save_manifest(drive, manifest)
        raw = os.path.join(dest_root, os.path.relpath(src, library))
        if raw != dst and is_within(raw, dest_root) and os.path.exists(raw):    # older copy with emoji in its path
            try:
                os.remove(raw)
            except OSError:
                pass
        if is_song:
            copied += 1
            progress(done=copied)
    deleted = 0
    if not cancelled():
        # Songs on the iPod that aren't in this sync: always remove our own old copies (renamed or
        # gone from the library) and copies of a song the iPod already has under another name;
        # anything else only with "remove extras" on.
        keep = {os.path.normcase(_ipod_path(library, drive, s)) for s in library_files(library, playlists_dir)
                if s.lower().endswith(AUDIO_EXT) and s not in alias}
        have = {_song_words(_key(drive, p)) for p in keep}
        ours = {os.path.normcase(os.path.join(drive, k)) for k in manifest["files"]}
        for dirpath, dirs, names in os.walk(dest_root, topdown=False):
            for n in names:
                p = os.path.join(dirpath, n)
                if not n.lower().endswith(AUDIO_EXT) or os.path.normcase(p) in keep:
                    continue
                if delete_extra or os.path.normcase(p) in ours or _song_words(_key(drive, p)) in have:
                    try:
                        os.remove(p)
                        deleted += 1
                    except OSError:
                        pass
                    manifest["files"].pop(_key(drive, p), None)
            try:
                left = os.listdir(dirpath)
                if dirpath != dest_root and all(x.lower() in ("cover.jpg", "folder.jpg") for x in left):
                    for x in left:
                        os.remove(os.path.join(dirpath, x))
                    os.rmdir(dirpath)
            except OSError:
                pass
        if deleted:
            log(f"iPod sync: removed {deleted} old or duplicate song(s) from the iPod.")
    _save_manifest(drive, manifest)
    for name in drop_playlists if not cancelled() else ():      # playlists taken off the iPod
        for old in _ipod_playlists(drive).get(plain(name), []):
            try:
                os.remove(os.path.join(drive, "Playlists", old))
            except OSError:
                pass
    if playlists_dir and os.path.isdir(playlists_dir) and not cancelled():
        _playlists(library, playlists_dir, drive, only_playlists, alias)
    return copied, len(files) - len(need), deleted


def _playlists(library, playlists_dir, drive, only=None, alias=None):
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
                if is_within(p, lib):
                    p = (alias or {}).get(p, p)
                    line = "/Music/" + _rel(library, p).replace("\\", "/")
                else:
                    continue
            elif line.startswith("#PLAYLIST:"):
                line = "#PLAYLIST:" + clean(line[10:])
            elif line.startswith("#EXTINF:") and "," in line:
                head, text = line.split(",", 1)
                line = head + "," + clean(text)
            out.append(line)
        target = plain(os.path.splitext(name)[0]) + ".m3u8"
        for old in _ipod_playlists(drive).get(plain(os.path.splitext(name)[0]), []):
            if old != target:                   # an older copy with emoji in its name
                try:
                    os.remove(os.path.join(out_dir, old))
                except OSError:
                    pass
        target = os.path.join(out_dir, target)
        if not is_within(target, out_dir):
            raise ValueError("Unsafe playlist destination link.")
        with open(target, "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(out) + "\n")


def eject(drive):
    """Safely remove the iPod, like 'Eject' in Explorer. Returns (ok, message)."""
    drive = validate_drive(drive)
    if os.name != "nt":
        try:
            command = (["diskutil", "eject", drive] if sys.platform == "darwin"
                       else ["udisksctl", "unmount", "-b", _linux_device(drive), "--no-user-interaction"])
            result = subprocess.run(command, capture_output=True, text=True, timeout=30)
        except (OSError, ValueError, subprocess.SubprocessError) as ex:
            return False, f"Could not eject the iPod: {ex}"
        if result.returncode:
            return False, result.stderr.strip() or "The device is still in use."
        return True, "iPod ejected. You can unplug it now."
    import time
    import pythoncom
    import win32com.client
    letter = drive.rstrip("\\/")
    if not os.path.isdir(letter + "\\"):
        return True, f"{letter} is already gone, so it's safe to unplug."
    pythoncom.CoInitialize()
    try:
        item = win32com.client.Dispatch("Shell.Application").Namespace(17).ParseName(letter + "\\")
        if item is None:
            return False, f"Windows doesn't see {letter}."
        item.InvokeVerb("Eject")
    finally:
        pythoncom.CoUninitialize()
    for _ in range(40):                          # Windows ejects in the background
        time.sleep(0.25)
        if not os.path.isdir(letter + "\\"):
            return True, f"iPod ejected. You can unplug it now."
    return False, ("Windows couldn't eject the iPod because something is still using it. Close any Explorer "
                   "window or player showing the iPod and try again.")


def _linux_device(drive):
    result = subprocess.run(["findmnt", "--noheadings", "--output", "SOURCE", "--target", drive],
                            capture_output=True, text=True, timeout=10, check=True)
    device = result.stdout.strip()
    if not device.startswith("/dev/") or "\n" in device:
        raise ValueError("Could not identify the mounted iPod device.")
    return device
