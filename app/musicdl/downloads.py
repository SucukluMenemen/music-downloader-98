"""Restart-safe snapshots of Downloads, separate from sync history and the music files."""
import json
import os
from pathlib import Path
import threading

from .config import DATA_DIR, PORTABLE_DIR
from .ipod import is_within
from .listening import AUDIO, LISTS, atomic_json, local_files, path_key, playlist_entries, playlist_lookup
from .resolver import Track


def _path(value, reading=False):
    if not value or not PORTABLE_DIR:
        return value
    full = os.path.abspath(os.path.join(DATA_DIR, value)) if reading else value
    if not is_within(full, os.path.join(DATA_DIR, "Music")):
        return ""
    return full if reading else os.path.relpath(full, DATA_DIR).replace(os.sep, "/")


def snapshot(job):
    return dict(url=job.url, name=job.name, kind=job.kind, source=job.source, folder=_path(job.folder),
                error=job.error, cancelled=job.cancelled, report=job.report, legacy=job.legacy, originalTotal=job.original_total,
                items=[dict(track=vars(i.track).copy(), status=i.status, file=_path(i.file),
                            size=i.size, quality=i.quality, source=i.source,
                            message=i.message if i.status in ("Failed", "Cancelled") else "")
                       for i in job.items])


def restore(row):
    from .engine import Engine, Job, Item
    job = Job(row["url"])
    job.restored = job.ready = job.started = True
    job.name, job.kind, job.source = row["name"], row["kind"], row["source"]
    job.folder = _path(row["folder"], True)
    job.error, job.report, job.cancelled = row["error"], row["report"], row["cancelled"]
    job.legacy = row["legacy"]
    job.original_total = row.get("originalTotal", 0)
    for entry in row["items"]:
        item = Item(job, Track(**entry["track"]))
        item.status, item.message = entry["status"], entry["message"]
        item.file = _path(entry["file"], True)
        item.size, item.quality, item.source = entry["size"], entry["quality"], entry["source"]
        if item.status == "Missing" and item.file and os.path.isfile(item.file):
            item.status, item.message = "Done", ""
        if item.status in ("Done", "Skipped"):
            item.progress = 1
            if not item.file or not os.path.isfile(item.file):
                item.status, item.message, item.progress = "Missing", "File moved or unavailable", 0
        elif item.status not in Engine.TERMINAL:
            item.status = "Cancelled" if job.cancelled else "Interrupted"
            item.message = "Stopped when you quit" if not job.cancelled else ""
        job.items.append(item)
    interrupted = sum(i.status == "Interrupted" for i in job.items)
    if interrupted:
        job.report = f"{interrupted} unfinished · ready to resume" if job.kind != "upgrade" else "Upgrade interrupted"
    elif not job.items and not job.error and not job.legacy:
        job.report = "Stopped" if job.cancelled else "Interrupted while reading link"
    elif any(i.status == "Missing" for i in job.items):
        job.report = "Some files are unavailable"
    elif job.report.startswith(("Checking files", "Check: retrying", "Some files are unavailable")):
        job.report = ""
    return job


def recover_history(engine):
    """First run of the new version. Only claim tracks we can actually match on disk."""
    from .engine import Job, Item
    if not engine.history:
        return []
    root = Path(engine.settings["output_dir"]).expanduser().absolute()
    files, playlists = {}, {}
    for path, stat, meta in local_files(root, engine.library):
        if path.suffix.lower() in LISTS:
            playlists[path_key(path)] = path
        elif path.suffix.lower() in AUDIO:
            files[path_key(path)] = (path, stat.st_size, meta)
    lookup = playlist_lookup(files)
    jobs = []
    for h in reversed(engine.history):
        job = Job(h["url"])
        job.legacy = job.restored = job.ready = job.started = True
        job.original_total = h["total"]
        job.name, job.kind, job.source, job.folder = h["name"], h["kind"], h["source"], str(root)
        playlist = playlists.get(path_key(h.get("playlist") or ""))
        rows = playlist_entries(playlist, lookup)[0] if playlist else []
        if not rows and job.kind == "track":
            matches = [r for r in files.values() if job.url in (r[2].get("uri"), r[2].get("youtube_url"))]
            if len(matches) == 1:
                rows = matches
        for n, (path, size, meta) in enumerate(rows, 1):
            track = Track(meta.get("artist", ""), meta.get("title") or path.stem, meta.get("album", ""),
                          meta.get("duration", 0), number=n)
            item = Item(job, track)
            item.status, item.file, item.size, item.progress = "Done", str(path), size, 1
            item.quality, item.source = meta.get("quality", ""), meta.get("source", "")
            job.items.append(item)
        job.report = f"From history · {len(rows)} of {h['total']} on disk" if rows else f"From history · {h['ok']} of {h['total']} saved"
        jobs.append(job)
    return jobs


class DownloadJournal:
    """Coalesce bursts of finished tracks. On quit, flush before workers are cancelled."""
    def __init__(self, engine):
        self.engine = engine
        self.path = Path(DATA_DIR, "downloads.json")
        self.lock = threading.Lock()
        self.timer = None
        self.closed = False
        self.revision = 0
        self.warning = ""
        try:
            if self.path.exists():
                data = json.loads(self.path.read_text(encoding="utf-8"))
                if data["version"] != 1:
                    raise ValueError("Unsupported Downloads format")
                engine.jobs = [restore(row) for row in data["jobs"]]
            else:
                engine.jobs = recover_history(engine)
        except Exception as ex:
            self.warning = "Cannot restore Downloads. The saved file was preserved. Check Log."
            self.closed = True
            engine.log(f"Downloads: {ex}")

    def changed(self, immediate=False):
        with self.lock:
            self.revision += 1
            if self.closed:
                return
            if immediate:
                self._save()
            elif self.timer is None:
                self.timer = threading.Timer(0.7, self.flush)
                self.timer.daemon = True
                self.timer.start()

    def _save(self):
        try:
            atomic_json(self.path, {"version": 1, "jobs": [snapshot(j) for j in self.engine.jobs[:]]})
            self.warning = ""
        except (OSError, ValueError, TypeError) as ex:
            self.warning = "Could not save Downloads. Check free space and permissions."
            self.engine.log(f"Downloads: {ex}")

    def flush(self, close=False):
        with self.lock:
            if self.closed:
                return
            if self.timer:
                self.timer.cancel()
                self.timer = None
            self._save()
            self.closed = close
