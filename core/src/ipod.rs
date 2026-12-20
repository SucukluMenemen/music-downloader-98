//! Sync the library to an iPod running Rockbox. Rockbox plays plain files, so this is a mirror copy:
//! Music/<Artist>/<Album>/... goes to <iPod>/Music/..., and the playlists go to <iPod>/Playlists
//! with their paths pointing at the iPod's copies. Only new or changed files are copied.
use crate::paths::{absolute, ext_lower, is_within, normcase, real, rel, stem};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;

pub const AUDIO_EXT: &[&str] = &[".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav"];
const MANIFEST: &str = "md98_sync.json"; // in <iPod>/.rockbox: what each copy was made from
const ART_VERSION: i64 = 1; // bump to re-process every song's cover on the next sync

fn is_song(p: &Path) -> bool {
    AUDIO_EXT.contains(&ext_lower(p).as_str())
}

fn is_mount(p: &Path) -> bool {
    if cfg!(test) && p.join(".md98-test-mount").exists() {
        return true; // a plain folder standing in for a device in the tests below
    }
    #[cfg(windows)]
    {
        // a drive root such as E:\
        let mut c = p.components();
        matches!((c.next(), c.next(), c.next()), (Some(std::path::Component::Prefix(_)), Some(std::path::Component::RootDir), None))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(a), Some(parent)) = (std::fs::metadata(p), p.parent()) else { return p == Path::new("/") };
        match std::fs::metadata(parent) {
            Ok(b) => a.dev() != b.dev() || a.ino() == b.ino(),
            Err(_) => false,
        }
    }
}

pub fn validate_drive(drive: &Path, library: Option<&Path>) -> Result<PathBuf, String> {
    let root = absolute(drive);
    if !is_mount(&root) || !root.join(".rockbox").is_dir() || real(&root).parent().is_none() && !cfg!(windows) {
        return Err("Select a mounted device containing a .rockbox folder.".into());
    }
    if let Some(lib) = library {
        if is_within(&root, lib) || is_within(lib, &root) {
            return Err("The library and iPod must be separate locations.".into());
        }
    }
    for folder in ["Music", "Playlists", ".rockbox"] {
        if !is_within(&root.join(folder), &root) {
            return Err("The iPod contains an unsafe folder link.".into());
        }
    }
    Ok(root)
}

/// Mounted volumes containing a .rockbox folder.
pub fn find_rockbox() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
        let mask = unsafe { GetLogicalDrives() };
        for i in 2..26u32 {
            if mask & (1 << i) != 0 {
                let root = format!("{}:\\", (b'A' + i as u8) as char);
                let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
                let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
                if kind == 2 || kind == 3 {
                    roots.push(PathBuf::from(root));
                }
            }
        }
    }
    #[cfg(unix)]
    {
        for base in ["/Volumes", "/media", "/run/media", "/mnt"] {
            let Ok(rd) = std::fs::read_dir(base) else { continue };
            for e in rd.flatten() {
                if e.path().is_dir() {
                    roots.push(e.path());
                    if base == "/media" || base == "/run/media" {
                        if let Ok(sub) = std::fs::read_dir(e.path()) {
                            roots.extend(sub.flatten().map(|s| s.path()).filter(|s| s.is_dir()));
                        }
                    }
                }
            }
        }
        if let Ok(mounts) = std::fs::read_to_string("/proc/self/mounts") {
            for line in mounts.lines() {
                if let Some(m) = line.split_whitespace().nth(1) {
                    roots.push(PathBuf::from(m.replace(r"\040", " ").replace(r"\011", "\t").replace(r"\134", "\\")));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    roots.into_iter().filter(|r| seen.insert(r.clone())).filter_map(|r| validate_drive(&r, None).ok()).collect()
}

fn mtime(m: &std::fs::Metadata) -> f64 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn size(p: &Path) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

fn same(src: &Path, dst: &Path) -> bool {
    match (std::fs::metadata(src), std::fs::metadata(dst)) {
        (Ok(a), Ok(b)) => a.len() == b.len() && (mtime(&a) - mtime(&b)).abs() < 3.0, // FAT keeps 2 s precision
        _ => false,
    }
}

fn walk(root: &Path, skip: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !skip(&p) {
                walk(&p, skip, out);
            }
        } else {
            out.push(p);
        }
    }
}

pub fn library_files(library: &Path, playlists_dir: &Path) -> Vec<PathBuf> {
    let pl = normcase(&absolute(playlists_dir));
    let skip = |p: &Path| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) || normcase(&absolute(p)) == pl;
    let mut all = Vec::new();
    walk(library, &skip, &mut all);
    all.retain(|p| {
        let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        is_song(p) || n == "cover.jpg" || n == "folder.jpg"
    });
    all
}

fn read_lines(p: &Path) -> Vec<String> {
    let data = std::fs::read(p).unwrap_or_default();
    let text = String::from_utf8_lossy(&data);
    text.trim_start_matches('\u{feff}').lines().map(str::to_owned).collect()
}

fn is_list(p: &Path) -> bool {
    matches!(ext_lower(p).as_str(), ".m3u8" | ".m3u")
}

fn entry_path(dir: &Path, line: &str) -> PathBuf {
    let p = Path::new(line);
    if p.is_absolute() { p.to_path_buf() } else { absolute(&dir.join(p)) }
}

/// (playlist name, song paths) from the .m3u8 files, by name.
pub fn playlist_songs(playlists_dir: &Path) -> Vec<(String, Vec<PathBuf>)> {
    let Ok(rd) = std::fs::read_dir(playlists_dir) else { return vec![] };
    let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| is_list(p)).collect();
    names.sort();
    names
        .into_iter()
        .map(|f| (stem(&f), read_lines(&f).iter().filter(|l| !l.is_empty() && !l.starts_with('#')).map(|l| entry_path(playlists_dir, l)).collect()))
        .collect()
}

fn is_symbol(c: char) -> bool {
    let u = c as u32;
    u > 0xFFFF
        || (0xE000..=0xF8FF).contains(&u) // private use
        || (0xD800..=0xDFFF).contains(&u)
        || matches!(u, 0x200D | 0xFE0F | 0xFE0E | 0x00A9 | 0x00AE | 0x2122 | 0x3030 | 0x303D | 0x3297 | 0x3299)
        || (0x2190..=0x21FF).contains(&u) // arrows
        || (0x2300..=0x23FF).contains(&u) // technical
        || (0x2460..=0x24FF).contains(&u) // enclosed
        || (0x2500..=0x2BFF).contains(&u) // boxes, shapes, dingbats, misc symbols
}

/// Rockbox's fonts have no emoji: drop emoji/symbols (keeps letters like ç ş ğ ı ö é).
pub fn clean(name: &str) -> String {
    let out: String = name.chars().filter(|c| !is_symbol(*c)).collect();
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let out = out.trim_matches(|c| " .-_".contains(c));
    if out.is_empty() { "Untitled".into() } else { out.to_owned() }
}

fn plain_letters(s: &str) -> String {
    const FROM: &str = "çÇğĞıİöÖşŞüÜâÂîÎûÛ";
    const TO: &str = "cCgGiIoOsSuUaAiIuU";
    s.chars().map(|c| FROM.chars().position(|f| f == c).and_then(|i| TO.chars().nth(i)).unwrap_or(c)).collect()
}

/// clean() with Turkish letters made plain, for names on the iPod: Rockbox sorts by raw bytes, so
/// "Şebnem" would come after "Zeynep". Song tags keep the real letters.
pub fn plain(name: &str) -> String {
    plain_letters(&clean(name))
}

/// A path under Music as the iPod names it, in lower case, to compare the two.
pub fn plain_path(rel: &str) -> String {
    let (dir, file) = rel.rsplit_once('/').unwrap_or(("", rel));
    let (name, ext) = file.rsplit_once('.').unwrap_or((file, ""));
    let dirs: Vec<String> = dir.split('/').map(plain).collect();
    format!("{}/{}.{ext}", dirs.join("/"), plain(name)).to_lowercase()
}

/// Path on the iPod, relative to its Music folder, with emoji removed from every part.
fn ipod_rel(library: &Path, src: &Path) -> Result<PathBuf, String> {
    if !is_within(src, library) {
        return Err("Song path is outside the library.".into());
    }
    let r = rel(src, library);
    let parts: Vec<String> = r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let mut out = PathBuf::new();
    for (i, x) in parts.iter().enumerate() {
        if i == parts.len() - 1 {
            let p = Path::new(x);
            out.push(format!("{}{}", plain(&stem(p)), p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default()));
        } else {
            out.push(plain(x));
        }
    }
    Ok(out)
}

fn ipod_path(library: &Path, drive: &Path, src: &Path) -> Result<PathBuf, String> {
    let target = drive.join("Music").join(ipod_rel(library, src)?);
    if !is_within(&target, &drive.join("Music")) {
        return Err("Unsafe destination link on the iPod.".into());
    }
    Ok(target)
}

/// {plain name: [file names on the iPod]} of the playlists already on it.
fn ipod_playlists(drive: &Path) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(rd) = std::fs::read_dir(drive.join("Playlists")) {
        for e in rd.flatten() {
            let p = e.path();
            if is_list(&p) {
                out.entry(plain(&stem(&p))).or_default().push(e.file_name().to_string_lossy().into_owned());
            }
        }
    }
    out
}

fn count_entries(folder: &Path, name: &str) -> usize {
    for ext in [".m3u8", ".m3u"] {
        let p = folder.join(format!("{name}{ext}"));
        if p.exists() {
            return read_lines(&p).iter().filter(|l| !l.trim().is_empty() && !l.starts_with('#')).count();
        }
    }
    0
}

pub fn free_space(path: &Path) -> u64 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
        let mut free: u64 = 0;
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        if ok != 0 { free } else { 0 }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return 0 };
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } == 0 { st.f_bavail as u64 * st.f_frsize as u64 } else { 0 }
    }
}

// ------------------------------------------------------------------ manifest
struct Manifest {
    art: i64,
    files: Map<String, Value>,
}

fn load_manifest(drive: &Path) -> Manifest {
    let v: Value = std::fs::read(drive.join(".rockbox").join(MANIFEST)).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or(Value::Null);
    match v.get("files").and_then(Value::as_object) {
        Some(f) => Manifest { art: v["art"].as_i64().unwrap_or(0), files: f.clone() },
        None => Manifest { art: 0, files: Map::new() },
    }
}

fn save_manifest(drive: &Path, m: &Manifest, art: i64) -> std::io::Result<()> {
    let path = drive.join(".rockbox").join(MANIFEST);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec(&json!({"art": art, "files": m.files}))?)?;
    std::fs::rename(tmp, path)
}

fn key(drive: &Path, dst: &Path) -> String {
    rel(dst, drive).to_string_lossy().replace('\\', "/")
}

fn stamp(src: &Path) -> (u64, i64) {
    std::fs::metadata(src).map(|m| (m.len(), mtime(&m) as i64)).unwrap_or((0, 0))
}

/// The iPod copy was made from this exact library file (the copy itself differs: its cover is made
/// small for Rockbox, so size and date can't be compared directly).
fn up_to_date(m: &Manifest, drive: &Path, src: &Path, dst: &Path) -> bool {
    let Some(e) = m.files.get(&key(drive, dst)).and_then(Value::as_array) else { return false };
    let (s, t) = stamp(src);
    e.len() >= 2 && e[0].as_u64() == Some(s) && e[1].as_i64() == Some(t) && m.art == ART_VERSION && dst.exists()
}

fn record(m: &mut Manifest, drive: &Path, dst: &Path, src: &Path, library: &Path) {
    let (s, t) = stamp(src);
    m.files.insert(key(drive, dst), json!([s, t, rel(src, library).to_string_lossy()]));
}

// ------------------------------------------------------------------ duplicates
/// (artist, title) guessed from <Music>/<Artist>/<Album>/<NN - >Title (n).ext, for spotting the
/// same song under another name.
pub fn song_words(path: &str) -> (String, String) {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}\s*-\s*").unwrap());
    static COPY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\(\d+\)$").unwrap());
    static NON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\w]+").unwrap());
    let path = path.replace('\\', "/");
    let parts: Vec<&str> = path.split('/').collect();
    let title = stem(Path::new(parts[parts.len() - 1]));
    let title = NUM.replace(&title, "").into_owned();
    let title = COPY.replace(&title, "").into_owned();
    let artist = if parts.len() >= 3 { parts[parts.len() - 3] } else { "" };
    let norm = |s: &str| NON.replace_all(&plain_letters(&s.nfkc().collect::<String>()).to_lowercase(), " ").trim().to_owned();
    (norm(artist), norm(&title))
}

/// {duplicate song: the copy to keep} for the same song saved more than once (Title (2).mp3, or the
/// single and the album track). Same artist + title and lengths within 3 s; the copy kept is FLAC
/// first, then an album over Singles, then without "(2)", then the bigger file.
pub fn duplicates(library: &Path, songs: &[PathBuf]) -> HashMap<PathBuf, PathBuf> {
    static COPY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(\d+\)$").unwrap());
    let mut groups: HashMap<(String, String), Vec<PathBuf>> = HashMap::new();
    for s in songs {
        groups.entry(song_words(&rel(s, library).to_string_lossy())).or_default().push(s.clone());
    }
    let mut alias = HashMap::new();
    for mut group in groups.into_values() {
        if group.len() < 2 {
            continue;
        }
        group.sort_by_key(|s| {
            let text = s.to_string_lossy();
            (
                ext_lower(s) != ".flac",
                s.components().any(|c| c.as_os_str() == "Singles"),
                COPY.is_match(&s.with_extension("").to_string_lossy()),
                std::cmp::Reverse(size(s)),
                text.into_owned(),
            )
        });
        let lengths: HashMap<&PathBuf, f64> = group.iter().map(|s| (s, crate::tags::duration(s).unwrap_or(0.0))).collect();
        let mut kept: Vec<&PathBuf> = Vec::new();
        for s in &group {
            match kept.iter().find(|k| (lengths[*k] - lengths[s]).abs() <= 3.0) {
                Some(twin) => {
                    alias.insert(s.clone(), (*twin).clone());
                }
                None => kept.push(s),
            }
        }
    }
    alias
}

fn row(f: &Path, state: &str) -> Value {
    let folder = f.parent().and_then(Path::parent).and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    json!({"name": stem(f), "folder": folder, "state": state, "size": size(f), "key": normcase(f)})
}

fn summary(rows: &[Value]) -> (usize, usize, u64, u64) {
    let on = rows.iter().filter(|r| r["state"] == "on").count();
    let total: u64 = rows.iter().map(|r| r["size"].as_u64().unwrap_or(0)).sum();
    let copy: u64 = rows.iter().filter(|r| r["state"] != "on").map(|r| r["size"].as_u64().unwrap_or(0)).sum();
    (on, rows.len() - on, total, copy)
}

/// What's on the iPod now and what a sync would do, per playlist and song, plus space.
pub fn plan(library: &Path, playlists_dir: &Path, drive: &Path) -> Result<Value, String> {
    let drive = validate_drive(drive, Some(library))?;
    let dest_root = drive.join("Music");
    let files = library_files(library, playlists_dir);
    let songs_all: Vec<PathBuf> = files.iter().filter(|f| is_song(f)).cloned().collect();
    let manifest = load_manifest(&drive);
    let alias = duplicates(library, &songs_all);
    let mut state: HashMap<String, String> = HashMap::new();
    let mut need: u64 = 0;
    let mut ordered: Vec<&PathBuf> = files.iter().collect();
    ordered.sort_by_key(|f| alias.contains_key(*f)); // kept copies first
    for src in ordered {
        if let Some(kept) = alias.get(src) {
            // a duplicate goes over as the copy that's kept
            let st = state.get(&normcase(kept)).cloned().unwrap_or_else(|| "new".into());
            state.insert(normcase(src), st);
            continue;
        }
        let dst = ipod_path(library, &drive, src)?;
        let st = if up_to_date(&manifest, &drive, src, &dst) || same(src, &dst) {
            "on"
        } else if dst.exists() {
            "changed"
        } else {
            "new"
        };
        if is_song(src) {
            state.insert(normcase(src), st.into());
        }
        if st != "on" {
            need += size(src);
        }
    }
    let mut on_ipod: u64 = 0;
    let mut ipod_songs: HashMap<String, PathBuf> = HashMap::new();
    let mut found = Vec::new();
    walk(&dest_root, &|_| false, &mut found);
    for p in found {
        on_ipod += size(&p);
        if is_song(&p) {
            ipod_songs.insert(normcase(&p), p);
        }
    }
    let free = free_space(&drive);
    let pl_on_ipod = ipod_playlists(&drive);
    let mut lists = Vec::new();
    let mut in_lists = HashSet::new();
    let mut names = HashSet::new();
    for (name, songs) in playlist_songs(playlists_dir) {
        let rows: Vec<Value> = songs
            .iter()
            .filter(|s| s.exists())
            .map(|s| {
                in_lists.insert(normcase(s));
                row(s, state.get(&normcase(s)).map(String::as_str).unwrap_or("new"))
            })
            .collect();
        let (on, copy, total, copy_size) = summary(&rows);
        names.insert(plain(&name));
        lists.push(json!({"name": name, "count": rows.len(), "size": total, "on": on, "copy": copy, "copy_size": copy_size,
                          "on_ipod": pl_on_ipod.contains_key(&plain(&name)), "songs": rows}));
    }
    let loose_rows: Vec<Value> = songs_all
        .iter()
        .filter(|f| !in_lists.contains(&normcase(f)))
        .map(|f| row(f, state.get(&normcase(f)).map(String::as_str).unwrap_or("new")))
        .collect();
    let (lon, lcopy, lsize, lcopy_size) = summary(&loose_rows);
    let lib_on_ipod: HashSet<String> = songs_all.iter().filter_map(|f| ipod_path(library, &drive, f).ok()).map(|p| normcase(&p)).collect();
    let mut extra: Vec<String> = ipod_songs.iter().filter(|(k, _)| !lib_on_ipod.contains(*k)).map(|(_, p)| rel(p, &dest_root).to_string_lossy().into_owned()).collect();
    extra.sort();
    let total: u64 = files.iter().map(|f| size(f)).sum();
    let mut only: Vec<&String> = pl_on_ipod.keys().filter(|n| !names.contains(*n)).collect();
    only.sort();
    let only: Vec<Value> = only
        .into_iter()
        .map(|n| json!({"name": n, "count": count_entries(&drive.join("Playlists"), &stem(Path::new(&pl_on_ipod[n][0])))}))
        .collect();
    Ok(json!({"need": need, "free": free, "fits": need <= free, "library": total, "capacity": free + on_ipod,
              "on_ipod": on_ipod, "ipod_songs": ipod_songs.len(), "playlists": lists,
              "loose": {"count": loose_rows.len(), "on": lon, "copy": lcopy, "size": lsize, "copy_size": lcopy_size, "songs": loose_rows},
              "extra": extra, "only_on_ipod_playlists": only}))
}

/// Copy in chunks (so progress moves and Cancel works mid-song). A half-copied song is never left:
/// it's written as .part and renamed only when complete. Ok(false) = cancelled.
fn copy(src: &Path, dst: &Path, cancelled: &dyn Fn() -> bool, on_bytes: &mut dyn FnMut(u64)) -> Result<bool, String> {
    let mut tmp = dst.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    let res = (|| -> std::io::Result<bool> {
        let mut fi = std::fs::File::open(src)?;
        let mut fo = std::fs::File::create(&tmp)?;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            if cancelled() {
                return Ok(false);
            }
            let n = fi.read(&mut buf)?;
            if n == 0 {
                break;
            }
            fo.write_all(&buf[..n])?;
            on_bytes(n as u64);
        }
        if let Ok(t) = fi.metadata().and_then(|m| m.modified()) {
            let _ = fo.set_modified(t);
        }
        drop(fo);
        std::fs::rename(&tmp, dst)?;
        Ok(true)
    })();
    match res {
        Ok(true) => Ok(true),
        Ok(false) => {
            let _ = std::fs::remove_file(&tmp);
            Ok(false)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(format!("Couldn't copy {}: {e}", src.display()))
        }
    }
}

/// One small baseline cover inside the iPod's copy of a song: big or progressive covers make
/// Rockbox run out of memory on Now Playing.
fn ipod_art(dst: &Path) {
    let _ = crate::art::for_ipod(dst);
}

/// The song with its small cover already in, on this computer: the iPod is slow, so each song is
/// written to it once instead of being copied and then rewritten there.
fn prepare(src: &Path) -> Option<PathBuf> {
    let tmp = std::env::temp_dir().join(format!("md98-ipod-{}.{}", std::process::id(), src.extension()?.to_string_lossy()));
    let time = std::fs::metadata(src).and_then(|m| m.modified()).ok()?;
    let ok = std::fs::copy(src, &tmp).is_ok() && {
        ipod_art(&tmp);
        std::fs::File::options().write(true).open(&tmp).and_then(|f| f.set_modified(time)).is_ok()
    };
    if !ok {
        let _ = std::fs::remove_file(&tmp);
    }
    ok.then_some(tmp)
}

#[derive(Clone)]
pub struct SyncOptions {

    pub delete_extra: bool,
    pub only_playlists: Option<Vec<String>>,
    pub loose: bool,
    pub drop_playlists: Vec<String>,
}

/// Mirror the library (or only the songs of the chosen playlists) to <drive>/Music.
/// Returns (copied, skipped, deleted).
pub fn sync(
    library: &Path,
    playlists_dir: &Path,
    drive: &Path,
    log: &dyn Fn(String),
    progress: &dyn Fn(&str, Value),
    cancelled: &dyn Fn() -> bool,
    opts: &SyncOptions,
) -> Result<(usize, usize, usize), String> {
    let drive = validate_drive(drive, Some(library))?;
    let dest_root = drive.join("Music");
    let all_files = library_files(library, playlists_dir);
    let mut files = all_files.clone();
    let lists = playlist_songs(playlists_dir);
    if let Some(only) = &opts.only_playlists {
        let mut chosen: HashSet<String> = lists.iter().filter(|(n, _)| only.contains(n)).flat_map(|(_, s)| s.iter().map(|p| normcase(p))).collect();
        if opts.loose {
            // also songs that aren't in any playlist
            let listed: HashSet<String> = lists.iter().flat_map(|(_, s)| s.iter().map(|p| normcase(p))).collect();
            chosen.extend(files.iter().map(|f| normcase(f)).filter(|k| !listed.contains(k)));
        }
        files.retain(|f| chosen.contains(&normcase(f)));
    }
    let songs_all: Vec<PathBuf> = all_files.iter().filter(|f| is_song(f)).cloned().collect();
    let alias = duplicates(library, &songs_all);
    let mut seen = HashSet::new();
    let files: Vec<PathBuf> = files.iter().map(|f| alias.get(f).unwrap_or(f).clone()).filter(|f| seen.insert(f.clone())).collect(); // each song once
    if !alias.is_empty() {
        log(format!("iPod sync: {} duplicate song(s) in the library are copied once.", alias.len()));
    }
    let mut targets = HashSet::new();
    for src in &files {
        if !targets.insert(normcase(&ipod_path(library, &drive, src)?).to_lowercase()) {
            return Err("Two library files have the same Rockbox destination name.".into());
        }
    }
    let files: Vec<PathBuf> = files.into_iter().filter(|f| is_song(f)).collect(); // covers are made from the songs
    let mut manifest = load_manifest(&drive);
    let fresh_art = manifest.art != ART_VERSION;
    let mut need = Vec::new();
    let mut fix = Vec::new();
    for src in &files {
        let dst = ipod_path(library, &drive, src)?;
        if up_to_date(&manifest, &drive, src, &dst) {
            continue;
        }
        if fresh_art && same(src, &dst) {
            fix.push((src.clone(), dst)); // copied by an older version: only make its cover small
        } else {
            need.push((src.clone(), dst));
        }
    }
    let free = free_space(&drive);
    let total: u64 = need.iter().map(|(s, _)| size(s)).sum();
    if total > free {
        return Err(format!("Not enough space on the iPod: {:.1} GB to copy, {:.1} GB free.", total as f64 / 1e9, free as f64 / 1e9));
    }
    log(format!("iPod sync: {} file(s) to copy ({:.2} GB), {} already there.", need.len(), total as f64 / 1e9, files.len() - need.len()));
    let save = |m: &Manifest, art: i64| {
        if let Err(e) = save_manifest(&drive, m, art) {
            log(format!("iPod sync: couldn't save the sync list: {e}"));
        }
    };
    // the bar covers both steps: shrinking covers already there, then copying
    let all_bytes: u64 = total + fix.iter().map(|(s, _)| size(s)).sum::<u64>();
    let mut done_bytes = 0u64;
    if !fix.is_empty() {
        log(format!("iPod sync: making the covers of {} song(s) small enough for Rockbox.", fix.len()));
        progress("done", json!(0));
        progress("total", json!(fix.len()));
        progress("bytes", json!(0));
        progress("bytes_total", json!(all_bytes));
        progress("step", json!("covers"));
        for (i, (src, dst)) in fix.iter().enumerate() {
            if cancelled() {
                break;
            }
            progress("current", json!(stem(src)));
            ipod_art(dst);
            record(&mut manifest, &drive, dst, src, library);
            done_bytes += size(src);
            progress("bytes", json!(done_bytes));
            progress("done", json!(i + 1));
            if (i + 1) % 50 == 0 {
                save(&manifest, 0);
            }
        }
    }
    if !cancelled() {
        manifest.art = ART_VERSION;
    }
    progress("done", json!(0));
    progress("total", json!(need.len()));
    progress("bytes", json!(done_bytes));
    progress("bytes_total", json!(all_bytes));
    progress("step", json!("copy"));
    progress("current", json!(""));
    let mut copied = 0usize;
    let mut copied_bytes = 0u64;
    let mut last_report = std::time::Instant::now();
    for (src, dst) in &need {
        if cancelled() {
            break;
        }
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't make a folder on the iPod: {e}"))?;
        }
        progress("current", json!(stem(src)));
        let mut on_bytes = |n: u64| {
            done_bytes += n;
            if last_report.elapsed() > Duration::from_millis(200) {
                last_report = std::time::Instant::now();
                progress("bytes", json!(done_bytes));
            }
        };
        let ready = prepare(src);
        let res = copy(ready.as_deref().unwrap_or(src), dst, cancelled, &mut on_bytes);
        match &ready {
            Some(tmp) => {
                let _ = std::fs::remove_file(tmp);
            }
            None if matches!(res, Ok(true)) => ipod_art(dst),
            None => {}
        }
        if !res.map_err(|e| format!("{} ({e})", stem(src)))? {
            break;
        }
        copied_bytes += size(src);
        done_bytes = all_bytes - total + copied_bytes; // the prepared copy is a little smaller
        progress("bytes", json!(done_bytes));
        progress("copied_bytes", json!(copied_bytes));
        record(&mut manifest, &drive, dst, src, library);
        if copied % 25 == 0 {
            save(&manifest, manifest.art);
        }
        let raw = dest_root.join(rel(src, library));
        if raw != *dst && is_within(&raw, &dest_root) && raw.exists() {
            let _ = std::fs::remove_file(&raw); // older copy with emoji in its path
        }
        copied += 1;
        progress("done", json!(copied));
    }
    progress("step", json!("finish"));
    let mut deleted = 0usize;
    if !cancelled() {
        // Songs on the iPod that aren't in this sync: always remove our own old copies (renamed or
        // gone from the library) and copies of a song the iPod already has under another name;
        // anything else only with "remove extras" on.
        let keep: HashSet<String> = songs_all.iter().filter(|s| !alias.contains_key(*s)).filter_map(|s| ipod_path(library, &drive, s).ok()).map(|p| normcase(&p)).collect();
        let have: HashSet<(String, String)> = songs_all
            .iter()
            .filter(|s| !alias.contains_key(*s))
            .filter_map(|s| ipod_path(library, &drive, s).ok())
            .map(|p| song_words(&key(&drive, &p)))
            .collect();
        let ours: HashSet<String> = manifest.files.keys().map(|k| normcase(&drive.join(k))).collect();
        deleted = prune(&dest_root, &dest_root, &mut |p: &Path| {
            if !is_song(p) || keep.contains(&normcase(p)) {
                return false;
            }
            if opts.delete_extra || ours.contains(&normcase(p)) || have.contains(&song_words(&key(&drive, p))) {
                manifest.files.remove(&key(&drive, p));
                return std::fs::remove_file(p).is_ok();
            }
            false
        });
        if deleted > 0 {
            log(format!("iPod sync: removed {deleted} old or duplicate song(s) from the iPod."));
        }
    }
    save(&manifest, manifest.art);
    if !cancelled() {
        // playlists taken off the iPod
        let on = ipod_playlists(&drive);
        for name in &opts.drop_playlists {
            for old in on.get(&plain(name)).into_iter().flatten() {
                let _ = std::fs::remove_file(drive.join("Playlists").join(old));
            }
        }
        if playlists_dir.is_dir() {
            write_playlists(library, playlists_dir, &drive, opts.only_playlists.as_deref(), &alias)?;
        }
    }
    Ok((copied, files.len() - need.len(), deleted))
}

/// Bottom-up walk that removes files `remove` says yes to, then folders left with only covers.
fn prune(dir: &Path, root: &Path, remove: &mut dyn FnMut(&Path) -> bool) -> usize {
    let mut n = 0;
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let entries: Vec<_> = rd.flatten().collect();
    for e in &entries {
        let p = e.path();
        match e.file_type() {
            Ok(ft) if ft.is_dir() => n += prune(&p, root, remove),
            Ok(_) => {
                if remove(&p) {
                    n += 1;
                }
            }
            Err(_) => {}
        }
    }
    if dir != root {
        if let Ok(rd) = std::fs::read_dir(dir) {
            let left: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            let only_covers = left.iter().all(|p| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                p.is_file() && (n == "cover.jpg" || n == "folder.jpg")
            });
            if only_covers {
                for p in &left {
                    let _ = std::fs::remove_file(p);
                }
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
    n
}

/// Copy .m3u8 files to <drive>/Playlists, rewriting each entry to /Music/... on the iPod.
fn write_playlists(library: &Path, playlists_dir: &Path, drive: &Path, only: Option<&[String]>, alias: &HashMap<PathBuf, PathBuf>) -> Result<(), String> {
    let out_dir = drive.join("Playlists");
    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let Ok(rd) = std::fs::read_dir(playlists_dir) else { return Ok(()) };
    let on = ipod_playlists(drive);
    for e in rd.flatten() {
        let src = e.path();
        if !is_list(&src) {
            continue;
        }
        let name = stem(&src);
        if only.is_some_and(|o| !o.contains(&name)) {
            continue;
        }
        let mut out = Vec::new();
        for line in read_lines(&src) {
            if !line.is_empty() && !line.starts_with('#') {
                let p = entry_path(playlists_dir, &line);
                if !is_within(&p, library) {
                    continue;
                }
                let p = alias.get(&p).cloned().unwrap_or(p);
                let Ok(r) = ipod_rel(library, &p) else { continue };
                out.push(format!("/Music/{}", r.to_string_lossy().replace('\\', "/")));
            } else if let Some(t) = line.strip_prefix("#PLAYLIST:") {
                out.push(format!("#PLAYLIST:{}", clean(t)));
            } else if line.starts_with("#EXTINF:") && line.contains(',') {
                let (head, text) = line.split_once(',').unwrap();
                out.push(format!("{head},{}", clean(text)));
            } else {
                out.push(line);
            }
        }
        let target_name = format!("{}.m3u8", plain(&name));
        for old in on.get(&plain(&name)).into_iter().flatten() {
            if *old != target_name {
                let _ = std::fs::remove_file(out_dir.join(old)); // an older copy with emoji in its name
            }
        }
        let target = out_dir.join(&target_name);
        if !is_within(&target, &out_dir) {
            return Err("Unsafe playlist destination link.".into());
        }
        std::fs::write(&target, out.join("\n") + "\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Safely remove the iPod, like 'Eject' in Explorer. Returns (ok, message).
pub fn eject(drive: &Path) -> (bool, String) {
    let drive = match validate_drive(drive, None) {
        Ok(d) => d,
        Err(e) => return (false, e),
    };
    #[cfg(windows)]
    {
        let letter = drive.to_string_lossy().trim_end_matches(['\\', '/']).to_owned();
        if !(letter.len() == 2 && letter.ends_with(':') && letter.as_bytes()[0].is_ascii_alphabetic()) {
            return (false, format!("{letter} isn't a drive letter."));
        }
        if !Path::new(&format!("{letter}\\")).is_dir() {
            return (true, format!("{letter} is already gone, so it's safe to unplug."));
        }
        let script = format!("$i=(New-Object -ComObject Shell.Application).Namespace(17).ParseName('{letter}\\'); if ($i -eq $null) {{ exit 3 }}; $i.InvokeVerb('Eject')");
        let mut cmd = crate::procs::command("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        match crate::procs::output(&mut cmd, Duration::from_secs(30)) {
            Ok(o) if o.status.code() == Some(3) => return (false, format!("Windows doesn't see {letter}.")),
            Ok(_) => {}
            Err(e) => return (false, format!("Could not eject the iPod: {e}")),
        }
        for _ in 0..40 {
            // Windows ejects in the background
            std::thread::sleep(Duration::from_millis(250));
            if !Path::new(&format!("{letter}\\")).is_dir() {
                return (true, "iPod ejected. You can unplug it now.".into());
            }
        }
        (false, "Windows couldn't eject the iPod because something is still using it. Close any Explorer window or player showing the iPod and try again.".into())
    }
    #[cfg(unix)]
    {
        let mut cmd = if cfg!(target_os = "macos") {
            let mut c = crate::procs::command("diskutil");
            c.arg("eject").arg(&drive);
            c
        } else {
            let mut f = crate::procs::command("findmnt");
            f.args(["--noheadings", "--output", "SOURCE", "--target"]).arg(&drive);
            let device = match crate::procs::output(&mut f, Duration::from_secs(10)) {
                Ok(o) => String::from_utf8_lossy(&o.stdout).trim().to_owned(),
                Err(e) => return (false, format!("Could not eject the iPod: {e}")),
            };
            if !device.starts_with("/dev/") || device.contains('\n') {
                return (false, "Could not eject the iPod: could not identify the mounted iPod device.".into());
            }
            let mut c = crate::procs::command("udisksctl");
            c.args(["unmount", "-b", &device, "--no-user-interaction"]);
            c
        };
        match crate::procs::output(&mut cmd, Duration::from_secs(30)) {
            Ok(o) if o.status.success() => (true, "iPod ejected. You can unplug it now.".into()),
            Ok(o) => {
                let err = String::from_utf8_lossy(&o.stderr).trim().to_owned();
                (false, if err.is_empty() { "The device is still in use.".into() } else { err })
            }
            Err(e) => (false, format!("Could not eject the iPod: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(plain("Şebnem 🎵 Ferah"), "Sebnem Ferah");
        assert_eq!(clean("🔥🔥"), "Untitled");
        assert_eq!(song_words("Tarkan/Album/03 - Şımarık (2).mp3"), ("tarkan".into(), "simarik".into()));
    }

    fn song(path: &Path, ffmpeg: &Path, title: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let ok = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=duration=1", "-c:a", "libmp3lame"])
            .arg(path)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let t = crate::track::Track { artist: "Şebnem Ferah".into(), title: title.into(), album: "Kelebek".into(), ..Default::default() };
        crate::tags::write_track(path, &t, true).unwrap();
    }

    #[test]
    fn sync_copies_skips_and_prunes() {
        let Some(ffmpeg) = crate::settings::which("ffmpeg") else {
            eprintln!("skipped: ffmpeg isn't installed");
            return;
        };
        let root = crate::tempdir("md98-ipod-").unwrap();
        let (lib, drive) = (root.join("lib"), root.join("drive"));
        let lists = lib.join("Playlists");
        song(&lib.join("Şebnem Ferah/Kelebek/Bu Aşk Fazla Sana.mp3"), &ffmpeg, "Bu Aşk Fazla Sana");
        song(&lib.join("Şebnem Ferah/Kelebek/Sigara.mp3"), &ffmpeg, "Sigara");
        std::fs::create_dir_all(&lists).unwrap();
        std::fs::write(lists.join("Akşam.m3u8"), "#EXTM3U\n../Şebnem Ferah/Kelebek/Sigara.mp3\n").unwrap();
        std::fs::create_dir_all(drive.join(".rockbox")).unwrap();
        std::fs::write(drive.join(".md98-test-mount"), "").unwrap();
        let run = |opts: &SyncOptions| sync(&lib, &lists, &drive, &|_| {}, &|_, _| {}, &|| false, opts).unwrap();
        let all = SyncOptions { delete_extra: true, only_playlists: None, loose: false, drop_playlists: vec![] };
        assert_eq!(run(&all), (2, 0, 0));
        let copied: Vec<_> = library_files(&drive.join("Music"), &drive.join("Playlists")).into_iter().filter(|f| is_song(f)).collect();
        assert_eq!(copied.len(), 2);
        assert!(copied.iter().all(|p| p.to_string_lossy().is_ascii()), "plain names: {copied:?}");
        assert_eq!(run(&all), (0, 2, 0), "unchanged songs are skipped");
        std::fs::remove_file(lib.join("Şebnem Ferah/Kelebek/Bu Aşk Fazla Sana.mp3")).unwrap();
        let (_, _, deleted) = run(&all);
        assert_eq!(deleted, 1, "a song gone from the library is removed from the device");
        let only = SyncOptions { only_playlists: Some(vec!["Akşam".into()]), ..all };
        assert_eq!(run(&only).0, 0);
        let _ = std::fs::remove_dir_all(&root);
    }
}
