"""Phone sync: share the music library with the Music Downloader phone app over the home network.

The phone pairs once by scanning a QR code (address + a random key). After that it asks for the
catalog, downloads only new or changed songs, and reports back what it played and starred.
Nothing is shared until Phone sync is switched on, and every request needs the key.

API (all JSON unless noted, header "Authorization: Bearer <key>"):
  GET  /v1/hello              who this is (name, app version, library id)
  GET  /v1/catalog            songs, playlists, private playlists, stars and play counts
  GET  /v1/file/<id>          the song file (supports Range)
  GET  /v1/cover/<id>         album art JPEG (?size=720), 204 when the song has none
  GET  /v1/lyrics/<id>        lyrics as text, 204 when there are none
  POST /v1/report             {"plays": [{"event", "id", "ts"}], "stars": {id: ts or 0}}
  POST /v1/mix                {"action": create|rename|delete|tracks, "id", "value"}: edit a private playlist
  GET  /v1/search?q=          songs found online (Deezer), each marked "owned" when already in the library
  POST /v1/download           {"songs": [search keys], "mix": id or "", "new_mix": name or ""}
  GET  /v1/jobs               progress of downloads started from a phone
"""
import base64
import functools
import hmac
import json
import os
import secrets
import socket
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlparse

import mutagen

from .config import DATA_DIR
from .listening import _cover, atomic_json

PROTOCOL = 1
APP_VERSION = "3.0.0"
DEFAULT_PORT = 47898
STATE_FILE = Path(DATA_DIR, "phonesync.json")
MAX_EVENTS = 20000          # remembered play-event ids, so a resent report never counts twice


def _gain(meta_tags):
    """ReplayGain track gain/peak from tags, whatever the format calls them."""
    gain = peak = None
    for key, value in meta_tags:
        k = key.upper()
        text = str(value[0] if isinstance(value, list) and value else value)
        if isinstance(value, list) and value and isinstance(value[0], bytes):
            text = value[0].decode("utf-8", "replace")
        if hasattr(value, "text"):
            text = str(value.text[0])
        try:
            if k.endswith("REPLAYGAIN_TRACK_GAIN"):
                gain = float(text.lower().replace("db", "").strip())
            elif k.endswith("REPLAYGAIN_TRACK_PEAK"):
                peak = float(text.strip())
        except ValueError:
            pass
    return gain, peak


@functools.lru_cache(maxsize=16384)
def song_extras(path, modified):
    """(gain dB, peak, has lyrics) for one file; cached by modification time."""
    try:
        f = mutagen.File(path)
        tags = f.tags if f is not None and f.tags is not None else {}
        items = list(tags.items()) if hasattr(tags, "items") else []
        gain, peak = _gain(items)
        keys = [str(k).upper() for k, _ in items]
        lyrics = any(k.startswith("USLT") or k in ("LYRICS", "UNSYNCEDLYRICS", "\xa9LYR") for k in keys)
        return gain, peak, lyrics
    except Exception:
        return None, None, False


def read_lyrics(path):
    try:
        f = mutagen.File(path)
        tags = f.tags if f is not None and f.tags is not None else {}
        if hasattr(tags, "getall"):
            frames = tags.getall("USLT")
            if frames:
                return str(frames[0].text)
        for k in ("LYRICS", "UNSYNCEDLYRICS", "lyrics", "\xa9lyr"):
            if k in tags:
                v = tags[k]
                return str(v[0] if isinstance(v, list) else v)
    except Exception:
        pass
    return ""


def local_addresses():
    """IPv4 addresses the phone could reach: home network first, Tailscale (100.x) last."""
    found = set()
    try:
        for info in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET):
            found.add(info[4][0])
    except OSError:
        pass
    try:                                    # the address used for the default route
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("192.0.2.1", 9))         # no packet is sent for UDP connect
        found.add(s.getsockname()[0])
        s.close()
    except OSError:
        pass
    found = {a for a in found if not a.startswith(("127.", "169.254."))}

    def rank(a):
        return (a.startswith("100."), not a.startswith("192.168."), a)
    return sorted(found, key=rank)


class PhoneSync:
    def __init__(self, engine):
        self.engine = engine
        self.lock = threading.Lock()
        self.server = None
        self.error = ""
        self.last_seen = {}                 # device name -> time of its last request
        self.state = {"enabled": False, "port": DEFAULT_PORT, "key": "", "library_id": "", "events": []}
        try:
            saved = json.loads(STATE_FILE.read_text(encoding="utf-8"))
            if isinstance(saved, dict):
                self.state.update({k: v for k, v in saved.items() if k in self.state and isinstance(v, type(self.state[k]))})
        except (OSError, ValueError):
            pass
        changed = False
        if not self.state["key"]:
            self.state["key"] = secrets.token_urlsafe(24)
            changed = True
        if not self.state["library_id"]:
            self.state["library_id"] = secrets.token_hex(8)
            changed = True
        self._seen_events = set(self.state["events"])
        self.found = {}                     # search key -> Track, for the download request that follows
        self.jobs = []                      # downloads started from a phone
        self.pending = {}                   # item id -> private playlist id to add the song to once it's done
        threading.Thread(target=self._pending_loop, name="phone-pending", daemon=True).start()
        if changed:
            self._save()
        if self.state["enabled"]:
            self.start()

    def _save(self):
        try:
            atomic_json(STATE_FILE, self.state)
        except OSError as ex:
            self.engine.log(f"Phone sync: could not save settings ({ex}).")

    # ------------------------------------------------------------ control (called from the UI)
    def start(self):
        with self.lock:
            if self.server:
                return
            try:
                server = ThreadingHTTPServer(("0.0.0.0", self.state["port"]), _handler(self))
            except OSError as ex:
                self.error = f"Port {self.state['port']} is busy ({ex.strerror or ex})."
                self.engine.log(f"Phone sync: {self.error}")
                return
            server.daemon_threads = True
            self.server, self.error = server, ""
            threading.Thread(target=server.serve_forever, name="phone-sync", daemon=True).start()
            self.engine.log(f"Phone sync: sharing the library on port {self.state['port']}.")

    def stop(self):
        with self.lock:
            server, self.server = self.server, None
        if server:
            server.shutdown()
            server.server_close()
            self.engine.log("Phone sync: stopped.")

    def set_enabled(self, on):
        self.state["enabled"] = bool(on)
        self._save()
        (self.start if on else self.stop)()
        return self.info()

    def new_key(self):
        """Forget every paired phone: they must scan the new code."""
        self.state["key"] = secrets.token_urlsafe(24)
        self._save()
        return self.info()

    def pairing(self):
        addrs = local_addresses()
        return {"v": PROTOCOL, "name": socket.gethostname(), "port": self.state["port"],
                "hosts": addrs, "key": self.state["key"], "library": self.state["library_id"]}

    def info(self):
        pair = self.pairing()
        code = "md98:" + base64.urlsafe_b64encode(json.dumps(pair, separators=(",", ":")).encode()).decode().rstrip("=")
        qr = ""
        try:
            import segno
            qr = segno.make(code, error="m").svg_data_uri(scale=5, border=2)
        except Exception as ex:             # the text code still works without the QR picture
            self.engine.log(f"Phone sync: no QR code ({ex}).")
        now = time.time()
        return {"enabled": self.state["enabled"], "running": bool(self.server), "error": self.error,
                "port": self.state["port"], "hosts": pair["hosts"], "name": pair["name"], "code": code, "qr": qr,
                "phones": [{"name": n, "ago": int(now - t)} for n, t in sorted(self.last_seen.items(), key=lambda x: -x[1])]}

    # ------------------------------------------------------------ data (called from the server)
    def catalog(self):
        cat = self.engine.listening.catalog()
        lib = self.engine.listening
        tracks = []
        for t in cat["tracks"]:
            path = lib.paths.get(t["id"])
            if not path:
                continue
            try:
                st = path.stat()
            except OSError:
                continue
            gain, peak, lyrics = song_extras(str(path), st.st_mtime_ns)
            tracks.append({**t, "size": st.st_size, "ext": path.suffix.lower().lstrip("."),
                           "gain": gain, "peak": peak, "lyrics": lyrics})
        return {"v": PROTOCOL, "library": self.state["library_id"], "tracks": tracks,
                "playlists": [p for p in cat["playlists"] if p["tracks"]], "mixes": cat["mixes"], "time": time.time()}

    def report(self, body):
        """Plays and stars from a phone. Each play has a unique event id, so a retry is harmless."""
        lib = self.engine.listening
        plays = body.get("plays") if isinstance(body.get("plays"), list) else []
        stars = body.get("stars") if isinstance(body.get("stars"), dict) else {}
        added = 0
        with lib.lock:
            if lib.read_only:
                raise ValueError("listening.json could not be read; not changing it.")
            if not lib.paths:
                lib.lock.release()
                try:
                    lib.catalog()
                finally:
                    lib.lock.acquire()
            new_plays = lib.state["plays"].copy()
            for p in plays:
                if not isinstance(p, dict):
                    continue
                ev, key, ts = str(p.get("event", "")), p.get("id"), p.get("ts")
                if not ev or ev in self._seen_events or key not in lib.paths or not isinstance(ts, (int, float)):
                    continue
                self._seen_events.add(ev)
                self.state["events"].append(ev)
                old = new_plays.get(key, {"count": 0, "last": 0})
                new_plays[key] = {"count": old.get("count", 0) + 1, "last": max(old.get("last", 0), float(ts))}
                added += 1
            new_stars = lib.state["stars"].copy()
            for key, ts in stars.items():
                if key not in lib.paths or not isinstance(ts, (int, float)):
                    continue
                if ts > 0:
                    new_stars[key] = float(ts)
                else:
                    new_stars.pop(key, None)
            lib._save(plays=new_plays, stars=new_stars)
        self.state["events"] = self.state["events"][-MAX_EVENTS:]
        self._seen_events = set(self.state["events"])
        self._save()
        if added:
            self.engine.log(f"Phone sync: {added} play(s) from the phone.")
        return {"ok": True, "plays": added}


    # ------------------------------------------------------------ search and download from the phone
    def search(self, q):
        from .resolver import deezer_api, deezer_track
        q = (q or "").strip()[:200]
        if not q:
            return {"results": []}
        data = deezer_api("/search", q=q, limit=30).get("data") or []
        out = []
        for d in data:
            if d.get("type", "track") != "track" or not d.get("id"):
                continue
            t = deezer_track(d)
            key = f"dz{d['id']}"
            self.found[key] = t
            try:
                owned = bool(self.engine.find_existing(t))
            except Exception:
                owned = False
            out.append({"key": key, "artist": t.artist, "title": t.title, "album": t.album,
                        "duration": t.duration, "cover": (d.get("album") or {}).get("cover_medium", ""), "owned": owned})
        if len(self.found) > 5000:
            self.found = dict(list(self.found.items())[-2000:])
        return {"results": out}

    def download(self, body):
        from .engine import Job
        from .resolver import Collection
        keys = [k for k in body.get("songs") or [] if isinstance(k, str)]
        tracks = [self.found[k] for k in keys if k in self.found]
        if not tracks:
            raise ValueError("Search again: those songs are no longer known.")
        lib = self.engine.listening
        mix = str(body.get("mix") or "")
        new_mix = str(body.get("new_mix") or "").strip()
        if new_mix:
            before = {m["id"] for m in lib.state["mixes"]}
            mixes = lib.edit_mix("create", None, new_mix)
            mix = next(m["id"] for m in mixes if m["id"] not in before)
        elif mix and not any(m["id"] == mix for m in lib.state["mixes"]):
            raise ValueError("That playlist no longer exists.")
        for n, t in enumerate(tracks, 1):
            t.number = n
        name = f"From phone: {tracks[0].label}" + (f" +{len(tracks) - 1}" if len(tracks) > 1 else "")
        job = Job(f"discover:phone:{int(time.time() * 1000)}")
        self.engine.jobs.append(job)
        self.engine._load(job, Collection(name, "track", "phone", tracks))
        self.jobs.append(job)
        self.jobs = self.jobs[-30:]
        if mix:
            for it in job.items:
                self.pending[it.id] = (mix, it)
        self.engine.log(f"Phone sync: phone asked for {len(tracks)} song(s).")
        return {"ok": True, "job": job.id, "mix": mix}

    def jobs_status(self):
        out = []
        for job in reversed(self.jobs):
            out.append({"id": job.id, "name": job.name, "items": [
                {"artist": i.track.artist, "title": i.track.title, "status": i.status,
                 "progress": round(i.progress, 3), "message": i.message} for i in job.items]})
        return {"jobs": out}

    def _pending_loop(self):
        """Put finished phone downloads into the playlist the phone chose."""
        from .listening import _id
        while True:
            time.sleep(4)
            if not self.pending:
                continue
            try:
                root = Path(self.engine.settings["output_dir"]).expanduser().absolute()
                add = {}
                for item_id, (mix, it) in list(self.pending.items()):
                    if it.cancelled or it.job.cancelled or it.status == "Cancelled":
                        self.pending.pop(item_id, None)
                    elif it.status in ("Done", "Skipped") and it.file and os.path.exists(it.file):
                        try:
                            key = _id(Path(it.file).absolute().relative_to(root))
                        except ValueError:
                            self.pending.pop(item_id, None)
                            continue
                        add.setdefault(mix, []).append(key)
                        self.pending.pop(item_id, None)
                if add:
                    lib = self.engine.listening
                    lib.catalog()                   # learn the new files
                    for mix, keys in add.items():
                        m = next((m for m in lib.state["mixes"] if m["id"] == mix), None)
                        if m:
                            lib.edit_mix("tracks", mix, m["tracks"] + [k for k in keys if k in lib.paths])
            except Exception as ex:
                self.engine.log(f"Phone sync: could not add a download to its playlist ({ex}).")


def _handler(sync):
    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "MD98PhoneSync/1"

        def log_message(self, *args):       # keep the engine's stdout clean
            pass

        def _send(self, code, body=b"", ctype="application/json", extra=None):
            if isinstance(body, (dict, list)):
                body = json.dumps(body, ensure_ascii=False, separators=(",", ":")).encode()
            elif isinstance(body, str):
                body = body.encode()
            self.send_response(code)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Length", str(len(body)))
            for k, v in (extra or {}).items():
                self.send_header(k, v)
            self.end_headers()
            if self.command != "HEAD":
                self.wfile.write(body)

        def _authorized(self):
            got = self.headers.get("Authorization", "")
            ok = got.startswith("Bearer ") and hmac.compare_digest(got[7:].encode(), sync.state["key"].encode())
            if ok:
                sync.last_seen[self.headers.get("X-Device", "Phone")[:60]] = time.time()
            return ok

        def _path(self, key):
            try:
                return sync.engine.listening.path(key)
            except ValueError:
                sync.engine.listening.catalog()            # songs added since the last scan
                return sync.engine.listening.path(key)

        def do_GET(self):
            try:
                url = urlparse(self.path)
                parts = url.path.strip("/").split("/")
                if not self._authorized():
                    return self._send(401, {"error": "Pair this phone again: the key is wrong."})
                if parts == ["v1", "hello"]:
                    return self._send(200, {"v": PROTOCOL, "app": "Music Downloader 98", "version": APP_VERSION,
                                            "name": socket.gethostname(), "library": sync.state["library_id"]})
                if parts == ["v1", "catalog"]:
                    return self._send(200, sync.catalog())
                if parts == ["v1", "search"]:
                    return self._send(200, sync.search((parse_qs(url.query).get("q") or [""])[0]))
                if parts == ["v1", "jobs"]:
                    return self._send(200, sync.jobs_status())
                if len(parts) == 3 and parts[0] == "v1" and parts[1] in ("file", "cover", "lyrics"):
                    try:
                        path = self._path(parts[2])
                    except ValueError:
                        return self._send(404, {"error": "Song not found"})
                    if parts[1] == "file":
                        return self._file(path)
                    if parts[1] == "cover":
                        size = int((parse_qs(url.query).get("size") or ["720"])[0])
                        uri = _cover(path, path.stat().st_mtime_ns, max(64, min(size, 1200)))
                        if not uri:
                            return self._send(204)
                        return self._send(200, base64.b64decode(uri.split(",", 1)[1]), "image/jpeg")
                    text = read_lyrics(str(path))
                    return self._send(200, text, "text/plain; charset=utf-8") if text else self._send(204)
                return self._send(404, {"error": "Unknown request"})
            except (BrokenPipeError, ConnectionResetError):
                pass
            except Exception as ex:
                try:
                    self._send(500, {"error": str(ex)})
                except OSError:
                    pass

        do_HEAD = do_GET

        def do_POST(self):
            try:
                if not self._authorized():
                    return self._send(401, {"error": "Pair this phone again: the key is wrong."})
                route = urlparse(self.path).path.rstrip("/")
                n = int(self.headers.get("Content-Length") or 0)
                if n > 8 * 1024 * 1024:
                    return self._send(413, {"error": "Report too large"})
                body = json.loads(self.rfile.read(n) or b"{}")
                body = body if isinstance(body, dict) else {}
                if route == "/v1/report":
                    return self._send(200, sync.report(body))
                if route == "/v1/download":
                    return self._send(200, sync.download(body))
                if route == "/v1/mix":
                    lib = sync.engine.listening
                    if not lib.paths:
                        lib.catalog()
                    mixes = lib.edit_mix(str(body.get("action")), body.get("id"), body.get("value"))
                    return self._send(200, {"mixes": mixes})
                return self._send(404, {"error": "Unknown request"})
            except (BrokenPipeError, ConnectionResetError):
                pass
            except Exception as ex:
                try:
                    self._send(400, {"error": str(ex)})
                except OSError:
                    pass

        def _file(self, path):
            size = path.stat().st_size
            start, end = 0, size - 1
            rng = self.headers.get("Range", "")
            code = 200
            if rng.startswith("bytes="):
                a, _, b = rng[6:].split(",")[0].partition("-")
                try:
                    if a:
                        start = int(a)
                        end = int(b) if b else size - 1
                    elif b:
                        start = max(0, size - int(b))
                    end = min(end, size - 1)
                    if start > end:
                        raise ValueError
                    code = 206
                except ValueError:
                    return self._send(416, b"", "text/plain", {"Content-Range": f"bytes */{size}"})
            types = {".mp3": "audio/mpeg", ".flac": "audio/flac", ".m4a": "audio/mp4", ".ogg": "audio/ogg",
                     ".opus": "audio/ogg", ".wav": "audio/wav"}
            self.send_response(code)
            self.send_header("Content-Type", types.get(path.suffix.lower(), "application/octet-stream"))
            self.send_header("Content-Length", str(end - start + 1))
            self.send_header("Accept-Ranges", "bytes")
            if code == 206:
                self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
            self.end_headers()
            if self.command == "HEAD":
                return
            with open(path, "rb") as f:
                f.seek(start)
                left = end - start + 1
                while left > 0:
                    chunk = f.read(min(1 << 20, left))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    left -= len(chunk)
    return Handler
