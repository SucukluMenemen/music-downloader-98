//! Settings, kept in the database. Passwords and tokens go to Windows DPAPI or the system keychain;
//! the database only holds a reference to them.
use crate::db::{json_text, Store};
use crate::paths::{expand_user, home_dir, Paths};
use rusqlite::params;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const APP_NAME: &str = "Music Downloader 98";
pub const SECRET_KEYS: &[&str] = &["slsk_password", "spotify_client_secret", "spotify_refresh_token"];
const PORTABLE_PATHS: &[&str] = &["output_dir", "playlist_dir", "aria2c_path", "ffmpeg_path", "yt_dlp_path"];

fn defaults(paths: &Paths) -> Map<String, Value> {
    let music = home_dir().join("Music");
    let v = json!({
        "output_dir": music.join("Downloader").to_string_lossy(),
        "quality_pref": "best_mp3",
        "slsk_min_mp3_kbps": 256,
        "flac_to_mp3": true,
        "flac_mp3_kbps": 320,
        "use_soulseek": true,
        // macOS and Linux credential stores can prompt. Local listening should work without an
        // account unlock, even with a previously saved password.
        "slsk_connect_on_start": cfg!(windows),
        "use_youtube": true,
        "slsk_username": "",
        "slsk_password": "",
        "slsk_listen_port": 60000,
        "slsk_share_downloads": false,
        "slsk_upload_kbps": 100,
        "slsk_upload_slots": 2,
        "slsk_max_connections": 60,
        "slsk_new_per_second": 4,
        "slsk_search_seconds": 10,
        "slsk_stall_seconds": 60,
        "slsk_start_seconds": 15,
        "slsk_max_queued": 3,
        "slsk_max_users": 8,
        "slsk_min_speed_kbps": 100,
        "keep_awake": true,
        "parallel_downloads": 3,
        "youtube_parallel": 4,
        "youtube_mp3_kbps": "auto",
        "max_download_kbps": 0,
        "write_playlists": true,
        "sync_on_start": false,
        "auto_sync_hours": 0,
        "last_auto_sync": 0,
        "replaygain": true,
        "lyrics": true,
        "ipod_delete_extra": false,
        "smart_playlists": true,
        "smart_off": [],
        "wishlist_days": 3,
        "last_wishlist": 0,
        "follow_enabled": false,
        "follow_artists": "",
        "last_follow": 0,
        "playlist_dir": music.join("MusicBee").join("Playlists").to_string_lossy(),
        "spotify_client_id": "",
        "spotify_client_secret": "",
        "spotify_refresh_token": "",
        "spotify_redirect_port": 8765,
        "aria2c_path": "",
        "ffmpeg_path": "",
        "yt_dlp_path": "",
    });
    let mut map = match v {
        Value::Object(m) => m,
        _ => unreachable!(),
    };
    if paths.portable {
        map.insert("output_dir".into(), json!(paths.portable_music().to_string_lossy()));
        map.insert("playlist_dir".into(), json!(""));
        map.insert("portable_theme".into(), json!("win98"));
        map.insert("portable_columns".into(), json!("{}"));
        map.insert("portable_single".into(), json!(false));
    }
    map
}

struct Inner {
    data: Map<String, Value>,
    /// saved secret references ("dpapi:..." / "keyring:key")
    protected: Map<String, Value>,
    /// secrets not read yet: only an account operation reads them
    pending: HashSet<String>,
    /// secrets that could not be read (keychain locked or denied)
    locked: HashSet<String>,
}

pub struct Settings {
    paths: Paths,
    store: Arc<Store>,
    defaults: Map<String, Value>,
    inner: Mutex<Inner>,
}

impl Settings {
    pub fn load(paths: &Paths, store: Arc<Store>) -> Result<Self, String> {
        let defaults = defaults(paths);
        let mut data = defaults.clone();
        let mut protected = Map::new();
        let mut pending = HashSet::new();
        let rows: Vec<(String, String)> = {
            let conn = store.conn();
            let mut stmt = conn.prepare("SELECT key, value FROM settings").map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| e.to_string())?
                .filter_map(Result::ok)
                .collect();
            rows
        };
        let had_saved = !rows.is_empty();
        let mut stored = Map::new();
        for (k, text) in rows {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                stored.insert(k, v);
            }
        }
        for (k, v) in &stored {
            if paths.portable && (SECRET_KEYS.contains(&k.as_str()) || PORTABLE_PATHS.contains(&k.as_str())) {
                continue;
            }
            if SECRET_KEYS.contains(&k.as_str()) {
                if let Some(s) = v.as_str().filter(|s| s.starts_with("keyring:") || s.starts_with("dpapi:")) {
                    if s.starts_with("keyring:") && s != format!("keyring:{k}") {
                        return Err("Invalid credential reference in settings.".into());
                    }
                    protected.insert(k.clone(), json!(s));
                    pending.insert(k.clone());
                    continue;
                }
            }
            data.insert(k.clone(), v.clone());
        }
        if !stored.contains_key("quality_pref") && stored.contains_key("prefer_flac") {
            let flac = stored.get("prefer_flac").and_then(Value::as_bool).unwrap_or(true);
            data.insert("quality_pref".into(), json!(if flac { "flac_first" } else { "mp3_first" }));
        }
        let mut migrate = false;
        if !data.get("migrated_best_mp3").and_then(Value::as_bool).unwrap_or(false) {
            data.insert("migrated_best_mp3".into(), json!(true));
            data.insert("quality_pref".into(), json!("best_mp3"));
            data.insert("youtube_mp3_kbps".into(), json!("auto"));
            migrate = had_saved;
        }
        if data.get("slsk_max_connections") == Some(&json!(200)) {
            data.insert("slsk_max_connections".into(), json!(60));
        }
        if data.get("slsk_start_seconds") == Some(&json!(30)) {
            data.insert("slsk_start_seconds".into(), json!(15));
        }
        let s = Settings {
            paths: paths.clone(),
            store,
            defaults,
            inner: Mutex::new(Inner { data, protected, pending, locked: HashSet::new() }),
        };
        if migrate {
            let _ = s.save_keys(&["migrated_best_mp3".to_string(), "quality_pref".into(), "youtube_mp3_kbps".into()]);
        }
        Ok(s)
    }

    pub fn paths(&self) -> &Paths {
        &self.paths
    }

    pub fn get(&self, k: &str) -> Value {
        let mut g = self.inner.lock().unwrap();
        // A local scan, opening Settings, or saving an unrelated preference must neither unlock nor
        // replace a saved login. Only an account operation reads it. Do not retry after a denial.
        if g.pending.contains(k) {
            let reference = g.protected.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            let value = secret_decode(&reference).unwrap_or_default();
            if value.is_empty() {
                g.locked.insert(k.to_owned());
            }
            g.data.insert(k.to_owned(), json!(value));
            g.pending.remove(k);
        }
        g.data.get(k).cloned().or_else(|| self.defaults.get(k).cloned()).unwrap_or(Value::Null)
    }

    pub fn str(&self, k: &str) -> String {
        match self.get(k) {
            Value::String(s) => s,
            Value::Null => String::new(),
            other => other.to_string(),
        }
    }

    pub fn bool(&self, k: &str) -> bool {
        truthy(&self.get(k))
    }

    pub fn f64(&self, k: &str) -> f64 {
        num(&self.get(k))
    }

    pub fn i64(&self, k: &str) -> i64 {
        self.f64(k) as i64
    }

    pub fn list(&self, k: &str) -> Vec<String> {
        match self.get(k) {
            Value::Array(a) => a.into_iter().filter_map(|v| v.as_str().map(str::to_owned)).collect(),
            _ => vec![],
        }
    }

    pub fn output_dir(&self) -> PathBuf {
        expand_user(&self.str("output_dir"))
    }

    pub fn playlist_dir(&self) -> String {
        self.str("playlist_dir")
    }

    pub fn retry_secret(&self, key: &str) {
        let mut g = self.inner.lock().unwrap();
        if g.locked.remove(key) {
            g.pending.insert(key.to_owned());
        }
    }

    pub fn secret_locked(&self, key: &str) -> bool {
        self.inner.lock().unwrap().locked.contains(key)
    }

    /// Only known settings are changed, converted to the type of their default.
    pub fn update(&self, values: &Map<String, Value>) -> Result<(), String> {
        let mut changed = Vec::new();
        let previous: Vec<(String, Option<Value>)>;
        {
            let mut g = self.inner.lock().unwrap();
            let mut changes = Vec::new();
            for (k, v) in values {
                if self.paths.portable && PORTABLE_PATHS.contains(&k.as_str()) {
                    continue;
                }
                let Some(default) = self.defaults.get(k) else { continue };
                let v = match default {
                    Value::Bool(_) => json!(truthy(v)),
                    Value::Number(_) => {
                        let n = num_strict(v).ok_or_else(|| format!("{k}: expected a number"))?;
                        json!(n as i64)
                    }
                    _ => v.clone(),
                };
                changes.push((k.clone(), v));
            }
            previous = changes.iter().map(|(k, _)| (k.clone(), g.data.get(k).cloned())).collect();
            for (k, v) in changes {
                g.data.insert(k.clone(), v);
                changed.push(k);
            }
        }
        if let Err(e) = self.save_keys(&changed) {
            let mut g = self.inner.lock().unwrap();
            for (k, v) in previous {
                match v {
                    Some(v) => g.data.insert(k, v),
                    None => g.data.remove(&k),
                };
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn set(&self, k: &str, v: Value) -> Result<(), String> {
        let mut m = Map::new();
        m.insert(k.to_owned(), v);
        self.update(&m)
    }

    fn save_keys(&self, keys: &[String]) -> Result<(), String> {
        let mut rows = Vec::new();
        let mut deleted = Vec::new();
        {
            let mut g = self.inner.lock().unwrap();
            for k in keys {
                if self.paths.portable && (SECRET_KEYS.contains(&k.as_str()) || PORTABLE_PATHS.contains(&k.as_str())) {
                    // Credentials are session-only. Never import or change a host keychain.
                    continue;
                }
                let v = g.data.get(k).cloned().unwrap_or(Value::Null);
                if SECRET_KEYS.contains(&k.as_str()) {
                    let plain = v.as_str().unwrap_or("").to_owned();
                    let had = g.protected.contains_key(k);
                    let reference = secret_encode(k, &plain, had)?;
                    if reference.is_empty() {
                        g.protected.remove(k);
                        deleted.push(k.clone());
                    } else {
                        g.protected.insert(k.clone(), json!(reference));
                        rows.push((k.clone(), json!(reference)));
                    }
                    g.pending.remove(k);
                    g.locked.remove(k);
                } else {
                    rows.push((k.clone(), v));
                }
            }
        }
        self.store
            .transaction(|tx| {
                for (k, v) in &rows {
                    tx.execute("INSERT OR REPLACE INTO settings (key, value) VALUES (?, ?)", params![k, json_text(v)])?;
                }
                for k in &deleted {
                    tx.execute("DELETE FROM settings WHERE key = ?", [k])?;
                }
                Ok(())
            })
            .map_err(|e| format!("Could not save settings: {e}"))
    }

    /// Settings for the UI: secrets are reported only as set / not set.
    pub fn public(&self) -> Map<String, Value> {
        let g = self.inner.lock().unwrap();
        let mut d: Map<String, Value> =
            g.data.iter().filter(|(k, _)| !SECRET_KEYS.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        for k in SECRET_KEYS {
            let set = g.data.get(*k).map(truthy).unwrap_or(false) || g.protected.contains_key(*k);
            d.insert(format!("{k}_set"), json!(set));
            d.insert(format!("{k}_locked"), json!(g.locked.contains(*k)));
        }
        d.insert("_portable".into(), json!(self.paths.portable));
        d
    }

    // ---- helper programs ------------------------------------------------
    fn tool_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(t) = &self.paths.tools_dir {
            dirs.push(t.clone());
        }
        if let Some(p) = &self.paths.project_dir {
            dirs.push(p.join("tools"));
        }
        dirs
    }

    fn find_tool(&self, setting: &str, name: &str, winget: &[&str]) -> Option<PathBuf> {
        let exe = exe_name(name);
        let custom = self.str(setting);
        if !custom.is_empty() {
            let p = expand_user(&custom);
            if p.is_file() {
                return Some(p);
            }
            if p.join(&exe).is_file() {
                return Some(p.join(exe));
            }
        }
        for dir in self.tool_dirs() {
            if let Some(found) = find_below(&dir, &exe, 3) {
                return Some(found);
            }
        }
        if let Some(found) = which(&exe) {
            return Some(found);
        }
        if let Some(project) = &self.paths.project_dir {
            if let Ok(rd) = std::fs::read_dir(project) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with(name.split('-').next().unwrap_or(name)) && e.path().join(&exe).is_file() {
                        return Some(e.path().join(&exe));
                    }
                }
            }
        }
        if cfg!(windows) {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                let packages = PathBuf::from(local).join("Microsoft").join("WinGet").join("Packages");
                for prefix in winget {
                    if let Ok(rd) = std::fs::read_dir(&packages) {
                        for e in rd.flatten() {
                            if e.file_name().to_string_lossy().starts_with(prefix) {
                                if let Some(found) = find_below(&e.path(), &exe, 3) {
                                    return Some(found);
                                }
                            }
                        }
                    }
                }
            }
        } else {
            for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
                let p = Path::new(dir).join(&exe);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn aria2c(&self) -> Option<PathBuf> {
        self.find_tool("aria2c_path", "aria2c", &[])
    }

    pub fn ffmpeg(&self) -> Option<PathBuf> {
        self.find_tool("ffmpeg_path", "ffmpeg", &["Gyan.FFmpeg"])
    }

    /// The program name to run when ffmpeg wasn't found (lets the system give a clear error).
    pub fn ffmpeg_cmd(&self) -> PathBuf {
        self.ffmpeg().unwrap_or_else(|| PathBuf::from(exe_name("ffmpeg")))
    }

    pub fn ffmpeg_dir(&self) -> Option<PathBuf> {
        self.ffmpeg().and_then(|p| p.parent().map(Path::to_path_buf))
    }

    pub fn deno(&self) -> Option<PathBuf> {
        self.find_tool("", "deno", &["DenoLand.Deno"])
    }

    pub fn yt_dlp(&self) -> Option<PathBuf> {
        self.find_tool("yt_dlp_path", "yt-dlp", &["yt-dlp.yt-dlp"])
    }
}

pub fn exe_name(name: &str) -> String {
    if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() }
}

pub fn which(exe: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(exe)).find(|p| p.is_file())
}

fn find_below(dir: &Path, exe: &str, depth: u32) -> Option<PathBuf> {
    let direct = dir.join(exe);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let mut subdirs: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    subdirs.sort();
    subdirs.into_iter().find_map(|d| find_below(&d, exe, depth - 1))
}

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub fn num(v: &Value) -> f64 {
    num_strict(v).unwrap_or(0.0)
}

fn num_strict(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Bool(b) => Some(*b as i64 as f64),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse().ok(),
        Value::Null => Some(0.0),
        _ => None,
    }
}

// ---- secrets ----------------------------------------------------------------
fn secret_encode(key: &str, plain: &str, clear: bool) -> Result<String, String> {
    #[cfg(windows)]
    {
        let _ = (key, clear);
        if plain.is_empty() {
            return Ok(String::new());
        }
        use base64::Engine;
        let data = dpapi::protect(plain.as_bytes()).map_err(|e| format!("Could not protect the secret: {e}"))?;
        Ok(format!("dpapi:{}", base64::engine::general_purpose::STANDARD.encode(data)))
    }
    #[cfg(not(windows))]
    {
        // Never fall back to plaintext if a keychain is unavailable or locked.
        if plain.is_empty() && !clear {
            return Ok(String::new());
        }
        let entry = keyring::Entry::new(APP_NAME, key).map_err(|e| e.to_string())?;
        if !plain.is_empty() {
            entry.set_password(plain).map_err(|e| format!("Could not save to the keychain: {e}"))?;
            return Ok(format!("keyring:{key}"));
        }
        let _ = entry.delete_credential();
        Ok(String::new())
    }
}

fn secret_decode(reference: &str) -> Option<String> {
    if let Some(key) = reference.strip_prefix("keyring:") {
        return keyring::Entry::new(APP_NAME, key).ok()?.get_password().ok();
    }
    if let Some(data) = reference.strip_prefix("dpapi:") {
        #[cfg(windows)]
        {
            use base64::Engine;
            let raw = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
            return dpapi::unprotect(&raw).ok().and_then(|b| String::from_utf8(b).ok());
        }
        #[cfg(not(windows))]
        {
            let _ = data;
            return None;
        }
    }
    Some(reference.to_owned())
}

#[cfg(windows)]
mod dpapi {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    fn run(data: &[u8], protect: bool) -> std::io::Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
        let ok = unsafe {
            if protect {
                CryptProtectData(&input, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
            }
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
        unsafe { LocalFree(output.pbData as _) };
        Ok(out)
    }

    pub fn protect(data: &[u8]) -> std::io::Result<Vec<u8>> {
        run(data, true)
    }

    pub fn unprotect(data: &[u8]) -> std::io::Result<Vec<u8>> {
        run(data, false)
    }
}
