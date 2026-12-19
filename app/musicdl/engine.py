"""Download queue: resolves links, runs each track through Soulseek -> YouTube (aria2c) -> FrostWire."""
import datetime
import itertools
import logging
import os
import re
import shutil
import threading
import time
from concurrent.futures import ThreadPoolExecutor

from . import fastdns, art, youtube, extras, ipod, libtools
import json

from .config import DATA_DIR, LOG_FILE, PORTABLE_DIR, Settings, playlist_entry
from .downloads import DownloadJournal
from .listening import ListeningLibrary
from .resolver import YT_RE, SPOTIFY_RE, DEEZER_RE, Collection, Spotify, resolve_youtube, resolve_deezer
from .soulseek import BAD_WORDS, SoulseekBackend, words

AUDIO_EXT = (".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav", ".aac", ".wma")

logging.basicConfig(filename=LOG_FILE, level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s",
                    encoding="utf-8")
log_ = logging.getLogger("md98")
logging.getLogger("aioslsk").setLevel(logging.ERROR)     # peer-connection chatter floods the log
logging.getLogger("aioslsk.network.connection").setLevel(logging.CRITICAL)   # harmless duplicate-reply tracebacks

_ids = itertools.count(1)
HISTORY_FILE = os.path.join(DATA_DIR, "history.json")
LIBRARY_FILE = os.path.join(DATA_DIR, "library.json")
PLAYS_FILE = os.path.join(DATA_DIR, "plays.json")          # play counts read from the iPod
DISCOVER_FILE = os.path.join(DATA_DIR, "discover.json")
FOLLOW_FILE = os.path.join(DATA_DIR, "follow.json")


def _portable_paths(path, data, reading):
    """Keep live paths absolute, and paths on the removable disk relative to Data."""
    if not PORTABLE_DIR:
        return data

    def convert(value):
        if not value:
            return value
        full = os.path.abspath(os.path.join(DATA_DIR, value)) if reading else value
        if not ipod.is_within(full, os.path.join(DATA_DIR, "Music")):
            raise ValueError("Portable library entry outside the music folder")
        return full if reading else os.path.relpath(full, DATA_DIR).replace(os.sep, "/")

    if path == LIBRARY_FILE:
        return {convert(k): v for k, v in data.items()}
    if path == HISTORY_FILE:
        return [dict(row, playlist=convert(row.get("playlist", ""))) for row in data]
    return data


def _load_json(path, default):
    try:
        with open(path, encoding="utf-8") as f:
            return _portable_paths(path, json.load(f), True)
    except Exception:
        return default


def _save_json(path, data):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(_portable_paths(path, data, False), f, ensure_ascii=False, indent=1)
    os.replace(tmp, path)


def safe(name: str) -> str:
    name = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "_", name).strip().rstrip(".")
    return name[:150] or "Unknown"


MAX_PARALLEL = 8          # more floods the router with Soulseek peer connections


class Item:
    def __init__(self, job, track):
        self.id = next(_ids)
        self.job = job
        self.track = track
        self.status = "Queued"
        self.progress = 0.0
        self.message = ""
        self.source = ""
        self.file = ""
        self.quality = ""
        self.cancelled = False      # this one song was skipped / removed by the user
        self.size = 0
        self.speed = 0.0
        self.eta = None
        self.old_file = ""          # quality upgrade: the MP3 this FLAC should replace
        self.pre = None             # Soulseek results searched ahead of time: (query, results, when)
        self.errors = []            # why earlier sources didn't work (Soulseek stage -> YouTube stage)

    def to_dict(self):
        t = self.track
        return {"id": self.id, "n": t.number, "artist": t.artist, "title": t.title, "album": t.album,
                "duration": t.duration, "status": self.status, "progress": round(self.progress, 3),
                "message": self.message, "source": self.source, "file": self.file, "quality": self.quality,
                "size": self.size, "speed": self.speed if self.status == "Downloading" else 0,
                "eta": self.eta if self.status == "Downloading" else None}


class Job:
    def __init__(self, url):
        self.id = next(_ids)
        self.url = url
        self.name = "Reading link..."
        self.kind = ""
        self.source = ""
        self.items: list[Item] = []
        self.cancelled = False
        self.folder = ""
        self.error = ""
        self.lock = threading.Lock()
        self.playlist_files = []
        self.check_rounds = 0       # finish-checks done (one automatic retry round max)
        self.report = ""            # result of the last finish-check, shown in the app
        self.ready = False          # link has been read
        self.started = False        # songs handed to the download workers (the queue runs jobs in order)
        self.sync = False           # started from History / playlist sync
        self.paused = None          # None = follow "Pause all"; True / False = this playlist's own choice
        self.restored = False       # never schedule work solely because an app was reopened
        self.original_total = 0
        self.legacy = False         # older history has no complete track list to retry

    def to_dict(self):
        counts = {}
        for i in self.items:
            counts[i.status] = counts.get(i.status, 0) + 1
        return {"id": self.id, "url": self.url, "name": self.name, "kind": self.kind, "source": self.source,
                "folder": self.folder, "error": self.error, "cancelled": self.cancelled, "counts": counts, "report": self.report, "paused": self.paused,
                "waiting": self.ready and not self.started and not self.cancelled,
                "restored": self.restored, "legacy": self.legacy, "originalTotal": self.original_total, "items": [i.to_dict() for i in self.items]}


class Engine:
    def __init__(self, connect_soulseek=True):
        """connect_soulseek=False is for tests: logging in elsewhere kicks the user's open app off Soulseek."""
        self.settings = Settings()
        self._net_warned = False
        self.paused = False         # Pause all
        self.jobs: list[Job] = []
        self.logs: list[str] = []
        self.log_total = 0          # lines ever logged (the window asks only for the new ones)
        self._log_lock = threading.Lock()
        self.spotify = Spotify(self.settings)
        self.slsk = SoulseekBackend(self.settings, self.log)
        self._lib, self._lib_time, self._lib_lock = [], 0.0, threading.Lock()
        self._sched_lock = threading.Lock()
        self._store_lock = threading.Lock()
        if not os.path.exists(HISTORY_FILE):
            self._backfill_history()
        self.history = _load_json(HISTORY_FILE, [])
        self.library = _load_json(LIBRARY_FILE, {})       # file path -> what the song is and where it came from
        self.downloads = DownloadJournal(self)
        self.listening = ListeningLibrary(self)
        from .phonesync import PhoneSync
        self.phone = PhoneSync(self)
        # Soulseek songs spend most of their time in other users' queues; YouTube ones take seconds.
        # Separate slots, so songs falling back to YouTube don't wait behind Soulseek queues.
        self.pool = ThreadPoolExecutor(max_workers=max(1, min(MAX_PARALLEL, self.settings["parallel_downloads"])), thread_name_prefix="dl")
        self.yt_pool = ThreadPoolExecutor(max_workers=max(1, min(MAX_PARALLEL, self.settings["youtube_parallel"])), thread_name_prefix="yt")
        threading.Thread(target=self._presearch_loop, daemon=True, name="presearch").start()
        self.log("Music Downloader 98 started.")
        self.log(f"aria2c: {self.settings.aria2c() or 'NOT FOUND'}")
        self.log(f"ffmpeg: {self.settings.ffmpeg_dir() or 'NOT FOUND'}")
        self.log(f"FrostWire telluride: {self.settings.telluride() or 'NOT FOUND'}")
        if not connect_soulseek:
            self.settings.data["use_soulseek"] = False
        elif self.settings["use_soulseek"] and self.settings["slsk_username"]:
            if self.settings["slsk_connect_on_start"]:
                threading.Thread(target=self.slsk.connect, daemon=True).start()
            threading.Thread(target=self.slsk.watchdog, daemon=True, name="slsk-watchdog").start()
        if self.settings["sync_on_start"] and connect_soulseek:      # (not in tests)
            threading.Timer(3, self.sync_all).start()
        if connect_soulseek:
            threading.Thread(target=self._auto_sync_loop, daemon=True, name="auto-sync").start()
        self.tool = {"name": "", "done": 0, "total": 0, "running": False, "cancel": False, "result": None}

    # ------------------------------------------------------------------ util
    def log(self, msg):
        line = f"{datetime.datetime.now():%H:%M:%S}  {msg}"
        with self._log_lock:
            self.logs.append(line)
            del self.logs[:-500]
            self.log_total += 1
        log_.info(msg)

    def status(self, log_from=0, known_revision=None):
        # Idle windows only need the small status fields, not thousands of restored rows.
        revision = self.downloads.revision
        steady = all(j.restored or j.error or (j.started and all(i.status in self.TERMINAL for i in j.items))
                     for j in self.jobs)
        unchanged = steady and known_revision == revision
        jobs = []
        for j in ([] if unchanged else self.jobs[::-1]):
            d = j.to_dict()
            d["paused"] = bool(self.job_paused(j))       # what's in effect, incl. Pause all
            jobs.append(d)
        speed = sum(i["speed"] or 0 for j in jobs for i in j["items"])
        new = min(len(self.logs), self.log_total - int(log_from or 0))
        return {"soulseek": self.slsk.status, "jobs": None if unchanged else jobs,
                "revision": revision if steady else None, "warning": self.downloads.warning,
                "listening": bool(self.listening.state["session"].get("queue")),
                "log": self.logs[-new:] if new > 0 else [],
                "log_total": self.log_total, "speed": speed, "paused": self.paused}

    # ------------------------------------------------------------------ jobs
    def add(self, url: str):
        url = url.strip()
        if not url:
            return
        for j in self.jobs:          # same link already waiting or running: don't add it twice
            if j.url == url and not j.cancelled and not j.error and (
                    not j.ready or any(i.status not in self.TERMINAL for i in j.items)):
                return j.id
        job = Job(url)
        self.jobs.append(job)
        self.downloads.changed(immediate=True)
        threading.Thread(target=self._resolve, args=(job,), daemon=True).start()
        return job.id

    def _resolve(self, job):
        for attempt in range(4):
            try:
                return self._resolve_once(job)
            except Exception as ex:
                if job.cancelled or not fastdns.is_network_error(ex) or attempt == 3:
                    job.name, job.error = "Couldn't read link", str(ex)
                    self.log(f"Error reading {job.url}: {ex}")
                    self.downloads.changed()
                    self._schedule()
                    return
                # connection dropped: wait for it to come back (up to 10 min), then read again
                job.name = "Waiting for internet connection..."
                self.log(f"Can't reach the internet while reading {job.url}; waiting.")
                end = time.time() + 600
                while time.time() < end and not job.cancelled and not fastdns.online():
                    time.sleep(10)
                job.name = "Reading link..."

    def _resolve_once(self, job):
        if True:
            if job.url == "spotify:liked":
                col = self.spotify.liked()
            elif SPOTIFY_RE.search(job.url):
                col = self.spotify.resolve(job.url, self.log)
            elif YT_RE.search(job.url):
                col = resolve_youtube(job.url, youtube.base_opts(self.settings))
            elif DEEZER_RE.search(job.url):
                col = resolve_deezer(job.url)
            else:
                raise ValueError("Paste a Spotify, YouTube Music or Deezer link (track, album or playlist).")
        self._load(job, col)

    def add_tracks(self, name, tracks):
        """Queue a ready-made song list (from Discover) as its own playlist."""
        job = Job(f"discover:{int(time.time())}")
        self.jobs.append(job)
        self._load(job, Collection(name, "playlist", "discover", tracks))
        return job.id

    def _load(self, job, col):
        if job.cancelled:
            return
        job.name, job.kind, job.source = col.name, col.kind, col.source
        out = self.settings["output_dir"]
        job.folder = out          # one library: Artist/Album/Title, playlists are just .m3u8 files
        job.items = [Item(job, t) for t in col.tracks]
        # Songs already in the library are marked right away, so the queue shows only what's needed
        have = 0
        for it in job.items:
            try:
                existing = self.find_existing(it.track)
            except Exception:
                existing = None
            if existing:
                have += 1
                it.status, it.progress, it.file, it.message = "Skipped", 1, existing, "Already in your download folder"
                it.size, it.quality = os.path.getsize(existing), describe(existing)
        self.log(f"Found {len(job.items)} track(s) in {col.source} {col.kind} '{col.name}'"
                 + (f", {have} already in your library, {len(job.items) - have} to download." if have else "."))
        self._save_history(job, final=False)
        job.ready = True
        self.downloads.changed()
        self._schedule()

    def _schedule(self):
        """Download queue: links run one after another, in the order they were added. The next one
        starts as soon as the current one has no songs left waiting for a worker."""
        with self._sched_lock:
            for j in self.jobs:
                if j.cancelled or j.error:
                    continue
                if not j.started:
                    if not j.ready:
                        return                  # keep the order: wait until this link is read
                    j.started = True
                    todo = [it for it in j.items if it.status == "Queued"]
                    for it in todo:
                        self.pool.submit(self._process, it)
                    if not todo:                # everything already owned: finish it off, go on
                        if j.items:
                            threading.Thread(target=self._finish_owned, args=(j,), daemon=True).start()
                        continue
                    return
                if any(i.status == "Queued" for i in j.items):
                    return

    def pause(self, job_id=None, on=True):
        """Pause / resume one link (job_id) or everything (job_id None)."""
        if job_id is None:
            self.paused = on
            for j in self.jobs:          # Pause all / Resume all overrides single choices
                j.paused = None
        else:
            for j in self.jobs:
                if j.id == job_id:
                    j.paused = on
        self.log(("Paused" if on else "Resumed") + (" all downloads." if job_id is None else "."))
        self.downloads.changed()

    def _finish_owned(self, job):
        self.write_playlist(job)
        self._maybe_check(job)
        self.downloads.changed()

    def cancel(self, job_id):
        for j in self.jobs:
            if j.id == job_id:
                j.cancelled = True
                for it in j.items:
                    if it.status == "Queued":
                        it.status, it.message = "Cancelled", ""
        self.downloads.changed()
        self._schedule()

    def _find_item(self, item_id):
        for j in self.jobs:
            for it in j.items:
                if it.id == item_id:
                    return j, it
        return None, None

    def skip_item(self, item_id):
        """Stop / don't download this one song; it stays in the list (can be retried)."""
        j, it = self._find_item(item_id)
        if it and it.status not in ("Done", "Skipped"):
            it.cancelled = True
            if it.status in ("Queued", "Failed"):
                it.status, it.message = "Cancelled", "Skipped by you"
            self.downloads.changed()

    def remove_item(self, item_id):
        """Stop this song and drop it from the list and from the playlist file (a downloaded file is kept)."""
        j, it = self._find_item(item_id)
        if not it:
            return
        it.cancelled = True
        j.items = [x for x in j.items if x is not it]
        if not j.restored:
            self.write_playlist(j, final=j.check_rounds > 0)
        self.downloads.changed(immediate=True)

    def remove(self, job_id):
        """Stop a job (including one still reading its link) and drop it from the list."""
        self.cancel(job_id)
        self.jobs = [j for j in self.jobs if j.id != job_id]
        self.downloads.changed(immediate=True)
        self._schedule()

    def retry(self, job_id, interrupted_only=False):
        for j in self.jobs:
            if j.id == job_id:
                if j.legacy or (j.restored and j.kind == "upgrade"):
                    raise ValueError("Use History to start a new sync or upgrade.")
                retryable = ("Interrupted",) if interrupted_only else ("Failed", "Cancelled", "Missing")
                if not any(it.status in retryable for it in j.items):
                    return
                if j.restored and os.path.normcase(j.folder) != os.path.normcase(self.settings["output_dir"]):
                    raise ValueError("Restore the original download folder or sync again from History.")
                j.restored = False
                j.cancelled = False
                j.report = ""
                j.check_rounds = 1
                for it in j.items:
                    if it.status in retryable:
                        it.cancelled = False
                        it.status, it.progress, it.message = "Queued", 0, ""
                        self.pool.submit(self._process, it)
                self.downloads.changed()

    def clear_finished(self):
        def busy(j):
            return (not j.ready and not j.error and not j.cancelled or
                    (j.restored and not j.kind and not j.error and not j.cancelled) or
                    any(i.status not in self.TERMINAL or i.status == "Interrupted" for i in j.items))
        self.jobs = [j for j in self.jobs if busy(j)]
        self.downloads.changed(immediate=True)

    # ------------------------------------------------------------------ one track
    def job_paused(self, job):
        return job.paused if job.paused is not None else self.paused

    def is_paused(self, it):
        return self.job_paused(it.job) and not (it.job.cancelled or it.cancelled)

    def _process(self, it: Item, stage=None):
        try:
            if self.is_paused(it):                  # don't start new songs while paused
                before = it.status
                it.status, it.message = "Paused", "Paused"
                while self.is_paused(it):
                    time.sleep(0.5)
                if it.status == "Paused":
                    it.status, it.message = before, ""
            if stage:
                stage(it)
            elif it.job.kind == "upgrade":
                self._upgrade_one(it)
            else:
                self._process_one(it)
        except Exception as ex:
            it.status, it.message = "Failed", f"Error: {ex}"
            log_.exception("processing %s", it.track.label)
        finally:
            if it.status in ("Done", "Skipped") and it.job.kind != "upgrade":
                self.write_playlist(it.job)
            if it.status == "Done":
                self._remember(it)
            if not it.job.report:
                self._save_history(it.job, final=False)
            self._maybe_check(it.job)
            self.downloads.changed()
            self._schedule()

    # ------------------------------------------------------------------ finish check
    TERMINAL = ("Done", "Skipped", "Failed", "Cancelled", "Interrupted", "Missing")

    def _maybe_check(self, job):
        with job.lock:
            if job.cancelled or not job.items or any(i.status not in self.TERMINAL for i in job.items):
                return
            if getattr(job, "_checking", False):
                return
            job._checking = True
        try:
            self.check_job(job)
        finally:
            job._checking = False

    def check_job(self, job):
        """When everything has finished: every song must be on disk, open as audio and be about
        the right length. Broken/missing ones and failed ones get one automatic retry."""
        if job.kind == "upgrade":
            up = sum(i.status == "Done" for i in job.items)
            job.report = f"Upgraded {up} of {len(job.items)} songs" + (
                " to FLAC" if getattr(job, "upgrade_mode", "flac") == "flac" else " to real 320 kbps MP3s")
            self.log(job.report)
            return
        job.report = "Checking files..."
        bad = []
        for it in job.items:
            if it.status not in ("Done", "Skipped"):
                continue
            problem = None
            if not it.file or not os.path.exists(it.file):
                problem = "file is missing"
            else:
                try:
                    import mutagen
                    length = mutagen.File(it.file).info.length
                    if it.track.duration and length < 0.8 * it.track.duration:
                        problem = f"file is only {length:.0f}s of {it.track.duration:.0f}s"
                except Exception:
                    problem = "file can't be read as audio"
            if problem:
                bad.append(it)
                it.status, it.message, it.progress = "Failed", "Check: " + problem, 0
                self.log(f"Check: {it.track.label}: {problem}")
        failed = [i for i in job.items if i.status == "Failed"]
        if failed and job.check_rounds == 0:
            job.check_rounds += 1
            job.report = f"Check: retrying {len(failed)} song(s)..."
            self.log(f"Check '{job.name}': retrying {len(failed)} song(s) once.")
            for it in failed:
                if it in bad:
                    # Never delete a pre-existing library file on a failed check.
                    it.ignore_existing = True
                it.file, it.cancelled = "", False
                it.status, it.progress, it.message = "Queued", 0, ""
                self.pool.submit(self._process, it)
            self._lib_time = 0
            return
        job.check_rounds += 1
        ok = [i for i in job.items if i.status in ("Done", "Skipped")]
        missing = [i for i in job.items if i.status == "Failed"]
        skipped = [i for i in job.items if i.status == "Cancelled"]
        job.report = f"Checked: {len(ok)} of {len(job.items)} songs OK" + (
            f", {len(missing)} not found" if missing else "") + (f", {len(skipped)} skipped by you" if skipped else "")
        self.log(f"Check '{job.name}': {job.report}" + (
            ". Not found: " + "; ".join(i.track.label for i in missing) if missing else ""))
        self.write_playlist(job, final=True)
        self._save_history(job, ok, missing)

    # ------------------------------------------------------------------ history / sync
    def _save_history(self, job, ok=None, missing=None, final=True):
        """Saved as soon as a link is read and after every song, so it's there even if the app is
        closed before the finish check."""
        if job.kind in ("", "upgrade") or not job.items:
            return
        if ok is None:
            ok = [i for i in job.items if i.status in ("Done", "Skipped")]
            missing = [i for i in job.items if i.status == "Failed"]
        entry = {"running": not final, "url": job.url, "name": job.name, "kind": job.kind, "source": job.source,
                 "when": datetime.datetime.now().strftime("%Y-%m-%d %H:%M"),
                 "total": len(job.items), "ok": len(ok), "missing": [i.track.label for i in missing],
                 "playlist": job.playlist_files[0] if job.playlist_files else ""}
        with self._store_lock:
            self.history = [h for h in self.history if h["url"] != job.url]
            self.history.insert(0, entry)
            del self.history[300:]
            _save_json(HISTORY_FILE, self.history)

    def _backfill_history(self):
        """Links read before History existed: recover them from the log, for the playlists that
        have a playlist file in the library."""
        try:
            pl_dir = os.path.join(self.settings["output_dir"], "Playlists")
            have = {os.path.splitext(f)[0] for f in os.listdir(pl_dir) if f.endswith(".m3u8")}
            last, found = None, {}
            emb = re.compile(r"open\.spotify\.com/embed/(playlist|album)/([A-Za-z0-9]+)")
            fnd = re.compile(r"Found (\d+) track\(s\) in spotify (playlist|album) '(.*)'\.")
            with open(LOG_FILE, encoding="utf-8", errors="replace") as f:
                for line in f:
                    m = emb.search(line)
                    if m:
                        last = m.groups()
                        continue
                    m = fnd.search(line)
                    if m and last and last[0] == m.group(2):
                        name = m.group(3)
                        if safe(name) in have:
                            found[name] = {"running": False, "url": f"https://open.spotify.com/{last[0]}/{last[1]}",
                                           "name": name, "kind": last[0], "source": "spotify", "when": line[:16],
                                           "total": int(m.group(1)), "ok": 0, "missing": [],
                                           "playlist": os.path.join(pl_dir, safe(name) + ".m3u8")}
                        last = None
            entries = sorted(found.values(), key=lambda e: e["when"], reverse=True)
            for e in entries:
                try:
                    with open(e["playlist"], encoding="utf-8-sig") as f:
                        e["ok"] = sum(1 for ln in f if ln.strip() and not ln.startswith("#"))
                except OSError:
                    pass
            _save_json(HISTORY_FILE, entries)
        except Exception as ex:
            self.log(f"History: couldn't recover older links ({ex})")

    def history_remove(self, url):
        with self._store_lock:
            self.history = [h for h in self.history if h["url"] != url]
            _save_json(HISTORY_FILE, self.history)

    def sync_all(self):
        """Playlist sync: read every saved playlist/album again. Songs already in the library are
        skipped, so only newly added ones download, and each playlist file is rewritten."""
        busy = {j.url for j in self.jobs if not j.restored and not j.cancelled and not j.error
                and (not j.ready or any(i.status not in ("Done", "Skipped", "Failed", "Cancelled") for i in j.items))}
        urls = [h["url"] for h in self.history if h["kind"] in ("playlist", "album") and h["url"] not in busy
                and not h["url"].startswith("discover:")]
        for u in urls:
            self.add(u)
        self.log(f"Sync: checking {len(urls)} saved playlist(s) for new songs.")
        return len(urls)

    def _remember(self, it):
        t = it.track
        rec = {"artist": t.artist, "title": t.title, "album": t.album, "duration": t.duration, "artists": t.artists,
               "uri": t.uri, "cover": t.cover, "youtube_url": t.youtube_url, "source": it.source, "quality": it.quality,
               "added": time.time(), "album_artist": t.album_artist, "track_no": t.track_no, "disc_no": t.disc_no}
        with self._store_lock:
            if it.old_file:
                self.library.pop(it.old_file, None)
            self.library[it.file] = rec
            _save_json(LIBRARY_FILE, self.library)

    # ------------------------------------------------------------------ quality upgrade
    def upgrade_candidates(self, mode="flac"):
        """Every MP3 in the library folder: the ones this app downloaded, plus older ones (read from their tags)."""
        import mutagen
        with self._store_lock:
            for dirpath, dirs, files in os.walk(self.settings["output_dir"]):
                dirs[:] = [d for d in dirs if not d.startswith(".")]
                for f in files:
                    p = os.path.join(dirpath, f)
                    if f.lower().endswith(".mp3") and p not in self.library:
                        try:
                            m = mutagen.File(p, easy=True)
                            tags = m.tags or {}
                            artist = (tags.get("artist") or [""])[0]
                            title = (tags.get("title") or [os.path.splitext(f)[0]])[0]
                            self.library[p] = {"artist": artist, "title": title, "album": (tags.get("album") or [""])[0],
                                               "duration": m.info.length, "artists": [a.strip() for a in artist.split(",") if a.strip()],
                                               "source": "", "quality": describe(p)}
                        except Exception:
                            pass
            mp3s = [p for p in self.library if p.lower().endswith(".mp3") and os.path.exists(p)]
        if mode == "mp3":       # only MP3s that aren't real 320s: re-encoded from YouTube, or low bitrate
            return [p for p in mp3s if re.search(r"youtube|frostwire", self.library[p].get("source") or "", re.I)
                    or _kbps(self.library[p].get("quality") or describe(p)) < 300]
        return mp3s

    def start_upgrade(self, mode="flac", files=None, name=None):
        """mode "flac": look for FLAC copies on Soulseek of every MP3. mode "mp3": look for real
        320 kbps MP3s of the YouTube / low-bitrate ones (better for an iPod). Replaces the ones found."""
        from .resolver import Track
        mode = "mp3" if mode == "mp3" else "flac"
        if files is None:
            files = self.upgrade_candidates(mode)
        else:
            self.upgrade_candidates(mode)              # makes sure every MP3 has a library entry
            files = [f for f in files if f in self.library]
        if not files:
            return 0
        job = Job("upgrade:" + mode)
        job.upgrade_mode = mode
        job.name = name or ("Upgrade MP3s to FLAC" if mode == "flac" else "Upgrade to real 320 kbps MP3s")
        job.kind, job.source, job.folder = "upgrade", "soulseek", self.settings["output_dir"]
        for n, p in enumerate(files, 1):
            r = self.library[p]
            t = Track(r["artist"], r["title"], r.get("album", ""), r.get("duration", 0), r.get("youtube_url", ""), n,
                      r.get("artists") or [], r.get("cover", ""), r.get("uri", ""))
            it = Item(job, t)
            it.old_file, it.file, it.quality = p, p, r.get("quality", "MP3")
            job.items.append(it)
        self.jobs.append(job)
        job.ready = True
        self.downloads.changed()
        self.log(f"Upgrade: looking for {'FLAC' if mode == 'flac' else '320 kbps MP3'} versions of {len(files)} MP3(s).")
        self._schedule()
        return len(files)

    def _upgrade_one(self, it):
        job, t, s = it.job, it.track, self.settings
        if job.cancelled or it.cancelled:
            it.status = "Cancelled"
            return
        if not os.path.exists(it.old_file):
            it.status, it.message = "Skipped", "MP3 no longer there"
            return
        if not self.slsk.connected and not self.slsk.connect():
            it.status, it.message = "Failed", "Soulseek isn't connected"
            return

        def progress(frac, msg, **kw):
            if frac is not None:
                it.progress = frac
            it.message = msg
            for k, v in kw.items():
                setattr(it, k, v)

        def cancelled():
            return job.cancelled or it.cancelled
        mode = getattr(job, "upgrade_mode", "flac")
        got, errors = self._from_soulseek(it, t, progress, cancelled, want=mode)
        if cancelled() or not got:
            if got and os.path.exists(got):
                os.remove(got)
            it.status = "Cancelled" if cancelled() else "Skipped"
            it.message = "Skipped by you" if cancelled() else (
                "No FLAC found, kept the MP3" if mode == "flac" else "No real 320 kbps MP3 found, kept yours")
            it.speed, it.eta, it.progress = 0, None, 1 if not cancelled() else 0
            return
        try:
            tag(got, t, overwrite=False)
            art.add_cover(got, t, s.ffmpeg_dir())
        except Exception as ex:
            self.log(f"Upgrade tagging: {ex}")
        new = os.path.splitext(it.old_file)[0] + os.path.splitext(got)[1].lower()
        if os.path.normcase(new) == os.path.normcase(it.old_file):
            os.replace(got, new)                 # same name (MP3 -> better MP3): swap in place
        else:
            shutil.move(got, new)
            os.remove(it.old_file)
            self._repoint_playlists(it.old_file, new)
        it.file, it.size, it.quality = new, os.path.getsize(new), describe(new)
        with self._store_lock:
            rec = dict(self.library.pop(it.old_file, {}))
            rec.update(source="Soulseek", quality=it.quality)
            self.library[new] = rec
            _save_json(LIBRARY_FILE, self.library)
        it.status, it.message, it.progress, it.speed, it.eta = "Done", "Upgraded to " + it.quality, 1, 0, None
        self._lib_time = 0
        self.log(f"Upgrade: {t.label} is now {it.quality} ({new}).")

    def _repoint_playlists(self, old, new):
        """Swap a replaced song's path in every playlist file (ours, and a fresh copy for MusicBee)."""
        s = self.settings
        ours = os.path.join(s["output_dir"], "Playlists")
        for d in (ours, s["playlist_dir"]):
            if not d or not os.path.isdir(d):
                continue
            for name in os.listdir(d):
                if not name.lower().endswith(".m3u8"):
                    continue
                p = os.path.join(d, name)
                text = open(p, encoding="utf-8-sig").read()
                original = playlist_entry(old, d)
                if original in text:
                    with open(p, "w", encoding="utf-8-sig", newline="") as f:
                        f.write(text.replace(original, playlist_entry(new, d)))
                    # MusicBee turns its copy into its own format; hand it the updated list again
                    if d == ours and s["playlist_dir"] and os.path.isdir(s["playlist_dir"]):
                        shutil.copyfile(p, os.path.join(s["playlist_dir"], name))

    def write_playlist(self, job, final=False):
        """<name>.m3u8 next to the songs and in MusicBee's playlist folder, in playlist order."""
        s = self.settings
        if not s["write_playlists"] or job.kind not in ("playlist", "album"):
            return
        with job.lock:
            lines = ["#EXTM3U", f"#PLAYLIST:{job.name}"]
            for i in job.items:
                if i.status in ("Done", "Skipped") and i.file and os.path.exists(i.file):
                    lines.append(f"#EXTINF:{int(i.track.duration or -1)},{i.track.label}")
                    lines.append(playlist_entry(i.file, os.path.join(s["output_dir"], "Playlists")))
            text = "\r\n".join(lines) + "\r\n"
            os.makedirs(os.path.join(s["output_dir"], "Playlists"), exist_ok=True)
            targets = [os.path.join(s["output_dir"], "Playlists", safe(job.name) + ".m3u8")]
            # MusicBee imports a playlist file once it appears, so only hand it over when finished
            if final and s["playlist_dir"] and os.path.isdir(s["playlist_dir"]):
                targets.append(os.path.join(s["playlist_dir"], safe(job.name) + ".m3u8"))
            for path in targets:
                try:
                    with open(path, "w", encoding="utf-8-sig", newline="") as f:
                        f.write(text)
                except OSError as ex:
                    self.log(f"Couldn't write playlist {path}: {ex}")
            if final or not job.playlist_files:
                job.playlist_files = targets
                self.log(("Playlist saved: " if final else "Playlist file (updating): ") + " and ".join(targets))

    def _process_one(self, it: Item):
        job, t = it.job, it.track
        if job.cancelled or it.cancelled:
            it.status = "Cancelled"
            return
        s = self.settings
        existing = None if getattr(it, "ignore_existing", False) else self.find_existing(t)
        if existing:
            it.status, it.progress, it.file, it.message = "Skipped", 1, existing, "Already in your download folder"
            it.size, it.quality = os.path.getsize(existing), describe(existing)
            return

        def progress(frac, msg, **kw):
            if frac is not None:
                it.progress = frac
            it.message = msg
            for k, v in kw.items():
                setattr(it, k, v)

        def cancelled():
            return job.cancelled or it.cancelled

        errors = []
        got = None
        # 1) Soulseek
        if s["use_soulseek"] and s["slsk_username"]:
            if not self.slsk.connected:
                self.slsk.connect(wait=False)
            if self.slsk.connected:
                got, errors = self._from_soulseek(it, t, progress, cancelled)
                if got and got.lower().endswith(".flac") and s["flac_to_mp3"] \
                        and s["quality_pref"] not in ("flac_first", "flac_only"):
                    got = self._flac_to_mp3(it, got)
        if not got and not cancelled() and (s["use_youtube"] or s["use_frostwire"]):
            # hand over to the YouTube slots
            it.errors = errors
            it.status, it.message, it.source, it.quality, it.size, it.speed, it.eta = (
                "Waiting", "Waiting for a YouTube slot...", "YouTube", "", 0, 0, None)
            self.yt_pool.submit(self._process, it, self._youtube_stage)
            return
        self._finish(it, got, errors)

    def _flac_to_mp3(self, it, flac):
        """FLAC from Soulseek -> MP3 at the chosen bitrate (tags kept). The FLAC isn't kept."""
        import subprocess
        kbps = int(self.settings["flac_mp3_kbps"] or 320)
        ff = os.path.join(self.settings.ffmpeg_dir() or "", "ffmpeg.exe" if os.name == "nt" else "ffmpeg")
        if not os.path.exists(ff):
            ff = "ffmpeg"
        out = os.path.splitext(flac)[0] + ".mp3"
        it.message = f"Converting FLAC to MP3 {kbps}..."
        r = subprocess.run([ff, "-y", "-v", "error", "-i", flac, "-map", "0:a", "-c:a", "libmp3lame", "-b:a", f"{kbps}k",
                            "-map_metadata", "0", "-id3v2_version", "3", out], capture_output=True, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        if r.returncode != 0 or not os.path.exists(out):
            self.log(f"FLAC to MP3 failed for {it.track.label}, keeping the FLAC: {r.stderr.decode(errors='replace')[:200]}")
            return flac
        os.remove(flac)
        src = (it.quality or "FLAC").replace("-bit/", "/").replace("kHz", "")   # FLAC 16-bit/44.1kHz -> FLAC 16/44.1
        it.quality = f"MP3 {kbps} ← {src}"
        return out

    def _youtube_stage(self, it: Item):
        job, t, s = it.job, it.track, self.settings
        errors, got = list(it.errors), None

        def progress(frac, msg, **kw):
            if frac is not None:
                it.progress = frac
            it.message = msg
            for k, v in kw.items():
                setattr(it, k, v)

        def cancelled():
            return job.cancelled or it.cancelled
        # 2) YouTube via yt-dlp + aria2c, 3) FrostWire telluride
        url = None
        if not got and not cancelled() and (s["use_youtube"] or s["use_frostwire"]):
            try:
                it.status, it.message, it.source = "Searching", "Searching YouTube...", "YouTube"
                try:
                    url = youtube.find_video(s, t)
                except Exception as ex:
                    if not fastdns.is_network_error(ex) or not self._wait_for_internet(it, cancelled):
                        raise
                    it.status, it.message = "Searching", "Searching YouTube..."
                    url = youtube.find_video(s, t)
                if url and not t.youtube_url:
                    t.youtube_url = url          # also gives us a cover to fall back on
                if not url:
                    errors.append("YouTube: not found")
            except Exception as ex:
                errors.append(f"YouTube search: {ex}")
        if url and not got and not cancelled() and s["use_youtube"]:
            it.quality, it.size = "", 0
            try:
                it.status, it.source = "Downloading", "YouTube" + (" + aria2c" if s.aria2c() else "")
                try:
                    got = check_length(youtube.ytdlp_download(s, url, progress, cancelled, lambda: self.is_paused(it)), t)
                except Exception as ex:
                    if not fastdns.is_network_error(ex) or not self._wait_for_internet(it, cancelled):
                        raise
                    it.status, it.message = "Downloading", "Retrying..."
                    got = check_length(youtube.ytdlp_download(s, url, progress, cancelled, lambda: self.is_paused(it)), t)
            except Exception as ex:
                errors.append(f"YouTube: {ex}")
                self.log(f"YouTube failed for {t.label}: {ex}")
        if url and not got and not cancelled() and s["use_frostwire"]:
            try:
                it.status, it.source = "Downloading", "FrostWire"
                got = check_length(youtube.telluride_download(s, url, progress, cancelled), t)
            except Exception as ex:
                errors.append(f"FrostWire: {ex}")
                self.log(f"FrostWire failed for {t.label}: {ex}")
        self._finish(it, got, errors)

    def _finish(self, it, got, errors):
        job, t, s = it.job, it.track, self.settings

        def cancelled():
            return job.cancelled or it.cancelled
        if cancelled():
            if got and os.path.exists(got):          # finished just as it was skipped: throw it away
                try:
                    os.remove(got)
                except OSError:
                    pass
            it.status, it.message, it.speed, it.eta = "Cancelled", "Skipped by you", 0, None
            return
        if not got:
            it.status, it.progress, it.message = "Failed", 0, "; ".join(errors) or "No source enabled"
            self.log(f"FAILED: {t.label} ({it.message})")
            return
        final = self.library_path(t, got, numbered=job.kind == "album")
        # Finish the file (tags + cover) BEFORE it enters the library: MusicBee watches the folder
        # and a file it reads while it's being rewritten shows up blank / with a red "!".
        try:
            tag(got, t, overwrite=it.source != "Soulseek")
        except Exception as ex:
            self.log(f"Tagging failed for {t.label}: {ex}")
        try:
            if art.add_cover(got, t, s.ffmpeg_dir()):
                it.message = ""
        except Exception as ex:
            self.log(f"No album art for {t.label}: {ex}")
        self._extras(got, t, it)
        os.makedirs(os.path.dirname(final), exist_ok=True)
        if os.path.exists(final):    # the same song downloaded again: swap the new file in
            shutil.move(got, final + ".new")
            os.replace(final + ".new", final)
        else:
            shutil.move(got, final)  # same drive: an instant rename
        tmpdir = os.path.dirname(got)
        if os.path.basename(tmpdir).startswith("md98_") and "incomplete" not in tmpdir:
            shutil.rmtree(tmpdir, ignore_errors=True)
        it.size = os.path.getsize(final)
        it.quality = describe(final) or it.quality
        it.status, it.progress, it.file, it.message, it.speed, it.eta = "Done", 1, final, "", 0, None
        self._lib_time = 0          # rescan the folder next time
        self.log(f"Saved {final}")

    def _extras(self, path, t, it=None):
        """Volume levelling + lyrics for one file (each optional in Settings; failures only logged)."""
        s = self.settings
        try:
            art.shrink(path)                    # huge covers crash Rockbox on small iPods
        except Exception as ex:
            self.log(f"Couldn't shrink the cover of {t.label}: {ex}")
        if s["replaygain"]:
            try:
                if it:
                    it.message = "Measuring loudness..."
                extras.write_gain(path, *extras.loudness(path, s.ffmpeg_dir()))
            except Exception as ex:
                self.log(f"No volume levelling for {t.label}: {ex}")
        if s["lyrics"]:
            try:
                if it:
                    it.message = "Looking for lyrics..."
                text = extras.fetch_lyrics(t.artist, t.title, t.album, t.duration)
                if text:
                    extras.write_lyrics(path, text)
            except Exception as ex:
                self.log(f"No lyrics for {t.label}: {ex}")

    # ------------------------------------------------------------------ tools (one at a time)
    def _run_tool(self, name, fn):
        if self.tool["running"]:
            return False
        self.tool = {"name": name, "done": 0, "total": 0, "running": True, "cancel": False, "result": None}

        def go():
            try:
                self.tool["result"] = fn()
            except Exception as ex:
                self.tool["result"] = {"error": str(ex)}
                self.log(f"{name} failed: {ex}")
            self.tool["running"] = False
        threading.Thread(target=go, daemon=True).start()
        return True

    def _album_for(self, artist, title, length):
        """(album, year) for a song from Deezer, matching artist and length; ("", "") if unsure."""
        from .resolver import deezer_api
        if not (artist and title):
            return "", ""
        norm = lambda x: re.sub(r"[^\w]+", " ", x.casefold()).strip()
        try:
            hits = deezer_api("/search", q=f'artist:"{artist}" track:"{title}"', limit=10).get("data") or []
            if not hits:
                hits = deezer_api("/search", q=f"{artist} {title}", limit=10).get("data") or []
        except Exception:
            return "", ""
        for h in hits:
            if norm(artist) not in norm(h.get("artist", {}).get("name", "")) and \
                    norm(h.get("artist", {}).get("name", "")) not in norm(artist):
                continue
            if length and h.get("duration") and abs(h["duration"] - length) > 5:
                continue
            album = (h.get("album") or {}).get("title", "")
            if album:
                return album, ""
        return "", ""

    def fix_library(self):
        """Add volume levelling and lyrics to songs already in the library that miss them, fill in
        missing album names, and make oversized covers small (they crash Rockbox on iPods)."""
        def run():
            from .resolver import Track
            import mutagen
            files = [os.path.join(d, f) for d, _, fs in os.walk(self.settings["output_dir"]) for f in fs
                     if f.lower().endswith(extras.AUDIO_EXT)]
            self.tool["total"] = len(files)
            added = albums = covers = 0
            for n, p in enumerate(files, 1):
                if self.tool["cancel"]:
                    break
                self.tool["done"] = n
                try:
                    if art.shrink(p):
                        covers += 1
                except Exception:
                    pass
                try:
                    f = mutagen.File(p, easy=True)
                    tags = (f.tags or {}) if f else {}
                    if f is not None and not (tags.get("album") or [""])[0].strip():
                        artist = (tags.get("artist") or [""])[0]
                        title = (tags.get("title") or [os.path.splitext(os.path.basename(p))[0]])[0]
                        album = self._album_for(artist.split(",")[0].strip(), title, f.info.length)[0] or title
                        if f.tags is None:
                            f.add_tags()
                        f.tags["album"] = album
                        f.save()
                        albums += 1
                except Exception as ex:
                    self.log(f"Couldn't fill in the album of {p}: {ex}")
                need_gain = self.settings["replaygain"] and not extras.has_gain(p)
                need_lyr = self.settings["lyrics"] and not extras.has_lyrics(p)
                if not (need_gain or need_lyr):
                    continue
                try:
                    f = mutagen.File(p, easy=True)
                    g = (lambda k: ((f.tags or {}).get(k) or [""])[0]) if f else (lambda k: "")
                    t = Track(g("artist"), g("title") or os.path.splitext(os.path.basename(p))[0], g("album"),
                              f.info.length if f else 0)
                except Exception:
                    continue
                s = self.settings
                old = (s.data.get("replaygain"), s.data.get("lyrics"))
                s.data["replaygain"], s.data["lyrics"] = need_gain, need_lyr
                try:
                    self._extras(p, t)
                finally:
                    s.data["replaygain"], s.data["lyrics"] = old
                added += 1
            self.log(f"Library: added levelling/lyrics to {added} song(s), album names to {albums}, "
                     f"made {covers} cover(s) smaller.")
            self._lib_time = 0
            return {"updated": added, "albums": albums, "covers": covers}
        return self._run_tool("Updating library", run)

    def duplicates(self):
        def run():
            groups = extras.find_duplicates(self.settings["output_dir"])
            out = [[{"path": p, "size": os.path.getsize(p), "quality": describe(p),
                     "rel": os.path.relpath(p, self.settings["output_dir"])} for p in g] for g in groups]
            self.log(f"Duplicate finder: {len(out)} song(s) found more than once.")
            return {"groups": out}
        return self._run_tool("Finding duplicates", run)

    def recycle(self, path):
        root = os.path.normcase(os.path.abspath(self.settings["output_dir"]))
        if not ipod.is_within(path, root) or os.path.realpath(path) == os.path.realpath(root):
            raise ValueError("not in the library")
        extras.recycle(path)
        self._lib_time = 0
        self.log(f"Moved to the Recycle Bin: {path}")
        return True

    def ipod_drives(self):
        return ipod.find_rockbox()

    def _drive(self, drive=None):
        drives = ipod.find_rockbox()
        drive = drive or (drives[0] if drives else None)
        if not drive:
            raise RuntimeError("No Rockbox iPod found. Plug it in (disk mode) and try again.")
        return ipod.validate_drive(drive, self.settings["output_dir"])

    def _refresh_playlists(self, drive=None):
        """Read play counts from the iPod (if plugged in) and rebuild the smart playlists."""
        s = self.settings
        if drive:
            try:
                n = libtools.import_plays(drive, PLAYS_FILE)
                if n:
                    self.log(f"iPod: read {n} new play(s).")
            except Exception as ex:
                self.log(f"Couldn't read play counts from the iPod: {ex}")
        if s["smart_playlists"]:
            counts = libtools.smart_playlists(s["output_dir"], PLAYS_FILE, off=s["smart_off"] or [])
            self.log("Smart playlists: " + ", ".join(f"{k} ({v})" for k, v in counts.items()))

    def smart_preview(self):
        """Every smart playlist that can be made now, its songs, and whether it's switched on."""
        lists = libtools.smart_playlists(self.settings["output_dir"], PLAYS_FILE, write=False)
        off = self.settings["smart_off"] or []
        root = self.settings["output_dir"]
        return [{"name": k, "on": k not in off, "count": len(v),
                 "songs": [os.path.splitext(os.path.relpath(p, root))[0].replace("\\", " / ") for p in v[:300]]}
                for k, v in lists.items()]

    def ipod_plan(self, drive=None):
        drive = self._drive(drive)
        self._refresh_playlists(drive)
        p = ipod.plan(self.settings["output_dir"], os.path.join(self.settings["output_dir"], "Playlists"), drive)
        p["drive"] = drive
        return p

    def ipod_sync(self, drive=None, playlists=None, loose=True, drop=()):
        drive = self._drive(drive)
        s = self.settings

        def run():
            self.tool.update(started=time.time(), bytes=0, bytes_total=0, current="")

            def prog(**k):
                self.tool.update(k)
            c, k, d = ipod.sync(s["output_dir"], os.path.join(s["output_dir"], "Playlists"), drive, self.log, prog,
                                delete_extra=s["ipod_delete_extra"], cancelled=lambda: self.tool["cancel"],
                                only_playlists=playlists, loose=loose, drop_playlists=drop or ())
            self.log(f"iPod sync done ({drive}): {c} copied, {k} already there" + (f", {d} removed." if d else "."))
            return {"copied": c, "kept": k, "deleted": d, "drive": drive, "cancelled": self.tool["cancel"],
                    "seconds": round(time.time() - self.tool["started"]), "bytes": self.tool.get("bytes", 0)}
        return self._run_tool(f"Syncing iPod {drive}", run)

    def ipod_eject(self, drive=None):
        if self.tool["running"] and "iPod" in self.tool.get("name", ""):
            return {"ok": False, "msg": "Wait for the sync to finish (or cancel it) first."}
        ok, msg = ipod.eject(self._drive(drive))
        self.log(msg)
        return {"ok": ok, "msg": msg}

    def bad_files(self):
        """Look for cut-off, silent and fake-high-bitrate songs."""
        def run():
            files = [os.path.join(d, f) for d, ds, fs in os.walk(self.settings["output_dir"]) for f in fs
                     if f.lower().endswith((".mp3", ".flac", ".m4a"))]
            self.tool["total"] = len(files)
            bad = []
            for n, p in enumerate(files, 1):
                if self.tool["cancel"]:
                    break
                self.tool["done"] = n
                try:
                    probs = libtools.check_file(p, self.settings.ffmpeg_dir(), (self.library.get(p) or {}).get("duration", 0))
                except Exception as ex:
                    probs = [f"check failed: {ex}"]
                if probs:
                    bad.append({"path": p, "rel": os.path.relpath(p, self.settings["output_dir"]),
                                "problems": probs, "quality": describe(p), "size": os.path.getsize(p)})
            self.log(f"Bad file check: {len(bad)} of {len(files)} song(s) have a problem.")
            return {"bad": bad, "checked": len(files)}
        return self._run_tool("Checking songs", run)

    def redownload(self, paths):
        """Replace the given songs with fresh copies from Soulseek (same place in the library and playlists)."""
        return self.start_upgrade("mp3", files=[p for p in paths if p.lower().endswith(".mp3")],
                                  name="Re-download bad songs") or 0

    def discover(self):
        return self._run_tool("Finding new music",
                              lambda: libtools.discover(self.settings["output_dir"], PLAYS_FILE, DISCOVER_FILE))

    def discover_cached(self):
        return libtools._load(DISCOVER_FILE, {"artists": []})

    def download_songs(self, name, songs):
        from .resolver import Track
        tracks = [Track(x["artist"], x["title"], x.get("album", ""), x.get("duration", 0), number=n, artists=[x["artist"]])
                  for n, x in enumerate(songs, 1)]
        return self.add_tracks(name, tracks)

    def _auto_sync_loop(self):
        while True:
            time.sleep(60)
            s = self.settings
            now = time.time()
            try:
                # wishlist: songs that came from YouTube get another Soulseek try every few days
                days = float(s["wishlist_days"] or 0)
                if not s["last_wishlist"]:
                    s.update({"last_wishlist": now})      # first run: start counting from today
                if days > 0 and now - float(s["last_wishlist"] or 0) >= days * 86400:
                    s.update({"last_wishlist": now})
                    n = self.start_upgrade("mp3", name="Wishlist: real copies of YouTube songs") or 0
                    self.log(f"Wishlist: trying Soulseek again for {n} song(s) that came from YouTube.")
                # artist follow: new releases once a day
                if s["follow_enabled"] and now - float(s["last_follow"] or 0) >= 86400:
                    s.update({"last_follow": now})
                    names = [a for a in re.split(r"[\n,]", s["follow_artists"] or "") if a.strip()]
                    for url, label in libtools.new_releases(names, FOLLOW_FILE):
                        self.log(f"New release: {label}")
                        self.add(url)
            except Exception as ex:
                self.log(f"Background check failed: {ex}")
            h = self.settings["auto_sync_hours"]
            try:
                h = float(h or 0)
            except ValueError:
                h = 0
            if h > 0 and time.time() - float(self.settings["last_auto_sync"] or 0) >= h * 3600:
                self.settings.update({"last_auto_sync": time.time()})
                self.log(f"Auto-sync (every {h:g} h):")
                self.sync_all()

    def _presearch_loop(self):
        """Search Soulseek for songs still waiting in line, so they can start downloading the moment
        a slot frees up. At most 2 searches at a time and one new search every 3 s, so the server
        doesn't throttle the account."""
        busy = []
        while True:
            time.sleep(3)
            try:
                busy = [th for th in busy if th.is_alive()]
                s = self.settings
                if len(busy) >= 2 or not (s["use_soulseek"] and s["slsk_username"] and self.slsk.connected):
                    continue
                ahead = max(2, min(MAX_PARALLEL, s["parallel_downloads"]))    # how far ahead to look
                waiting = [i for j in self.jobs if j.started and not j.cancelled for i in j.items
                           if i.status == "Queued" and not i.cancelled and i.job.kind != "upgrade"][:ahead]
                todo = next((i for i in waiting if i.pre is None), None)
                if not todo:
                    continue
                todo.pre = False                    # claimed
                todo.message = "Searching Soulseek ahead..."

                def run(it=todo):
                    try:
                        q, res = self.slsk.search(it.track)
                        if it.status == "Queued":
                            it.pre = (q, res, time.time())
                            it.message = "Found on Soulseek, waiting for a slot" if res else "Waiting..."
                    except Exception:
                        it.pre = None
                th = threading.Thread(target=run, daemon=True)
                th.start()
                busy.append(th)
            except Exception:
                pass

    def _wait_for_internet(self, it, cancelled, limit=600):
        """The connection dropped: wait (up to 10 min) instead of failing every song at once.
        If the internet is actually fine (just a slow server), retry straight away."""
        if fastdns.online():
            it.message = "Retrying..."
            return True
        it.status, it.message = "Waiting", "No internet connection, waiting..."
        if not self._net_warned:
            self._net_warned = True
            self.log("Can't reach the internet. Songs will wait for it to come back.")
        end = time.time() + limit
        while time.time() < end and not cancelled():
            if fastdns.online():
                self._net_warned = False
                return True
            time.sleep(10)
        return False

    def _from_soulseek(self, it, t, progress, cancelled, want=None):
        """Search Soulseek and try the best users in turn. Returns (local file or None, errors)."""
        s = self.settings
        errors, got = [], None
        try:
            it.status, it.message, it.source = "Searching", "Searching Soulseek...", "Soulseek"
            pre, it.pre = it.pre, None
            if pre and time.time() - pre[2] < 600:
                q, results = pre[0], pre[1]          # searched ahead of time while others downloaded
            else:
                q, results = self.slsk.search(t)
            cands = self.slsk.rank(t, results)
            if want == "flac":
                cands = [c for c in cands if c[3] == "flac"]
            elif want == "mp3":
                cands = [c for c in cands if c[3] == "mp3" and _kbps(c[5]) >= 310]
            self.log(f"Soulseek '{q}': {sum(len(r.shared_items) for r in results)} files, {len(cands)} good matches"
                     + {"flac": " in FLAC.", "mp3": " as 320 kbps MP3."}.get(want, "."))
            tried, no_start = set(), 0
            for score, user, path, ext, size, quality in cands:
                if cancelled():
                    break
                if user in tried:            # one attempt per user
                    continue
                if len(tried) >= s["slsk_max_users"]:
                    break
                tried.add(user)
                try:
                    it.status, it.quality, it.size = "Downloading", quality, size
                    others_left = any(c[1] not in tried for c in cands) and len(tried) < s["slsk_max_users"]
                    got = self.slsk.download(user, path, size, progress, cancelled, may_switch=others_left,
                                            paused=lambda: self.is_paused(it))
                    self.log(f"Soulseek: got {path.rsplit(chr(92), 1)[-1]} from {user}.")
                    break
                except Exception as ex:
                    self.log(f"Soulseek: {user} failed ({ex}), trying next.")
                    if "didn't start" in str(ex):
                        no_start += 1
                        if no_start >= s["slsk_max_queued"]:
                            self.log(f"Soulseek: {no_start} users kept {t.label} queued, moving on.")
                            break
            if not got:
                errors.append("Soulseek: no source worked" if cands else "Soulseek: not found")
        except Exception as ex:
            errors.append(f"Soulseek: {ex}")
            self.log(f"Soulseek error for {t.label}: {ex}")
        return got, errors

    def library_path(self, t, got, numbered):
        """<library>/<Artist>/<Album or Singles>/<NN - >Title.ext. Album comes from the link,
        else from the downloaded file's own tags (Soulseek files usually have them)."""
        album = t.album
        if not album:
            try:
                import mutagen
                f = mutagen.File(got, easy=True)
                album = ((f.tags or {}).get("album") or [""])[0] if f else ""
            except Exception:
                album = ""
            if album:
                t.album = album
        artist = t.artists[0] if t.artists else (t.artist.split(",")[0].strip() or "Unknown Artist")
        name = f"{t.number:02d} - {safe(t.title)}" if numbered and t.number else safe(t.title)
        ext = os.path.splitext(got)[1].lower()
        path = os.path.join(self.settings["output_dir"], safe(artist), safe(album or "Singles"), name + ext)
        if os.path.exists(path) and self._same_song(got, path):
            return path                      # the same song again: replace it, don't add "Title (2)"
        n = 2
        while os.path.exists(path):          # different song, same name: keep both
            path = os.path.join(os.path.dirname(path), f"{name} ({n}){ext}")
            n += 1
        return path

    @staticmethod
    def _same_song(a, b):
        try:
            import mutagen
            la, lb = mutagen.File(a).info.length, mutagen.File(b).info.length
            return abs(la - lb) <= 3
        except Exception:
            return False

    # ------------------------------------------------------------------ already downloaded?
    def _library(self):
        """Word sets for every audio file under the download folder (cached for 30 s)."""
        now = time.time()
        if now - self._lib_time < 30:
            return self._lib
        lib = []
        root = self.settings["output_dir"]
        for dirpath, dirs, files in os.walk(root):
            dirs[:] = [d for d in dirs if not d.startswith(".")]      # skip .incomplete
            for f in files:
                if f.lower().endswith(AUDIO_EXT):
                    full = os.path.join(dirpath, f)
                    rel = os.path.relpath(full, root)
                    lib.append((set(words(os.path.splitext(f)[0])), set(words(rel)), full))
        self._lib, self._lib_time = lib, now
        return lib

    def find_existing(self, t):
        """A file already in the download folder that is this song (title words in the file name,
        artist in the file or folder name). None when the song is new."""
        title = re.sub(r"\s*[\(\[].*?[\)\]]", "", re.sub(r"\s+-\s+.*$", "", t.title))
        tw = set(words(title))
        aw = set(words(t.artists[0] if t.artists else t.artist.split(",")[0]))
        if not tw:
            return None
        with self._lib_lock:
            for name_w, path_w, full in self._library():
                extra = name_w - tw - aw
                if tw <= name_w and (not aw or aw & path_w) and len(extra) <= 4 and not (extra & BAD_WORDS):
                    return full
        return None

    def shutdown(self):
        self.phone.stop()
        self.downloads.flush(close=True)
        for j in self.jobs:
            j.cancelled = True
        self.slsk.disconnect()
        self.pool.shutdown(wait=False, cancel_futures=True)
        self.yt_pool.shutdown(wait=False, cancel_futures=True)


def _kbps(quality):
    """'MP3 320k' -> 320; unknown -> 0."""
    m = re.search(r"(\d+)k", quality or "")
    return int(m.group(1)) if m else 0


def describe(path):
    """'MP3 320k' / 'FLAC 16-bit/44.1kHz' for a finished file."""
    import mutagen
    try:
        f = mutagen.File(path)
        i = f.info
        name = type(f).__name__.replace("EasyMP3", "MP3").replace("EasyMP4", "M4A")
        if hasattr(i, "bits_per_sample") and name == "FLAC":
            return f"FLAC {i.bits_per_sample}-bit/{i.sample_rate / 1000:g}kHz"
        return f"{name} {round(i.bitrate / 1000)}k" if getattr(i, "bitrate", 0) else name
    except Exception:
        return ""


def check_length(path, t):
    """Reject previews / wrong videos: file must be at least 80% of the song's length."""
    import mutagen
    if t.duration:
        try:
            got = mutagen.File(path).info.length
        except Exception:
            return path
        if got < 0.8 * t.duration:
            os.remove(path)
            raise RuntimeError(f"file is only {got:.0f}s of {t.duration:.0f}s (a preview?)")
    return path


def tag(path, t, overwrite=True):
    import mutagen
    f = mutagen.File(path, easy=True)
    if f is None:
        return
    if f.tags is None:
        f.add_tags()
    vals = {"artist": ", ".join(t.artists) if t.artists else t.artist, "title": t.title}
    if t.album:
        vals["album"] = t.album
        vals["albumartist"] = t.album_artist or (t.artists[0] if t.artists else t.artist.split(",")[0])
        vals["tracknumber"] = str(t.track_no or t.number or "") or None
        vals["discnumber"] = str(t.disc_no) if t.disc_no else None
    if t.year:
        vals["date"] = t.year
    for k, v in vals.items():
        if v and (overwrite or not f.tags.get(k)):
            f[k] = v
    if path.lower().endswith(".mp3"):
        f.save(v2_version=3)        # ID3 v2.3: read by every iPod / Rockbox / car stereo
    else:
        f.save()
