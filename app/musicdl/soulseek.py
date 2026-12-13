"""Soulseek backend built on aioslsk, running its own asyncio loop in a background thread."""
import asyncio
import math
import os
import re
import tempfile
import threading
import time
import unicodedata

from aioslsk.client import SoulSeekClient
from aioslsk.events import KickedEvent, SessionDestroyedEvent, SessionInitializedEvent
from aioslsk.settings import Settings as SlskSettings, CredentialsSettings, SharedDirectorySettingEntry
from aioslsk.transfer.state import TransferState

# ---------------------------------------------------------------- connection cap
# One Soulseek search makes hundreds of other users connect to us (or ask us to connect to them) to
# hand over their results: 1500-2500 connections at once were measured. A home router's connection
# table fills up and the rest of the PC loses the internet. Search-result connections ('P') beyond
# this cap are dropped; file transfers ('F') are never limited.
from aioslsk.network import network as _net
from aioslsk.network.connection import CloseReason as _Close

MAX_PEER_CONNECTIONS = [60]           # set from Settings (slsk_max_connections)
# Not only how many are open matters: a router keeps every connection in its table for minutes after
# it closed. 15-50 new connections a second (measured) filled it and cut off every device on the
# network. New non-transfer connections are paced to this many per second.
NEW_PER_SECOND = [4.0]                 # set from Settings (slsk_new_per_second)
_bucket = {"tokens": 4.0, "t": 0.0}


async def _pace(deadline):
    """Wait for a token; False if none came before the deadline."""
    while True:
        now = time.monotonic()
        rate = NEW_PER_SECOND[0]
        _bucket["tokens"] = min(rate * 2, _bucket["tokens"] + (now - _bucket["t"]) * rate)
        _bucket["t"] = now
        if _bucket["tokens"] >= 1:
            _bucket["tokens"] -= 1
            return True
        if now > deadline:
            return False
        await asyncio.sleep(1 / rate)


def _peer_count(net):
    return sum(1 for c in net.peer_connections if c.connection_type == "P")


_orig_handle = _net.Network._handle_connect_to_peer


async def _capped_handle(self, message):
    if message.typ != "F":
        # wait for a free slot and a token instead of opening hundreds at once;
        # give up after 12 s, by then the search is over anyway
        end = time.monotonic() + 12
        while message.typ == "P" and _peer_count(self) >= MAX_PEER_CONNECTIONS[0]:
            if time.monotonic() > end:
                return
            await asyncio.sleep(0.2)
        if not await _pace(end):
            return
    return await _orig_handle(self, message)


_orig_create = _net.Network.create_peer_connection


async def _paced_create(self, username, typ, *a, **k):
    if typ == "D":                                  # looking for a relay "parent": no hurry
        await _pace(time.monotonic() + 3600)        # (our own download requests are never held back)
    return await _orig_create(self, username, typ, *a, **k)


_orig_accept = _net.Network.on_peer_accepted


async def _capped_accept(self, connection):
    if len(self.peer_connections) >= MAX_PEER_CONNECTIONS[0] * 2:
        await connection.disconnect(_Close.REQUESTED)
        return
    return await _orig_accept(self, connection)


# Search-result connections idle for a minute by default; close them after 8 s of silence so the
# slots free up quickly (a peer sends its results right away).
from aioslsk.network import connection as _conn
_orig_init = _conn.PeerConnection.__init__


def _short_init(self, *a, **k):
    _orig_init(self, *a, **k)
    if self.connection_type == "P":
        self.read_timeout = 8


_conn.PeerConnection.__init__ = _short_init
_net.Network._handle_connect_to_peer = _capped_handle
_net.Network.on_peer_accepted = _capped_accept
_net.Network.create_peer_connection = _paced_create

AUDIO_OK = {"flac", "mp3"}
BAD_WORDS = {"remix", "live", "instrumental", "karaoke", "acapella", "cover", "edit", "mix", "sped", "slowed", "nightcore", "remaster"}


# letters that don't break down into a plain one (Turkish ı, Nordic ø...): "Aydın" must become "aydin", not "aydn"
_TRANSLIT = str.maketrans({"ı": "i", "İ": "I", "ø": "o", "Ø": "O", "ß": "ss", "æ": "ae", "Æ": "AE", "œ": "oe",
                           "đ": "d", "Đ": "D", "ł": "l", "Ł": "L", "þ": "th", "ð": "d"})


def norm(s: str) -> str:
    s = unicodedata.normalize("NFKD", (s or "").translate(_TRANSLIT)).encode("ascii", "ignore").decode().lower()
    s = s.replace("&", " and ")
    return re.sub(r"[^a-z0-9]+", " ", s).strip()


def words(s: str) -> list:
    return [w for w in norm(s).split() if w not in {"the", "a", "and", "feat", "ft", "featuring", "with"}]


def search_query(track) -> str:
    title = re.sub(r"\s*[\(\[].*?[\)\]]", "", track.title)          # drop (feat. x), [Remastered]
    title = re.sub(r"\s+-\s+.*$", "", title)                          # drop "- Remastered 2011"
    artist = track.artists[0] if track.artists else track.artist.split(",")[0]
    # Soulseek ignores very short words and punctuation; keep it simple
    return " ".join(w for w in norm(f"{artist} {title}").split() if len(w) > 1)[:120]


def free_port_pair(start):
    """First port (from start, stepping by 2) where both it and the next one can be listened on."""
    import socket
    for port in range(start, start + 40, 2):
        ok = True
        for p in (port, port + 1):
            with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sk:
                try:
                    sk.bind(("0.0.0.0", p))
                except OSError:
                    ok = False
                    break
        if ok:
            return port
    return start


class SoulseekBackend:
    def __init__(self, settings, log):
        self.s = settings
        self.log = log
        self.client = None
        self.loop = None
        self.thread = None
        self.status = "Not connected"
        self._lock = threading.Lock()
        self._next_try = 0.0
        self._search_lock = threading.Lock()
        self._last_search = 0.0
        self._down_since = 0.0
        self._backoff = 0

    # ------------------------------------------------------------ lifecycle
    def _run_loop(self):
        asyncio.set_event_loop(self.loop)
        self.loop.run_forever()

    def _call(self, coro, timeout=None):
        return asyncio.run_coroutine_threadsafe(coro, self.loop).result(timeout)

    @property
    def connected(self):
        return self.status == "Connected"

    def connect(self, force=False, wait=True):
        """force: the Connect button (ignores the retry pause). wait=False: download workers don't
        queue up behind a login that's already in progress, they just carry on without Soulseek."""
        if not force and time.time() < self._next_try:
            return self.connected
        if not force and self.client and self.status.startswith("Reconnecting"):
            # the library is already logging back in by itself; a second client would clash on the port
            if time.time() - self._down_since < 180:
                return False
        if not self._lock.acquire(blocking=wait):
            return self.connected
        try:
            return self._connect(force)
        finally:
            self._lock.release()

    def _connect(self, force):
        if True:
            if self.connected:
                return True
            if self.client:                 # stuck reconnect / leftover: free the listening port first
                self._stop_client()
            user, pw = self.s["slsk_username"], self.s["slsk_password"]
            if not user or not pw:
                self.status = ("Password unavailable. Retry Connect in Settings"
                               if self.s.secret_locked("slsk_password") else "No account set")
                return False
            if self.loop is None:
                self.loop = asyncio.new_event_loop()
                self.thread = threading.Thread(target=self._run_loop, daemon=True, name="soulseek")
                self.thread.start()
            out = self.s["output_dir"]
            # half-finished files stay outside the library so MusicBee never sees them
            incomplete = os.path.join(tempfile.gettempdir(), "md98_incomplete")
            os.makedirs(incomplete, exist_ok=True)
            cfg = SlskSettings(credentials=CredentialsSettings(username=user, password=pw))
            cfg.shares.download = incomplete
            cfg.shares.scan_on_start = bool(self.s["slsk_share_downloads"])
            if self.s["slsk_share_downloads"]:
                cfg.shares.directories = [SharedDirectorySettingEntry(path=out)]
            cfg.network.limits.upload_speed_kbps = max(0, int(self.s["slsk_upload_kbps"] or 0))
            cfg.network.limits.download_speed_kbps = max(0, int(self.s["max_download_kbps"] or 0))
            cfg.transfers.limits.upload_slots = max(1, int(self.s["slsk_upload_slots"] or 1))
            MAX_PEER_CONNECTIONS[0] = max(30, int(self.s["slsk_max_connections"] or 60))
            NEW_PER_SECOND[0] = max(0.5, float(self.s["slsk_new_per_second"] or 4))
            port = free_port_pair(int(self.s["slsk_listen_port"]))
            if port != int(self.s["slsk_listen_port"]):
                self.log(f"Soulseek: port {self.s['slsk_listen_port']} is busy, using {port} instead.")
            cfg.network.listening.port = port
            cfg.network.listening.obfuscated_port = port + 1
            cfg.network.server.reconnect.auto = True
            cfg.rooms.auto_join = False
            self.status = "Connecting..."
            try:
                async def start():
                    self.client = SoulSeekClient(cfg)
                    self.client.events.register(KickedEvent, self._on_kicked)
                    self.client.events.register(SessionDestroyedEvent, self._on_destroyed)
                    self.client.events.register(SessionInitializedEvent, self._on_initialized)
                    await self.client.start()
                    await self.client.login()
                self._call(start(), timeout=45)
                self.status = "Connected"
                self._backoff = 0
                self.log(f"Soulseek: logged in as {user}.")
                return True
            except Exception as ex:
                # The server drops logins that come too often: wait longer each time (1, 2, 4... 10 min)
                self._backoff = min(600, max(60, self._backoff * 2))
                self._next_try = time.time() + self._backoff
                if not self._down_since or self.status == "Connected":
                    self._down_since = time.time()
                self.status = (f"Login failed ({ex.__class__.__name__}), retrying at "
                               + time.strftime("%H:%M", time.localtime(self._next_try)))
                self.log("Soulseek: " + self.status + f" Trying again in {self._backoff // 60} min; songs use YouTube meanwhile.")
                self._stop_client()
                return False

    async def _on_kicked(self, event):
        self.status = "Kicked (logged in elsewhere, e.g. Nicotine+?)"
        self.log("Soulseek: the server logged us out. Is Nicotine+ or SoulseekQt running with the same account?")

    async def _on_destroyed(self, event):
        if self.status == "Connected":
            self.status = "Reconnecting (connection to the server dropped)..."
            self._down_since = time.time()
            self.log("Soulseek: lost the connection to the server, reconnecting...")

    async def _on_initialized(self, event):
        if self.status.startswith("Reconnecting"):
            self.status = "Connected"
            self._backoff = 0
            self.log(f"Soulseek: reconnected after {time.time() - self._down_since:.0f} s.")

    def _stop_client(self):
        if self.client and self.loop:
            try:
                self._call(self.client.stop(), timeout=15)
            except Exception:
                pass
        self.client = None

    def watchdog(self):
        """Background: log back in once a retry is due, so Soulseek comes back even when no song is
        asking for it, and warn when it has been down a long time."""
        warned = False
        while True:
            time.sleep(15)
            try:
                if (not (self.s["use_soulseek"] and self.s["slsk_username"])
                        or self.s.secret_locked("slsk_password") or self.status in ("Not connected", "No account set")):
                    continue
                if self.connected:
                    warned = False
                    continue
                if not warned and self._down_since and time.time() - self._down_since > 900:
                    warned = True
                    self.log("Soulseek has been down for 15 minutes. Songs are coming from YouTube meanwhile. "
                             "Check the internet connection, or that Nicotine+ isn't using the same account.")
                self.connect(wait=False)
            except Exception:
                pass

    def disconnect(self):
        with self._lock:
            self._stop_client()
            self.status = "Not connected"

    # ------------------------------------------------------------ search
    SEARCH_GAP = 6.0     # seconds between searches: the server drops clients that search too fast

    def search(self, track, seconds=None):
        seconds = seconds or self.s["slsk_search_seconds"]
        q = search_query(track)
        with self._search_lock:              # one search start every SEARCH_GAP s, across all songs
            wait = self._last_search + self.SEARCH_GAP - time.time()
            if wait > 0:
                time.sleep(wait)
            self._last_search = time.time()

        async def go():
            req = await self.client.searches.search(q)
            await asyncio.sleep(seconds)
            self.client.searches.remove_request(req)
            return list(req.results)
        return q, self._call(go(), timeout=seconds + 30)

    def rank(self, track, results):
        tw = set(words(re.sub(r"\s*[\(\[].*?[\)\]]", "", re.sub(r"\s+-\s+.*$", "", track.title))))
        aw = set(words(track.artists[0] if track.artists else track.artist.split(",")[0]))
        title_lc = norm(track.title)
        cands = []
        for r in results:
            for f in r.shared_items:
                path = f.filename
                ext = (f.extension or path.rsplit(".", 1)[-1]).lower().lstrip(".")
                if ext not in AUDIO_OK:
                    continue
                base = path.replace("\\", "/").rsplit("/", 1)[-1]
                bw, pw = set(words(base)), set(words(path))
                if not tw or not tw <= bw:
                    continue
                if aw and not (aw & pw):
                    continue
                if any(b in bw and b not in title_lc.split() for b in BAD_WORDS):
                    continue
                attrs = {a.key: a.value for a in f.attributes}
                dur = attrs.get(1)
                if track.duration and dur and abs(dur - track.duration) > 5:
                    continue
                bitrate = attrs.get(0)
                if not bitrate and dur:
                    bitrate = f.filesize * 8 / 1000 / dur
                score = 0.0
                pref = self.s["quality_pref"]
                if ext == "flac":
                    if f.filesize > 250e6 or pref == "mp3_320_only":
                        continue
                    score += {"mp3_first": 60, "fastest": 80, "best_mp3": 90}.get(pref, 100)
                else:
                    if bitrate and bitrate < int(self.s["slsk_min_mp3_kbps"] or 0) - 6:
                        continue
                    if pref == "flac_only" or (pref == "mp3_320_only" and (bitrate or 0) < 310):
                        continue
                    if pref == "best_mp3":      # real 320 MP3 > FLAC (made into 320 MP3) > lower MP3
                        score += 100 if (bitrate or 0) >= 310 else 70
                    else:
                        score += 80 if (bitrate or 0) >= 310 else 65
                if not dur and track.duration:
                    score -= 10
                score += 40 if r.has_free_slots else 0
                score -= min(r.queue_size, 50) * 0.8
                score += min(math.log10(max(r.avg_speed, 1)), 7) * 4
                score -= len(bw - tw - aw) * 0.5           # prefer tidy filenames
                if ext == "flac":
                    depth, rate = attrs.get(5), attrs.get(4)
                    quality = f"FLAC {depth}-bit/{rate / 1000:g}kHz" if depth and rate else (
                        f"FLAC ~{bitrate:.0f}k" if bitrate else "FLAC")
                else:
                    quality = f"MP3 {bitrate:.0f}k" + (" VBR" if attrs.get(2) else "") if bitrate else "MP3"
                cands.append((score, r.username, path, ext, f.filesize, quality))
        cands.sort(key=lambda c: -c[0])
        return cands

    def apply_upload_limits(self):
        """Change the upload speed cap / slots while connected."""
        if not self.client:
            return
        cfg = self.client.settings
        cfg.network.limits.upload_speed_kbps = max(0, int(self.s["slsk_upload_kbps"] or 0))
        cfg.network.limits.download_speed_kbps = max(0, int(self.s["max_download_kbps"] or 0))
        cfg.transfers.limits.upload_slots = max(1, int(self.s["slsk_upload_slots"] or 1))
        MAX_PEER_CONNECTIONS[0] = max(30, int(self.s["slsk_max_connections"] or 60))
        NEW_PER_SECOND[0] = max(0.5, float(self.s["slsk_new_per_second"] or 4))

        async def reload():
            self.client.network.load_speed_limits()
        try:
            self._call(reload(), timeout=10)
        except Exception as ex:
            log.warning("Couldn't apply upload limits: %s", ex)

    # ------------------------------------------------------------ download
    def download(self, username, path, filesize, progress, cancelled, may_switch=True, paused=lambda: False):
        """Blocking. Returns the local file path, or raises."""
        transfer = self._call(self.client.transfers.download(username, path), timeout=30)
        last_bytes, last_change = 0, time.time()
        samples = []                      # (time, bytes) for a ~3 s moving speed
        stall = self.s["slsk_stall_seconds"]
        start_limit = self.s["slsk_start_seconds"]
        began = time.time()
        dl_start = None
        min_speed = self.s["slsk_min_speed_kbps"] * 1024
        try:
            while True:
                if cancelled():
                    raise RuntimeError("cancelled")
                if paused():
                    if transfer.state.VALUE not in (TransferState.PAUSED, TransferState.COMPLETE):
                        try:
                            self._call(self.client.transfers.pause(transfer), timeout=10)
                        except Exception:
                            pass
                    progress(transfer.bytes_transfered / (transfer.filesize or filesize or 1) if transfer.bytes_transfered else 0,
                             "Paused", speed=0, eta=None)
                    began = last_change = time.time()      # pausing doesn't count as stalling
                    dl_start, samples = None, []
                    time.sleep(0.5)
                    continue
                if transfer.state.VALUE == TransferState.PAUSED:
                    try:
                        self._call(self.client.transfers.queue(transfer), timeout=10)
                    except Exception:
                        pass
                st = transfer.state.VALUE
                b = transfer.bytes_transfered or 0
                now = time.time()
                if b != last_bytes:
                    last_bytes, last_change = b, now
                size = transfer.filesize or filesize or 1
                if st == TransferState.COMPLETE:
                    return transfer.local_path
                if st in (TransferState.FAILED, TransferState.ABORTED):
                    raise RuntimeError(transfer.fail_reason or transfer.abort_reason or "failed")
                if st == TransferState.DOWNLOADING:
                    if dl_start is None:
                        dl_start = (now, b)
                    avg_t = now - dl_start[0]
                    avg = (b - dl_start[1]) / avg_t if avg_t > 0 else 0
                    if may_switch and min_speed and avg_t > 20 and avg < min_speed and (size - b) / max(avg, 1) > 120:
                        raise RuntimeError(f"too slow ({avg / 1024:.0f} KB/s), trying someone faster")
                    samples.append((now, b))
                    samples = [x for x in samples if now - x[0] <= 3]
                    dt = samples[-1][0] - samples[0][0]
                    speed = (samples[-1][1] - samples[0][1]) / dt if dt > 0.4 else 0
                    eta = (size - b) / speed if speed else None
                    progress(b / size, f"Soulseek {b / size:.0%} from {username}", size=size, speed=speed, eta=eta)
                else:
                    q = f" (queue #{transfer.place_in_queue})" if transfer.place_in_queue else ""
                    progress(0, f"Soulseek: waiting on {username}{q}", size=size, speed=0, eta=None)
                if not b and st != TransferState.DOWNLOADING and now - began > start_limit:
                    # Many users queue or ignore people who share nothing: don't wait, try someone else
                    raise RuntimeError(f"didn't start within {start_limit}s (queued or refused)")
                if b and now - last_change > stall:
                    raise RuntimeError("stalled")
                time.sleep(0.5)
        except Exception:
            try:
                self._call(self.client.transfers.abort(transfer), timeout=10)
                self._call(self.client.transfers.remove(transfer), timeout=10)
            except Exception:
                pass
            if transfer.local_path and os.path.exists(transfer.local_path):
                try:
                    os.remove(transfer.local_path)
                except OSError:
                    pass
            raise
