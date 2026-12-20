//! Library extras for an iPod-friendly collection: volume levelling, lyrics from LRCLIB, the
//! duplicate finder and moving files to the Trash.
use crate::http;
use crate::paths::{ext_lower, stem};
use crate::procs;
use crate::tags;
use crate::text::{strip_brackets, words};
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

pub const AUDIO_EXT: &[&str] = &[".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav"];

pub fn is_audio(p: &Path, exts: &[&str]) -> bool {
    exts.contains(&ext_lower(p).as_str())
}

/// (gain dB, peak) from ffmpeg's ReplayGain filter. About half a second per song.
pub fn loudness(path: &Path, ffmpeg: &Path) -> Result<(f64, f64), String> {
    let mut cmd = procs::command(ffmpeg);
    cmd.args(["-hide_banner", "-nostats", "-i"]).arg(path).args(["-map", "0:a", "-af", "replaygain", "-f", "null", "-"]);
    let out = procs::output(&mut cmd, Duration::from_secs(120)).map_err(|e| format!("ffmpeg: {e}"))?;
    let err = String::from_utf8_lossy(&out.stderr);
    static G: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"track_gain = ([-+\d.]+)").unwrap());
    static P: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"track_peak = ([\d.]+)").unwrap());
    let gain: f64 = G.captures(&err).and_then(|c| c[1].parse().ok()).ok_or("ffmpeg gave no loudness")?;
    let peak = P.captures(&err).and_then(|c| c[1].parse().ok()).unwrap_or(1.0);
    Ok((gain, peak))
}

/// Plain lyrics from LRCLIB (free, no account). None when it doesn't know the song.
pub fn fetch_lyrics(artist: &str, title: &str, album: &str, duration: f64) -> Result<Option<String>, String> {
    let mut full = vec![("artist_name", artist.split(',').next().unwrap_or("").trim().to_owned()), ("track_name", title.to_owned())];
    let short = full.clone();
    if !album.is_empty() {
        full.push(("album_name", album.to_owned()));
    }
    if duration > 0.0 {
        full.push(("duration", (duration.round() as i64).to_string()));
    }
    for q in [full, short] {
        let r = http::get("https://lrclib.net/api/get", &q, &[], 8)?;
        if r.status == 200 {
            let d = r.json()?;
            if d["instrumental"].as_bool() == Some(true) {
                return Ok(None);
            }
            if let Some(text) = d["plainLyrics"].as_str().filter(|s| !s.is_empty()) {
                return Ok(Some(text.to_owned()));
            }
        } else if r.status != 404 {
            return Err(format!("LRCLIB answered {}", r.status));
        }
    }
    Ok(None)
}

// ---- duplicates ---------------------------------------------------------------------------
const VERSION_WORDS: &[&str] = &[
    "remix", "mix", "live", "edit", "acoustic", "instrumental", "remaster", "remastered", "version", "demo", "radio",
    "extended", "cover", "karaoke", "rmx", "vip", "dub",
];

/// artist|title words for a file, from its tags (or the folder and file name).
fn song_key(path: &Path) -> Option<String> {
    let (mut artist, mut title) = (String::new(), String::new());
    if let Some(b) = tags::basic(path) {
        artist = b.artist;
        title = b.title;
    }
    if title.is_empty() {
        static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+\s*-\s*").unwrap());
        title = NUM.replace(&stem(path), "").into_owned();
    }
    if artist.is_empty() {
        artist = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    // Different versions (remix, live...) are different songs: keep those words in the key.
    let mut key_words: Vec<String> = words(&strip_brackets(&title));
    key_words.extend(words(&title).into_iter().filter(|w| VERSION_WORDS.contains(&w.as_str())));
    let set: std::collections::BTreeSet<String> = key_words.into_iter().collect();
    let key_title = set.into_iter().collect::<Vec<_>>().join(" ");
    let first = artist.split(',').next().unwrap_or("").split('&').next().unwrap_or("");
    let mut aw = words(first);
    aw.sort();
    if key_title.is_empty() { None } else { Some(format!("{}|{}", aw.join(" "), key_title)) }
}

pub fn walk_audio(root: &Path, exts: &[&str], skip: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !name.starts_with('.') && !skip.contains(&name.as_str()) {
                    stack.push(e.path());
                }
            } else if ft.is_file() && is_audio(&e.path(), exts) {
                out.push(e.path());
            }
        }
    }
    out
}

/// Which copy of a song to keep, lowest first: better sound, then a name without "(2)", then an
/// album folder rather than Singles, then the larger file.
fn keep_order(p: &Path) -> (std::cmp::Reverse<u32>, bool, bool, std::cmp::Reverse<u64>) {
    static NUMBERED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s\(\d{1,2}\)$").unwrap());
    let quality = crate::tags::describe(p);
    let sound = if ["FLAC", "WAVE", "AIFF", "APE", "WavPack"].iter().any(|l| quality.starts_with(l)) {
        u32::MAX
    } else {
        (crate::tags::kbps(&quality) + 16) / 32 // 319 and 320 kbps are the same
    };
    let numbered = p.file_stem().is_some_and(|s| NUMBERED.is_match(&s.to_string_lossy()));
    let single = p.parent().and_then(Path::file_name).is_some_and(|d| d.eq_ignore_ascii_case("Singles"));
    let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    (std::cmp::Reverse(sound), numbered, single, std::cmp::Reverse(size))
}

/// Groups of files (the one to keep first) that look like the same song.
pub fn find_duplicates(root: &Path, cancelled: &dyn Fn() -> bool) -> Vec<Vec<PathBuf>> {
    let mut groups: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for p in walk_audio(root, AUDIO_EXT, &["Playlists"]) {
        if cancelled() {
            break;
        }
        if let Some(k) = song_key(&p) {
            groups.entry(k).or_default().push(p);
        }
    }
    let mut out: Vec<Vec<PathBuf>> = groups
        .into_values()
        .filter(|g| g.len() > 1)
        .map(|mut g| {
            g.sort_by_cached_key(|p| keep_order(p));
            g
        })
        .collect();
    out.sort_by_key(|g| g[0].to_string_lossy().to_lowercase());
    out
}

/// Move a file to the system Trash / Recycle Bin.
pub fn recycle(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| format!("couldn't move {} to the Trash: {e}", path.display()))?;
    if path.exists() {
        return Err(format!("couldn't move {} to the Trash", path.display()));
    }
    Ok(())
}
