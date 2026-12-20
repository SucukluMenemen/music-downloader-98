//! Restart-safe Downloads: the list of links and songs, saved to the database a moment after each
//! change and right away on quit. Separate from History and from the music files.
use crate::db::{json_text, Store};
use crate::engine::{Engine, Item, Job, TERMINAL};
use crate::listening::{local_files, path_key, playlist_entries, Lookup, AUDIO, LISTS};
use crate::paths::{ext_lower, stem};
use crate::track::Track;
use rusqlite::params;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

pub struct Journal {
    store: Arc<Store>,
    revision: AtomicU64,
    timer: AtomicBool,
    closed: AtomicBool,
    warning: Mutex<String>,
    save: Mutex<()>,
    engine: OnceLock<Weak<Engine>>,
}

impl Journal {
    pub fn new(store: Arc<Store>) -> Self {
        Journal {
            store,
            revision: AtomicU64::new(0),
            timer: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            warning: Mutex::new(String::new()),
            save: Mutex::new(()),
            engine: OnceLock::new(),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub fn warning(&self) -> String {
        self.warning.lock().unwrap().clone()
    }

    pub fn restore(&self, engine: &Engine) -> Vec<Arc<Job>> {
        let saved = self.store.kv_get::<Value>("downloads_saved").is_some();
        let rows: Vec<String> = {
            let conn = self.store.conn();
            let mut stmt = conn.prepare("SELECT job FROM downloads ORDER BY pos").unwrap();
            let rows = stmt.query_map([], |r| r.get(0)).unwrap().flatten().collect();
            rows
        };
        if !saved && rows.is_empty() {
            return recover_history(engine);
        }
        let mut jobs = Vec::new();
        for r in rows {
            match serde_json::from_str::<Value>(&r).map_err(|e| e.to_string()).and_then(|v| restore(engine, &v)) {
                Ok(j) => jobs.push(j),
                Err(e) => {
                    *self.warning.lock().unwrap() = "Cannot restore Downloads. The saved list was preserved. Check Log.".into();
                    self.closed.store(true, Ordering::Relaxed);
                    engine.log(format!("Downloads: {e}"));
                    return vec![];
                }
            }
        }
        jobs
    }

    /// Coalesce bursts of finished tracks into one save.
    pub fn changed(&self, engine: &Engine, immediate: bool) {
        self.revision.fetch_add(1, Ordering::Relaxed);
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        if immediate {
            self.save_now(engine);
        } else if !self.timer.swap(true, Ordering::Relaxed) {
            let Some(weak) = self.engine.get().cloned() else { return self.save_now(engine) };
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(700));
                if let Some(e) = weak.upgrade() {
                    e.journal.timer.store(false, Ordering::Relaxed);
                    if !e.journal.closed.load(Ordering::Relaxed) {
                        e.journal.save_now(&e);
                    }
                }
            });
        }
    }

    /// The engine that owns this journal (for saving from a timer).
    pub fn attach(&self, engine: &Arc<Engine>) {
        let _ = self.engine.set(Arc::downgrade(engine));
    }

    fn save_now(&self, engine: &Engine) {
        let _g = self.save.lock().unwrap();
        let snaps: Vec<Value> = engine.jobs().iter().map(|j| snapshot(engine, j)).collect();
        let res = self.store.transaction(|tx| {
            tx.execute("DELETE FROM downloads", [])?;
            for (i, s) in snaps.iter().enumerate() {
                tx.execute("INSERT INTO downloads (pos, job) VALUES (?, ?)", params![i as i64, json_text(s)])?;
            }
            tx.execute("INSERT OR REPLACE INTO kv (key, value) VALUES ('downloads_saved', 'true')", [])?;
            Ok(())
        });
        match res {
            Ok(()) => self.warning.lock().unwrap().clear(),
            Err(e) => {
                *self.warning.lock().unwrap() = "Could not save Downloads. Check free space and permissions.".into();
                engine.log(format!("Downloads: {e}"));
            }
        }
    }

    /// On quit: save before the workers are cancelled.
    pub fn flush(&self, engine: &Engine, close: bool) {
        if self.closed.load(Ordering::Relaxed) {
            return;
        }
        self.save_now(engine);
        if close {
            self.closed.store(true, Ordering::Relaxed);
        }
    }
}

fn snapshot(engine: &Engine, job: &Job) -> Value {
    let d = job.get();
    let p = |v: &str| engine.paths.store_path(v).unwrap_or_default();
    let items: Vec<Value> = job
        .items()
        .iter()
        .map(|it| {
            let i = it.get();
            let failed = i.status == "Failed" || i.status == "Cancelled";
            json!({"track": i.track, "status": i.status, "file": p(&i.file), "size": i.size, "quality": i.quality,
                   "source": i.source, "message": if failed { i.message.clone() } else { String::new() }})
        })
        .collect();
    json!({"url": d.url, "name": d.name, "kind": d.kind, "source": d.source, "folder": p(&d.folder), "error": d.error,
           "cancelled": d.cancelled, "report": d.report, "legacy": d.legacy, "originalTotal": d.original_total, "items": items})
}

fn restore(engine: &Engine, row: &Value) -> Result<Arc<Job>, String> {
    let s = |k: &str| row[k].as_str().unwrap_or("").to_owned();
    let load = |v: &str| engine.paths.load_path(v).unwrap_or_default();
    let job = Job::new(&s("url"));
    let cancelled = row["cancelled"].as_bool().unwrap_or(false);
    let kind = s("kind");
    job.set(|d| {
        d.restored = true;
        d.ready = true;
        d.started = true;
        d.name = s("name");
        d.kind = kind.clone();
        d.source = s("source");
        d.folder = load(&s("folder"));
        d.error = s("error");
        d.report = s("report");
        d.cancelled = cancelled;
        d.legacy = row["legacy"].as_bool().unwrap_or(false);
        d.original_total = row["originalTotal"].as_u64().unwrap_or(0);
    });
    let items = row["items"].as_array().ok_or("Unsupported Downloads format")?;
    for entry in items {
        let track: Track = serde_json::from_value(entry["track"].clone()).map_err(|e| e.to_string())?;
        let item = Item::new(&job, track);
        let file = load(entry["file"].as_str().unwrap_or(""));
        item.set(|d| {
            d.status = entry["status"].as_str().unwrap_or("Interrupted").into();
            d.message = entry["message"].as_str().unwrap_or("").into();
            d.file = file.clone();
            d.size = entry["size"].as_u64().unwrap_or(0);
            d.quality = entry["quality"].as_str().unwrap_or("").into();
            d.source = entry["source"].as_str().unwrap_or("").into();
            let exists = !d.file.is_empty() && Path::new(&d.file).is_file();
            if d.status == "Missing" && exists {
                d.status = "Done".into();
                d.message.clear();
            }
            if d.status == "Done" || d.status == "Skipped" {
                d.progress = 1.0;
                if !exists {
                    d.status = "Missing".into();
                    d.message = "File moved or unavailable".into();
                    d.progress = 0.0;
                }
            } else if !TERMINAL.contains(&d.status.as_str()) {
                d.status = if cancelled { "Cancelled" } else { "Interrupted" }.into();
                d.message = if cancelled { String::new() } else { "Stopped when you quit".into() };
            }
        });
        job.push_item(item);
    }
    let items = job.items();
    let interrupted = items.iter().filter(|i| i.status() == "Interrupted").count();
    let d = job.get();
    let report = if interrupted > 0 {
        if kind != "upgrade" { format!("{interrupted} unfinished · ready to resume") } else { "Upgrade interrupted".into() }
    } else if items.is_empty() && d.error.is_empty() && !d.legacy {
        if cancelled { "Stopped".into() } else { "Interrupted while reading link".into() }
    } else if items.iter().any(|i| i.status() == "Missing") {
        "Some files are unavailable".into()
    } else if ["Checking files", "Check: retrying", "Some files are unavailable"].iter().any(|p| d.report.starts_with(p)) {
        String::new()
    } else {
        d.report.clone()
    };
    job.set(|d| d.report = report);
    Ok(job)
}

/// First run with nothing saved: rebuild Downloads from History, claiming only songs found on disk.
fn recover_history(engine: &Engine) -> Vec<Arc<Job>> {
    let history = engine.history();
    if history.is_empty() {
        return vec![];
    }
    let root = crate::paths::absolute(&engine.output_dir());
    let indexed = engine.library_snapshot();
    let mut files: HashMap<String, (std::path::PathBuf, u64, Value)> = HashMap::new();
    let mut playlists: HashMap<String, std::path::PathBuf> = HashMap::new();
    for f in local_files(&root, &indexed) {
        let ext = ext_lower(&f.path);
        if LISTS.contains(&ext.as_str()) {
            playlists.insert(path_key(&f.path), f.path.clone());
        } else if AUDIO.contains(&ext.as_str()) {
            files.insert(path_key(&f.path), (f.path.clone(), f.size, f.meta.clone().unwrap_or(json!({}))));
        }
    }
    let lookup = Lookup::new(files.keys().map(|k| (k.clone(), k.clone())).collect());
    let mut jobs = Vec::new();
    for h in history.iter().rev() {
        let s = |k: &str| h[k].as_str().unwrap_or("").to_owned();
        let job = Job::new(&s("url"));
        let kind = s("kind");
        job.set(|d| {
            d.legacy = true;
            d.restored = true;
            d.ready = true;
            d.started = true;
            d.original_total = h["total"].as_u64().unwrap_or(0);
            d.name = s("name");
            d.kind = kind.clone();
            d.source = s("source");
            d.folder = root.to_string_lossy().into_owned();
        });
        let mut rows: Vec<&(std::path::PathBuf, u64, Value)> = Vec::new();
        if let Some(pl) = playlists.get(&path_key(Path::new(&s("playlist")))) {
            rows = playlist_entries(pl, &lookup).0.iter().filter_map(|k| files.get(k)).collect();
        }
        if rows.is_empty() && kind == "track" {
            let url = s("url");
            let matches: Vec<_> = files.values().filter(|r| r.2["uri"].as_str() == Some(&url) || r.2["youtube_url"].as_str() == Some(&url)).collect();
            if matches.len() == 1 {
                rows = matches;
            }
        }
        for (n, (path, size, meta)) in rows.iter().enumerate() {
            let t = Track {
                artist: meta["artist"].as_str().unwrap_or("").into(),
                title: meta["title"].as_str().map(str::to_owned).filter(|t| !t.is_empty()).unwrap_or_else(|| stem(path)),
                album: meta["album"].as_str().unwrap_or("").into(),
                duration: meta["duration"].as_f64().unwrap_or(0.0),
                number: n as u32 + 1,
                ..Default::default()
            };
            let item = Item::new(&job, t);
            item.set(|d| {
                d.status = "Done".into();
                d.file = path.to_string_lossy().into_owned();
                d.size = *size;
                d.progress = 1.0;
                d.quality = meta["quality"].as_str().unwrap_or("").into();
                d.source = meta["source"].as_str().unwrap_or("").into();
            });
            job.push_item(item);
        }
        let total = h["total"].as_u64().unwrap_or(0);
        let report = if rows.is_empty() {
            format!("From history · {} of {total} saved", h["ok"].as_u64().unwrap_or(0))
        } else {
            format!("From history · {} of {total} on disk", rows.len())
        };
        job.set(|d| d.report = report);
        jobs.push(job);
    }
    jobs
}
