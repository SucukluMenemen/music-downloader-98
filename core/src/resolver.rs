//! Turn a Spotify, Apple Music, YouTube (Music) or Deezer link into a list of tracks.
use crate::http::{self, BROWSER_UA};
use crate::settings::Settings;
use crate::track::{Collection, Track};
use crate::ytdlp;
use base64::Engine;
use rand::RngCore;
use regex::Regex;
use serde_json::{json, Value};
use sha2::Digest;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub const LIKED_URL: &str = "spotify:liked";
pub static SPOTIFY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:open\.spotify\.com/(?:intl-[a-z-]+/)?(?:embed/)?|spotify:)(track|album|playlist)[/:]([A-Za-z0-9]{22})").unwrap()
});
pub static YT_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(youtube\.com|youtu\.be)").unwrap());
pub static DEEZER_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"deezer\.com/(?:[a-z]{2}/)?(track|album|playlist)/(\d+)").unwrap());

pub static APPLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:music|itunes)\.apple\.com/(?:([a-z]{2})/)?(album|song|playlist)/(?:[^/?#]+/)?(?:id)?(pl\.[A-Za-z0-9-]+|\d+)").unwrap()
});

fn s(v: &Value) -> String {
    v.as_str().unwrap_or("").to_owned()
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ---------------------------------------------------------------------------- Spotify
pub struct Spotify {
    settings: Arc<Settings>,
    token: Mutex<Option<(String, f64)>>,
}

impl Spotify {
    pub fn new(settings: Arc<Settings>) -> Self {
        Spotify { settings, token: Mutex::new(None) }
    }

    pub fn forget_token(&self) {
        *self.token.lock().unwrap() = None;
    }

    pub fn logged_in(&self) -> bool {
        !self.settings.str("spotify_client_id").is_empty() && !self.settings.str("spotify_refresh_token").is_empty()
    }

    /// Spotify login with PKCE. Opens the browser and waits for the redirect on 127.0.0.1.
    pub fn login(&self, open_url: &dyn Fn(&str)) -> Result<(), String> {
        let cid = self.settings.str("spotify_client_id");
        if cid.is_empty() {
            return Err("Enter your Spotify Client ID in Settings first.".into());
        }
        let port = self.settings.i64("spotify_redirect_port");
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let mut raw = [0u8; 64];
        rand::rng().fill_bytes(&mut raw);
        let verifier = b64.encode(raw);
        let challenge = b64.encode(sha2::Sha256::digest(verifier.as_bytes()));
        let mut st = [0u8; 16];
        rand::rng().fill_bytes(&mut st);
        let state = b64.encode(st);
        let listener = TcpListener::bind(("127.0.0.1", port as u16)).map_err(|e| format!("Couldn't listen on port {port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let q = [
            ("client_id", cid.as_str()),
            ("response_type", "code"),
            ("redirect_uri", redirect.as_str()),
            ("code_challenge_method", "S256"),
            ("code_challenge", challenge.as_str()),
            ("state", state.as_str()),
            ("scope", "playlist-read-private playlist-read-collaborative user-library-read"),
        ];
        let query = q.iter().map(|(k, v)| format!("{k}={}", urlencoding::encode(v))).collect::<Vec<_>>().join("&");
        open_url(&format!("https://accounts.spotify.com/authorize?{query}"));
        let end = Instant::now() + Duration::from_secs(180);
        let (mut code, mut error) = (String::new(), String::new());
        while code.is_empty() && Instant::now() < end {
            match listener.accept() {
                Ok((mut sock, _)) => {
                    let _ = sock.set_nonblocking(false);
                    let _ = sock.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = [0u8; 8192];
                    let n = sock.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req.split_whitespace().nth(1).unwrap_or("");
                    let params = parse_query(path.split_once('?').map(|x| x.1).unwrap_or(""));
                    if params.iter().any(|(k, v)| k == "state" && *v == state) {
                        code = params.iter().find(|(k, _)| k == "code").map(|x| x.1.clone()).unwrap_or_default();
                        error = params.iter().find(|(k, _)| k == "error").map(|x| x.1.clone()).unwrap_or_default();
                        if code.is_empty() && error.is_empty() {
                            error = "no answer".into();
                        }
                    }
                    let body = "<h3>Done. You can close this tab and go back to Music Downloader 98.</h3>";
                    let _ = write!(sock, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    if !error.is_empty() {
                        break;
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(200)),
            }
        }
        if code.is_empty() {
            return Err(format!("Spotify login failed or timed out: {}", if error.is_empty() { "no answer" } else { &error }));
        }
        let r = http::post_form(
            "https://accounts.spotify.com/api/token",
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &redirect),
                ("client_id", &cid),
                ("code_verifier", &verifier),
            ],
            &[],
        )?;
        if !r.ok() {
            return Err(format!("Spotify login failed ({}): {}", r.status, r.text().chars().take(200).collect::<String>()));
        }
        let tok = r.json()?;
        *self.token.lock().unwrap() = Some((s(&tok["access_token"]), now() + tok["expires_in"].as_f64().unwrap_or(3600.0) - 60.0));
        self.settings.set("spotify_refresh_token", json!(s(&tok["refresh_token"])))
    }

    fn access_token(&self) -> Option<String> {
        if let Some((t, exp)) = self.token.lock().unwrap().clone() {
            if now() < exp {
                return Some(t);
            }
        }
        let cid = self.settings.str("spotify_client_id");
        if cid.is_empty() {
            return None;
        }
        let refresh = self.settings.str("spotify_refresh_token");
        if !refresh.is_empty() {
            if let Ok(r) = http::post_form(
                "https://accounts.spotify.com/api/token",
                &[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &cid)],
                &[],
            ) {
                if r.status == 200 {
                    if let Ok(tok) = r.json() {
                        if let Some(new) = tok["refresh_token"].as_str().filter(|t| !t.is_empty()) {
                            let _ = self.settings.set("spotify_refresh_token", json!(new));
                        }
                        let t = s(&tok["access_token"]);
                        *self.token.lock().unwrap() = Some((t.clone(), now() + tok["expires_in"].as_f64().unwrap_or(3600.0) - 60.0));
                        return Some(t);
                    }
                }
            }
        }
        let secret = self.settings.str("spotify_client_secret");
        if !secret.is_empty() {
            let basic = base64::engine::general_purpose::STANDARD.encode(format!("{cid}:{secret}"));
            if let Ok(r) = http::post_form(
                "https://accounts.spotify.com/api/token",
                &[("grant_type", "client_credentials")],
                &[("Authorization", &format!("Basic {basic}"))],
            ) {
                if r.status == 200 {
                    if let Ok(tok) = r.json() {
                        let t = s(&tok["access_token"]);
                        *self.token.lock().unwrap() = Some((t.clone(), now() + tok["expires_in"].as_f64().unwrap_or(3600.0) - 60.0));
                        return Some(t);
                    }
                }
            }
        }
        None
    }

    fn get(&self, url: &str) -> Result<Value, String> {
        let tok = self.access_token().ok_or("no token")?;
        let full = if url.starts_with("http") { url.to_owned() } else { format!("https://api.spotify.com/v1{url}") };
        let r = http::get(&full, &[], &[("Authorization", &format!("Bearer {tok}"))], 30)?;
        if r.status != 200 {
            return Err(format!("Spotify API {}: {}", r.status, r.text().chars().take(200).collect::<String>()));
        }
        r.json()
    }

    fn from_api(t: &Value, album_name: &str, n: u32) -> Track {
        let artists: Vec<String> = t["artists"].as_array().into_iter().flatten().map(|a| s(&a["name"])).collect();
        let album = &t["album"];
        let cover = album["images"].get(0).map(|i| s(&i["url"])).unwrap_or_default();
        Track {
            artist: artists.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
            title: s(&t["name"]),
            album: if album_name.is_empty() { s(&album["name"]) } else { album_name.to_owned() },
            duration: t["duration_ms"].as_f64().unwrap_or(0.0) / 1000.0,
            number: n,
            artists,
            cover,
            uri: s(&t["uri"]),
            track_no: t["track_number"].as_u64().unwrap_or(0) as u32,
            disc_no: t["disc_number"].as_u64().unwrap_or(0) as u32,
            year: s(&album["release_date"]).chars().take(4).collect(),
            album_artist: album["artists"].get(0).map(|a| s(&a["name"])).unwrap_or_default(),
            ..Default::default()
        }
    }

    fn paged(&self, mut page: Value, mut each: impl FnMut(&Value)) -> Result<(), String> {
        loop {
            for it in page["items"].as_array().into_iter().flatten() {
                each(it);
            }
            match page["next"].as_str() {
                Some(next) if !next.is_empty() => page = self.get(next)?,
                _ => return Ok(()),
            }
        }
    }

    fn api(&self, kind: &str, id: &str) -> Result<Collection, String> {
        if kind == "track" {
            let t = self.get(&format!("/tracks/{id}"))?;
            return Ok(Collection { name: s(&t["name"]), kind: kind.into(), source: "spotify".into(), tracks: vec![Self::from_api(&t, "", 1)] });
        }
        if kind == "album" {
            let a = self.get(&format!("/albums/{id}"))?;
            let name = s(&a["name"]);
            let cover = a["images"].get(0).map(|i| s(&i["url"]));
            let mut tracks = Vec::new();
            self.paged(a["tracks"].clone(), |t| {
                let mut tr = Self::from_api(t, &name, tracks.len() as u32 + 1);
                if let Some(c) = &cover {
                    tr.cover = c.clone();
                }
                tracks.push(tr);
            })?;
            let artists: Vec<String> = a["artists"].as_array().into_iter().flatten().take(2).map(|x| s(&x["name"])).collect();
            return Ok(Collection { name: format!("{} - {name}", artists.join(", ")), kind: kind.into(), source: "spotify".into(), tracks });
        }
        let meta = self.get(&format!("/playlists/{id}?fields=name"))?;
        let first = self.get(&format!("/playlists/{id}/items?limit=50")).or_else(|_| self.get(&format!("/playlists/{id}/tracks?limit=50")))?;
        let mut tracks = Vec::new();
        self.paged(first, |it| {
            let t = if it["item"].is_object() { &it["item"] } else { &it["track"] };
            if t.is_object() && t["type"].as_str().unwrap_or("track") == "track" && !s(&t["name"]).is_empty() {
                tracks.push(Self::from_api(t, "", tracks.len() as u32 + 1));
            }
        })?;
        Ok(Collection { name: s(&meta["name"]), kind: kind.into(), source: "spotify".into(), tracks })
    }

    fn embed(kind: &str, id: &str) -> Result<Collection, String> {
        let r = http::get(&format!("https://open.spotify.com/embed/{kind}/{id}"), &[], &[("User-Agent", BROWSER_UA)], 30)?;
        static NEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<script id="__NEXT_DATA__"[^>]*>(.*?)</script>"#).unwrap());
        let text = r.text();
        let m = NEXT.captures(&text).ok_or("Could not read the Spotify page (is the link public?)")?;
        let data: Value = serde_json::from_str(&m[1]).map_err(|_| "Could not read the Spotify page (is the link public?)")?;
        let e = &data["props"]["pageProps"]["state"]["data"]["entity"];
        let mut name = e["name"].as_str().or(e["title"].as_str()).unwrap_or("Spotify").to_owned();
        let cover = if kind != "playlist" {
            e["coverArt"]["sources"]
                .as_array()
                .and_then(|srcs| srcs.iter().max_by_key(|x| x["width"].as_u64().unwrap_or(0)))
                .map(|x| s(&x["url"]))
                .unwrap_or_default()
        } else {
            String::new()
        };
        if kind == "track" {
            let artists: Vec<String> = e["artists"].as_array().into_iter().flatten().map(|a| s(&a["name"])).collect();
            let t = Track {
                artist: artists.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
                title: name.clone(),
                duration: e["duration"].as_f64().unwrap_or(0.0) / 1000.0,
                number: 1,
                artists,
                cover,
                uri: s(&e["uri"]),
                ..Default::default()
            };
            return Ok(Collection { name, kind: kind.into(), source: "spotify".into(), tracks: vec![t] });
        }
        let mut tracks = Vec::new();
        for t in e["trackList"].as_array().into_iter().flatten() {
            let artists: Vec<String> =
                s(&t["subtitle"]).replace('\u{a0}', " ").split(',').map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect();
            tracks.push(Track {
                artist: artists.iter().take(2).cloned().collect::<Vec<_>>().join(", "),
                title: s(&t["title"]),
                album: if kind == "album" { name.clone() } else { String::new() },
                duration: t["duration"].as_f64().unwrap_or(0.0) / 1000.0,
                number: tracks.len() as u32 + 1,
                artists,
                cover: cover.clone(),
                uri: s(&t["uri"]),
                ..Default::default()
            });
        }
        if kind == "album" && !s(&e["subtitle"]).is_empty() {
            name = format!("{} - {name}", s(&e["subtitle"]));
        }
        Ok(Collection { name, kind: kind.into(), source: "spotify".into(), tracks })
    }

    /// The signed-in user's own and followed playlists, with Liked Songs at the top.
    pub fn my_playlists(&self) -> Result<Vec<Value>, String> {
        let liked = self.get("/me/tracks?limit=1")?;
        let mut out = vec![json!({"url": LIKED_URL, "name": "Liked Songs", "count": liked["total"].as_u64().unwrap_or(0),
                                  "owner": "you", "image": "", "mine": true})];
        let me = s(&self.get("/me")?["id"]);
        let first = self.get("/me/playlists?limit=50")?;
        self.paged(first, |p| {
            if p.is_null() {
                return;
            }
            let owner = s(&p["owner"]["id"]);
            let counts = if p["tracks"].is_object() { &p["tracks"] } else { &p["items"] };
            out.push(json!({
                "url": format!("https://open.spotify.com/playlist/{}", s(&p["id"])),
                "name": s(&p["name"]),
                "count": counts["total"].as_u64().unwrap_or(0),
                "owner": p["owner"]["display_name"].as_str().map(str::to_owned).unwrap_or(owner.clone()),
                "image": p["images"].get(0).map(|i| s(&i["url"])).unwrap_or_default(),
                "mine": owner == me || p["collaborative"].as_bool().unwrap_or(false),
            }));
        })?;
        Ok(out)
    }

    pub fn liked(&self) -> Result<Collection, String> {
        let mut tracks = Vec::new();
        let first = self.get("/me/tracks?limit=50")?;
        self.paged(first, |x| {
            if x["track"].is_object() {
                tracks.push(Self::from_api(&x["track"], "", tracks.len() as u32 + 1));
            }
        })?;
        Ok(Collection { name: "Liked Songs".into(), kind: "playlist".into(), source: "spotify".into(), tracks })
    }

    pub fn resolve(&self, url: &str, log: &dyn Fn(String)) -> Result<Collection, String> {
        let c = SPOTIFY_RE.captures(url).ok_or("That doesn't look like a Spotify track, album or playlist link.")?;
        let (kind, id) = (c[1].to_owned(), c[2].to_owned());
        let mut api_refused = false;
        if !self.settings.str("spotify_client_id").is_empty() {
            match self.api(&kind, &id) {
                Ok(col) => {
                    log(format!("Spotify: read '{}' through your developer keys ({} songs).", col.name, col.tracks.len()));
                    return Ok(col);
                }
                Err(e) => {
                    if http::is_network_error(&e) {
                        return Err(e); // connection trouble: wait and read again rather than settle for 100 songs
                    }
                    api_refused = e.contains("403") || e.contains("404");
                    log(format!("Spotify API didn't work ({e}); reading the public page instead."));
                }
            }
        }
        let col = Self::embed(&kind, &id)?;
        if kind == "playlist" && col.tracks.len() >= 100 {
            if api_refused {
                log("Note: Spotify only lets apps read the full list of playlists you own or collaborate on \
                     (Spotify's rule since 2026), so this one stops at 100 songs. To get all of it: in Spotify, \
                     open the playlist, ... > Add to other playlist > New playlist, then paste the new playlist's link."
                    .into());
            } else {
                log("Note: without Spotify developer keys, only the first 100 tracks of a playlist can be read.".into());
            }
        }
        Ok(col)
    }
}

pub fn parse_query(q: &str) -> Vec<(String, String)> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            let dec = |x: &str| urlencoding::decode(&x.replace('+', " ")).map(|c| c.into_owned()).unwrap_or_else(|_| x.to_owned());
            (dec(k), dec(v))
        })
        .collect()
}

// ---------------------------------------------------------------------------- YouTube
fn clean_channel(c: &str) -> String {
    let c = c.trim();
    c.strip_suffix(" - Topic").unwrap_or(c).to_owned()
}

/// 'Artist - Song (Official Video)' -> (artist, song)
pub fn split_title(title: &str, channel: &str) -> (String, String) {
    static JUNK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\s*[\(\[](official|lyric|audio|music|video|hd|hq|visualizer)[^\)\]]*[\)\]]").unwrap());
    let t = JUNK.replace_all(title, "").trim().to_owned();
    if let Some((a, b)) = t.split_once(" - ") {
        return (a.trim().to_owned(), b.trim().to_owned());
    }
    (clean_channel(channel), t)
}

pub fn resolve_youtube(settings: &Settings, url: &str) -> Result<Collection, String> {
    let (path, query) = {
        let no_scheme = url.split("://").nth(1).unwrap_or(url);
        let (hostpath, q) = no_scheme.split_once('?').unwrap_or((no_scheme, ""));
        let path = hostpath.split_once('/').map(|x| format!("/{}", x.1)).unwrap_or_default();
        (path, parse_query(q.split('#').next().unwrap_or("")))
    };
    let get = |k: &str| query.iter().find(|(key, _)| key == k).map(|x| x.1.clone()).unwrap_or_default();
    // A search page: treat the search words as one song to find
    let words_q = if !get("q").is_empty() { get("q") } else { get("search_query") };
    if !words_q.is_empty() && (path.contains("/search") || path.contains("/results")) {
        let t = Track { title: words_q.clone(), number: 1, ..Default::default() };
        return Ok(Collection { name: words_q, kind: "track".into(), source: "youtube".into(), tracks: vec![t] });
    }
    let mut vid = get("v");
    if vid.is_empty() && url.contains("youtu.be") {
        vid = path.trim_matches('/').to_owned();
    }
    let list = get("list");
    let info = if !vid.is_empty() && (list.is_empty() || list.starts_with("RD")) {
        // One song. YouTube Music adds an endless "radio" mix (list=RD...) to song links: ignore it.
        ytdlp::info(settings, &format!("https://www.youtube.com/watch?v={vid}"), true, true)?
    } else {
        let u = if url.contains("/browse/") { url.to_owned() } else { url.replace("music.youtube.com", "www.youtube.com") };
        ytdlp::info(settings, &u, true, false)?
    };
    let (entries, mut kind): (Vec<Value>, &str) = match info["entries"].as_array() {
        None => (vec![info.clone()], "track"),
        Some(list) => (list.iter().filter(|e| !e.is_null()).cloned().collect(), "playlist"),
    };
    let mut name = info["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("YouTube").to_owned();
    let is_album = name.starts_with("Album - ") || url.contains("MPREb") || url.contains("list=OLAK5uy");
    if let Some(rest) = name.strip_prefix("Album - ") {
        name = rest.to_owned();
    }
    if is_album && kind == "playlist" {
        kind = "album";
    }
    let mut tracks = Vec::new();
    for e in &entries {
        let channel = e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or("");
        let named_artists: Vec<String> = match e["artists"].as_array() {
            Some(a) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
            None => e["artist"].as_str().map(|a| vec![a.to_owned()]).unwrap_or_default(),
        };
        let (artist, title) = if !s(&e["track"]).is_empty() && !named_artists.is_empty() {
            (named_artists.iter().take(2).cloned().collect::<Vec<_>>().join(", "), s(&e["track"]))
        } else if channel.ends_with(" - Topic") {
            (clean_channel(channel), s(&e["title"]))
        } else {
            split_title(e["title"].as_str().unwrap_or(""), channel)
        };
        let album = e["album"].as_str().filter(|a| !a.is_empty()).map(str::to_owned).unwrap_or_else(|| if kind == "album" { name.clone() } else { String::new() });
        tracks.push(Track {
            artist,
            title,
            album,
            duration: e["duration"].as_f64().unwrap_or(0.0),
            youtube_url: ytdlp::video_url(e),
            number: tracks.len() as u32 + 1,
            ..Default::default()
        });
    }
    if tracks.is_empty() {
        return Err("No videos found at that link.".into());
    }
    if kind == "album" && !tracks[0].artist.is_empty() {
        name = format!("{} - {name}", tracks[0].artist);
    }
    let name = if kind == "track" { tracks[0].label() } else { name };
    Ok(Collection { name, kind: kind.into(), source: "youtube".into(), tracks })
}

// ---------------------------------------------------------------------------- Deezer
pub fn deezer_api(path: &str, params: &[(&str, String)]) -> Result<Value, String> {
    let d = http::get_json(&format!("https://api.deezer.com{path}"), params, 20)?;
    if let Some(err) = d.get("error").filter(|e| !e.is_null()) {
        let msg = err["message"].as_str().map(str::to_owned).unwrap_or_else(|| err.to_string());
        return Err(format!("Deezer: {msg}"));
    }
    Ok(d)
}

pub fn deezer_track(t: &Value, album: Option<&Value>, n: u32) -> Track {
    let album = album.unwrap_or(&t["album"]);
    let artist = s(&t["artist"]["name"]);
    let cover = album["cover_xl"].as_str().filter(|c| !c.is_empty()).or(album["cover_big"].as_str()).unwrap_or("").to_owned();
    Track {
        artist: artist.clone(),
        title: s(&t["title"]),
        album: s(&album["title"]),
        duration: t["duration"].as_f64().unwrap_or(0.0),
        number: n,
        artists: vec![artist],
        cover,
        track_no: t["track_position"].as_u64().unwrap_or(0) as u32,
        disc_no: t["disk_number"].as_u64().unwrap_or(0) as u32,
        year: s(&album["release_date"]).chars().take(4).collect(),
        album_artist: s(&album["artist"]["name"]),
        ..Default::default()
    }
}

pub fn resolve_deezer(url: &str) -> Result<Collection, String> {
    let c = DEEZER_RE.captures(url).ok_or("Not a Deezer link")?;
    let (kind, id) = (c[1].to_owned(), c[2].to_owned());
    if kind == "track" {
        let t = deezer_api(&format!("/track/{id}"), &[])?;
        return Ok(Collection { name: s(&t["title"]), kind: "track".into(), source: "deezer".into(), tracks: vec![deezer_track(&t, None, 1)] });
    }
    let d = deezer_api(&format!("/{kind}/{id}"), &[])?;
    let mut items: Vec<Value> = d["tracks"]["data"].as_array().cloned().unwrap_or_default();
    let mut next = d["tracks"]["next"].as_str().map(str::to_owned);
    while let Some(n) = next.filter(|n| !n.is_empty()) {
        let page = http::get_json(&n, &[], 20)?;
        items.extend(page["data"].as_array().cloned().unwrap_or_default());
        next = page["next"].as_str().map(str::to_owned);
    }
    let tracks = items
        .iter()
        .enumerate()
        .map(|(i, t)| deezer_track(t, if kind == "album" { Some(&d) } else { None }, i as u32 + 1))
        .collect();
    let name = if kind == "album" { format!("{} - {}", s(&d["artist"]["name"]), s(&d["title"])) } else { s(&d["title"]) };
    Ok(Collection { name, kind, source: "deezer".into(), tracks })
}

// ---------------------------------------------------------------------------- Apple Music
/// Albums and songs come from Apple's public lookup service, playlists from their public web page.
/// Neither needs an account.
pub fn resolve_apple(url: &str, log: &dyn Fn(String)) -> Result<Collection, String> {
    let c = APPLE_RE.captures(url).ok_or("That doesn't look like an Apple Music song, album or playlist link. Playlists in your own library need to be shared first.")?;
    let country = c.get(1).map_or("us", |m| m.as_str()).to_owned();
    let (kind, mut id) = (c[2].to_owned(), c[3].to_owned());
    if kind == "playlist" {
        let page = http::get(&format!("https://music.apple.com/{country}/playlist/{id}"), &[], &[("User-Agent", BROWSER_UA)], 30)?;
        if !page.ok() {
            return Err(format!("Apple Music: playlist not found (HTTP {}). Is it public?", page.status));
        }
        let (col, total) = apple_playlist(&page.text())?;
        if total > col.tracks.len() {
            log(format!("Note: Apple Music's public page lists only the first {} of {total} songs of '{}'.", col.tracks.len(), col.name));
        }
        return Ok(col);
    }
    // a song inside an album link: .../album/name/123?i=456
    let query = parse_query(url.split_once('?').map_or("", |x| x.1).split('#').next().unwrap_or(""));
    let song = query.iter().find(|(k, _)| k == "i").map(|x| x.1.clone()).filter(|i| !i.is_empty());
    let one = kind == "song" || song.is_some();
    if let Some(i) = song {
        id = i;
    }
    let params = [("id", id), ("entity", "song".into()), ("limit", "200".into()), ("country", country)];
    apple_lookup(&http::get_json("https://itunes.apple.com/lookup", &params, 20)?, one)
}

fn apple_album(name: &str) -> String {
    name.trim_end_matches(" - Single").trim_end_matches(" - EP").to_owned()
}

fn apple_lookup(d: &Value, one: bool) -> Result<Collection, String> {
    let all = d["results"].as_array().cloned().unwrap_or_default();
    let mut songs: Vec<&Value> = all.iter().filter(|r| r["wrapperType"] == "track" && r["kind"] == "song").collect();
    if one {
        songs.truncate(1);
    }
    if songs.is_empty() {
        return Err("Apple Music: nothing found at that link in that country's store.".into());
    }
    songs.sort_by_key(|t| (t["discNumber"].as_u64(), t["trackNumber"].as_u64()));
    let album = all.iter().find(|r| r["wrapperType"] == "collection").unwrap_or(&Value::Null);
    let tracks: Vec<Track> = songs
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let artist = s(&t["artistName"]);
            Track {
                artist: artist.clone(),
                title: s(&t["trackName"]),
                album: apple_album(&s(&t["collectionName"])),
                duration: t["trackTimeMillis"].as_f64().unwrap_or(0.0) / 1000.0,
                number: n as u32 + 1,
                artists: vec![artist],
                cover: s(&t["artworkUrl100"]).replace("100x100bb", "1000x1000bb"),
                track_no: t["trackNumber"].as_u64().unwrap_or(0) as u32,
                disc_no: t["discNumber"].as_u64().unwrap_or(0) as u32,
                year: s(&t["releaseDate"]).chars().take(4).collect(),
                album_artist: s(&album["artistName"]),
                ..Default::default()
            }
        })
        .collect();
    let (name, kind) = if one {
        (tracks[0].label(), "track")
    } else {
        (format!("{} - {}", s(&album["artistName"]), apple_album(&s(&album["collectionName"]))), "album")
    };
    Ok(Collection { name, kind: kind.into(), source: "apple music".into(), tracks })
}

/// The songs in a playlist page's embedded data, and how many the playlist has in all.
fn apple_playlist(html: &str) -> Result<(Collection, usize), String> {
    let odd = || "Apple Music: couldn't read that playlist page.".to_string();
    let start = html.find("id=\"serialized-server-data\"").ok_or_else(odd)?;
    let body = &html[start..];
    let body = &body[body.find('>').ok_or_else(odd)? + 1..];
    let body = &body[..body.find("</script>").ok_or_else(odd)?];
    let v: Value = serde_json::from_str(body).map_err(|_| odd())?;
    let page = if v["data"].is_array() { &v["data"][0]["data"] } else { &v[0]["data"] };
    let sections = page["sections"].as_array().ok_or_else(odd)?;
    let of = |kind: &str| -> Vec<&Value> {
        sections.iter().filter(|x| x["itemKind"] == kind).flat_map(|x| x["items"].as_array().into_iter().flatten()).collect()
    };
    let head = of("containerDetailHeaderLockup").first().copied().cloned().unwrap_or_default();
    let mut tracks: Vec<Track> = Vec::new();
    for t in of("trackLockup") {
        let titles = |k: &str| -> Vec<String> { t[k].as_array().into_iter().flatten().map(|l| s(&l["title"])).filter(|x| !x.is_empty()).collect() };
        let title = s(&t["title"]);
        if title.is_empty() {
            continue;
        }
        let artists = titles("subtitleLinks");
        tracks.push(Track {
            artist: if artists.is_empty() { s(&t["artistName"]) } else { artists.join(", ") },
            title,
            album: titles("tertiaryLinks").first().map(|a| apple_album(a)).unwrap_or_default(),
            duration: t["duration"].as_f64().unwrap_or(0.0) / 1000.0,
            number: tracks.len() as u32 + 1,
            artists,
            cover: s(&t["artwork"]["dictionary"]["url"]).replace("{w}x{h}bb.{f}", "1000x1000bb.jpg"),
            ..Default::default()
        });
    }
    if tracks.is_empty() {
        return Err("Apple Music: no songs found in that playlist. Is it public?".into());
    }
    let total = head["trackCount"].as_u64().unwrap_or(0) as usize;
    let name = Some(s(&head["title"])).filter(|n| !n.is_empty()).unwrap_or_else(|| "Apple Music playlist".into());
    Ok((Collection { name, kind: "playlist".into(), source: "apple music".into(), tracks }, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_links() {
        let id = |u: &str| APPLE_RE.captures(u).map(|c| [c.get(1).map_or("", |m| m.as_str()).to_owned(), c[2].to_owned(), c[3].to_owned()].join(" "));
        let is = |a: &str| Some(a.to_owned());
        assert_eq!(id("https://music.apple.com/tr/album/better-together/1440857781?i=1440857786"), is("tr album 1440857781"));
        assert_eq!(id("https://music.apple.com/us/playlist/todays-hits/pl.f4d106fed2bd"), is("us playlist pl.f4d106fed2bd"));
        assert_eq!(id("https://music.apple.com/us/playlist/mine/pl.u-aBc12"), is("us playlist pl.u-aBc12"));
        assert_eq!(id("https://music.apple.com/us/song/better-together/1440857786"), is("us song 1440857786"));
        assert_eq!(id("https://music.apple.com/us/artist/jack/909253"), None);
    }

    #[test]
    fn apple_playlist_page() {
        let html = r#"<script type="application/json" id="serialized-server-data">{"data":[{"data":{"sections":[
            {"itemKind":"containerDetailHeaderLockup","items":[{"title":"Hits","trackCount":3}]},
            {"itemKind":"trackLockup","items":[{"title":"One","duration":208810,"subtitleLinks":[{"title":"A"},{"title":"B"}],
              "tertiaryLinks":[{"title":"One - Single"}],"artwork":{"dictionary":{"url":"https://x/{w}x{h}bb.{f}"}}}]}]}}]}</script>"#;
        let (c, total) = apple_playlist(html).unwrap();
        assert_eq!((c.name.as_str(), total, c.tracks.len()), ("Hits", 3, 1));
        let t = &c.tracks[0];
        assert_eq!((t.artist.as_str(), t.album.as_str(), t.duration), ("A, B", "One", 208.81));
        assert_eq!(t.cover, "https://x/1000x1000bb.jpg");
        assert!(apple_playlist("<html></html>").is_err());
    }
}
