//! Read the local music folder for Listen. Playback state belongs to this profile (stars, play
//! counts, private playlists, the queue), never to the audio tags.
use crate::art;
use crate::db::{json_text, Store};
use crate::paths::{ext_lower, is_within, normcase, stem};
use crate::tags;
use rusqlite::params;
use serde_json::{json, Map, Value};
use sha2::Digest;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;
use unicode_normalization::UnicodeNormalization;

pub const AUDIO: &[&str] = &[".mp3", ".flac", ".m4a", ".mp4", ".aac", ".ogg", ".oga", ".wav", ".aiff", ".aif"];
pub const LISTS: &[&str] = &[".m3u8", ".m3u"];

pub fn path_key(p: &Path) -> String {
    normcase(&crate::paths::absolute(p))
}

fn alias(p: &str) -> String {
    p.nfc().collect::<String>().to_lowercase()
}

/// Stable on a portable drive, independent of mount point and slash convention.
pub fn song_id(relative: &Path) -> String {
    let posix = relative.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
    let digest = sha2::Sha256::digest(posix.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..24].to_owned()
}

pub struct FileInfo {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
    pub added: f64,
    pub meta: Option<Value>,
}

fn mtime_ns(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i64).unwrap_or(0)
}

fn is_reparse(m: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        m.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = m;
        false
    }
}

/// Only regular files below the selected folder. Never follows links.
pub fn local_files(root: &Path, indexed: &HashMap<String, Value>) -> Vec<FileInfo> {
    let mac = cfg!(target_os = "macos");
    let known: HashMap<String, &Value> = if mac { indexed.iter().map(|(p, m)| (alias(&path_key(Path::new(p))), m)).collect() } else { HashMap::new() };
    // Hidden artist and song names can be real downloads; other hidden folders (above all
    // .incomplete) stay out so temporary files never show.
    let mut parents: HashSet<String> = HashSet::new();
    for p in indexed.keys() {
        for a in Path::new(p).ancestors().skip(1) {
            parents.insert(path_key(a));
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            let Ok(m) = std::fs::symlink_metadata(&path) else { continue };
            if m.is_dir() {
                if name == ".incomplete" || (name.starts_with('.') && !parents.contains(&path_key(&path))) {
                    continue;
                }
                if is_reparse(&m) && !is_within(&path, root) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            let ext = ext_lower(&path);
            if !AUDIO.contains(&ext.as_str()) && !LISTS.contains(&ext.as_str()) {
                continue;
            }
            let key = path.to_string_lossy().into_owned();
            let meta = indexed.get(&key).cloned().or_else(|| if mac { known.get(&alias(&path_key(&path))).map(|v| (*v).clone()) } else { None });
            if name.starts_with('.') && meta.is_none() {
                continue;
            }
            // symlink_metadata: a linked file is never a regular file here, so it is skipped.
            if !m.file_type().is_file() || m.len() == 0 {
                continue;
            }
            let added = m
                .created()
                .or_else(|_| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            out.push(FileInfo { path, size: m.len(), mtime_ns: mtime_ns(&m), added, meta });
        }
    }
    out
}

/// path key -> song id, plus case-folded aliases on macOS (never guessing between two songs).
pub struct Lookup {
    by_path: HashMap<String, String>,
    aliases: HashMap<String, Option<String>>,
}

impl Lookup {
    pub fn new(by_path: HashMap<String, String>) -> Self {
        let mut aliases = HashMap::new();
        if cfg!(target_os = "macos") {
            for key in by_path.keys() {
                let a = alias(key);
                let dup = aliases.contains_key(&a);
                aliases.insert(a, if dup { None } else { Some(key.clone()) });
            }
        }
        Lookup { by_path, aliases }
    }

    pub fn get(&self, key: &str) -> Option<&String> {
        self.by_path.get(key).or_else(|| self.aliases.get(&alias(key)).and_then(|k| k.as_ref()).and_then(|k| self.by_path.get(k)))
    }
}

/// Resolve playlist entries by lookup only (no file access for missing or remote targets).
pub fn playlist_entries(path: &Path, lookup: &Lookup) -> (Vec<String>, usize) {
    let Ok(bytes) = std::fs::read(path) else { return (vec![], 1) };
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches('\u{feff}');
    let parent = path.parent().unwrap_or(Path::new(""));
    let (mut ids, mut missing) = (Vec::new(), 0);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let candidate = path_key(&parent.join(line.replace('\\', "/")));
        match lookup.get(&candidate) {
            Some(id) => ids.push(id.clone()),
            None => missing += 1,
        }
    }
    (ids, missing)
}

/// Tags of songs the app did not download, remembered between launches: a song is read again
/// only when its size or modification time changes.
struct TagCache<'a> {
    store: &'a Store,
    rows: HashMap<String, (i64, i64, String)>,
    seen: HashSet<String>,
    changed: HashMap<String, (i64, i64, String)>,
}

impl<'a> TagCache<'a> {
    fn load(store: &'a Store) -> Self {
        let mut rows = HashMap::new();
        {
            let conn = store.conn();
            if let Ok(mut stmt) = conn.prepare("SELECT path, mtime_ns, size, tags FROM file_tags") {
                if let Ok(it) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))) {
                    rows.extend(it.flatten());
                }
            };
        }
        TagCache { store, rows, seen: HashSet::new(), changed: HashMap::new() }
    }

    fn keep(&mut self, path: &Path) {
        self.seen.insert(path_key(path));
    }

    fn get(&mut self, f: &FileInfo) -> Value {
        let key = path_key(&f.path);
        self.seen.insert(key.clone());
        if let Some((m, s, tags)) = self.rows.get(&key) {
            if *m == f.mtime_ns && *s == f.size as i64 {
                if let Ok(v) = serde_json::from_str::<Value>(tags) {
                    // tags saved before the quality was kept are read once more
                    if v.get("quality").is_some() || v.as_object().is_some_and(|o| o.is_empty()) {
                        return v;
                    }
                }
            }
        }
        let meta = match tags::basic(&f.path) {
            Some(b) => json!({"artist": b.artist, "title": b.title, "album": b.album, "albumartist": b.albumartist,
                              "tracknumber": b.tracknumber, "discnumber": b.discnumber, "duration": b.duration, "quality": tags::describe(&f.path)}),
            None => json!({}),
        };
        // Unreadable files are remembered too (as {}), so they do not slow every scan.
        self.changed.insert(key, (f.mtime_ns, f.size as i64, meta.to_string()));
        meta
    }

    fn save(&self, root: &Path) {
        // Forget songs that left this folder, but not when the folder is missing (unplugged drive).
        let prefix = format!("{}{}", path_key(root), std::path::MAIN_SEPARATOR);
        let gone: Vec<&String> =
            self.rows.keys().filter(|k| !self.seen.is_empty() && !self.seen.contains(*k) && k.starts_with(&prefix)).collect();
        if self.changed.is_empty() && gone.is_empty() {
            return;
        }
        let _ = self.store.transaction(|tx| {
            for (k, (m, s, t)) in &self.changed {
                tx.execute("INSERT OR REPLACE INTO file_tags VALUES (?, ?, ?, ?)", params![k, m, s, t])?;
            }
            for k in &gone {
                tx.execute("DELETE FROM file_tags WHERE path = ?", [k])?;
            }
            Ok(())
        });
    }
}

fn number(v: &Value) -> i64 {
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return 0,
    };
    s.split('/').next().unwrap_or("").trim().parse().unwrap_or(0)
}

fn str_of(m: &Value, k: &str) -> String {
    match &m[k] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn valid_session(s: &Value) -> bool {
    let Some(obj) = s.as_object() else { return false };
    if obj.is_empty() {
        return true;
    }
    let Some(queue) = s["queue"].as_array() else { return false };
    if !queue.iter().all(Value::is_string) {
        return false;
    }
    let Some(order) = s["order"].as_array() else { return false };
    let mut ord: Vec<i64> = order.iter().filter_map(Value::as_i64).collect();
    if ord.len() != order.len() {
        return false;
    }
    ord.sort();
    if ord != (0..queue.len() as i64).collect::<Vec<_>>() {
        return false;
    }
    let Some(index) = s["index"].as_i64() else { return false };
    if !((0 <= index && (index as usize) < queue.len()) || (queue.is_empty() && index == -1)) {
        return false;
    }
    if !matches!(s["repeat"].as_str(), Some("off" | "all" | "one")) {
        return false;
    }
    let vol = s["volume"].as_f64().unwrap_or(-1.0);
    let pos = s["position"].as_f64().unwrap_or(-1.0);
    (0.0..=1.0).contains(&vol) && (0.0..=604800.0).contains(&pos)
}

/// How often and when a song was last played, and its rating (0 = none, up to 10 like Rockbox).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Heard {
    pub plays: i64,
    pub last: f64,
    pub rating: i64,
}

pub struct Listening {
    ipod_ratings: Mutex<HashMap<String, i64>>,
    store: Arc<Store>,
    pub paths: Mutex<HashMap<String, PathBuf>>,
    scan: Mutex<()>,
    covers: Mutex<VecDeque<((PathBuf, i64, u32), String)>>,
}

impl Listening {
    pub fn new(store: Arc<Store>) -> Self {
        Listening { ipod_ratings: Mutex::new(HashMap::new()), store, paths: Mutex::new(HashMap::new()), scan: Mutex::new(()), covers: Mutex::new(VecDeque::new()) }
    }

    pub fn has_queue(&self) -> bool {
        self.store.kv_get::<Value>("session").and_then(|s| s["queue"].as_array().map(|q| !q.is_empty())).unwrap_or(false)
    }

    pub fn catalog(&self, root: &Path, indexed: &HashMap<String, Value>) -> Value {
        let _scan = self.scan.lock().unwrap();
        let mut tracks = Vec::new();
        let mut paths = HashMap::new();
        let mut lists = Vec::new();
        let mut cache = TagCache::load(&self.store);
        for f in local_files(root, indexed) {
            let rel = crate::paths::rel(&f.path, root);
            let key = song_id(&rel);
            let ext = ext_lower(&f.path);
            if LISTS.contains(&ext.as_str()) {
                lists.push((f.path.clone(), key, f.added));
                continue;
            }
            let meta = match &f.meta {
                Some(m) => {
                    cache.keep(&f.path);
                    m.clone()
                }
                None => {
                    let m = cache.get(&f);
                    if m.as_object().is_none_or(|o| o.is_empty()) {
                        continue;
                    }
                    m
                }
            };
            let artist = Some(str_of(&meta, "artist")).filter(|a| !a.is_empty()).unwrap_or_else(|| "Unknown artist".into());
            let mut artists: Vec<String> = Vec::new();
            for a in meta["artists"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                let a = a.trim().to_owned();
                if !a.is_empty() && !artists.contains(&a) {
                    artists.push(a);
                }
            }
            if artists.is_empty() {
                artists.push(artist.clone());
            }
            let album_artist = [str_of(&meta, "album_artist"), str_of(&meta, "albumartist")]
                .into_iter()
                .find(|a| !a.is_empty())
                .unwrap_or_else(|| artists[0].clone());
            let file_stem = stem(&f.path);
            let num = if !str_of(&meta, "track_no").is_empty() && meta["track_no"] != json!(0) {
                number(&meta["track_no"])
            } else if !str_of(&meta, "tracknumber").is_empty() {
                number(&meta["tracknumber"])
            } else {
                number(&json!(file_stem.split(" - ").next().unwrap_or("")))
            };
            let disc = if meta["disc_no"].as_i64().unwrap_or(0) != 0 { number(&meta["disc_no"]) } else { number(&meta["discnumber"]) };
            let added = meta["added"].as_f64().filter(|a| *a > 0.0).unwrap_or(f.added);
            let quality = Some(str_of(&meta, "quality"))
                .filter(|q| !q.is_empty())
                .or_else(|| f.meta.as_ref().map(|_| str_of(&cache.get(&f), "quality")).filter(|q| !q.is_empty()))
                .unwrap_or_else(|| ext.trim_start_matches('.').to_uppercase());
            paths.insert(key.clone(), f.path.clone());
            tracks.push(json!({
                "id": key, "title": Some(str_of(&meta, "title")).filter(|t| !t.is_empty()).unwrap_or(file_stem),
                "artist": artist, "artists": artists, "album": str_of(&meta, "album"), "albumArtist": album_artist,
                "number": num, "disc": disc, "duration": meta["duration"].as_f64().unwrap_or(0.0), "added": added,
                "quality": quality, "revision": f.mtime_ns.to_string(),
            }));
        }
        cache.save(root);
        let lookup = Lookup::new(paths.iter().map(|(k, p)| (path_key(p), k.clone())).collect());
        let playlists: Vec<Value> = lists
            .iter()
            .map(|(p, key, added)| {
                let (ids, missing) = playlist_entries(p, &lookup);
                json!({"id": key, "name": stem(p), "tracks": ids, "missing": missing, "added": added})
            })
            .collect();
        let stars = self.stars();
        let mut songs: Vec<(String, String)> = paths.iter().map(|(k, p)| (k.clone(), crate::paths::rel(p, root).to_string_lossy().replace('\\', "/"))).collect();
        songs.sort_by(|a, b| a.1.cmp(&b.1));
        let heard = self.heard(&songs);
        for t in tracks.iter_mut() {
            let id = t["id"].as_str().unwrap_or("").to_owned();
            t["starred"] = json!(stars.get(&id).copied().unwrap_or(0.0));
            let h = heard.get(&id).copied().unwrap_or_default();
            t["plays"] = json!(h.plays);
            t["last"] = json!(h.last);
            t["rating"] = json!(h.rating);
        }
        *self.paths.lock().unwrap() = paths;
        json!({"tracks": tracks, "playlists": playlists, "mixes": self.mixes(), "session": self.session(), "readOnly": false})
    }

    fn stars(&self) -> HashMap<String, f64> {
        let conn = self.store.conn();
        let mut stmt = conn.prepare("SELECT song, at FROM stars").unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
    }

    fn plays(&self) -> HashMap<String, (i64, f64)> {
        let conn = self.store.conn();
        let mut stmt = conn.prepare("SELECT song, count, last FROM plays").unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))).unwrap().flatten().collect()
    }

    /// Plays and rating of each song [(id, path in the library)], here and on the iPod together. A
    /// rating set here stays until it's changed on the iPod; then the iPod's counts.
    pub fn heard(&self, songs: &[(String, String)]) -> HashMap<String, Heard> {
        let mut out = self.ipod_plays(songs);
        *self.ipod_ratings.lock().unwrap() = out.iter().map(|(k, h)| (k.clone(), h.rating)).collect();
        for (id, (count, last)) in self.plays() {
            let h = out.entry(id).or_default();
            h.plays += count;
            h.last = h.last.max(last);
        }
        let conn = self.store.conn();
        let mut stmt = conn.prepare("SELECT song, rating, ipod FROM ratings").unwrap();
        let rows: Vec<(String, i64, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap().flatten().collect();
        for (id, rating, seen) in rows {
            let h = out.entry(id).or_default();
            if h.rating == seen {
                h.rating = rating;
            }
        }
        out
    }

    /// Plays and rating on the iPod for each song of the library [(id, path in the library)]. The iPod's names
    /// have plain letters and no symbols, and older syncs used other folders: after the exact path,
    /// a song is found by artist and title, and a file that had no artist folder by its title alone
    /// when only one song has it.
    fn ipod_plays(&self, songs: &[(String, String)]) -> HashMap<String, Heard> {
        let conn = self.store.conn();
        let mut stmt = conn.prepare("SELECT song, plays, last, COALESCE(rating, 0) FROM ipod_plays WHERE plays > 0 OR rating > 0").unwrap();
        let rows: Vec<(String, i64, i64, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().flatten().collect();
        if rows.is_empty() {
            return HashMap::new();
        }
        let mut exact: HashMap<String, &String> = HashMap::new();
        let mut words: HashMap<(String, String), &String> = HashMap::new();
        let mut titles: HashMap<String, Vec<String>> = HashMap::new();
        for (id, rel) in songs {
            exact.entry(crate::ipod::plain_path(rel)).or_insert(id);
            let (artist, title) = crate::ipod::song_words(rel);
            words.entry((artist.clone(), title.clone())).or_insert(id);
            let by = titles.entry(title).or_default();
            if !by.contains(&artist) {
                by.push(artist);
            }
        }
        let mut out: HashMap<String, Heard> = HashMap::new();
        for (path, count, last, rating) in rows {
            let (artist, title) = crate::ipod::song_words(&path);
            let id = exact.get(&crate::ipod::plain_path(&path)).or_else(|| words.get(&(artist.clone(), title.clone()))).or_else(|| match titles.get(&title) {
                Some(a) if artist.is_empty() && a.len() == 1 => words.get(&(a[0].clone(), title.clone())),
                _ => None,
            });
            if let Some(id) = id {
                let h = out.entry((*id).clone()).or_default();
                h.plays += count;
                h.last = h.last.max(last as f64);
                h.rating = h.rating.max(rating);
            }
        }
        out
    }

    pub fn mixes(&self) -> Vec<Value> {

        let conn = self.store.conn();
        let mut stmt = conn.prepare("SELECT id, name, tracks, added FROM mixes ORDER BY pos").unwrap();
        stmt.query_map([], |r| {
            let tracks: String = r.get(2)?;
            Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?,
                      "tracks": serde_json::from_str::<Value>(&tracks).unwrap_or(json!([])), "added": r.get::<_, f64>(3)?}))
        })
        .unwrap()
        .flatten()
        .collect()
    }

    fn session(&self) -> Value {
        self.store.kv_get("session").unwrap_or_else(|| json!({}))
    }

    pub fn path(&self, key: &str, root: &Path) -> Result<PathBuf, String> {
        let p = self.paths.lock().unwrap().get(key).cloned();
        match p {
            Some(p) if p.is_file() && !p.is_symlink() && is_within(&p, root) => Ok(p),
            _ => Err("Song unavailable. Refresh Library or reconnect the drive.".into()),
        }
    }

    pub fn cover(&self, key: &str, large: bool, root: &Path) -> String {
        let Ok(path) = self.path(key, root) else { return String::new() };
        let m = std::fs::metadata(&path).map(|m| mtime_ns(&m)).unwrap_or(0);
        let size = if large { 720 } else { 128 };
        let id = (path.clone(), m, size);
        if let Some(hit) = self.covers.lock().unwrap().iter().find(|(k, _)| *k == id) {
            return hit.1.clone();
        }
        let url = art::thumbnail(&path, size);
        let mut c = self.covers.lock().unwrap();
        c.push_back((id, url.clone()));
        if c.len() > 128 {
            c.pop_front();
        }
        url
    }

    pub fn mark(&self, key: &str, action: &str) -> Result<Value, String> {
        if !self.paths.lock().unwrap().contains_key(key) {
            return Err("Refresh Library before updating this song.".into());
        }
        let now = crate::now();
        let conn = self.store.conn();
        if let Some(n) = action.strip_prefix("rate:") {
            let n: i64 = n.parse().ok().filter(|n| (0..=10).contains(n)).ok_or("Choose a rating from 0 to 10.")?;
            let seen = self.ipod_ratings.lock().unwrap().get(key).copied().unwrap_or(0);
            conn.execute("INSERT OR REPLACE INTO ratings (song, rating, ipod) VALUES (?, ?, ?)", params![key, n, seen]).map_err(|e| e.to_string())?;
            return Ok(json!(n));
        }
        match action {
            "played" => {
                conn.execute(
                    "INSERT INTO plays (song, count, last) VALUES (?, 1, ?) ON CONFLICT(song) DO UPDATE SET count = count + 1, last = excluded.last",
                    params![key, now],
                )
                .map_err(|e| e.to_string())?;
                let count: i64 = conn.query_row("SELECT count FROM plays WHERE song = ?", [key], |r| r.get(0)).unwrap_or(1);
                Ok(json!({"count": count, "last": now}))
            }
            "star" => {
                conn.execute("INSERT OR REPLACE INTO stars (song, at) VALUES (?, ?)", params![key, now]).map_err(|e| e.to_string())?;
                Ok(json!(now))
            }
            "unstar" => {
                conn.execute("DELETE FROM stars WHERE song = ?", [key]).map_err(|e| e.to_string())?;
                Ok(json!(0))
            }
            _ => Err("Unknown listening action".into()),
        }
    }

    /// Private local playlists, independent of downloaded M3Us and connected accounts.
    pub fn edit_mix(&self, action: &str, mix_id: &str, value: &Value) -> Result<Value, String> {
        let mut mixes = self.mixes();
        let name = match value {
            Value::String(s) => s.trim().to_owned(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
        if action == "create" || action == "rename" {
            let n = name.chars().count();
            if !(1..=120).contains(&n) {
                return Err("Enter a playlist name of up to 120 characters.".into());
            }
            if mixes.iter().any(|m| m["name"].as_str().unwrap_or("").to_lowercase() == name.to_lowercase() && m["id"] != json!(mix_id)) {
                return Err("You already have a playlist with that name.".into());
            }
        }
        if action == "create" {
            mixes.push(json!({"id": uuid::Uuid::new_v4().simple().to_string(), "name": name, "tracks": [], "added": crate::now()}));
        } else {
            let i = mixes.iter().position(|m| m["id"] == json!(mix_id)).ok_or("Playlist not found.")?;
            match action {
                "delete" => {
                    mixes.remove(i);
                }
                "rename" => mixes[i]["name"] = json!(name),
                "tracks" => {
                    let list = value.as_array().ok_or("Playlist contains unknown songs.")?;
                    let paths = self.paths.lock().unwrap();
                    let current: Vec<&str> = mixes[i]["tracks"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                    let mut out: Vec<String> = Vec::new();
                    for k in list {
                        let k = k.as_str().ok_or("Playlist contains unknown songs.")?;
                        if !paths.contains_key(k) && !current.contains(&k) {
                            return Err("Playlist contains unknown songs.".into());
                        }
                        if !out.iter().any(|x| x == k) {
                            out.push(k.to_owned());
                        }
                    }
                    drop(paths);
                    mixes[i]["tracks"] = json!(out);
                }
                _ => return Err("Unknown playlist action.".into()),
            }
        }
        self.store
            .transaction(|tx| {
                tx.execute("DELETE FROM mixes", [])?;
                for (pos, m) in mixes.iter().enumerate() {
                    tx.execute(
                        "INSERT INTO mixes (id, pos, name, tracks, added) VALUES (?, ?, ?, ?, ?)",
                        params![m["id"].as_str().unwrap_or(""), pos as i64, m["name"].as_str().unwrap_or(""), json_text(&m["tracks"]), m["added"].as_f64().unwrap_or(0.0)],
                    )?;
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        Ok(json!(mixes))
    }

    pub fn save_session(&self, s: &Value) -> Result<Value, String> {
        let paths = self.paths.lock().unwrap();
        let ok = valid_session(s)
            && s["queue"].as_array().into_iter().flatten().all(|k| k.as_str().is_some_and(|k| paths.contains_key(k)));
        if !ok {
            return Err("Invalid playback settings or unknown songs.".into());
        }
        let mut m = Map::new();
        for k in ["queue", "order", "index", "position", "repeat", "volume"] {
            m.insert(k.into(), s[k].clone());
        }
        m.insert("shuffle".into(), json!(crate::settings::truthy(&s["shuffle"])));
        m.insert("muted".into(), json!(crate::settings::truthy(&s["muted"])));
        self.store.kv_set("session", &Value::Object(m)).map_err(|e| e.to_string())?;
        Ok(Value::Null)
    }
}
