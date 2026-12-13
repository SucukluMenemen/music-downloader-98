"""Settings storage with Windows DPAPI or the operating system credential store."""
import base64
import ctypes
import ctypes.wintypes as wt
import glob
import json
import os
import sys
import shutil
import threading

APP_NAME = "Music Downloader 98"
IS_WINDOWS = os.name == "nt"
PORTABLE_DIR = os.environ.get("MD98_PORTABLE_DIR")
if PORTABLE_DIR and not os.path.isabs(PORTABLE_DIR):
    raise ValueError("Portable storage needs an absolute path.")


def _data_dir():
    if PORTABLE_DIR:
        return os.path.realpath(PORTABLE_DIR)
    if sys.platform == "win32":
        return os.path.join(os.environ.get("APPDATA", os.path.expanduser("~")), "MusicDownloader98")
    if sys.platform == "darwin":
        return os.path.expanduser("~/Library/Application Support/MusicDownloader98")
    return os.path.join(os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config"), "MusicDownloader98")


DATA_DIR = _data_dir()
SETTINGS_FILE = os.path.join(DATA_DIR, "settings.json")
LOG_FILE = os.path.join(DATA_DIR, "app.log")
os.makedirs(DATA_DIR, exist_ok=True)
PROJECT_DIR = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
# The packaged .exe keeps its helper programs (aria2c, ffmpeg, deno) in a "tools" folder next to it.
TOOLS_DIR = os.path.join(os.path.dirname(sys.executable) if getattr(sys, "frozen", False) else PROJECT_DIR, "tools")

SECRET_KEYS = ("slsk_password", "spotify_client_secret", "spotify_refresh_token")

DEFAULTS = {
    "output_dir": os.path.join(os.path.expanduser("~"), "Music", "Downloader"),
    "prefer_flac": True,          # old setting, replaced by quality_pref
    "quality_pref": "best_mp3",
    "slsk_min_mp3_kbps": 256,     # lowest real MP3 bitrate taken from Soulseek
    "flac_to_mp3": True,          # turn Soulseek FLACs into MP3 (except in the FLAC modes)
    "flac_mp3_kbps": 320,  # mp3_320_only / mp3_first / flac_first / flac_only / fastest
    "use_soulseek": True,
    # macOS and Linux credential stores can prompt. Local listening should
    # work without an account unlock, even with a previously saved password.
    "slsk_connect_on_start": IS_WINDOWS,
    "use_youtube": True,
    "use_frostwire": True,
    "slsk_username": "",
    "slsk_password": "",
    "slsk_listen_port": 60000,
    "slsk_share_downloads": False,
    "slsk_upload_kbps": 100,   # upload speed cap when sharing (0 = no cap)
    "slsk_upload_slots": 2,         # people who can download from you at once
    "slsk_max_connections": 60,     # cap on open search-result connections (keeps the router responsive)
    "slsk_new_per_second": 4,       # new connections per second (routers choke on hundreds a minute)
    "slsk_search_seconds": 10,
    "slsk_stall_seconds": 60,
    "slsk_start_seconds": 15,
    "slsk_max_queued": 3,      # users that never start before giving up on Soulseek for a song
    "slsk_max_users": 8,
    "slsk_min_speed_kbps": 100,     # slower than this after 20 s (and >2 min left) -> next user
    "parallel_downloads": 3,
    "youtube_parallel": 4,
    "youtube_mp3_kbps": "auto",  # "auto" = match YouTube's stream, or a fixed 128/192/256/320    # YouTube audio is ~130 kbps Opus/AAC; 192k MP3 keeps all of it, 320 only adds size      # YouTube downloads at once (separate from Soulseek)
    "max_download_kbps": 0,     # download speed cap, KB/s (0 = no cap)
    "write_playlists": True,
    "sync_on_start": False,
    "auto_sync_hours": 0,           # re-check saved playlists every N hours while the app is open (0 = off)
    "last_auto_sync": 0,
    "replaygain": True,             # volume levelling tags (ReplayGain + iPod Sound Check)
    "lyrics": True,                 # embed lyrics from lrclib.net
    "ipod_delete_extra": False,
    "smart_playlists": True,
    "smart_off": [],                # smart playlists switched off (by name)        # Recently added / Never played / Most played / decades / genres
    "wishlist_days": 3,             # retry Soulseek for YouTube songs every N days (0 = off)
    "last_wishlist": 0,
    "follow_enabled": False,        # download new releases from followed artists
    "follow_artists": "",
    "last_follow": 0,     # remove songs from the iPod that are no longer in the library         # re-check saved playlists for new songs when the app opens
    "playlist_dir": os.path.join(os.path.expanduser("~"), "Music", "MusicBee", "Playlists"),
    "spotify_client_id": "",
    "spotify_client_secret": "",
    "spotify_refresh_token": "",
    "spotify_redirect_port": 8765,
    "aria2c_path": "",
    "ffmpeg_path": "",
    "telluride_path": r"C:\Program Files\FrostWire 7\telluride.exe" if os.name == "nt" else (shutil.which("telluride") or ""),
}


PORTABLE_PATHS = ("output_dir", "playlist_dir", "aria2c_path", "ffmpeg_path", "telluride_path")
if PORTABLE_DIR:
    DEFAULTS.update(output_dir=os.path.join(DATA_DIR, "Music"), playlist_dir="", telluride_path="",
                    portable_theme="win98", portable_columns="{}", portable_single=False)


def playlist_entry(path, playlist_dir):
    if PORTABLE_DIR:
        return os.path.relpath(path, playlist_dir).replace(os.sep, "/")
    return os.path.abspath(path)


class _Blob(ctypes.Structure):
    _fields_ = [("cbData", wt.DWORD), ("pbData", ctypes.POINTER(ctypes.c_char))]


def _dpapi(data: bytes, protect: bool) -> bytes:
    crypt32 = ctypes.windll.crypt32
    kernel32 = ctypes.windll.kernel32
    buf = ctypes.create_string_buffer(data, len(data))
    blob_in = _Blob(len(data), ctypes.cast(buf, ctypes.POINTER(ctypes.c_char)))
    blob_out = _Blob()
    fn = crypt32.CryptProtectData if protect else crypt32.CryptUnprotectData
    if not fn(ctypes.byref(blob_in), None, None, None, None, 0x01, ctypes.byref(blob_out)):
        raise OSError("DPAPI call failed")
    try:
        return ctypes.string_at(blob_out.pbData, blob_out.cbData)
    finally:
        kernel32.LocalFree(blob_out.pbData)


def _enc(s: str, key: str = "secret", clear: bool = False) -> str:
    if IS_WINDOWS:
        return "dpapi:" + base64.b64encode(_dpapi(s.encode("utf-8"), True)).decode() if s else ""
    # Never fall back to plaintext if a keychain is unavailable or locked.
    if not s and not clear:
        return ""
    import keyring
    if s:
        keyring.set_password(APP_NAME, key, s)
        return "keyring:" + key
    if keyring.get_password(APP_NAME, key) is not None:
        keyring.delete_password(APP_NAME, key)
    return ""


def _dec(s: str) -> str:
    if not s:
        return ""
    if s.startswith("keyring:"):
        import keyring
        return keyring.get_password(APP_NAME, s[8:]) or ""
    if s.startswith("dpapi:"):
        try:
            return _dpapi(base64.b64decode(s[6:]), False).decode("utf-8")
        except Exception:
            return ""
    return s


class Settings:
    def __init__(self):
        self._lock = threading.Lock()
        self.data = dict(DEFAULTS)
        self._protected = {}
        self._pending = set()
        self._locked = set()
        os.makedirs(DATA_DIR, exist_ok=True)
        if os.path.exists(SETTINGS_FILE):
            try:
                with open(SETTINGS_FILE, encoding="utf-8") as f:
                    stored = json.load(f)
                if PORTABLE_DIR:
                    for key in SECRET_KEYS + PORTABLE_PATHS:
                        stored.pop(key, None)
                for k, v in stored.items():
                    if k in SECRET_KEYS and v and v.startswith(("keyring:", "dpapi:")):
                        if v.startswith("keyring:") and v != "keyring:" + k:
                            raise ValueError("Invalid credential reference")
                        self._protected[k] = v
                        self._pending.add(k)
                    else:
                        self.data[k] = v
                if "quality_pref" not in stored:          # from the old "Prefer FLAC" checkbox
                    self.data["quality_pref"] = "flac_first" if stored.get("prefer_flac", True) else "mp3_first"
            except Exception as ex:
                raise RuntimeError("Could not read settings or unlock the credential store; existing settings were preserved.") from ex
        if not self.data.get("migrated_best_mp3"):      # user's chosen order becomes the default once
            self.data["migrated_best_mp3"] = True
            self.data["quality_pref"] = "best_mp3"
            self.data["youtube_mp3_kbps"] = "auto"
            if os.path.exists(SETTINGS_FILE):
                try:
                    self.save()
                except Exception:
                    pass
        if self.data.get("slsk_max_connections") == 200:     # old default; 60 + pacing is what fixed the outages
            self.data["slsk_max_connections"] = 60
        if self.data.get("slsk_start_seconds") == 30:     # old default: waited too long on queued users
            self.data["slsk_start_seconds"] = 15

    def __getitem__(self, k):
        # A local scan, opening Settings, or saving an unrelated preference
        # must neither unlock nor replace a saved login. Only an account
        # operation reads it. Do not retry on every song after a denial.
        if k in self._pending:
            with self._lock:
                if k in self._pending:
                    try:
                        self.data[k] = _dec(self._protected[k])
                    except Exception:
                        self.data[k] = ""
                    if not self.data[k]:
                        self._locked.add(k)
                    self._pending.remove(k)
        return self.data.get(k, DEFAULTS.get(k))

    def retry_secret(self, key):
        with self._lock:
            if key in self._locked:
                self._locked.remove(key)
                self._pending.add(key)

    def secret_locked(self, key):
        return key in self._locked

    def update(self, values: dict):
        with self._lock:
            changes = {}
            for k, v in values.items():
                if PORTABLE_DIR and k in PORTABLE_PATHS:
                    continue
                if k in DEFAULTS:
                    if isinstance(DEFAULTS[k], bool):
                        v = bool(v)
                    elif isinstance(DEFAULTS[k], int):
                        v = int(v)
                    changes[k] = v
            previous = {k: self.data[k] for k in changes}
            self.data.update(changes)
            try:
                self.save(changes)
            except Exception:
                self.data.update(previous)
                raise

    def save(self, changes=()):
        if PORTABLE_DIR:
            # Credentials are session-only. Never import or change a host keychain.
            out = {k: v for k, v in self.data.items() if k not in SECRET_KEYS + PORTABLE_PATHS}
        else:
            out = self.data.copy()
            for key in SECRET_KEYS:
                if key in self._protected and key not in changes:
                    out[key] = self._protected[key]
                else:
                    out[key] = _enc(self.data[key], key, clear=key in self._protected)
        tmp = SETTINGS_FILE + ".tmp"
        with open(tmp, "w", encoding="utf-8") as f:
            json.dump(out, f, indent=2)
        os.replace(tmp, SETTINGS_FILE)
        self._protected = {k: out[k] for k in SECRET_KEYS if out.get(k)}
        self._pending.difference_update(changes)
        self._locked.difference_update(changes)

    def public(self) -> dict:
        """Settings for the UI: secrets are reported only as set / not set."""
        d = {k: v for k, v in self.data.items() if k not in SECRET_KEYS}
        for k in SECRET_KEYS:
            d[k + "_set"] = bool(self.data.get(k)) or k in self._protected
            d[k + "_locked"] = self.secret_locked(k)
        d["_portable"] = bool(PORTABLE_DIR)
        return d

    # ---- tool discovery -------------------------------------------------
    def aria2c(self) -> str | None:
        cands = [self["aria2c_path"], os.path.join(TOOLS_DIR, "aria2c"), shutil.which("aria2c")]
        cands += glob.glob(os.path.join(PROJECT_DIR, "aria2-*", "aria2c.exe" if os.name == "nt" else "aria2c"))
        cands += glob.glob(os.path.join(TOOLS_DIR, "**", "aria2c.exe" if os.name == "nt" else "aria2c"), recursive=True)
        return next((c for c in cands if c and os.path.isfile(c)), None)

    def ffmpeg_dir(self) -> str | None:
        cands = [self["ffmpeg_path"], os.path.join(TOOLS_DIR, "ffmpeg"), shutil.which("ffmpeg")]
        local = os.environ.get("LOCALAPPDATA", "")
        cands += glob.glob(os.path.join(local, "Microsoft", "WinGet", "Packages", "Gyan.FFmpeg*", "*", "bin", "ffmpeg.exe"))
        cands += glob.glob(os.path.join(TOOLS_DIR, "**", "ffmpeg.exe" if os.name == "nt" else "ffmpeg"), recursive=True)
        for c in cands:
            if c and os.path.isfile(c):
                return os.path.dirname(c)
            if c and os.path.isdir(c) and os.path.isfile(os.path.join(c, "ffmpeg.exe" if os.name == "nt" else "ffmpeg")):
                return c
        return None

    def deno(self) -> str | None:
        local = os.environ.get("LOCALAPPDATA", "")
        cands = [os.path.join(TOOLS_DIR, "deno"), shutil.which("deno")]
        cands += glob.glob(os.path.join(local, "Microsoft", "WinGet", "Packages", "DenoLand.Deno*", "deno.exe"))
        cands += glob.glob(os.path.join(TOOLS_DIR, "**", "deno.exe" if os.name == "nt" else "deno"), recursive=True)
        return next((c for c in cands if c and os.path.isfile(c)), None)

    def telluride(self) -> str | None:
        p = self["telluride_path"]
        return p if p and os.path.isfile(p) else None
