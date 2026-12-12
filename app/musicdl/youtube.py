"""YouTube backend: yt-dlp (downloading through aria2c) and FrostWire's telluride as a fallback."""
import glob
import os
import re
import shutil
import subprocess
import tempfile
import threading
import time

import yt_dlp

from . import fastdns
from .soulseek import norm, words

CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def aria_processes(folder):
    """The aria2c process downloading into this folder (so Stop can end it)."""
    try:
        import psutil
        out = []
        for p in psutil.Process().children(recursive=True):
            if p.name().lower().startswith("aria2c") and any(folder in a for a in p.cmdline()):
                out.append(p)
        return out
    except Exception:
        return []


def base_opts(settings):
    # IPv4 only: YouTube over IPv6 is several times slower on this connection
    opts = {"quiet": True, "no_warnings": True, "noprogress": True, "source_address": "0.0.0.0"}
    deno = settings.deno()
    if deno:
        opts["js_runtimes"] = {"deno": {"path": deno}}
    elif shutil.which("node"):
        opts["js_runtimes"] = {"node": {"path": shutil.which("node")}}
    ff = settings.ffmpeg_dir()
    if ff:
        opts["ffmpeg_location"] = ff
    return opts


def find_video(settings, track):
    """Pick the best YouTube video for a track. Returns url or None."""
    if track.youtube_url:
        return track.youtube_url
    artist = track.artists[0] if track.artists else track.artist
    title = re.sub(r"\s*[\(\[]feat.*?[\)\]]", "", track.title, flags=re.I)
    q = f"{artist} - {title} audio" if artist else f"{title} audio"
    opts = dict(base_opts(settings), extract_flat=True, skip_download=True)
    with yt_dlp.YoutubeDL(opts) as y:
        res = y.extract_info(f"ytsearch8:{q}", download=False)
    tw, aw = set(words(title)), set(words(artist))
    best, best_score = None, -1e9
    for e in res.get("entries") or []:
        if not e:
            continue
        et = norm(e.get("title", ""))
        ch = (e.get("channel") or e.get("uploader") or "")
        ew = set(et.split()) | set(norm(ch).split())
        score = 0.0
        score += 30 * len(tw & ew) / max(len(tw), 1)
        score += 15 * len(aw & ew) / max(len(aw), 1)
        if ch.endswith(" - Topic"):
            score += 25
        if "official audio" in et or "audio" in et:
            score += 5
        for bad in ("live", "remix", "cover", "karaoke", "sped up", "slowed", "reaction", "8d", "nightcore", "instrumental"):
            if bad in et and bad not in norm(track.title):
                score -= 25
        d = e.get("duration")
        if track.duration and d:
            diff = abs(d - track.duration)
            score -= 40 if diff > 15 else diff
        if score > best_score:
            best, best_score = e, score
    if not best:
        return None
    if not track.artist:          # came from a search link: name the song after what was found
        from .resolver import _split_title
        track.artist, track.title = _split_title(best.get("title", ""), best.get("channel") or best.get("uploader"))
        track.duration = best.get("duration") or 0
    return best.get("url") if (best.get("url") or "").startswith("http") else f"https://www.youtube.com/watch?v={best['id']}"


def match_bitrate(acodec, abr):
    """MP3 bitrate that keeps what YouTube's stream has, without blowing it up: MP3 needs a bit more
    bitrate than Opus/AAC for the same sound, so ~1.4x for Opus and ~1.2x for AAC, rounded up to a
    standard MP3 bitrate."""
    factor = 1.4 if (acodec or "").startswith("opus") else 1.2
    want = abr * factor
    for b in (128, 160, 192, 224, 256, 320):
        if b >= want:
            return b
    return 320


def it_frac(d):
    tot = d.get("total_bytes") or d.get("total_bytes_estimate") or 0
    return (d.get("downloaded_bytes") or 0) / tot if tot else 0


def ytdlp_download(settings, url, progress, cancelled, paused=lambda: False):
    """Download best audio as MP3 (bitrate from settings) into a temp folder; returns file path."""
    setting = str(settings["youtube_mp3_kbps"] or "auto")
    kbps = setting if setting != "auto" else "192"     # replaced once the stream's bitrate is known
    tmp = tempfile.mkdtemp(prefix="md98_")
    state = {"kbps": kbps}

    def hook(d):
        if cancelled():
            raise yt_dlp.utils.DownloadCancelled("cancelled")
        while paused() and not cancelled():       # built-in downloader: just hold it here
            progress(it_frac(d), "Paused", speed=0, eta=None)
            time.sleep(0.5)
        info = d.get("info_dict") or {}
        src = (info.get("acodec") or "").split(".")[0]
        abr = info.get("abr")
        quality = f"MP3 {state['kbps']} ← YT {src.capitalize()} {abr:.0f}k" if src and abr else f"MP3 {state['kbps']}"
        if d.get("status") == "downloading":
            tot = d.get("total_bytes") or d.get("total_bytes_estimate") or 0
            frac = (d.get("downloaded_bytes") or 0) / tot if tot else 0
            progress(frac, f"YouTube {frac:.0%}" if tot else "YouTube downloading...",
                     quality=quality, size=tot, speed=d.get("speed") or 0, eta=d.get("eta"))
        elif d.get("status") == "finished":
            progress(0.99, "Converting to MP3...", quality=quality, speed=0, eta=None)

    opts = dict(base_opts(settings),
                format="bestaudio/best",
                outtmpl=os.path.join(tmp, "%(id)s.%(ext)s"),
                progress_hooks=[hook],
                noplaylist=True,
                postprocessors=[{"key": "FFmpegExtractAudio", "preferredcodec": "mp3", "preferredquality": kbps}])
    limit = int(settings["max_download_kbps"] or 0) // max(1, int(settings["youtube_parallel"] or 1))
    if limit:
        opts["ratelimit"] = limit * 1024
    aria = settings.aria2c()
    if aria:
        opts["external_downloader"] = {"default": aria}
        opts["external_downloader_args"] = {"aria2c": ["-x", "4", "-s", "4", "-k", "1M", "--console-log-level=warn", "--summary-interval=0",
                                                       *fastdns.aria2_args(),
                                                       *([f"--max-download-limit={limit}K"] if limit else [])]}
    # aria2c gives yt-dlp no progress, so learn the size/codec just before the download
    # starts and watch the file grow ourselves.
    meta = {}

    class Capture(yt_dlp.postprocessor.PostProcessor):
        def run(self, info):
            meta["size"] = info.get("filesize") or info.get("filesize_approx") or 0
            if setting == "auto" and info.get("abr"):
                state["kbps"] = str(match_bitrate(info.get("acodec"), info["abr"]))
                for pp in self._downloader._pps.get("post_process", []):
                    if isinstance(pp, yt_dlp.postprocessor.FFmpegExtractAudioPP):
                        pp._preferredquality = float(state["kbps"])
            kbps = state["kbps"]
            meta["quality"] = (f"MP3 {kbps} ← YT {(info.get('acodec') or '').split('.')[0].capitalize()} {info['abr']:.0f}k"
                               if info.get("abr") else f"MP3 {kbps}")
            return [], info

    stop = threading.Event()

    def watch():
        samples, suspended = [], False
        while not stop.wait(0.5):
            if cancelled():
                for p in aria_processes(tmp):
                    p.kill()
            if paused() != suspended:              # pause / resume aria2c itself
                suspended = paused()
                for p in aria_processes(tmp):
                    try:
                        p.suspend() if suspended else p.resume()
                    except Exception:
                        pass
            if suspended:
                progress(None, "Paused", speed=0, eta=None)
                samples = []
                continue
            got = sum(os.path.getsize(f) for f in glob.glob(os.path.join(tmp, "*"))
                      if not f.endswith((".mp3", ".aria2")) and os.path.isfile(f))
            if not got or not meta:
                continue
            now = time.time()
            samples.append((now, got))
            samples = [s for s in samples if now - s[0] <= 3]
            dt = samples[-1][0] - samples[0][0]
            speed = (samples[-1][1] - samples[0][1]) / dt if dt > 0.4 else 0
            total = meta.get("size") or 0
            frac = min(got / total, 0.99) if total else 0
            progress(frac, f"YouTube {frac:.0%} (aria2c)", quality=meta["quality"], size=total, speed=speed,
                     eta=(total - got) / speed if speed and total else None)

    def run(o):
        with yt_dlp.YoutubeDL(o) as y:
            y.add_post_processor(Capture(), when="before_dl")
            y.download([url])

    watcher = threading.Thread(target=watch, daemon=True)
    if aria:
        watcher.start()
    try:
        run(opts)
    except Exception as ex:
        if cancelled():
            raise
        if aria:
            # aria2c can't handle every stream type; retry with the built-in downloader
            stop.set()
            opts.pop("external_downloader", None)
            run(opts)
        else:
            raise
    finally:
        stop.set()
    if cancelled():
        raise RuntimeError("cancelled")
    files = glob.glob(os.path.join(tmp, "*.mp3"))
    if not files:
        raise RuntimeError("yt-dlp produced no file")
    return files[0]


def telluride_download(settings, url, progress, cancelled):
    """FrostWire's telluride (bundled yt-dlp). Runs in a temp folder; returns file path."""
    exe = settings.telluride()
    if not exe:
        raise RuntimeError("FrostWire telluride.exe not found")
    tmp = tempfile.mkdtemp(prefix="md98_fw_")
    env = dict(os.environ)
    ff = settings.ffmpeg_dir()
    if ff:
        env["PATH"] = ff + os.pathsep + env.get("PATH", "")
    progress(0, "FrostWire (telluride) downloading...")
    p = subprocess.Popen([exe, "--audio-only", url], cwd=tmp, env=env, stdout=subprocess.PIPE,
                         stderr=subprocess.STDOUT, creationflags=CREATE_NO_WINDOW, text=True, errors="replace")
    for line in p.stdout:
        if cancelled():
            p.kill()
            raise RuntimeError("cancelled")
        m = re.search(r"(\d+(?:\.\d+)?)%", line)
        if m:
            f = float(m.group(1)) / 100
            progress(f, f"FrostWire {f:.0%}", quality="MP3")
    p.wait()
    files = [f for f in glob.glob(os.path.join(tmp, "*")) if f.lower().endswith((".mp3", ".m4a", ".opus", ".webm", ".ogg"))]
    if p.returncode != 0 or not files:
        raise RuntimeError(f"telluride failed (exit {p.returncode})")
    mp3 = [f for f in files if f.lower().endswith(".mp3")]
    return (mp3 or files)[0]
