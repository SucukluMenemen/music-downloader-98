"""Read the local music folder. Playback state belongs to this profile, never to the audio tags."""
import base64
import contextlib
import functools
import hashlib
import io
import json
import os
from pathlib import Path
import sqlite3
import stat as stat_module
from stat import S_ISREG
import sys
import tempfile
import unicodedata
import threading
import time
import uuid

import mutagen
from PIL import Image, ImageOps

from .config import DATA_DIR
from .ipod import is_within

AUDIO = {".mp3", ".flac", ".m4a", ".mp4", ".aac", ".ogg", ".oga", ".wav", ".aiff", ".aif"}
LISTS = {".m3u8", ".m3u"}


def atomic_json(path, data):
    """Replace only after the new file is complete. Separate temps for overlapping processes."""
    with tempfile.NamedTemporaryFile("w", dir=path.parent, encoding="utf-8", delete=False) as out:
        try:
            json.dump(data, out, ensure_ascii=False, allow_nan=False, separators=(",", ":"))
        except BaseException:
            out.close()
            os.unlink(out.name)
            raise
    try:
        os.replace(out.name, path)
    finally:
        Path(out.name).unlink(missing_ok=True)


def path_key(path):
    return os.path.normcase(os.path.normpath(os.fspath(path)))


def _alias(path):
    return unicodedata.normalize("NFC", path_key(path)).casefold()


def local_files(root, indexed):
    """Only enumerate regular files below the selected folder. Never follow playlist links."""
    # Hidden artist and song names can be legitimate downloads. Restrict other hidden
    # directories (especially .incomplete) to avoid exposing temporary files.
    known = {_alias(p): meta for p, meta in indexed.items()} if sys.platform == "darwin" else {}
    parents = {path_key(folder) for p in indexed for folder in Path(p).parents}
    wanted = AUDIO | LISTS

    def contained(folder):
        # Symlinked folders are skipped. A Windows junction (or other reparse point) is not a
        # symlink to os.walk, so only those pay for the full path check. A plain folder inside
        # a folder that is within root is within root too, so plain folders need no check.
        try:
            info = os.lstat(folder)
        except OSError:
            return False
        if stat_module.S_ISLNK(info.st_mode):
            return False
        if getattr(info, "st_file_attributes", 0) & 0x400:  # FILE_ATTRIBUTE_REPARSE_POINT
            return is_within(folder, root)
        return True

    for folder, dirs, names in os.walk(root):
        dirs[:] = [d for d in dirs if d != ".incomplete"
                   and (not d.startswith(".") or path_key(Path(folder, d)) in parents)
                   and contained(os.path.join(folder, d))]
        for name in names:
            if os.path.splitext(name)[1].lower() not in wanted:
                continue
            path = Path(folder, name)
            meta = indexed.get(str(path)) or (known.get(_alias(path)) if known else None)
            if name.startswith(".") and not meta:
                continue
            try:
                stat = path.lstat()
            except OSError:
                continue
            # lstat: a symlinked file is never a regular file here, so it is skipped.
            if not S_ISREG(stat.st_mode) or not stat.st_size:
                continue
            yield path, stat, meta or {}


def playlist_lookup(files):
    # APFS usually ignores capitalization. Preserve exact matches on case-sensitive
    # volumes, and never guess between two distinct tracks with the same folded name.
    aliases = {}
    if sys.platform == "darwin":
        for key in files:
            alias = _alias(key)
            aliases[alias] = None if alias in aliases else key
    return files, aliases


def playlist_entries(path, lookup):
    """Resolve entries by lookup only. No stat/open of remote, missing or unindexed targets."""
    by_path, aliases = lookup
    ids = []
    missing = 0
    try:
        with path.open(encoding="utf-8-sig", errors="replace") as f:
            for line in f:
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                candidate = path_key(path.parent / line.replace("\\", "/"))
                if aliases and candidate not in by_path:
                    candidate = aliases.get(_alias(candidate))
                if candidate in by_path:
                    ids.append(by_path[candidate])
                else:
                    missing += 1
    except OSError:
        return [], 1
    return ids, missing


def _id(relative):
    # Stable on a portable drive, independent of mount point and slash convention.
    return hashlib.sha256(relative.as_posix().encode("utf-8", "surrogatepass")).hexdigest()[:24]


def _tags(path, modified):
    try:
        music = mutagen.File(path, easy=True)
        tags = music.tags or {}
        return {**{k: str((tags.get(k) or [""])[0]) for k in ("artist", "title", "album", "albumartist",
                                                               "tracknumber", "discnumber")},
                "duration": music.info.length}
    except (OSError, ValueError, mutagen.MutagenError, AttributeError, IndexError, TypeError):
        return {}


class TagCache:
    """Tags of songs the app did not download, remembered between launches.

    Reading tags is by far the slowest part of a scan (about 11 ms a song), so a song is read
    again only when its size or modification time changes. Lives in the profile's SQLite
    database, which is meant to become the one store for app state."""

    def __init__(self, path):
        self.path = Path(path)
        self.rows = {}
        self.seen = set()
        self.changed = {}
        try:
            with self._connect() as db:
                for key, modified, size, tags in db.execute("SELECT path, mtime_ns, size, tags FROM file_tags"):
                    self.rows[key] = (modified, size, tags)
        except (sqlite3.Error, OSError):
            self.rows = {}

    @contextlib.contextmanager
    def _connect(self):
        db = sqlite3.connect(self.path, timeout=5)
        try:
            db.execute("PRAGMA journal_mode=WAL")
            db.execute("CREATE TABLE IF NOT EXISTS file_tags (path TEXT PRIMARY KEY, mtime_ns INTEGER NOT NULL,"
                       " size INTEGER NOT NULL, tags TEXT NOT NULL)")
            with db:  # one transaction, committed on success
                yield db
        finally:
            db.close()

    def keep(self, path):
        """The file is still here (its tags came from the download index this time)."""
        self.seen.add(path_key(path))

    def get(self, path, stat):
        key = path_key(path)
        self.seen.add(key)
        row = self.rows.get(key)
        if row and row[0] == stat.st_mtime_ns and row[1] == stat.st_size:
            try:
                return json.loads(row[2])
            except ValueError:
                pass
        meta = _tags(path, stat.st_mtime_ns)
        # Unreadable files are remembered too (as {}), so they do not slow every scan.
        self.changed[key] = (stat.st_mtime_ns, stat.st_size, json.dumps(meta, ensure_ascii=False))
        return meta

    def save(self, root):
        # Forget songs that left this folder, but not when the folder is missing (unplugged drive).
        prefix = path_key(root) + os.sep
        gone = [k for k in self.rows if self.seen and k not in self.seen and k.startswith(prefix)]
        if not self.changed and not gone:
            return
        try:
            with self._connect() as db:
                db.executemany("INSERT OR REPLACE INTO file_tags VALUES (?, ?, ?, ?)",
                               [(k, *v) for k, v in self.changed.items()])
                db.executemany("DELETE FROM file_tags WHERE path = ?", [(k,) for k in gone])
        except (sqlite3.Error, OSError):
            pass  # The cache only saves time. A failed write must not stop the library.


@functools.lru_cache(maxsize=128)
def _cover(path, modified, size):
    """Bound the decoder and IPC payload. Embedded art works offline and reveals no listening data."""
    try:
        audio = mutagen.File(path)
        tags = audio.tags or {}
        if getattr(audio, "pictures", None):
            data = audio.pictures[0].data
        elif hasattr(tags, "getall") and tags.getall("APIC"):
            data = tags.getall("APIC")[0].data
        elif tags.get("covr"):
            data = tags["covr"][0]
        elif tags.get("metadata_block_picture"):
            from mutagen.flac import Picture
            data = Picture(base64.b64decode(tags["metadata_block_picture"][0])).data
        else:
            return ""
        if len(data) > 16 * 1024 * 1024:
            return ""
        with Image.open(io.BytesIO(data), formats=["JPEG", "PNG", "WEBP"]) as img:
            if img.width * img.height > 24_000_000:
                return ""
            img.draft("RGB", (size, size))
            img.thumbnail((size, size))
            output = io.BytesIO()
            ImageOps.exif_transpose(img).convert("RGB").save(output, "JPEG", quality=86)
        return "data:image/jpeg;base64," + base64.b64encode(output.getvalue()).decode("ascii")
    except Exception:
        # A broken picture must never stop audio or keep the rest of the library from loading.
        return ""


def _number(value):
    try:
        return int(str(value).split("/")[0])
    except ValueError:
        return 0


def _valid_session(session):
    if not session:
        return True
    queue = session["queue"]
    return (isinstance(queue, list) and all(isinstance(key, str) for key in queue)
            and sorted(session["order"]) == list(range(len(queue)))
            and isinstance(session["index"], int)
            and (0 <= session["index"] < len(queue) or (not queue and session["index"] == -1))
            and session["repeat"] in ("off", "all", "one")
            and 0 <= session["volume"] <= 1 and 0 <= session["position"] <= 604800)


class ListeningLibrary:
    def __init__(self, engine):
        self.engine = engine
        self.lock = threading.RLock()
        self.scan_lock = threading.Lock()
        self.paths = {}
        self.state_file = Path(DATA_DIR, "listening.json")
        self.state = {"stars": {}, "plays": {}, "mixes": [], "session": {}}
        self.read_only = False
        if self.state_file.exists():
            try:
                saved = json.loads(self.state_file.read_text(encoding="utf-8"))
                if not all(isinstance(saved[k], type(v)) for k, v in self.state.items()):
                    raise ValueError("Invalid listening state")
                if (not _valid_session(saved["session"])
                        or not all(isinstance(t, (float, int)) for t in saved["stars"].values())
                        or not all(isinstance(t["count"], int) and isinstance(t["last"], (int, float))
                                   for t in saved["plays"].values())
                        or not all(isinstance(m["id"], str) and isinstance(m["name"], str)
                                   and isinstance(m["tracks"], list) and all(isinstance(k, str) for k in m["tracks"])
                                   for m in saved["mixes"])):
                    raise ValueError("Invalid listening state")
                self.state = saved
            except (OSError, ValueError, KeyError, TypeError, IndexError):
                self.read_only = True
                self.engine.log("Could not read listening.json. Leaving the original file untouched.")

    def _save(self, **changes):
        if self.read_only:
            raise ValueError("Could not read listening.json. Your previous file was preserved.")
        updated = {**self.state, **changes}
        atomic_json(self.state_file, updated)
        self.state = updated

    def catalog(self):
        with self.scan_lock:
            return self._catalog()

    def _catalog(self):
        root = Path(self.engine.settings["output_dir"]).expanduser().absolute()
        with self.engine._store_lock:
            indexed = self.engine.library.copy()
        tracks, paths, files = [], {}, []
        cache = TagCache(Path(DATA_DIR, "md98.sqlite"))
        for path, stat, meta in local_files(root, indexed):
            key = _id(path.relative_to(root))
            added = getattr(stat, "st_birthtime", stat.st_mtime)
            if path.suffix.lower() in LISTS:
                files.append((path, key, added))
                continue
            if meta:
                cache.keep(path)
            else:
                meta = cache.get(path, stat)
                if not meta:
                    continue
            artist = meta.get("artist") or "Unknown artist"
            album = meta.get("album") or ""
            artists = list(dict.fromkeys(a.strip() for a in meta.get("artists") or [] if isinstance(a, str) and a.strip()))
            paths[key] = path
            tracks.append(dict(id=key, title=meta.get("title") or path.stem, artist=artist,
                               artists=artists or [artist], album=album,
                               albumArtist=meta.get("album_artist") or meta.get("albumartist") or (artists or [artist])[0],
                               number=_number(meta.get("track_no") or meta.get("tracknumber") or path.stem.split(" - ")[0]),
                               disc=_number(meta.get("disc_no") or meta.get("discnumber")),
                               duration=meta.get("duration") or 0, added=meta.get("added") or added,
                               quality=meta.get("quality") or path.suffix[1:].upper(), revision=str(stat.st_mtime_ns)))
        cache.save(root)
        by_path = playlist_lookup({path_key(p): k for k, p in paths.items()})
        playlists = []
        for path, key, added in files:
            ids, missing = playlist_entries(path, by_path)
            playlists.append(dict(id=key, name=path.stem, tracks=ids, missing=missing, added=added))
        with self.lock:
            self.paths = paths
            for t in tracks:
                played = self.state["plays"].get(t["id"], {})
                t.update(starred=self.state["stars"].get(t["id"], 0),
                         plays=played.get("count", 0), last=played.get("last", 0))
            return dict(tracks=tracks, playlists=playlists, mixes=self.state["mixes"],
                        session=self.state["session"], readOnly=self.read_only)

    def download_selection(self, job_id=None, item_id=None):
        """Return the playable part of one download, preserving repeated tracks and order."""
        lookup, aliases = playlist_lookup({path_key(p): k for k, p in self.paths.items()})
        for job in self.engine.jobs[:]:
            if job.id != job_id and (item_id is None or all(i.id != item_id for i in job.items)):
                continue
            ids, selected = [], None
            for item in job.items:
                if item.status not in ("Done", "Skipped") or not item.file:
                    continue
                key = path_key(item.file)
                song = lookup.get(key) or lookup.get(aliases.get(_alias(key)))
                if song:
                    if item.id == item_id:
                        selected = len(ids)
                    ids.append(song)
            if ids and (item_id is None or selected is not None):
                return {"ids": ids, "index": selected or 0}
        raise ValueError("Song unavailable in this library. Check the download folder.")

    def path(self, key):
        path = self.paths.get(key)
        if not path or not path.is_file() or path.is_symlink() or not is_within(path, self.engine.settings["output_dir"]):
            raise ValueError("Song unavailable. Refresh Library or reconnect the drive.")
        return path

    def cover(self, key, large=False):
        try:
            path = self.path(key)
            return _cover(path, path.stat().st_mtime_ns, 720 if large else 128)
        except (OSError, ValueError):
            return ""

    def mark(self, key, action):
        with self.lock:
            if key not in self.paths:
                raise ValueError("Refresh Library before updating this song.")
            now = time.time()
            if action == "played":
                plays = self.state["plays"].copy()
                plays[key] = {"count": plays.get(key, {}).get("count", 0) + 1, "last": now}
                self._save(plays=plays)
                return plays[key]
            if action not in ("star", "unstar"):
                raise ValueError("Unknown listening action")
            stars = self.state["stars"].copy()
            if action == "star":
                stars[key] = now
            else:
                stars.pop(key, None)
            self._save(stars=stars)
            return stars.get(key, 0)

    def edit_mix(self, action, mix_id, value=None):
        """Private local playlists are independent of downloaded M3Us and connected accounts."""
        with self.lock:
            mixes = list(self.state["mixes"])
            if action in ("create", "rename"):
                name = str(value or "").strip()
                if not 1 <= len(name) <= 120:
                    raise ValueError("Enter a playlist name of up to 120 characters.")
                if any(m["name"].casefold() == name.casefold() and m["id"] != mix_id for m in mixes):
                    raise ValueError("You already have a playlist with that name.")
            if action == "create":
                mixes.append(dict(id=uuid.uuid4().hex, name=name, tracks=[], added=time.time()))
            else:
                i = next((i for i, m in enumerate(mixes) if m["id"] == mix_id), None)
                if i is None:
                    raise ValueError("Playlist not found.")
                if action == "delete":
                    mixes.pop(i)
                elif action == "rename":
                    mixes[i] = dict(mixes[i], name=name)
                elif action == "tracks":
                    if not isinstance(value, list) or not all(k in self.paths or k in mixes[i]["tracks"] for k in value):
                        raise ValueError("Playlist contains unknown songs.")
                    mixes[i] = dict(mixes[i], tracks=list(dict.fromkeys(value)))
                else:
                    raise ValueError("Unknown playlist action.")
            self._save(mixes=mixes)
            return mixes

    def save_session(self, session):
        with self.lock:
            ids = session["queue"]
            if not _valid_session(session) or not all(k in self.paths for k in ids):
                raise ValueError("Invalid playback settings or unknown songs.")
            self._save(session=dict(queue=ids, order=session["order"], index=session["index"],
                                    position=session["position"], repeat=session["repeat"],
                                    shuffle=bool(session["shuffle"]), volume=session["volume"], muted=bool(session["muted"])))
