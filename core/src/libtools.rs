//! Library tools: play counts from a Rockbox iPod, smart playlists, the bad-file check, artist
//! follow and Discover.
use crate::db::{json_text, Store};
use crate::engine::Engine;
use crate::procs;
use crate::resolver::deezer_api;
use crate::tags;
use crate::text::norm;
use regex::Regex;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};

const AUDIO_EXT: &[&str] = &[".mp3", ".flac", ".m4a", ".ogg", ".opus"];

/// The song's path under the iPod's Music folder, e.g. "Artist/Album/Song.mp3".
fn music_key(p: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)/Music/(.+)$").unwrap());
    RE.captures(&p.replace('\\', "/")).map(|c| c[1].to_owned())
}

/// What Rockbox's own database knows about each song: (path, play count, rating 0-10). The index
/// is a table of numbers, the paths are in another file. Anything unexpected gives an empty list.
/// (Rockbox apps/tagcache.c: master_header, index_entry, tagfile_entry.)
fn rockbox_database(dir: &Path) -> Vec<(String, i64, i64)> {
    const TAGS: usize = 23;
    const ENTRY: usize = (TAGS + 1) * 4; // the numbers, then flags
    const FILENAME: usize = 4;
    const PLAYCOUNT: usize = 15;
    const RATING: usize = 16;
    let (Ok(idx), Ok(names)) = (std::fs::read(dir.join("database_idx.tcd")), std::fs::read(dir.join("database_4.tcd"))) else { return Vec::new() };
    if idx.len() < 24 {
        return Vec::new();
    }
    let first: [u8; 4] = idx[..4].try_into().unwrap();
    let big = match (u32::from_le_bytes(first) >> 8, u32::from_be_bytes(first) >> 8) {
        (0x544348, _) => false,
        (_, 0x544348) => true,
        _ => return Vec::new(),
    };
    let int = |b: &[u8], at: usize| -> Option<i64> {
        let x: [u8; 4] = b.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if big { i32::from_be_bytes(x) } else { i32::from_le_bytes(x) } as i64)
    };
    let count = int(&idx, 8).unwrap_or(0).max(0) as usize;
    if count.checked_mul(ENTRY).and_then(|n| n.checked_add(24)) != Some(idx.len()) {
        return Vec::new(); // another version of the database
    }
    (0..count)
        .filter_map(|n| {
            let at = 24 + n * ENTRY;
            if int(&idx, at + TAGS * 4)? & 1 != 0 {
                return None; // removed from the iPod
            }
            let seek = usize::try_from(int(&idx, at + FILENAME * 4)?).ok()?;
            let text = names.get(seek.checked_add(8)?..)?;
            let path = String::from_utf8_lossy(&text[..text.iter().position(|b| *b == 0)?]).into_owned();
            Some((path, int(&idx, at + PLAYCOUNT * 4)?, int(&idx, at + RATING * 4)?.clamp(0, 10)))
        })
        .filter(|(_, plays, _)| (0..1_000_000).contains(plays))
        .collect()
}

/// Read play counts and ratings from the iPod. Three sources Rockbox can write:
///   .rockbox/playback.log            one line per play (Settings > Playback > Logging)
///   .rockbox/database_*.tcd          its database (Settings > General > Database)
///   .rockbox/database_changelog.txt  play counts and ratings (Database > Export Modifications)
/// Only the new part of playback.log is read each time. Returns how many plays were added,
/// how many songs Rockbox's database has (0: none, or it can't be read) and how many are rated.
pub fn import_plays(store: &Store, drive: &Path) -> Result<(u64, usize, usize), String> {
    let mut songs: HashMap<String, (i64, i64, Option<i64>)> = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT song, plays, last, rating FROM ipod_plays").map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))).map_err(|e| e.to_string())?.flatten().collect();
        rows
    };
    let mut offset: u64 = store.kv_get("ipod_log_offset").unwrap_or(0);
    let mut added: u64 = 0;
    let log = drive.join(".rockbox").join("playback.log");
    if let Ok(f) = std::fs::File::open(&log) {
        let size = f.metadata().map(|m| m.len()).unwrap_or(0);
        if offset > size {
            offset = 0;
        }
        let mut r = BufReader::new(f);
        r.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let mut buf = Vec::new();
        while r.read_until(b'\n', &mut buf).map_err(|e| e.to_string())? > 0 {
            let line = String::from_utf8_lossy(&buf).trim_end_matches(['\n', '\r']).to_owned();
            buf.clear();
            // timestamp:elapsed_ms:length_ms:/path   (a play counts when half was heard)
            let parts: Vec<&str> = line.splitn(4, ':').collect();
            if parts.len() == 4 && !parts[0].is_empty() && parts[0].chars().all(|c| c.is_ascii_digit()) {
                let heard = match (parts[1].parse::<i64>(), parts[2].parse::<i64>()) {
                    (Ok(e), Ok(l)) => e >= l / 2,
                    _ => true,
                };
                if let (Some(k), true) = (music_key(parts[3]), heard) {
                    let s = songs.entry(k).or_insert((0, 0, None));
                    s.0 += 1;
                    s.1 = parts[0].parse().unwrap_or(0);
                    added += 1;
                }
            }
        }
        offset = r.stream_position().unwrap_or(size);
    }
    let changelog = drive.join(".rockbox").join("database_changelog.txt");
    if let Ok(text) = std::fs::read(&changelog) {
        static FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(\w+)\s*[= ]\s*"((?:[^"\\]|\\.)*)""#).unwrap());
        for line in String::from_utf8_lossy(&text).lines() {
            let fields: HashMap<&str, &str> = FIELD.captures_iter(line).map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str())).collect();
            let Some(k) = music_key(fields.get("filename").copied().unwrap_or("")) else { continue };
            let s = songs.entry(k).or_insert((0, 0, None));
            let pc: i64 = fields.get("playcount").and_then(|v| v.parse().ok()).unwrap_or(0);
            if pc > s.0 {
                // the database is the more complete count
                added += (pc - s.0) as u64;
                s.0 = pc;
            }
            if let Some(r) = fields.get("rating").and_then(|v| v.parse().ok()) {
                s.2 = Some(r);
            }
            // its "lastplayed" is a running number, not a time
        }
    }
    let database = rockbox_database(&drive.join(".rockbox"));
    let known = database.len();
    let rated = database.iter().filter(|s| s.2 > 0).count();
    for (path, plays, rating) in database {
        let Some(k) = music_key(&path) else { continue };
        if plays == 0 && rating == 0 && !songs.contains_key(&k) {
            continue;
        }
        let s = songs.entry(k).or_insert((0, 0, None));
        if plays > s.0 {
            added += (plays - s.0) as u64;
            s.0 = plays;
        }
        s.2 = Some(rating);
    }
    store
        .transaction(|tx| {
            for (k, (p, l, r)) in &songs {
                tx.execute("INSERT OR REPLACE INTO ipod_plays (song, plays, last, rating) VALUES (?, ?, ?, ?)", params![k, p, l, r])?;
            }
            tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('ipod_log_offset', ?)", [offset.to_string()])?;
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok((added, known, rated))
}

/// Plays (here and on the iPod) and rating of every song, by its path in the library.
fn plays(engine: &Engine, songs: &[Song]) -> HashMap<String, (i64, i64)> {
    let ids: Vec<(String, String)> = songs.iter().map(|s| (crate::listening::song_id(Path::new(&s.rel)), s.rel.clone())).collect();
    let heard = engine.listening.heard(&ids);
    ids.into_iter().filter_map(|(id, rel)| heard.get(&id).map(|h| (rel, (h.plays, h.rating)))).collect()
}

struct Song {
    rel: String,
    full: PathBuf,
    basic: tags::Basic,
    mtime: f64,
}

/// Every song with its tags (reads tags only).
fn scan(library: &Path) -> Vec<Song> {
    crate::extras::walk_audio(library, AUDIO_EXT, &["Playlists"])
        .into_iter()
        .map(|full| {
            let rel = crate::engine::relpath(&full, library).replace('\\', "/");
            let mtime = std::fs::metadata(&full)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let basic = tags::basic(&full).unwrap_or_default();
            Song { rel, full, basic, mtime }
        })
        .collect()
}

fn title_case(s: &str) -> String {
    let mut out = String::new();
    let mut prev_alpha = false;
    for c in s.chars() {
        if c.is_alphabetic() {
            if prev_alpha {
                out.extend(c.to_lowercase());
            } else {
                out.extend(c.to_uppercase());
            }
            prev_alpha = true;
        } else {
            out.push(c);
            prev_alpha = false;
        }
    }
    out
}

/// Recently added, Never played, Most played, Top rated, decades and genres: (name, songs).
pub fn smart_playlists(engine: &Engine) -> Vec<(String, Vec<PathBuf>)> {
    let songs = scan(&engine.output_dir());
    let plays = plays(engine, &songs);
    let now = crate::now();
    let count = |s: &Song| plays.get(&s.rel).map(|p| p.0).unwrap_or(0);
    let mut lists: Vec<(String, Vec<&Song>)> = Vec::new();
    let mut recent: Vec<&Song> = songs.iter().filter(|s| now - s.mtime < 30.0 * 86400.0).collect();
    recent.sort_by(|a, b| b.mtime.partial_cmp(&a.mtime).unwrap_or(std::cmp::Ordering::Equal));
    lists.push(("Recently added".into(), recent));
    lists.push(("Never played".into(), songs.iter().filter(|s| count(s) == 0).collect()));
    let mut played: Vec<&Song> = songs.iter().filter(|s| count(s) > 0).collect();
    if !played.is_empty() {
        played.sort_by_key(|s| std::cmp::Reverse(count(s)));
        played.truncate(100);
        lists.push(("Most played".into(), played));
    }
    let rated: Vec<&Song> = songs.iter().filter(|s| plays.get(&s.rel).is_some_and(|p| p.1 >= 8)).collect();
    if !rated.is_empty() {
        lists.push(("Top rated".into(), rated));
    }
    let mut decades: Vec<(String, Vec<&Song>)> = Vec::new();
    let mut genres: Vec<(String, Vec<&Song>)> = Vec::new();
    static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\d{4})").unwrap());
    for s in &songs {
        if let Some(y) = YEAR.captures(&s.basic.date) {
            let k = format!("{}0s", &y[1][..3]);
            match decades.iter_mut().find(|d| d.0 == k) {
                Some(d) => d.1.push(s),
                None => decades.push((k, vec![s])),
            }
        }
        let g = s.basic.genre.trim();
        if !g.is_empty() {
            let k = title_case(g);
            match genres.iter_mut().find(|d| d.0 == k) {
                Some(d) => d.1.push(s),
                None => genres.push((k, vec![s])),
            }
        }
    }
    for (k, v) in decades {
        if v.len() >= 10 {
            lists.push((k, v));
        }
    }
    static BAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"[\\/:*?"<>|]"#).unwrap());
    for (k, v) in genres {
        if v.len() >= 10 {
            lists.push((format!("Genre - {}", BAD.replace_all(&k, "-")), v));
        }
    }
    lists.into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, v)| (k, v.into_iter().map(|s| s.full.clone()).collect())).collect()
}

/// Write 'Smart - ...' .m3u8 files into <library>/Playlists. Returns (name, song count).
pub fn write_smart_playlists(engine: &Engine, off: &[String]) -> Result<Vec<(String, usize)>, String> {
    let lists = smart_playlists(engine);
    let out_dir = engine.output_dir().join("Playlists");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(&out_dir).map_err(|e| e.to_string())?.flatten() {
        if e.file_name().to_string_lossy().starts_with("Smart - ") {
            let _ = std::fs::remove_file(e.path()); // replace the previous smart lists
        }
    }
    let mut counts = Vec::new();
    for (name, items) in lists {
        if items.is_empty() || off.contains(&name) {
            continue;
        }
        let body: String = items.iter().map(|p| engine.playlist_entry(&p.to_string_lossy(), &out_dir) + "\n").collect();
        std::fs::write(out_dir.join(format!("Smart - {name}.m3u8")), format!("#EXTM3U\n{body}")).map_err(|e| e.to_string())?;
        counts.push((name, items.len()));
    }
    Ok(counts)
}

// ------------------------------------------------------------------ bad file check
/// Problems with one song as short texts (empty = fine). Decodes 20 s from the middle.
pub fn check_file(path: &Path, ffmpeg: &Path, expected: f64) -> Vec<String> {
    let mut problems = Vec::new();
    let Some(p) = tags::props(path) else { return vec!["can't be read (damaged file)".into()] };
    let (length, bitrate) = (p.duration, p.bitrate);
    if if expected > 0.0 { length < expected * 0.85 } else { length < 30.0 } {
        problems.push(if expected > 0.0 { format!("cut off ({length:.0} s of {expected:.0} s)") } else { format!("cut off ({length:.0} s)") });
    }
    let start = (length / 2.0 - 10.0).max(0.0);
    let mut cmd = procs::command(ffmpeg);
    cmd.args(["-v", "quiet", "-ss", &format!("{start:.1}"), "-t", "20", "-i"]).arg(path).args(["-ac", "1", "-ar", "44100", "-f", "s16le", "-"]);
    let pcm: Vec<f32> = match procs::output(&mut cmd, Duration::from_secs(60)) {
        Ok(out) => out.stdout.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32).collect(),
        // no ffmpeg to check with: that says nothing about the song
        Err(e) if e.kind() != std::io::ErrorKind::TimedOut => return problems,
        Err(_) => vec![],
    };
    if pcm.len() < 44100 {
        problems.push("can't be decoded".into());
        return problems;
    }
    if pcm.iter().fold(0f32, |m, x| m.max(x.abs())) < 100.0 {
        // about -50 dB
        problems.push("silent".into());
        return problems;
    }
    // Where the treble stops: a real 320 kbps MP3 or FLAC reaches ~20 kHz, a 128 kbps one ~16 kHz.
    let n = 4096;
    let frames = pcm.len() / n;
    let mut planner = rustfft::FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(n);
    let window: Vec<f32> = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (n - 1) as f32).cos()).collect();
    let bins = n / 2 + 1;
    let mut spec = vec![0f32; bins];
    let mut buf = vec![rustfft::num_complex::Complex::new(0f32, 0f32); n];
    for f in 0..frames {
        for i in 0..n {
            buf[i] = rustfft::num_complex::Complex::new(pcm[f * n + i] * window[i], 0.0);
        }
        fft.process(&mut buf);
        for (s, c) in spec.iter_mut().zip(buf.iter().take(bins)) {
            *s += c.norm();
        }
    }
    let db: Vec<f32> = spec.iter().map(|s| 20.0 * (s / frames as f32 + 1e-9).log10()).collect();
    let floor = db[(db.len() as f32 * 0.1) as usize..].iter().cloned().fold(f32::MIN, f32::max) - 70.0;
    let cutoff = db.iter().rposition(|d| *d > floor).map(|i| i as f32 * 22050.0 / db.len() as f32).unwrap_or(0.0);
    let ext = crate::paths::ext_lower(path);
    if bitrate >= 256 && cutoff > 0.0 && cutoff < 17000.0 && (ext == ".mp3" || ext == ".flac") {
        problems.push(format!("fake {bitrate} kbps (sound stops at {:.1} kHz, like a 128 kbps file)", cutoff / 1000.0));
    }
    problems
}

// ------------------------------------------------------------------ artist follow (Deezer, no account)
fn deezer_artist(name: &str) -> Option<Value> {
    deezer_api("/search/artist", &[("q", name.to_owned()), ("limit", "1".into())]).ok()?["data"].get(0).cloned()
}

/// Deezer album links released by followed artists since the last check. The first check for an
/// artist only remembers what's out already (no back catalogue).
pub fn new_releases(store: &Store, artists: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut seen: HashMap<String, Vec<i64>> = {
        let conn = store.conn();
        let mut stmt = conn.prepare("SELECT artist_id, albums FROM followed").map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|(k, v)| (k, serde_json::from_str(&v).unwrap_or_default()))
            .collect();
        rows
    };
    let mut urls = Vec::new();
    for name in artists {
        let Some(a) = deezer_artist(name.trim()) else { continue };
        let albums = deezer_api(&format!("/artist/{}/albums", a["id"]), &[("limit", "100".into())])?["data"].as_array().cloned().unwrap_or_default();
        let key = a["id"].to_string();
        let ids: Vec<i64> = albums.iter().filter_map(|al| al["id"].as_i64()).collect();
        if let Some(known) = seen.get(&key) {
            for al in &albums {
                if al["id"].as_i64().is_some_and(|id| !known.contains(&id)) {
                    urls.push((format!("https://www.deezer.com/album/{}", al["id"]), format!("{}: {}", a["name"].as_str().unwrap_or(""), al["title"].as_str().unwrap_or(""))));
                }
            }
        }
        let mut all: Vec<i64> = seen.get(&key).cloned().unwrap_or_default();
        all.extend(ids);
        all.sort();
        all.dedup();
        seen.insert(key, all);
        std::thread::sleep(Duration::from_millis(200));
    }
    store
        .transaction(|tx| {
            for (k, v) in &seen {
                tx.execute("INSERT OR REPLACE INTO followed (artist_id, albums) VALUES (?, ?)", params![k, json_text(&json!(v))])?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(urls)
}

// ------------------------------------------------------------------ Discover (Deezer related artists)
/// Artists you don't have yet, related to the ones you listen to most, each with top songs.
pub fn discover(engine: &Engine) -> Result<Value, String> {
    let songs = scan(&engine.output_dir());
    let plays = plays(engine, &songs);
    let mut weight: Vec<(String, i64)> = Vec::new();
    for s in &songs {
        let a = if s.basic.artist.is_empty() { s.rel.split('/').next().unwrap_or("").to_owned() } else { s.basic.artist.clone() };
        let a = a.split(',').next().unwrap_or("").trim().to_owned();
        if a.is_empty() {
            continue;
        }
        let w = 1 + 3 * plays.get(&s.rel).map(|p| p.0).unwrap_or(0); // played songs count more
        match weight.iter_mut().find(|x| x.0 == a) {
            Some(x) => x.1 += w,
            None => weight.push((a, w)),
        }
    }
    let have: HashSet<String> = weight.iter().map(|w| norm(&w.0)).collect();
    weight.sort_by_key(|w| std::cmp::Reverse(w.1));
    let mut cands: Vec<(i64, u32)> = Vec::new();
    let mut why: HashMap<i64, Value> = HashMap::new();
    for (name, _) in weight.iter().take(15) {
        let Some(a) = deezer_artist(name) else { continue };
        let related = deezer_api(&format!("/artist/{}/related", a["id"]), &[("limit", "15".into())]).map(|d| d["data"].as_array().cloned().unwrap_or_default()).unwrap_or_default();
        for r in related {
            let rn = r["name"].as_str().unwrap_or("");
            if have.contains(&norm(rn)) {
                continue;
            }
            let Some(id) = r["id"].as_i64() else { continue };
            match cands.iter_mut().find(|c| c.0 == id) {
                Some(c) => c.1 += 1,
                None => cands.push((id, 1)),
            }
            let entry = why.entry(id).or_insert_with(|| json!({"name": rn, "picture": r["picture_medium"].as_str().unwrap_or(""), "because": []}));
            if let Some(b) = entry["because"].as_array_mut() {
                b.push(json!(name));
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    cands.sort_by_key(|c| std::cmp::Reverse(c.1));
    let mut out = Vec::new();
    for (id, _) in cands.iter().take(24) {
        let top = deezer_api(&format!("/artist/{id}/top"), &[("limit", "3".into())]).map(|d| d["data"].as_array().cloned().unwrap_or_default()).unwrap_or_default();
        let info = &why[id];
        let because: Vec<Value> = info["because"].as_array().cloned().unwrap_or_default().into_iter().take(3).collect();
        out.push(json!({"id": id, "name": info["name"], "picture": info["picture"], "because": because,
            "songs": top.iter().map(|t| json!({"title": t["title"], "artist": t["artist"]["name"], "album": t["album"]["title"].as_str().unwrap_or(""),
                                               "duration": t["duration"].as_f64().unwrap_or(0.0), "preview": t["preview"].as_str().unwrap_or(""), "id": t["id"]})).collect::<Vec<_>>()}));
        std::thread::sleep(Duration::from_millis(100));
    }
    let result = json!({"when": crate::now(), "artists": out});
    engine.store.kv_set("discover", &result).map_err(|e| e.to_string())?;
    Ok(result)
}
