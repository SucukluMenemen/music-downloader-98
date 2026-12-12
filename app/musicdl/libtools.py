"""Library tools: play counts from a Rockbox iPod, smart playlists, the bad-file check, and the
artist-follow check. Plain functions; the engine runs them in its one-at-a-time tool thread."""
import json
import os
import re
import subprocess
import time

AUDIO_EXT = (".mp3", ".flac", ".m4a", ".ogg", ".opus")


def _load(path, default):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except (OSError, ValueError):
        return default


def _save(path, data):
    tmp = path + ".tmp"
    with open(tmp, "w", encoding="utf-8") as f:
        json.dump(data, f, ensure_ascii=False, indent=1)
    os.replace(tmp, path)


# ------------------------------------------------------------------ play counts from Rockbox
def import_plays(drive, plays_file):
    """Read play counts / ratings from the iPod into plays.json, keyed by the song's path under Music\\
    (e.g. "Artist/Album/Song.mp3"). Two sources Rockbox can write:
      .rockbox/playback.log            one line per play (turn on: Settings > Playback > Logging)
      .rockbox/database_changelog.txt  play counts + ratings (Database > Export Modifications)
    Only the new part of playback.log is read each time. Returns how many plays were added."""
    plays = _load(plays_file, {"songs": {}, "log_offset": 0})
    songs = plays["songs"]
    added = 0

    def key(p):
        p = p.replace("\\", "/")
        m = re.search(r"/Music/(.+)$", p, re.I)
        return m.group(1) if m else None

    log = os.path.join(drive, ".rockbox", "playback.log")
    if os.path.exists(log):
        size = os.path.getsize(log)
        start = plays.get("log_offset", 0) if plays.get("log_offset", 0) <= size else 0
        with open(log, encoding="utf-8", errors="replace") as f:
            f.seek(start)
            for line in f:
                # timestamp:elapsed_ms:length_ms:/path   (a play counts when half was heard)
                parts = line.rstrip("\n").split(":", 3)
                if len(parts) == 4 and parts[0].isdigit():
                    k = key(parts[3])
                    try:
                        heard = int(parts[1]) >= int(parts[2]) / 2
                    except ValueError:
                        heard = True
                    if k and heard:
                        s = songs.setdefault(k, {"plays": 0})
                        s["plays"] = s.get("plays", 0) + 1
                        s["last"] = int(parts[0])
                        added += 1
            plays["log_offset"] = f.tell()

    changelog = os.path.join(drive, ".rockbox", "database_changelog.txt")
    if os.path.exists(changelog):
        with open(changelog, encoding="utf-8", errors="replace") as f:
            for line in f:
                fields = dict(re.findall(r'(\w+)\s+"((?:[^"\\]|\\.)*)"', line))
                k = key(fields.get("filename", ""))
                if not k:
                    continue
                s = songs.setdefault(k, {"plays": 0})
                pc = int(fields.get("playcount") or 0)
                if pc > s.get("plays", 0):          # the database is the more complete count
                    added += pc - s.get("plays", 0)
                    s["plays"] = pc
                if fields.get("rating"):
                    s["rating"] = int(fields["rating"])
                if fields.get("lastplayed") and int(fields["lastplayed"]) > s.get("last", 0):
                    s["last"] = int(fields["lastplayed"])
    _save(plays_file, plays)
    return added


# ------------------------------------------------------------------ smart playlists
def _scan(library):
    """(rel path, full path, tags dict, mtime) for every song. Reads tags only (fast)."""
    import mutagen
    out = []
    for dirpath, dirs, files in os.walk(library):
        dirs[:] = [d for d in dirs if not d.startswith(".") and d != "Playlists"]
        for f in files:
            if f.lower().endswith(AUDIO_EXT):
                full = os.path.join(dirpath, f)
                tags = {}
                try:
                    m = mutagen.File(full, easy=True)
                    if m and m.tags:
                        tags = {k: (m.tags.get(k) or [""])[0] for k in ("genre", "date", "artist", "title")}
                except Exception:
                    pass
                out.append((os.path.relpath(full, library).replace("\\", "/"), full, tags, os.path.getmtime(full)))
    return out


def smart_playlists(library, plays_file, recent_days=30, off=(), write=True):
    """Write 'Smart - ...' .m3u8 files into <library>\\Playlists. Returns {name: song count}."""
    from .config import playlist_entry
    songs = _scan(library)
    plays = _load(plays_file, {"songs": {}})["songs"]
    now = time.time()
    lists = {
        "Recently added": [s for s in sorted(songs, key=lambda s: -s[3]) if now - s[3] < recent_days * 86400],
        "Never played": [s for s in songs if not plays.get(s[0], {}).get("plays")],
    }
    played = [s for s in songs if plays.get(s[0], {}).get("plays")]
    if played:
        lists["Most played"] = sorted(played, key=lambda s: -plays[s[0]]["plays"])[:100]
        rated = [s for s in songs if plays.get(s[0], {}).get("rating", 0) >= 8]     # Rockbox rates 0-10
        if rated:
            lists["Top rated"] = rated
    by_decade, by_genre = {}, {}
    for s in songs:
        y = re.match(r"(\d{4})", s[2].get("date", ""))
        if y:
            by_decade.setdefault(f"{y.group(1)[:3]}0s", []).append(s)
        g = s[2].get("genre", "").strip()
        if g:
            by_genre.setdefault(g.title(), []).append(s)
    for k, v in by_decade.items():
        if len(v) >= 10:
            lists[k] = v
    for k, v in by_genre.items():
        if len(v) >= 10:
            lists["Genre - " + re.sub(r'[\\/:*?"<>|]', "-", k)] = v
    lists = {k: v for k, v in lists.items() if v}
    if not write:                                      # preview: {name: [song paths]}
        return {k: [x[1] for x in v] for k, v in lists.items()}
    out_dir = os.path.join(library, "Playlists")
    os.makedirs(out_dir, exist_ok=True)
    for old in os.listdir(out_dir):                    # replace the previous smart lists
        if old.startswith("Smart - "):
            os.remove(os.path.join(out_dir, old))
    counts = {}
    for name, items in lists.items():
        if not items or name in off:
            continue
        with open(os.path.join(out_dir, f"Smart - {name}.m3u8"), "w", encoding="utf-8") as f:
            f.write("#EXTM3U\n" + "".join(playlist_entry(s[1], out_dir) + "\n" for s in items))
        counts[name] = len(items)
    return counts


# ------------------------------------------------------------------ bad file check
def check_file(path, ffmpeg_dir, expected_seconds=0):
    """Problems with one song as a list of short texts ([] = fine). Decodes 20 s from the middle."""
    import numpy as np
    import mutagen
    problems = []
    try:
        m = mutagen.File(path)
        length = m.info.length if m else 0
        bitrate = getattr(m.info, "bitrate", 0) // 1000 if m else 0
    except Exception:
        return ["can't be read (damaged file)"]
    if length < 30 or (expected_seconds and length < expected_seconds * 0.85):
        problems.append(f"cut off ({length:.0f} s" + (f" of {expected_seconds:.0f} s)" if expected_seconds else ")"))
    ff = os.path.join(ffmpeg_dir or "", "ffmpeg.exe" if os.name == "nt" else "ffmpeg")
    if not os.path.exists(ff):
        ff = "ffmpeg"
    start = max(0, length / 2 - 10)
    r = subprocess.run([ff, "-v", "quiet", "-ss", f"{start:.1f}", "-t", "20", "-i", path, "-ac", "1", "-ar", "44100",
                        "-f", "s16le", "-"], capture_output=True, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0), timeout=60)
    pcm = np.frombuffer(r.stdout, dtype=np.int16).astype(np.float32)
    if len(pcm) < 44100:
        problems.append("can't be decoded")
        return problems
    if np.abs(pcm).max() < 100:                       # about -50 dB
        problems.append("silent")
        return problems
    # where the treble stops: a real 320 kbps MP3 / FLAC reaches ~20 kHz, a 128 kbps one stops at ~16 kHz
    n = 4096
    frames = pcm[: len(pcm) // n * n].reshape(-1, n) * np.hanning(n)
    spec = np.abs(np.fft.rfft(frames, axis=1)).mean(axis=0)
    db = 20 * np.log10(spec + 1e-9)
    floor = db[int(len(db) * 0.1):].max() - 70
    above = np.nonzero(db > floor)[0]
    cutoff = above.max() * 22050 / len(db) if len(above) else 0
    if bitrate >= 256 and cutoff and cutoff < 17000 and path.lower().endswith((".mp3", ".flac")):
        problems.append(f"fake {bitrate} kbps (sound stops at {cutoff / 1000:.1f} kHz, like a 128 kbps file)")
    return problems


# ------------------------------------------------------------------ artist follow (Deezer, no account)
def _deezer_artist(name):
    from .resolver import deezer_api
    d = deezer_api("/search/artist", q=name, limit=1).get("data") or []
    return d[0] if d else None


def new_releases(artists, seen_file):
    """Deezer album links released by followed artists since the last check. The first check for an
    artist only remembers what's out already (no back-catalogue download)."""
    from .resolver import deezer_api
    seen = _load(seen_file, {})
    urls = []
    for name in artists:
        name = name.strip()
        a = _deezer_artist(name) if name else None
        if not a:
            continue
        albums = deezer_api(f"/artist/{a['id']}/albums", limit=100).get("data") or []
        key = str(a["id"])
        known = seen.get(key)
        if known is not None:
            for al in albums:
                if al["id"] not in known:
                    urls.append((f"https://www.deezer.com/album/{al['id']}", f"{a['name']}: {al['title']}"))
        seen[key] = sorted(set(known or []) | {al["id"] for al in albums})
        time.sleep(0.2)
    _save(seen_file, seen)
    return urls


# ------------------------------------------------------------------ discovery (Deezer related artists)
def discover(library, plays_file, out_file, seeds=15, per_artist=3, max_artists=24):
    """Artists you don't have yet that are related to the ones you listen to most, each with their top
    songs (and a 30 s preview link). Saved to out_file and returned."""
    from collections import Counter
    from .resolver import deezer_api
    from .soulseek import norm
    songs = _scan(library)
    plays = _load(plays_file, {"songs": {}})["songs"]
    weight = Counter()
    for rel, full, tags, mtime in songs:
        a = (tags.get("artist") or rel.split("/")[0]).split(",")[0].strip()
        if a:
            weight[a] += 1 + 3 * plays.get(rel, {}).get("plays", 0)      # played songs count more
    have = {norm(a) for a in weight}
    cands, why = Counter(), {}
    for name, _ in weight.most_common(seeds):
        a = _deezer_artist(name)
        if not a:
            continue
        for r in (deezer_api(f"/artist/{a['id']}/related", limit=15).get("data") or []):
            if norm(r["name"]) in have:
                continue
            cands[r["id"]] += 1
            why.setdefault(r["id"], {"name": r["name"], "picture": r.get("picture_medium", ""), "because": []})
            why[r["id"]]["because"].append(name)
        time.sleep(0.2)
    out = []
    for aid, _ in cands.most_common(max_artists):
        top = deezer_api(f"/artist/{aid}/top", limit=per_artist).get("data") or []
        info = why[aid]
        out.append({"id": aid, "name": info["name"], "picture": info["picture"], "because": info["because"][:3],
                    "songs": [{"title": t["title"], "artist": t["artist"]["name"], "album": (t.get("album") or {}).get("title", ""),
                               "duration": t.get("duration", 0), "preview": t.get("preview", ""), "id": t["id"]} for t in top]})
        time.sleep(0.1)
    result = {"when": time.time(), "artists": out}
    _save(out_file, result)
    return result
