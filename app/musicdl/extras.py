"""Library extras for an iPod-friendly collection: volume levelling (ReplayGain + iTunes Sound Check),
lyrics from LRCLIB, and a duplicate finder. Each is one small function the engine calls."""
import os
import re
import subprocess

import requests

from .soulseek import words

AUDIO_EXT = (".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav")


# ------------------------------------------------------------------ volume levelling
def loudness(path, ffmpeg_dir):
    """(gain dB, peak) from ffmpeg's ReplayGain filter. Takes about half a second per song."""
    ff = os.path.join(ffmpeg_dir or "", "ffmpeg.exe" if os.name == "nt" else "ffmpeg")
    if not os.path.exists(ff):
        ff = "ffmpeg"
    r = subprocess.run([ff, "-hide_banner", "-nostats", "-i", path, "-map", "0:a", "-af", "replaygain", "-f", "null", "-"],
                       capture_output=True, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0), timeout=120)
    err = r.stderr.decode(errors="replace")
    g = re.search(r"track_gain = ([-+\d.]+)", err)
    p = re.search(r"track_peak = ([\d.]+)", err)
    if not g:
        raise RuntimeError("ffmpeg gave no loudness")
    return float(g.group(1)), float(p.group(1)) if p else 1.0


def _itunnorm(gain):
    """iTunes Sound Check value (what an iPod reads) from a ReplayGain gain in dB."""
    def v(base):
        return min(max(round(base * 10 ** (-gain / 10)), 1), 65534)
    a, b = v(1000), v(2500)
    return " " + " ".join(f"{x:08X}" for x in (a, a, b, b, 0x24CA, 0x24CA, 0x7FFF, 0x7FFF, 0x24CA, 0x24CA))


def write_gain(path, gain, peak):
    import mutagen
    if path.lower().endswith(".mp3"):
        from mutagen.id3 import COMM, ID3, TXXX, ID3NoHeaderError
        try:
            t = ID3(path)
        except ID3NoHeaderError:
            t = ID3()
        t.delall("TXXX:REPLAYGAIN_TRACK_GAIN"), t.delall("TXXX:REPLAYGAIN_TRACK_PEAK"), t.delall("COMM:iTunNORM:eng")
        t.add(TXXX(encoding=3, desc="REPLAYGAIN_TRACK_GAIN", text=f"{gain:+.2f} dB"))
        t.add(TXXX(encoding=3, desc="REPLAYGAIN_TRACK_PEAK", text=f"{peak:.6f}"))
        t.add(COMM(encoding=0, lang="eng", desc="iTunNORM", text=_itunnorm(gain)))
        t.save(path, v2_version=3)
    else:
        f = mutagen.File(path)
        if f is None:
            return
        if path.lower().endswith(".m4a"):
            f["----:com.apple.iTunes:iTunNORM"] = _itunnorm(gain).encode()
            f["----:com.apple.iTunes:replaygain_track_gain"] = f"{gain:+.2f} dB".encode()
        else:
            f["REPLAYGAIN_TRACK_GAIN"] = f"{gain:+.2f} dB"
            f["REPLAYGAIN_TRACK_PEAK"] = f"{peak:.6f}"
        f.save()


def has_gain(path):
    import mutagen
    try:
        f = mutagen.File(path)
        keys = [k.upper() for k in (f.tags.keys() if f and f.tags else [])]
        return any("REPLAYGAIN_TRACK_GAIN" in k or "ITUNNORM" in k for k in keys)
    except Exception:
        return False


# ------------------------------------------------------------------ lyrics
def fetch_lyrics(artist, title, album="", duration=0):
    """Plain lyrics from LRCLIB (free, no account). None when it doesn't know the song."""
    q = {"artist_name": artist.split(",")[0].strip(), "track_name": title}
    if album:
        q["album_name"] = album
    if duration:
        q["duration"] = round(duration)
    for params in (q, {k: q[k] for k in ("artist_name", "track_name")}):
        r = requests.get("https://lrclib.net/api/get", params=params, timeout=8,
                         headers={"User-Agent": "MusicDownloader98 (personal use)"})
        if r.status_code == 200:
            d = r.json()
            if d.get("instrumental"):
                return None
            if d.get("plainLyrics"):
                return d["plainLyrics"]
        elif r.status_code != 404:
            r.raise_for_status()
    return None


def write_lyrics(path, text):
    import mutagen
    if path.lower().endswith(".mp3"):
        from mutagen.id3 import ID3, USLT, ID3NoHeaderError
        try:
            t = ID3(path)
        except ID3NoHeaderError:
            t = ID3()
        t.delall("USLT")
        t.add(USLT(encoding=3, lang="eng", desc="", text=text))
        t.save(path, v2_version=3)
    else:
        f = mutagen.File(path)
        if f is None:
            return
        if path.lower().endswith(".m4a"):
            f["\xa9lyr"] = text
        else:
            f["LYRICS"] = text
        f.save()


def has_lyrics(path):
    import mutagen
    try:
        f = mutagen.File(path)
        keys = [k.upper() for k in (f.tags.keys() if f and f.tags else [])]
        return any(k.startswith("USLT") or k == "LYRICS" or k == "\xa9LYR" for k in keys)
    except Exception:
        return False


# ------------------------------------------------------------------ duplicates
_VERSION_WORDS = {"remix", "mix", "live", "edit", "acoustic", "instrumental", "remaster", "remastered", "version",
                  "demo", "radio", "extended", "cover", "karaoke", "rmx", "vip", "dub"}


def _song_key(path):
    """artist|title words for a file, from its tags (or the folder/file name)."""
    import mutagen
    artist = title = ""
    try:
        f = mutagen.File(path, easy=True)
        if f and f.tags:
            artist = (f.tags.get("artist") or [""])[0]
            title = (f.tags.get("title") or [""])[0]
    except Exception:
        pass
    if not title:
        title = re.sub(r"^\d+\s*-\s*", "", os.path.splitext(os.path.basename(path))[0])
    if not artist:
        artist = os.path.basename(os.path.dirname(os.path.dirname(path)))
    tw = words(title)
    # different versions (remix, live...) are different songs: keep those words in the key
    base = re.sub(r"\s*[\(\[].*?[\)\]]", "", title)
    keep = [w for w in tw if w in _VERSION_WORDS]
    key_title = " ".join(sorted(set(words(base)) | set(keep)))
    key_artist = " ".join(sorted(words(artist.split(",")[0].split("&")[0])))
    return f"{key_artist}|{key_title}" if key_title else None


def find_duplicates(root, skip_dirs=("Playlists",)):
    """Groups (lists of paths, best first) of files that look like the same song."""
    groups = {}
    for dirpath, dirs, files in os.walk(root):
        dirs[:] = [d for d in dirs if not d.startswith(".") and d not in skip_dirs]
        for f in files:
            if f.lower().endswith(AUDIO_EXT):
                full = os.path.join(dirpath, f)
                k = _song_key(full)
                if k:
                    groups.setdefault(k, []).append(full)
    out = []
    for paths in groups.values():
        if len(paths) > 1:
            out.append(sorted(paths, key=lambda p: -os.path.getsize(p)))
    return sorted(out, key=lambda g: g[0].lower())


def recycle(path):
    """Move a file to the system Trash / Recycle Bin."""
    if os.name != "nt":
        from send2trash import send2trash
        send2trash(os.path.abspath(path))
        return

    import ctypes
    from ctypes import wintypes

    class SHFILEOPSTRUCTW(ctypes.Structure):
        _fields_ = [("hwnd", wintypes.HWND), ("wFunc", wintypes.UINT), ("pFrom", wintypes.LPCWSTR),
                    ("pTo", wintypes.LPCWSTR), ("fFlags", ctypes.c_uint16), ("fAnyOperationsAborted", wintypes.BOOL),
                    ("hNameMappings", ctypes.c_void_p), ("lpszProgressTitle", wintypes.LPCWSTR)]
    op = SHFILEOPSTRUCTW(None, 3, os.path.abspath(path) + "\0", None, 0x0040 | 0x0010 | 0x0004 | 0x0400, False, None, None)
    if ctypes.windll.shell32.SHFileOperationW(ctypes.byref(op)) != 0 or os.path.exists(path):
        raise OSError(f"couldn't move {path} to the Recycle Bin")
