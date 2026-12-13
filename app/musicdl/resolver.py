"""Turn a Spotify / YouTube Music link into a list of tracks."""
import base64
import hashlib
import http.server
import json
import re
import secrets
import threading
import time
import urllib.parse
import webbrowser
from dataclasses import dataclass, field

import httpx

UA = {"User-Agent": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36"}


@dataclass
class Track:
    artist: str
    title: str
    album: str = ""
    duration: float = 0.0          # seconds
    youtube_url: str = ""           # set when the source itself is YouTube
    number: int = 0                 # position in playlist/album
    artists: list = field(default_factory=list)
    cover: str = ""                 # album art URL if known
    uri: str = ""                   # spotify:track:... (lets us look up art later)
    track_no: int = 0               # number on its album (for tags)
    disc_no: int = 0
    year: str = ""
    album_artist: str = ""

    @property
    def label(self):
        return f"{self.artist} - {self.title}" if self.artist else self.title


@dataclass
class Collection:
    name: str
    kind: str          # track / album / playlist
    source: str        # spotify / youtube
    tracks: list


class ResolveError(Exception):
    pass


# --------------------------------------------------------------------------- Spotify
LIKED_URL = "spotify:liked"
SPOTIFY_RE = re.compile(r"(?:open\.spotify\.com/(?:intl-[a-z-]+/)?(?:embed/)?|spotify:)(track|album|playlist)[/:]([A-Za-z0-9]{22})")


class Spotify:
    def __init__(self, settings):
        self.s = settings
        self._token = None
        self._token_exp = 0

    # ---- auth --------------------------------------------------------------
    def logged_in(self):
        return bool(self.s["spotify_client_id"] and self.s["spotify_refresh_token"])

    def login(self, timeout=180):
        """Spotify login with PKCE. Opens the browser; waits for the redirect on 127.0.0.1."""
        cid = self.s["spotify_client_id"]
        if not cid:
            raise ResolveError("Enter your Spotify Client ID in Settings first.")
        port = self.s["spotify_redirect_port"]
        redirect = f"http://127.0.0.1:{port}/callback"
        verifier = secrets.token_urlsafe(64)
        challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).rstrip(b"=").decode()
        state = secrets.token_urlsafe(16)
        result = {}

        class H(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                q = urllib.parse.parse_qs(urllib.parse.urlparse(self.path).query)
                if q.get("state", [""])[0] == state:
                    result["code"] = q.get("code", [""])[0]
                    result["error"] = q.get("error", [""])[0]
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.end_headers()
                self.wfile.write(b"<h3>Done. You can close this tab and go back to Music Downloader 98.</h3>")

            def log_message(self, *a):
                pass

        srv = http.server.HTTPServer(("127.0.0.1", port), H)
        srv.timeout = 1
        url = "https://accounts.spotify.com/authorize?" + urllib.parse.urlencode({
            "client_id": cid, "response_type": "code", "redirect_uri": redirect,
            "code_challenge_method": "S256", "code_challenge": challenge, "state": state,
            "scope": "playlist-read-private playlist-read-collaborative user-library-read",
        })
        webbrowser.open(url)
        end = time.time() + timeout
        try:
            while "code" not in result and time.time() < end:
                srv.handle_request()
        finally:
            srv.server_close()
        if not result.get("code"):
            raise ResolveError("Spotify login failed or timed out: " + (result.get("error") or "no answer"))
        r = httpx.post("https://accounts.spotify.com/api/token", data={
            "grant_type": "authorization_code", "code": result["code"], "redirect_uri": redirect,
            "client_id": cid, "code_verifier": verifier})
        r.raise_for_status()
        tok = r.json()
        self._token, self._token_exp = tok["access_token"], time.time() + tok["expires_in"] - 60
        self.s.update({"spotify_refresh_token": tok.get("refresh_token", "")})

    def _access_token(self):
        if self._token and time.time() < self._token_exp:
            return self._token
        cid = self.s["spotify_client_id"]
        if cid and self.s["spotify_refresh_token"]:
            r = httpx.post("https://accounts.spotify.com/api/token", data={
                "grant_type": "refresh_token", "refresh_token": self.s["spotify_refresh_token"], "client_id": cid})
            if r.status_code == 200:
                tok = r.json()
                if tok.get("refresh_token"):
                    self.s.update({"spotify_refresh_token": tok["refresh_token"]})
                self._token, self._token_exp = tok["access_token"], time.time() + tok["expires_in"] - 60
                return self._token
        secret = self.s["spotify_client_secret"] if cid else ""
        if cid and secret:
            r = httpx.post("https://accounts.spotify.com/api/token", data={"grant_type": "client_credentials"},
                           auth=(cid, secret))
            if r.status_code == 200:
                tok = r.json()
                self._token, self._token_exp = tok["access_token"], time.time() + tok["expires_in"] - 60
                return self._token
        return None

    def _get(self, url):
        tok = self._access_token()
        if not tok:
            raise ResolveError("no token")
        r = httpx.get(url if url.startswith("http") else "https://api.spotify.com/v1" + url,
                      headers={"Authorization": f"Bearer {tok}"}, timeout=30)
        if r.status_code != 200:
            raise ResolveError(f"Spotify API {r.status_code}: {r.text[:200]}")
        return r.json()

    @staticmethod
    def _from_api_track(t, album_name="", n=0):
        artists = [a["name"] for a in t.get("artists", [])]
        imgs = (t.get("album") or {}).get("images") or []
        return Track(artist=", ".join(artists[:2]), artists=artists, title=t.get("name", ""),
                     album=album_name or (t.get("album") or {}).get("name", ""),
                     duration=(t.get("duration_ms") or 0) / 1000, number=n,
                     cover=imgs[0]["url"] if imgs else "", uri=t.get("uri", ""),
                     track_no=t.get("track_number") or 0, disc_no=t.get("disc_number") or 0,
                     year=((t.get("album") or {}).get("release_date") or "")[:4],
                     album_artist=(((t.get("album") or {}).get("artists") or [{}])[0]).get("name", ""))

    def _api(self, kind, sid):
        if kind == "track":
            t = self._get(f"/tracks/{sid}")
            return Collection(t["name"], kind, "spotify", [self._from_api_track(t, n=1)])
        if kind == "album":
            a = self._get(f"/albums/{sid}")
            tracks, page = [], a["tracks"]
            while True:
                for t in page["items"]:
                    tracks.append(self._from_api_track(t, a["name"], len(tracks) + 1))
                    if a.get("images"):
                        tracks[-1].cover = a["images"][0]["url"]
                if not page.get("next"):
                    break
                page = self._get(page["next"])
            return Collection(f'{", ".join(x["name"] for x in a["artists"][:2])} - {a["name"]}', kind, "spotify", tracks)
        meta = self._get(f"/playlists/{sid}?fields=name")
        tracks = []
        try:
            page = self._get(f"/playlists/{sid}/items?limit=50")
        except ResolveError:
            page = self._get(f"/playlists/{sid}/tracks?limit=50")
        while True:
            for it in page["items"]:
                t = it.get("item") or it.get("track")
                if t and t.get("type", "track") == "track" and t.get("name"):
                    tracks.append(self._from_api_track(t, n=len(tracks) + 1))
            if not page.get("next"):
                break
            page = self._get(page["next"])
        return Collection(meta["name"], kind, "spotify", tracks)

    @staticmethod
    def _embed(kind, sid):
        r = httpx.get(f"https://open.spotify.com/embed/{kind}/{sid}", headers=UA, follow_redirects=True, timeout=30)
        m = re.search(r'<script id="__NEXT_DATA__"[^>]*>(.*?)</script>', r.text, re.S)
        if not m:
            raise ResolveError("Could not read the Spotify page (is the link public?)")
        e = json.loads(m.group(1))["props"]["pageProps"]["state"]["data"]["entity"]
        name = e.get("name") or e.get("title") or "Spotify"
        srcs = (e.get("coverArt") or {}).get("sources") or []
        cover = max(srcs, key=lambda x: x.get("width") or 0)["url"] if srcs and kind != "playlist" else ""
        if kind == "track":
            artists = [a["name"] for a in e.get("artists") or []]
            return Collection(name, kind, "spotify", [Track(", ".join(artists[:2]), name, "", (e.get("duration") or 0) / 1000,
                                                            number=1, artists=artists, cover=cover,
                                                            uri=e.get("uri", ""))])
        tracks = []
        for t in e.get("trackList") or []:
            artists = [a.strip() for a in (t.get("subtitle") or "").replace(" ", " ").split(",") if a.strip()]
            tracks.append(Track(", ".join(artists[:2]), t.get("title", ""), name if kind == "album" else "",
                                (t.get("duration") or 0) / 1000, number=len(tracks) + 1, artists=artists,
                                cover=cover, uri=t.get("uri", "")))
        if kind == "album" and e.get("subtitle"):
            name = f'{e["subtitle"]} - {name}'
        return Collection(name, kind, "spotify", tracks)

    def my_playlists(self):
        """The signed-in user's own and followed playlists, plus Liked Songs at the top."""
        out = []
        liked = self._get("/me/tracks?limit=1")
        out.append({"url": LIKED_URL, "name": "Liked Songs", "count": liked.get("total", 0), "owner": "you", "image": "", "mine": True})
        me = self._get("/me").get("id")
        page = self._get("/me/playlists?limit=50")
        while True:
            for p in page.get("items") or []:
                if not p:
                    continue
                owner = (p.get("owner") or {}).get("id")
                out.append({"url": f"https://open.spotify.com/playlist/{p['id']}", "name": p["name"],
                            "count": ((p.get("tracks") or p.get("items") or {}) or {}).get("total", 0),
                            "owner": (p.get("owner") or {}).get("display_name") or owner,
                            "image": ((p.get("images") or [{}])[0] or {}).get("url", ""),
                            "mine": owner == me or p.get("collaborative", False)})
            if not page.get("next"):
                break
            page = self._get(page["next"])
        return out

    def liked(self):
        tracks, page = [], self._get("/me/tracks?limit=50")
        while True:
            for x in page.get("items") or []:
                if x and x.get("track"):
                    tracks.append(self._from_api_track(x["track"], n=len(tracks) + 1))
            if not page.get("next"):
                break
            page = self._get(page["next"])
        return Collection("Liked Songs", "playlist", "spotify", tracks)

    def resolve(self, url, log):
        m = SPOTIFY_RE.search(url)
        if not m:
            raise ResolveError("That doesn't look like a Spotify track, album or playlist link.")
        kind, sid = m.groups()
        api_refused = False
        if self.s["spotify_client_id"]:
            try:
                col = self._api(kind, sid)
                log(f"Spotify: read '{col.name}' through your developer keys ({len(col.tracks)} songs).")
                return col
            except Exception as ex:
                from . import fastdns
                if fastdns.is_network_error(ex) or "10060" in str(ex):
                    raise          # connection trouble: wait and read again rather than settle for 100 songs
                api_refused = "403" in str(ex) or "404" in str(ex)
                log(f"Spotify API didn't work ({ex}); reading the public page instead.")
        col = self._embed(kind, sid)
        if kind == "playlist" and len(col.tracks) >= 100:
            if api_refused:
                log("Note: Spotify only lets apps read the full list of playlists you own or collaborate on "
                    "(Spotify's rule since 2026), so this one stops at 100 songs. To get all of it: in Spotify, "
                    "open the playlist, ... > Add to other playlist > New playlist, then paste the new playlist's link.")
            else:
                log("Note: without Spotify developer keys, only the first 100 tracks of a playlist can be read.")
        return col


# --------------------------------------------------------------------------- YouTube / YouTube Music
YT_RE = re.compile(r"(youtube\.com|youtu\.be)")


def _clean_channel(c):
    c = (c or "").strip()
    return c[:-8] if c.endswith(" - Topic") else c


def _split_title(title, channel):
    """'Artist - Song (Official Video)' -> (artist, song)."""
    t = re.sub(r"\s*[\(\[](official|lyric|audio|music|video|hd|hq|visualizer)[^\)\]]*[\)\]]", "", title, flags=re.I).strip()
    if " - " in t:
        a, b = t.split(" - ", 1)
        return a.strip(), b.strip()
    return _clean_channel(channel), t


def resolve_youtube(url, ydl_opts_base):
    import yt_dlp
    u = urllib.parse.urlparse(url)
    q = urllib.parse.parse_qs(u.query)
    # A search page: treat the search words as one song to find
    words_q = (q.get("q") or q.get("search_query") or [""])[0]
    if words_q and ("/search" in u.path or "/results" in u.path):
        return Collection(words_q, "track", "youtube", [Track("", words_q, number=1)])
    opts = dict(ydl_opts_base, quiet=True, no_warnings=True, extract_flat="in_playlist", skip_download=True)
    vid = (q.get("v") or [""])[0] or (u.path.strip("/") if "youtu.be" in u.netloc else "")
    lst = (q.get("list") or [""])[0]
    if vid and (not lst or lst.startswith("RD")):
        # One song. YouTube Music adds an endless "radio" mix (list=RD...) to song links: ignore it,
        # and skip format lookup since only the title and length are needed here.
        with yt_dlp.YoutubeDL(dict(opts, noplaylist=True)) as y:
            info = y.extract_info(f"https://www.youtube.com/watch?v={vid}", download=False, process=False)
    else:
        if "/browse/" not in url:      # yt-dlp reads watch/playlist links best from www.youtube.com
            url = url.replace("music.youtube.com", "www.youtube.com")
        with yt_dlp.YoutubeDL(opts) as y:
            info = y.extract_info(url, download=False)
    entries = info.get("entries")
    if entries is None:
        entries, kind = [info], "track"
    else:
        entries, kind = [e for e in entries if e], "playlist"
    name = info.get("title") or "YouTube"
    is_album = name.startswith("Album - ") or "MPREb" in url or "list=OLAK5uy" in url
    name = re.sub(r"^Album - ", "", name)
    if is_album and kind == "playlist":
        kind = "album"
    tracks = []
    for e in entries:
        vid = e.get("id")
        vurl = e.get("url") if (e.get("url") or "").startswith("http") else f"https://www.youtube.com/watch?v={vid}"
        if e.get("track") and (e.get("artists") or e.get("artist")):
            artists = e.get("artists") or [e.get("artist")]
            artist, title = ", ".join(artists[:2]), e["track"]
        elif (e.get("channel") or e.get("uploader") or "").endswith(" - Topic"):
            artist, title = _clean_channel(e.get("channel") or e.get("uploader")), e.get("title", "")
        else:
            artist, title = _split_title(e.get("title", ""), e.get("channel") or e.get("uploader"))
        tracks.append(Track(artist, title, e.get("album") or (name if kind == "album" else ""),
                            e.get("duration") or 0, youtube_url=vurl, number=len(tracks) + 1))
    if kind == "album" and tracks and tracks[0].artist:
        name = f"{tracks[0].artist} - {name}"
    return Collection(tracks[0].label if kind == "track" else name, kind, "youtube", tracks)


# ---------------------------------------------------------------- Deezer (public API, no account needed)
DEEZER_RE = re.compile(r"deezer\.com/(?:[a-z]{2}/)?(track|album|playlist)/(\d+)")


def deezer_api(path, **params):
    r = httpx.get("https://api.deezer.com" + path, params=params, timeout=20)
    r.raise_for_status()
    d = r.json()
    if isinstance(d, dict) and d.get("error"):
        raise ResolveError(f"Deezer: {d['error'].get('message', d['error'])}")
    return d


def deezer_track(t, album=None, n=0):
    album = album or t.get("album") or {}
    return Track(artist=(t.get("artist") or {}).get("name", ""), title=t.get("title", ""),
                 album=album.get("title", ""), duration=t.get("duration") or 0, number=n,
                 artists=[(t.get("artist") or {}).get("name", "")], cover=album.get("cover_xl") or album.get("cover_big") or "",
                 track_no=t.get("track_position") or 0, disc_no=t.get("disk_number") or 0,
                 year=(album.get("release_date") or "")[:4],
                 album_artist=(album.get("artist") or {}).get("name", ""))


def resolve_deezer(url):
    kind, did = DEEZER_RE.search(url).groups()
    if kind == "track":
        t = deezer_api(f"/track/{did}")
        return Collection(t["title"], "track", "deezer", [deezer_track(t, n=1)])
    d = deezer_api(f"/{kind}/{did}")
    tracks, page = [], d.get("tracks") or {}
    items = list(page.get("data") or [])
    nxt = page.get("next")
    while nxt:
        page = httpx.get(nxt, timeout=20).json()
        items += page.get("data") or []
        nxt = page.get("next")
    for n, t in enumerate(items, 1):
        tracks.append(deezer_track(t, d if kind == "album" else None, n))
    name = f"{(d.get('artist') or {}).get('name', '')} - {d['title']}" if kind == "album" else d["title"]
    return Collection(name, kind, "deezer", tracks)
