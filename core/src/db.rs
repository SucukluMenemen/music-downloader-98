//! The one SQLite database that holds all app state: settings, the download index, History,
//! Downloads, Listen (stars, plays, playlists, session), iPod play counts and caches.
use rusqlite::{params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS library (path TEXT PRIMARY KEY, meta TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS history (url TEXT PRIMARY KEY, pos INTEGER NOT NULL, entry TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS downloads (pos INTEGER PRIMARY KEY, job TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS stars (song TEXT PRIMARY KEY, at REAL NOT NULL);
CREATE TABLE IF NOT EXISTS plays (song TEXT PRIMARY KEY, count INTEGER NOT NULL, last REAL NOT NULL);
CREATE TABLE IF NOT EXISTS mixes (id TEXT PRIMARY KEY, pos INTEGER NOT NULL, name TEXT NOT NULL,
    tracks TEXT NOT NULL, added REAL NOT NULL);
CREATE TABLE IF NOT EXISTS ipod_plays (song TEXT PRIMARY KEY, plays INTEGER NOT NULL DEFAULT 0,
    last INTEGER NOT NULL DEFAULT 0, rating INTEGER);
CREATE TABLE IF NOT EXISTS ratings (song TEXT PRIMARY KEY, rating INTEGER NOT NULL, ipod INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS followed (artist_id TEXT PRIMARY KEY, albums TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS file_tags (path TEXT PRIMARY KEY, mtime_ns INTEGER NOT NULL,
    size INTEGER NOT NULL, tags TEXT NOT NULL);
";

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Store { conn: Mutex::new(conn) })
    }

    pub fn in_memory() -> Self {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        Store { conn: Mutex::new(conn) }
    }

    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn kv_get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let text: Option<String> = self
            .conn()
            .query_row("SELECT value FROM kv WHERE key = ?", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        text.and_then(|t| serde_json::from_str(&t).ok())
    }

    pub fn kv_set(&self, key: &str, value: &Value) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES (?, ?)",
            params![key, value.to_string()],
        )?;
        Ok(())
    }

    /// Run `f` in one transaction: all of it is saved, or none of it.
    pub fn transaction<T>(&self, f: impl FnOnce(&rusqlite::Transaction) -> rusqlite::Result<T>) -> rusqlite::Result<T> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }
}

pub fn json_text(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

/// Bring in the JSON files the Python versions of the app wrote, once. The files are left as they
/// were, so going back to an older version still finds them.
pub fn import_json_files(store: &Store, data_dir: &Path, log: &dyn Fn(String)) {
    if store.kv_get::<Value>("imported_json").is_some() {
        return;
    }
    let read = |name: &str| -> Option<Value> {
        let path = data_dir.join(name);
        let text = std::fs::read_to_string(&path).ok()?;
        match serde_json::from_str(&text) {
            Ok(v) => Some(v),
            Err(e) => {
                log(format!("Couldn't import {name} ({e}); the file was left as it is."));
                None
            }
        }
    };
    let result = store.transaction(|tx| {
        let mut imported = Vec::new();
        if let Some(Value::Object(map)) = read("settings.json") {
            for (k, v) in map {
                tx.execute("INSERT OR IGNORE INTO settings (key, value) VALUES (?, ?)", params![k, json_text(&v)])?;
            }
            imported.push("settings");
        }
        if let Some(Value::Object(map)) = read("library.json") {
            for (k, v) in map {
                tx.execute("INSERT OR IGNORE INTO library (path, meta) VALUES (?, ?)", params![k, json_text(&v)])?;
            }
            imported.push("library");
        }
        if let Some(Value::Array(rows)) = read("history.json") {
            for (i, row) in rows.iter().enumerate() {
                if let Some(url) = row.get("url").and_then(Value::as_str) {
                    tx.execute(
                        "INSERT OR IGNORE INTO history (url, pos, entry) VALUES (?, ?, ?)",
                        params![url, i as i64, json_text(row)],
                    )?;
                }
            }
            imported.push("history");
        }
        if let Some(v) = read("downloads.json") {
            if v.get("version").and_then(Value::as_i64) == Some(1) {
                if let Some(Value::Array(jobs)) = v.get("jobs") {
                    for (i, job) in jobs.iter().enumerate() {
                        tx.execute("INSERT OR REPLACE INTO downloads (pos, job) VALUES (?, ?)", params![i as i64, json_text(job)])?;
                    }
                    tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('downloads_saved', 'true')", [])?;
                    imported.push("downloads");
                }
            }
        }
        if let Some(v) = read("listening.json") {
            if let Some(Value::Object(stars)) = v.get("stars") {
                for (k, t) in stars {
                    if let Some(t) = t.as_f64() {
                        tx.execute("INSERT OR IGNORE INTO stars (song, at) VALUES (?, ?)", params![k, t])?;
                    }
                }
            }
            if let Some(Value::Object(plays)) = v.get("plays") {
                for (k, p) in plays {
                    let count = p.get("count").and_then(Value::as_i64).unwrap_or(0);
                    let last = p.get("last").and_then(Value::as_f64).unwrap_or(0.0);
                    tx.execute("INSERT OR IGNORE INTO plays (song, count, last) VALUES (?, ?, ?)", params![k, count, last])?;
                }
            }
            if let Some(Value::Array(mixes)) = v.get("mixes") {
                for (i, m) in mixes.iter().enumerate() {
                    let (Some(id), Some(name)) = (m.get("id").and_then(Value::as_str), m.get("name").and_then(Value::as_str)) else {
                        continue;
                    };
                    tx.execute(
                        "INSERT OR IGNORE INTO mixes (id, pos, name, tracks, added) VALUES (?, ?, ?, ?, ?)",
                        params![
                            id,
                            i as i64,
                            name,
                            json_text(m.get("tracks").unwrap_or(&Value::Array(vec![]))),
                            m.get("added").and_then(Value::as_f64).unwrap_or(0.0)
                        ],
                    )?;
                }
            }
            if let Some(session) = v.get("session") {
                tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('session', ?)", [json_text(session)])?;
            }
            imported.push("listening");
        }
        if let Some(v) = read("plays.json") {
            if let Some(Value::Object(songs)) = v.get("songs") {
                for (k, s) in songs {
                    tx.execute(
                        "INSERT OR IGNORE INTO ipod_plays (song, plays, last, rating) VALUES (?, ?, ?, ?)",
                        params![
                            k,
                            s.get("plays").and_then(Value::as_i64).unwrap_or(0),
                            s.get("last").and_then(Value::as_i64).unwrap_or(0),
                            s.get("rating").and_then(Value::as_i64)
                        ],
                    )?;
                }
            }
            if let Some(off) = v.get("log_offset") {
                tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('ipod_log_offset', ?)", [json_text(off)])?;
            }
            imported.push("iPod plays");
        }
        if let Some(v) = read("discover.json") {
            tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('discover', ?)", [json_text(&v)])?;
            imported.push("discover");
        }
        if let Some(Value::Object(map)) = read("follow.json") {
            for (k, v) in map {
                tx.execute("INSERT OR IGNORE INTO followed (artist_id, albums) VALUES (?, ?)", params![k, json_text(&v)])?;
            }
            imported.push("follow");
        }
        tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('imported_json', 'true')", [])?;
        Ok(imported)
    });
    match result {
        Ok(list) if !list.is_empty() => log(format!("Moved saved data into the app database: {}.", list.join(", "))),
        Ok(_) => {}
        Err(e) => log(format!("Couldn't move saved data into the app database: {e}")),
    }
}
