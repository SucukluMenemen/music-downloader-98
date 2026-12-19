"""Album art: find a cover for a track and embed it (600x600 JPEG, which iPods handle well)."""
import os
import re
import subprocess
import tempfile

import httpx

CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
UA = {"User-Agent": "Mozilla/5.0"}


def cover_url(track):
    if track.cover:
        return track.cover
    if track.uri.startswith("spotify:track:"):
        try:
            r = httpx.get("https://open.spotify.com/oembed", params={"url": track.uri}, timeout=15)
            if r.status_code == 200 and r.json().get("thumbnail_url"):
                return r.json()["thumbnail_url"]
        except Exception:
            pass
    m = re.search(r"(?:v=|youtu\.be/)([\w-]{11})", track.youtube_url or "")
    if m:
        return f"https://i.ytimg.com/vi/{m.group(1)}/maxresdefault.jpg"
    return ""


def fetch_jpeg(url, ffmpeg_dir):
    """Download the image and make it a centred 600x600 JPEG (YouTube thumbnails are 16:9)."""
    r = httpx.get(url, headers=UA, timeout=20, follow_redirects=True)
    if r.status_code != 200 and "maxresdefault" in url:
        r = httpx.get(url.replace("maxresdefault", "hqdefault"), headers=UA, timeout=20)
    r.raise_for_status()
    ffmpeg = os.path.join(ffmpeg_dir, "ffmpeg.exe" if os.name == "nt" else "ffmpeg") if ffmpeg_dir else "ffmpeg"
    with tempfile.TemporaryDirectory(prefix="md98_art_") as d:
        src, dst = os.path.join(d, "in"), os.path.join(d, "out.jpg")
        open(src, "wb").write(r.content)
        p = subprocess.run([ffmpeg, "-y", "-loglevel", "error", "-i", src, "-vf",
                            "crop='min(iw,ih)':'min(iw,ih)',scale=600:600", "-q:v", "3", dst],
                           capture_output=True, creationflags=CREATE_NO_WINDOW)
        if p.returncode == 0 and os.path.exists(dst):
            return open(dst, "rb").read()
    return r.content if r.headers.get("content-type", "").startswith("image/jpeg") else None


def has_art(path):
    import mutagen
    f = mutagen.File(path)
    if f is None:
        return False
    if path.lower().endswith(".flac"):
        return bool(f.pictures)
    if path.lower().endswith(".mp3"):
        return bool(f.tags and f.tags.getall("APIC"))
    if path.lower().endswith(".m4a"):
        return bool(f.tags and f.tags.get("covr"))
    return True


def embed(path, jpeg):
    low = path.lower()
    if low.endswith(".mp3"):
        from mutagen.id3 import APIC, ID3, ID3NoHeaderError
        try:
            tags = ID3(path)
        except ID3NoHeaderError:
            tags = ID3()
        tags.delall("APIC")
        tags.add(APIC(encoding=3, mime="image/jpeg", type=3, desc="Cover", data=jpeg))
        tags.save(path, v2_version=3)          # ID3 v2.3: what iPods and MusicBee read best
    elif low.endswith(".flac"):
        from mutagen.flac import FLAC, Picture
        f = FLAC(path)
        pic = Picture()
        pic.type, pic.mime, pic.width, pic.height, pic.depth, pic.data = 3, "image/jpeg", 600, 600, 24, jpeg
        f.clear_pictures()
        f.add_picture(pic)
        f.save()
    elif low.endswith(".m4a"):
        from mutagen.mp4 import MP4, MP4Cover
        f = MP4(path)
        f["covr"] = [MP4Cover(jpeg, imageformat=MP4Cover.FORMAT_JPEG)]
        f.save()


def add_cover(path, track, ffmpeg_dir, force=False):
    """Embed art unless the file already has some. Returns True when art was added."""
    if not force and has_art(path):
        return False
    url = cover_url(track)
    if not url:
        return False
    jpeg = fetch_jpeg(url, ffmpeg_dir)
    if not jpeg:
        return False
    embed(path, jpeg)
    return True


# ------------------------------------------------------------------ small covers for Rockbox
def _small_jpeg(data, size, limit=None):
    """Square, at most size x size, baseline (non-progressive) JPEG: Rockbox can't decode
    progressive JPEGs and runs out of memory on big pictures."""
    import io
    from PIL import Image
    im = Image.open(io.BytesIO(data)).convert("RGB")
    w, h = im.size
    side = min(w, h)
    im = im.crop(((w - side) // 2, (h - side) // 2, (w - side) // 2 + side, (h - side) // 2 + side))
    if side > size:
        im = im.resize((size, size), Image.LANCZOS)
    for q in (85, 75, 65, 55):
        out = io.BytesIO()
        im.save(out, "JPEG", quality=q, optimize=True, progressive=False)
        if not limit or out.tell() <= limit:
            break
    return out.getvalue(), min(side, size)


def _first_good(pics, size, limit=None):
    """The front cover (or any picture) that is a readable image, made small."""
    for p in sorted(pics, key=lambda p: getattr(p, "type", 3) != 3):
        try:
            return p, _small_jpeg(p.data, size, limit)[0]
        except Exception:
            continue
    raise ValueError("no readable cover image")


def _is_progressive(data):
    i = 2
    while i + 4 <= len(data) and data[i] == 0xFF:
        marker = data[i + 1]
        if marker in (0xC2, 0xC6, 0xCA, 0xCE):
            return True
        if marker in (0xC0, 0xC1, 0xDA):
            return False
        i += 2 + int.from_bytes(data[i + 2:i + 4], "big")
    return False


def _needs_work(pics_data, size_limit):
    return len(pics_data) > 1 or any(len(d) > size_limit or _is_progressive(d) for d in pics_data)


def shrink(path, size=500, limit=200_000):
    """Keep one cover, at most size x size, small and baseline: huge or progressive embedded art
    makes Rockbox on small iPods run out of memory. Audio is not touched.
    Returns the JPEG now embedded (or None if the file has no picture / was left as it is)."""
    ext = os.path.splitext(path)[1].lower()
    if ext == ".mp3":
        from mutagen.id3 import ID3, ID3NoHeaderError
        try:
            tags = ID3(path)
        except ID3NoHeaderError:
            return None
        pics = tags.getall("APIC")
        if not pics or not _needs_work([p.data for p in pics], limit):
            return None
        front, jpeg = _first_good(pics, size, limit)
        tags.delall("APIC")
        front.data, front.mime, front.type = jpeg, "image/jpeg", 3
        tags.add(front)
        tags.save(path, v2_version=3)
        return jpeg
    if ext == ".flac":
        from mutagen.flac import FLAC, Picture
        f = FLAC(path)
        if not f.pictures or not _needs_work([p.data for p in f.pictures], limit):
            return None
        front, jpeg = _first_good(f.pictures, size, limit)
        pic = Picture()
        pic.type, pic.mime, pic.width, pic.height, pic.depth, pic.data = 3, "image/jpeg", size, size, 24, jpeg
        f.clear_pictures()
        f.add_picture(pic)
        f.save()
        return jpeg
    if ext == ".m4a":
        from mutagen.mp4 import MP4, MP4Cover
        f = MP4(path)
        covers = f.tags.get("covr") if f.tags else None
        if not covers or not _needs_work([bytes(c) for c in covers], limit):
            return None
        jpeg, _ = _small_jpeg(bytes(covers[0]), size, limit)
        f.tags["covr"] = [MP4Cover(jpeg, imageformat=MP4Cover.FORMAT_JPEG)]
        f.save()
        return jpeg
    return None


def picture(path):
    """The embedded front cover bytes of a song, or None."""
    import mutagen
    try:
        f = mutagen.File(path)
        if f is None:
            return None
        if getattr(f, "pictures", None):
            return f.pictures[0].data
        tags = f.tags
        if tags is not None and hasattr(tags, "getall") and tags.getall("APIC"):
            return tags.getall("APIC")[0].data
        if tags is not None and tags.get("covr"):
            return bytes(tags["covr"][0])
    except Exception:
        pass
    return None


IPOD_ART = 200          # px: plenty for an iPod screen, light on Rockbox's memory
IPOD_ART_BYTES = 40_000


def for_ipod(path):
    """Make the iPod's copy of a song carry one small baseline cover. Returns that cover's JPEG
    (for the album folder's cover.jpg) or None when the song has no picture."""
    jpeg = shrink(path, IPOD_ART, IPOD_ART_BYTES)
    if jpeg is None:
        data = picture(path)
        if data is None:
            return None
        try:
            jpeg = _small_jpeg(data, IPOD_ART, IPOD_ART_BYTES)[0]
            if len(data) <= IPOD_ART_BYTES and not _is_progressive(data):
                jpeg = data
        except Exception:
            return None
    return jpeg
