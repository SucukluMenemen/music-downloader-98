//! Download queue: reads links, then runs each track through Soulseek, then YouTube.
use crate::db::{json_text, Store};
use crate::downloads::Journal;
use crate::extras;
use crate::http::{is_network_error, online};
use crate::listening::Listening;
use crate::log::Log;
use crate::paths::{ext_lower, is_within, normcase, rel, stem, Paths};
use crate::progress::Update;
use crate::resolver::{self, Spotify, APPLE_RE, DEEZER_RE, LIKED_URL, SPOTIFY_RE, YT_RE};
use crate::settings::Settings;
use crate::soulseek::{SearchResult, Soulseek};
use crate::tags::{self, describe, kbps};
use crate::text::{core_title, safe, word_set, BAD_WORDS};
use crate::track::{Collection, Track};
use crate::{art, libtools, procs, ytdlp};
use rusqlite::params;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub const AUDIO_EXT: &[&str] = &[".mp3", ".flac", ".m4a", ".ogg", ".opus", ".wav", ".aac", ".wma"];
pub const TERMINAL: &[&str] = &["Done", "Skipped", "Failed", "Cancelled", "Interrupted", "Missing"];
/// more floods the router with Soulseek peer connections
const MAX_PARALLEL: i64 = 8;

static IDS: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    IDS.fetch_add(1, Ordering::Relaxed)
}

fn terminal(status: &str) -> bool {
    TERMINAL.contains(&status)
}

// ---------------------------------------------------------------------------- items and jobs
#[derive(Clone, Default)]
pub enum Pre {
    #[default]
    None,
    Claimed,
    Found(String, Arc<Vec<SearchResult>>, Instant),
}

#[derive(Clone, Default)]
pub struct ItemData {
    pub track: Track,
    pub status: String,
    pub progress: f64,
    pub message: String,
    pub source: String,
    pub file: String,
    pub quality: String,
    /// this one song was skipped or removed by you
    pub cancelled: bool,
    pub size: u64,
    pub speed: f64,
    pub eta: Option<f64>,
    /// quality upgrade: the MP3 this file replaces
    pub old_file: String,
    /// Soulseek results searched ahead of time
    pub pre: Pre,
    /// why earlier sources didn't work (Soulseek stage -> YouTube stage)
    pub errors: Vec<String>,
    pub ignore_existing: bool,
    /// Soulseek didn't have it: waiting for a YouTube slot
    pub want_yt: bool,
}

pub struct Item {
    pub id: u64,
    pub job: Arc<Job>,
    d: Mutex<ItemData>,
}

impl Item {
    pub fn new(job: &Arc<Job>, track: Track) -> Arc<Item> {
        Arc::new(Item {
            id: next_id(),
            job: job.clone(),
            d: Mutex::new(ItemData { track, status: "Queued".into(), ..Default::default() }),
        })
    }

    pub fn get(&self) -> ItemData {
        self.d.lock().unwrap().clone()
    }

    pub fn set<T>(&self, f: impl FnOnce(&mut ItemData) -> T) -> T {
        f(&mut self.d.lock().unwrap())
    }

    pub fn status(&self) -> String {
        self.d.lock().unwrap().status.clone()
    }

    pub fn track(&self) -> Track {
        self.d.lock().unwrap().track.clone()
    }

    fn apply(&self, u: Update) {
        let mut d = self.d.lock().unwrap();
        if let Some(f) = u.frac {
            d.progress = f;
        }
        d.message = u.msg;
        if let Some(q) = u.quality {
            d.quality = q;
        }
        if let Some(s) = u.size {
            d.size = s;
        }
        if let Some(s) = u.speed {
            d.speed = s;
        }
        if let Some(e) = u.eta {
            d.eta = e;
        }
    }

    pub fn to_json(&self, order: Option<usize>) -> Value {
        let d = self.d.lock().unwrap();
        let t = &d.track;
        let downloading = d.status == "Downloading";
        json!({"id": self.id, "n": t.number, "order": order, "artist": t.artist, "title": t.title, "album": t.album,
               "duration": t.duration, "status": d.status, "progress": (d.progress * 1000.0).round() / 1000.0,
               "message": d.message, "source": d.source, "file": d.file, "quality": d.quality, "size": d.size,
               "speed": if downloading { d.speed } else { 0.0 }, "eta": if downloading { json!(d.eta) } else { Value::Null }})
    }
}

#[derive(Clone, Default)]
pub struct JobData {
    pub url: String,
    pub name: String,
    pub kind: String,
    pub source: String,
    pub cancelled: bool,
    pub folder: String,
    pub error: String,
    pub playlist_files: Vec<String>,
    /// finish-checks done (one automatic retry round at most)
    pub check_rounds: u32,
    /// result of the last finish-check, shown in the app
    pub report: String,
    /// the link has been read
    pub ready: bool,
    /// songs handed to the download workers (links run in order)
    pub started: bool,
    /// None = follow "Pause all"; Some = this link's own choice
    pub paused: Option<bool>,
    /// never schedule work solely because the app was reopened
    pub restored: bool,
    pub original_total: u64,
    /// older history has no complete track list to retry
    pub legacy: bool,
    pub upgrade_mode: String,
    checking: bool,
}

pub struct Job {
    pub id: u64,
    d: Mutex<JobData>,
    items: Mutex<Vec<Arc<Item>>>,
    /// playlist writing and the finish check, one at a time
    lock: Mutex<()>,
}

impl Job {
    pub fn new(url: &str) -> Arc<Job> {
        Arc::new(Job {
            id: next_id(),
            d: Mutex::new(JobData { url: url.to_owned(), name: "Reading link...".into(), ..Default::default() }),
            items: Mutex::new(Vec::new()),
            lock: Mutex::new(()),
        })
    }

    pub fn get(&self) -> JobData {
        self.d.lock().unwrap().clone()
    }

    pub fn set<T>(&self, f: impl FnOnce(&mut JobData) -> T) -> T {
        f(&mut self.d.lock().unwrap())
    }

    pub fn items(&self) -> Vec<Arc<Item>> {
        self.items.lock().unwrap().clone()
    }

    pub fn set_items(&self, items: Vec<Arc<Item>>) {
        *self.items.lock().unwrap() = items;
    }

    pub fn push_item(&self, it: Arc<Item>) {
        self.items.lock().unwrap().push(it);
    }

    fn cancelled(&self) -> bool {
        self.d.lock().unwrap().cancelled
    }

    pub fn to_json(&self, paused: bool, order: &HashMap<u64, usize>) -> Value {
        let d = self.get();
        let items: Vec<Value> = self.items().iter().map(|i| i.to_json(order.get(&i.id).copied())).collect();
        let mut counts = Map::new();
        for i in &items {
            let s = i["status"].as_str().unwrap_or("").to_owned();
            let n = counts.get(&s).and_then(Value::as_u64).unwrap_or(0) + 1;
            counts.insert(s, json!(n));
        }
        json!({"id": self.id, "url": d.url, "name": d.name, "kind": d.kind, "source": d.source, "folder": d.folder,
               "error": d.error, "cancelled": d.cancelled, "counts": counts, "report": d.report, "paused": paused,
               "waiting": d.ready && !d.started && !d.cancelled, "restored": d.restored, "legacy": d.legacy,
               "originalTotal": d.original_total, "items": items})
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Normal,
    YouTube,
}

// ---------------------------------------------------------------------------- engine
pub struct Engine {
    pub paths: Paths,
    pub log: Arc<Log>,
    pub store: Arc<Store>,
    pub settings: Arc<Settings>,
    pub spotify: Spotify,
    pub slsk: Arc<Soulseek>,
    pub listening: Listening,
    pub journal: Journal,
    paused: AtomicBool,
    jobs: RwLock<Vec<Arc<Job>>>,
    /// file path -> what the song is and where it came from
    library: Mutex<HashMap<String, Value>>,
    history: Mutex<Vec<Value>>,
    lib_words: Mutex<(Vec<(HashSet<String>, HashSet<String>, PathBuf)>, Option<Instant>)>,
    sched: Mutex<()>,
    store_lock: Mutex<()>,
    /// songs being worked on right now
    running: Mutex<Vec<(Arc<Item>, Stage)>>,
    closing: AtomicBool,
    pub tool: Mutex<Map<String, Value>>,
    net_warned: AtomicBool,
}

fn new_tool(name: &str, running: bool) -> Map<String, Value> {
    match json!({"name": name, "done": 0, "total": 0, "running": running, "cancel": false, "result": null}) {
        Value::Object(m) => m,
        _ => unreachable!(),
    }
}

impl Engine {
    /// `connect_soulseek` false is for tests: logging in elsewhere kicks the open app off Soulseek.
    pub fn start(paths: Paths, connect_soulseek: bool) -> Result<Arc<Engine>, String> {
        let log = Arc::new(Log::new(paths.log_file()));
        let store = Arc::new(Store::open(&paths.database()).map_err(|e| format!("Could not open the app database: {e}"))?);
        {
            let l = log.clone();
            crate::db::import_json_files(&store, &paths.data_dir, &move |m| l.log(m));
        }
        let settings = Arc::new(Settings::load(&paths, store.clone())?);
        if !connect_soulseek {
            let _ = settings.set("use_soulseek", json!(false));
        }
        let library = load_library(&store, &paths);
        let history = load_history(&store, &paths);
        let engine = Arc::new(Engine {
            spotify: Spotify::new(settings.clone()),
            slsk: Soulseek::new(settings.clone(), log.clone()),
            listening: Listening::new(store.clone()),
            journal: Journal::new(store.clone()),
            paths,
            log,
            store,
            settings,
            paused: AtomicBool::new(false),
            jobs: RwLock::new(Vec::new()),
            library: Mutex::new(library),
            history: Mutex::new(history),
            lib_words: Mutex::new((Vec::new(), None)),
            sched: Mutex::new(()),
            store_lock: Mutex::new(()),
            running: Mutex::new(Vec::new()),
            closing: AtomicBool::new(false),
            tool: Mutex::new(new_tool("", false)),
            net_warned: AtomicBool::new(false),
        });
        engine.journal.attach(&engine);
        let jobs = engine.journal.restore(&engine);
        *engine.jobs.write().unwrap() = jobs;
        {
            let e = engine.clone();
            std::thread::Builder::new().name("presearch".into()).spawn(move || e.presearch_loop()).ok();
        }
        {
            let e = engine.clone();
            std::thread::Builder::new().name("awake".into()).spawn(move || e.awake_loop()).ok();
        }
        let s = &engine.settings;
        engine.log("Music Downloader 98 started.");
        let found = |p: Option<PathBuf>| p.map(|p| p.display().to_string()).unwrap_or_else(|| "NOT FOUND".into());
        engine.log(format!("yt-dlp: {}", found(s.yt_dlp())));
        engine.log(format!("aria2c: {}", found(s.aria2c())));
        engine.log(format!("ffmpeg: {}", found(s.ffmpeg_dir())));
        if connect_soulseek && s.bool("use_soulseek") && !s.str("slsk_username").is_empty() {
            if s.bool("slsk_connect_on_start") {
                let sl = engine.slsk.clone();
                std::thread::spawn(move || {
                    sl.connect(false, true);
                });
            }
            let sl = engine.slsk.clone();
            std::thread::Builder::new().name("slsk-watchdog".into()).spawn(move || sl.watchdog()).ok();
        }
        if connect_soulseek {
            if s.bool("sync_on_start") {
                let e = engine.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(3));
                    e.sync_all();
                });
            }
            let e = engine.clone();
            std::thread::Builder::new().name("auto-sync".into()).spawn(move || e.auto_sync_loop()).ok();
        }
        Ok(engine)
    }

    pub fn log(&self, msg: impl AsRef<str>) {
        self.log.log(msg)
    }

    pub fn jobs(&self) -> Vec<Arc<Job>> {
        self.jobs.read().unwrap().clone()
    }

    pub fn library_snapshot(&self) -> HashMap<String, Value> {
        self.library.lock().unwrap().clone()
    }

    pub fn history(&self) -> Vec<Value> {
        self.history.lock().unwrap().clone()
    }

    pub fn output_dir(&self) -> PathBuf {
        self.settings.output_dir()
    }

    fn changed(&self, immediate: bool) {
        self.journal.changed(self, immediate);
    }

    pub fn job_paused(&self, j: &JobData) -> bool {
        j.paused.unwrap_or_else(|| self.paused.load(Ordering::Relaxed))
    }

    fn is_paused(&self, it: &Item) -> bool {
        let j = it.job.get();
        self.job_paused(&j) && !(j.cancelled || it.set(|d| d.cancelled))
    }

    // ------------------------------------------------------------------ status
    pub fn status(&self, log_from: u64, known_revision: Option<u64>) -> Value {
        // Idle windows only need the small status fields, not thousands of restored rows.
        let revision = self.journal.revision();
        let jobs = self.jobs();
        let steady = jobs.iter().all(|j| {
            let d = j.get();
            d.restored || !d.error.is_empty() || (d.started && j.items().iter().all(|i| terminal(&i.status())))
        });
        let unchanged = steady && known_revision == Some(revision);
        let list: Vec<Value> = if unchanged {
            vec![]
        } else {
            {
            // each waiting song's place in line
            let order: HashMap<u64, usize> = self.upcoming(Stage::Normal, usize::MAX).iter().enumerate().map(|(n, i)| (i.id, n + 1)).collect();
            jobs.iter().rev().map(|j| j.to_json(self.job_paused(&j.get()), &order)).collect()
        }

        };
        let speed: f64 = list.iter().flat_map(|j| j["items"].as_array().cloned().unwrap_or_default()).map(|i| i["speed"].as_f64().unwrap_or(0.0)).sum();
        let (lines, total) = self.log.since(log_from);
        json!({"soulseek": self.slsk.status(), "jobs": if unchanged { Value::Null } else { json!(list) },
               "revision": if steady { json!(revision) } else { Value::Null }, "warning": self.journal.warning(),
               "listening": self.listening.has_queue(), "log": lines, "log_total": total, "speed": speed,
               "paused": self.paused.load(Ordering::Relaxed)})
    }

    // ------------------------------------------------------------------ jobs
    pub fn add(self: &Arc<Self>, url: &str) -> Option<u64> {
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        for j in self.jobs() {
            let d = j.get();
            // the same link already waiting or running: don't add it twice
            if d.url == url && !d.cancelled && d.error.is_empty() && (!d.ready || j.items().iter().any(|i| !terminal(&i.status()))) {
                return Some(j.id);
            }
        }
        let job = Job::new(url);
        self.jobs.write().unwrap().push(job.clone());
        self.changed(true);
        let e = self.clone();
        let j = job.clone();
        std::thread::spawn(move || e.resolve(&j));
        Some(job.id)
    }

    fn resolve(self: &Arc<Self>, job: &Arc<Job>) {
        for attempt in 0..4 {
            match self.resolve_once(job) {
                Ok(()) => return,
                Err(e) => {
                    if job.cancelled() || !is_network_error(&e) || attempt == 3 {
                        let url = job.set(|d| {
                            d.name = "Couldn't read link".into();
                            d.error = e.clone();
                            d.url.clone()
                        });
                        self.log(format!("Error reading {url}: {e}"));
                        self.changed(false);
                        self.schedule();
                        return;
                    }
                    // the connection dropped: wait for it to come back (up to 10 min), then read again
                    let url = job.set(|d| {
                        d.name = "Waiting for internet connection...".into();
                        d.url.clone()
                    });
                    self.log(format!("Can't reach the internet while reading {url}; waiting."));
                    let end = Instant::now() + Duration::from_secs(600);
                    while Instant::now() < end && !job.cancelled() && !online() {
                        std::thread::sleep(Duration::from_secs(10));
                    }
                    job.set(|d| d.name = "Reading link...".into());
                }
            }
        }
    }

    fn resolve_once(self: &Arc<Self>, job: &Arc<Job>) -> Result<(), String> {
        let url = job.get().url;
        let col = if url == LIKED_URL {
            self.spotify.liked()?
        } else if SPOTIFY_RE.is_match(&url) {
            self.spotify.resolve(&url, &|m| self.log(m))?
        } else if YT_RE.is_match(&url) {
            resolver::resolve_youtube(&self.settings, &url)?
        } else if DEEZER_RE.is_match(&url) {
            resolver::resolve_deezer(&url)?
        } else if APPLE_RE.is_match(&url) {
            resolver::resolve_apple(&url, &|m| self.log(m))?
        } else {
            return Err("Paste a Spotify, Apple Music, YouTube Music or Deezer link (track, album or playlist).".into());
        };
        self.load(job, col);
        Ok(())
    }

    /// Queue a ready-made song list (from Discover) as its own playlist.
    pub fn add_tracks(self: &Arc<Self>, name: &str, tracks: Vec<Track>) -> u64 {
        let job = Job::new(&format!("discover:{}", crate::now() as u64));
        self.jobs.write().unwrap().push(job.clone());
        self.load(&job, Collection { name: name.into(), kind: "playlist".into(), source: "discover".into(), tracks });
        job.id
    }

    fn load(self: &Arc<Self>, job: &Arc<Job>, col: Collection) {
        if job.cancelled() {
            return;
        }
        let out = self.settings.str("output_dir");
        job.set(|d| {
            d.name = col.name.clone();
            d.kind = col.kind.clone();
            d.source = col.source.clone();
            // one library: Artist/Album/Title; playlists are just .m3u8 files
            d.folder = out;
        });
        let items: Vec<Arc<Item>> = col.tracks.into_iter().map(|t| Item::new(job, t)).collect();
        // Songs already in the library are marked right away, so the queue shows only what's needed.
        let mut have = 0;
        for it in &items {
            if let Some(existing) = self.find_existing(&it.track()) {
                have += 1;
                let size = std::fs::metadata(&existing).map(|m| m.len()).unwrap_or(0);
                let quality = describe(&existing);
                it.set(|d| {
                    d.status = "Skipped".into();
                    d.progress = 1.0;
                    d.file = existing.to_string_lossy().into_owned();
                    d.message = "Already in your download folder".into();
                    d.size = size;
                    d.quality = quality;
                });
            }
        }
        let n = items.len();
        job.set_items(items);
        self.log(format!(
            "Found {n} track(s) in {} {} '{}'{}",
            col.source,
            col.kind,
            col.name,
            if have > 0 { format!(", {have} already in your library, {} to download.", n - have) } else { ".".into() }
        ));
        self.save_history(job, None, false);
        job.set(|d| d.ready = true);
        self.changed(false);
        self.schedule();
    }

    /// Songs waiting to start, in the order they will. Links run in the order they were added;
    /// quality upgrades come after every new download. Paused links are passed over, so the ones
    /// behind them carry on.
    fn upcoming(&self, stage: Stage, max: usize) -> Vec<Arc<Item>> {
        let mut out = Vec::new();
        let (later, first): (Vec<_>, Vec<_>) = self.jobs().into_iter().partition(|j| j.set(|d| d.kind == "upgrade"));
        for j in first.into_iter().chain(later) {
            let d = j.get();
            if !d.ready || d.cancelled || d.restored || !d.error.is_empty() || self.job_paused(&d) {
                continue;
            }
            for i in j.items() {
                if out.len() >= max {
                    return out;
                }
                let waiting = i.set(|x| match stage {
                    Stage::Normal => x.status == "Queued",
                    Stage::YouTube => x.want_yt,
                });
                if waiting {
                    out.push(i);
                }
            }
        }
        out
    }

    /// Start waiting songs while there are free slots. Soulseek songs spend most of their time in
    /// other users' queues and YouTube ones take seconds, so each has its own slots. Songs held by
    /// a pause don't take up a slot, and upgrades never keep a new download waiting.
    pub fn schedule(self: &Arc<Self>) {
        let _g = self.sched.lock().unwrap();
        if self.closing.load(Ordering::Relaxed) {
            return;
        }
        for j in self.jobs() {
            let d = j.get();
            if d.started || !d.ready || d.cancelled || !d.error.is_empty() {
                continue;
            }
            let items = j.items();
            if items.iter().all(|i| terminal(&i.status())) {
                j.set(|d| d.started = true);
                // everything already owned: finish it off
                if !items.is_empty() {
                    let e = self.clone();
                    std::thread::spawn(move || e.finish_owned(&j));
                }
            }
        }
        for stage in [Stage::Normal, Stage::YouTube] {
            let key = if stage == Stage::Normal { "parallel_downloads" } else { "youtube_parallel" };
            let slots = self.settings.i64(key).clamp(1, MAX_PARALLEL) as usize;
            loop {
                let Some(it) = self.upcoming(stage, 1).pop() else { break };
                let upgrade = |i: &Item| i.job.set(|d| d.kind == "upgrade");
                let busy: Vec<bool> =
                    self.running.lock().unwrap().iter().filter(|(i, s)| *s == stage && !self.is_paused(i)).map(|(i, _)| upgrade(i)).collect();
                let new = busy.iter().filter(|u| !**u).count();
                let free = if upgrade(&it) { busy.len() < slots } else { new < slots && busy.len() < MAX_PARALLEL as usize + 2 };
                if !free {
                    break;
                }
                it.job.set(|d| d.started = true);
                it.set(|d| {
                    d.want_yt = false;
                    d.status = "Searching".into();
                    d.message = "Starting...".into();
                });
                self.running.lock().unwrap().push((it.clone(), stage));
                let e = self.clone();
                std::thread::spawn(move || {
                    e.process(&it, stage);
                    e.running.lock().unwrap().retain(|(i, s)| !(i.id == it.id && *s == stage));
                    e.schedule();
                });
            }
        }
    }

    /// Stay here while this song's link is paused.
    fn hold(&self, it: &Item) {
        let mut held = false;
        while self.is_paused(it) && !self.closing.load(Ordering::Relaxed) {
            held = true;
            it.set(|d| {
                d.message = "Paused".into();
                d.speed = 0.0;
                d.eta = None;
            });
            std::thread::sleep(Duration::from_millis(500));
        }
        if held {
            it.set(|d| d.message.clear());
        }
    }

    /// Pause or resume one link (`job_id`) or everything (None).
    pub fn pause(self: &Arc<Self>, job_id: Option<u64>, on: bool) {
        match job_id {
            None => {
                self.paused.store(on, Ordering::Relaxed);
                for j in self.jobs() {
                    j.set(|d| d.paused = None); // Pause all / Resume all overrides single choices
                }
            }
            Some(id) => {
                for j in self.jobs().iter().filter(|j| j.id == id) {
                    j.set(|d| d.paused = Some(on));
                }
            }
        }
        self.log(format!("{}{}", if on { "Paused" } else { "Resumed" }, if job_id.is_none() { " all downloads." } else { "." }));
        self.changed(false);
        self.schedule(); // a paused link lets the next one go on
    }

    fn finish_owned(self: &Arc<Self>, job: &Arc<Job>) {
        self.write_playlist(job, false);
        self.maybe_check(job);
        self.changed(false);
    }

    pub fn cancel(self: &Arc<Self>, job_id: u64) {
        for j in self.jobs().iter().filter(|j| j.id == job_id) {
            j.set(|d| d.cancelled = true);
            for it in j.items() {
                it.set(|d| {
                    if d.status == "Queued" || d.want_yt {
                        d.want_yt = false;
                        d.status = "Cancelled".into();
                        d.message.clear();
                    }
                });
            }
        }
        self.changed(false);
        self.schedule();
    }

    fn find_item(&self, item_id: u64) -> Option<(Arc<Job>, Arc<Item>)> {
        for j in self.jobs() {
            if let Some(it) = j.items().into_iter().find(|i| i.id == item_id) {
                return Some((j, it));
            }
        }
        None
    }

    /// Stop or don't download this one song; it stays in the list and can be retried.
    pub fn skip_item(self: &Arc<Self>, item_id: u64) {
        if let Some((job, it)) = self.find_item(item_id) {
            let changed = it.set(|d| {
                if d.status == "Done" || d.status == "Skipped" {
                    return false;
                }
                d.cancelled = true;
                if d.status == "Queued" || d.status == "Failed" || d.want_yt {
                    d.want_yt = false;
                    d.status = "Cancelled".into();
                    d.message = "Skipped by you".into();
                }
                true
            });
            if changed {
                self.changed(false);
                self.settled(&job);
            }
        }
    }

    /// The last open song was skipped or removed: the link may be finished now.
    fn settled(self: &Arc<Self>, job: &Arc<Job>) {
        let (e, j) = (self.clone(), job.clone());
        std::thread::spawn(move || {
            if !j.get().restored {
                e.maybe_check(&j);
            }
            e.schedule();
        });
    }

    /// Stop this song and drop it from the list and the playlist file (a downloaded file is kept).
    pub fn remove_item(self: &Arc<Self>, item_id: u64) {
        let Some((j, it)) = self.find_item(item_id) else { return };
        it.set(|d| d.cancelled = true);
        let rest: Vec<Arc<Item>> = j.items().into_iter().filter(|x| x.id != item_id).collect();
        j.set_items(rest);
        let d = j.get();
        if !d.restored {
            self.write_playlist(&j, d.check_rounds > 0);
        }
        self.changed(true);
        self.settled(&j);
    }

    /// Stop a job (also one still reading its link) and drop it from the list.
    pub fn remove(self: &Arc<Self>, job_id: u64) {
        self.cancel(job_id);
        let removed: Vec<Arc<Job>> = {
            let mut jobs = self.jobs.write().unwrap();
            let (gone, keep): (Vec<_>, Vec<_>) = jobs.drain(..).partition(|j| j.id == job_id);
            *jobs = keep;
            gone
        };
        drop(removed);
        self.changed(true);
        self.schedule();
    }

    /// Queue this link's failed, skipped or unfinished songs again.
    pub fn retry(self: &Arc<Self>, job_id: u64, interrupted_only: bool) -> Result<(), String> {
        let which: &[&str] = if interrupted_only { &["Interrupted"] } else { &["Failed", "Cancelled", "Missing"] };
        for j in self.jobs().into_iter().filter(|j| j.id == job_id) {
            self.requeue(&j, &|i| which.contains(&i.status().as_str()))?;
        }
        self.schedule();
        Ok(())
    }

    /// Queue one song again.
    pub fn retry_item(self: &Arc<Self>, item_id: u64) -> Result<(), String> {
        if let Some((j, _)) = self.find_item(item_id) {
            self.requeue(&j, &|i| i.id == item_id && matches!(i.status().as_str(), "Failed" | "Cancelled" | "Missing" | "Interrupted"))?;
        }
        self.schedule();
        Ok(())
    }

    /// Queue every failed song in the list again. Returns how many.
    pub fn retry_failed(self: &Arc<Self>) -> usize {
        let failed = |i: &Item| matches!(i.status().as_str(), "Failed" | "Missing");
        let n = self.jobs().iter().map(|j| self.requeue(j, &failed).unwrap_or(0)).sum();
        self.schedule();
        n
    }

    fn requeue(&self, j: &Arc<Job>, which: &dyn Fn(&Item) -> bool) -> Result<usize, String> {
        let items: Vec<Arc<Item>> = j.items().into_iter().filter(|i| which(i)).collect();
        if items.is_empty() {
            return Ok(0);
        }
        let d = j.get();
        if d.legacy || (d.restored && d.kind == "upgrade") {
            return Err("Use History to start a new sync or upgrade.".into());
        }
        if d.restored && normcase(Path::new(&d.folder)) != normcase(Path::new(&self.settings.str("output_dir"))) {
            return Err("Restore the original download folder or sync again from History.".into());
        }
        j.set(|d| {
            d.restored = false;
            d.cancelled = false;
            d.report.clear();
            d.check_rounds = 1;
        });
        for it in &items {
            it.set(|d| {
                d.cancelled = false;
                d.status = "Queued".into();
                d.progress = 0.0;
                d.message.clear();
                d.pre = Pre::None; // search again: other people are online now
            });
        }
        self.changed(false);
        Ok(items.len())
    }

    pub fn clear_finished(&self) {
        let busy = |j: &Arc<Job>| {
            let d = j.get();
            (!d.ready && d.error.is_empty() && !d.cancelled)
                || (d.restored && d.kind.is_empty() && d.error.is_empty() && !d.cancelled)
                || j.items().iter().any(|i| {
                    let s = i.status();
                    !terminal(&s) || s == "Interrupted"
                })
        };
        let gone: Vec<Arc<Job>> = {
            let mut jobs = self.jobs.write().unwrap();
            let (keep, gone): (Vec<_>, Vec<_>) = jobs.drain(..).partition(busy);
            *jobs = keep;
            gone
        };
        for j in gone {
            j.set_items(vec![]); // items point back at their job: let both go
        }
        self.changed(true);
    }

    // ------------------------------------------------------------------ one track
    fn process(self: &Arc<Self>, it: &Arc<Item>, stage: Stage) {
        self.hold(it);
        let kind = it.job.get().kind;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match stage {
            Stage::YouTube => self.youtube_stage(it),
            Stage::Normal if kind == "upgrade" => self.upgrade_one(it),
            Stage::Normal => self.process_one(it),
        }));
        let error = match result {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(p) => Some(p.downcast_ref::<String>().cloned().or(p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or("internal error".into())),
        };
        if let Some(e) = error {
            it.set(|d| {
                d.status = "Failed".into();
                d.message = format!("Error: {e}");
            });
            self.log.debug(format!("processing {}: {e}", it.track().label()));
        }
        let st = it.status();
        if (st == "Done" || st == "Skipped") && kind != "upgrade" {
            self.write_playlist(&it.job, false);
        }
        if st == "Done" {
            self.remember(it);
        }
        if it.job.get().report.is_empty() {
            self.save_history(&it.job, None, false);
        }
        self.maybe_check(&it.job);
        self.changed(false);
    }

    // ------------------------------------------------------------------ finish check
    fn maybe_check(self: &Arc<Self>, job: &Arc<Job>) {
        {
            let _g = job.lock.lock().unwrap();
            let items = job.items();
            if job.cancelled() || items.is_empty() || items.iter().any(|i| !terminal(&i.status())) {
                return;
            }
            if job.set(|d| std::mem::replace(&mut d.checking, true)) {
                return;
            }
        }
        self.check_job(job);
        job.set(|d| d.checking = false);
    }

    /// When everything has finished: every song must be on disk, open as audio and be about the
    /// right length. Broken, missing and failed ones get one automatic retry.
    fn check_job(self: &Arc<Self>, job: &Arc<Job>) {
        let d = job.get();
        let items = job.items();
        if d.kind == "upgrade" {
            let up = items.iter().filter(|i| i.status() == "Done").count();
            let report = match d.upgrade_mode.as_str() {
                "repair" => format!("Replaced {up} of {} songs with good copies", items.len()),
                "mp3" => format!("Upgraded {up} of {} songs to real 320 kbps MP3s", items.len()),
                _ => format!("Upgraded {up} of {} songs to FLAC", items.len()),
            };
            self.log(&report);
            job.set(|d| d.report = report);
            return;
        }
        job.set(|d| d.report = "Checking files...".into());
        let mut bad = HashSet::new();
        for it in &items {
            let i = it.get();
            if i.status != "Done" && i.status != "Skipped" {
                continue;
            }
            let problem = if i.file.is_empty() || !Path::new(&i.file).exists() {
                Some("file is missing".to_owned())
            } else {
                match tags::duration(Path::new(&i.file)) {
                    None => Some("file can't be read as audio".to_owned()),
                    Some(len) if i.track.duration > 0.0 && len < 0.8 * i.track.duration => {
                        Some(format!("file is only {len:.0}s of {:.0}s", i.track.duration))
                    }
                    _ => None,
                }
            };
            if let Some(p) = problem {
                bad.insert(it.id);
                it.set(|d| {
                    d.status = "Failed".into();
                    d.message = format!("Check: {p}");
                    d.progress = 0.0;
                });
                self.log(format!("Check: {}: {p}", i.track.label()));
            }
        }
        let failed: Vec<Arc<Item>> = items.iter().filter(|i| i.status() == "Failed").cloned().collect();
        if !failed.is_empty() && d.check_rounds == 0 {
            job.set(|d| {
                d.check_rounds += 1;
                d.report = format!("Check: retrying {} song(s)...", failed.len());
            });
            self.log(format!("Check '{}': retrying {} song(s) once.", d.name, failed.len()));
            for it in failed {
                it.set(|x| {
                    if bad.contains(&it.id) {
                        // Never delete a file that was already in the library over a failed check.
                        x.ignore_existing = true;
                    }
                    x.file.clear();
                    x.cancelled = false;
                    x.status = "Queued".into();
                    x.progress = 0.0;
                    x.message.clear();
                });
            }
            self.schedule();
            self.lib_words.lock().unwrap().1 = None;
            return;
        }
        let ok: Vec<&Arc<Item>> = items.iter().filter(|i| matches!(i.status().as_str(), "Done" | "Skipped")).collect();
        let missing: Vec<&Arc<Item>> = items.iter().filter(|i| i.status() == "Failed").collect();
        let skipped = items.iter().filter(|i| i.status() == "Cancelled").count();
        let report = format!(
            "Checked: {} of {} songs OK{}{}",
            ok.len(),
            items.len(),
            if missing.is_empty() { String::new() } else { format!(", {} not found", missing.len()) },
            if skipped > 0 { format!(", {skipped} skipped by you") } else { String::new() }
        );
        job.set(|d| {
            d.check_rounds += 1;
            d.report = report.clone();
        });
        let not_found = if missing.is_empty() {
            String::new()
        } else {
            format!(". Not found: {}", missing.iter().map(|i| i.track().label()).collect::<Vec<_>>().join("; "))
        };
        self.log(format!("Check '{}': {report}{not_found}", d.name));
        self.write_playlist(job, true);
        self.save_history(job, Some((ok.len(), missing.iter().map(|i| i.track().label()).collect())), true);
    }

    // ------------------------------------------------------------------ history / sync
    /// Saved as soon as a link is read and after every song, so it's there even if the app is
    /// closed before the finish check.
    fn save_history(&self, job: &Arc<Job>, result: Option<(usize, Vec<String>)>, is_final: bool) {
        let d = job.get();
        let items = job.items();
        if d.kind.is_empty() || d.kind == "upgrade" || items.is_empty() {
            return;
        }
        let (ok, missing) = result.unwrap_or_else(|| {
            let ok = items.iter().filter(|i| matches!(i.status().as_str(), "Done" | "Skipped")).count();
            let missing = items.iter().filter(|i| i.status() == "Failed").map(|i| i.track().label()).collect();
            (ok, missing)
        });
        let entry = json!({"running": !is_final, "url": d.url, "name": d.name, "kind": d.kind, "source": d.source,
                           "when": chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(), "total": items.len(),
                           "ok": ok, "missing": missing, "playlist": d.playlist_files.first().cloned().unwrap_or_default()});
        let _g = self.store_lock.lock().unwrap();
        let mut h = self.history.lock().unwrap();
        h.retain(|x| x["url"] != json!(d.url));
        h.insert(0, entry);
        h.truncate(300);
        self.save_history_rows(&h);
    }

    fn save_history_rows(&self, rows: &[Value]) {
        let res = self.store.transaction(|tx| {
            tx.execute("DELETE FROM history", [])?;
            for (i, row) in rows.iter().enumerate() {
                let mut r = row.clone();
                if let Some(p) = r["playlist"].as_str() {
                    r["playlist"] = json!(self.paths.store_path(p).unwrap_or_default());
                }
                tx.execute(
                    "INSERT OR REPLACE INTO history (url, pos, entry) VALUES (?, ?, ?)",
                    params![r["url"].as_str().unwrap_or(""), i as i64, json_text(&r)],
                )?;
            }
            Ok(())
        });
        if let Err(e) = res {
            self.log(format!("History: couldn't save ({e})"));
        }
    }

    pub fn history_remove(&self, url: &str) {
        let _g = self.store_lock.lock().unwrap();
        let mut h = self.history.lock().unwrap();
        h.retain(|x| x["url"] != json!(url));
        self.save_history_rows(&h);
    }

    /// Read every saved playlist and album again. Songs already in the library are skipped, so
    /// only new ones download, and each playlist file is rewritten.
    pub fn sync_all(self: &Arc<Self>) -> usize {
        let busy: HashSet<String> = self
            .jobs()
            .iter()
            .filter(|j| {
                let d = j.get();
                !d.restored && !d.cancelled && d.error.is_empty() && (!d.ready || j.items().iter().any(|i| !matches!(i.status().as_str(), "Done" | "Skipped" | "Failed" | "Cancelled")))
            })
            .map(|j| j.get().url)
            .collect();
        let urls: Vec<String> = self
            .history()
            .iter()
            .filter(|h| matches!(h["kind"].as_str(), Some("playlist" | "album")))
            .filter_map(|h| h["url"].as_str().map(str::to_owned))
            .filter(|u| !busy.contains(u) && !u.starts_with("discover:"))
            .collect();
        for u in &urls {
            self.add(u);
        }
        self.log(format!("Sync: checking {} saved playlist(s) for new songs.", urls.len()));
        urls.len()
    }

    fn remember(&self, it: &Item) {
        let d = it.get();
        let t = &d.track;
        let rec = json!({"artist": t.artist, "title": t.title, "album": t.album, "duration": t.duration, "artists": t.artists,
                         "uri": t.uri, "cover": t.cover, "youtube_url": t.youtube_url, "source": d.source, "quality": d.quality,
                         "added": crate::now(), "album_artist": t.album_artist, "track_no": t.track_no, "disc_no": t.disc_no});
        let _g = self.store_lock.lock().unwrap();
        if !d.old_file.is_empty() {
            self.library_forget(&d.old_file);
        }
        self.library_put(&d.file, rec);
    }

    fn library_put(&self, path: &str, rec: Value) {
        self.library.lock().unwrap().insert(path.to_owned(), rec.clone());
        if let Some(stored) = self.paths.store_path(path) {
            let _ = self.store.conn().execute("INSERT OR REPLACE INTO library (path, meta) VALUES (?, ?)", params![stored, json_text(&rec)]);
        }
    }

    fn library_forget(&self, path: &str) -> Option<Value> {
        let old = self.library.lock().unwrap().remove(path);
        if let Some(stored) = self.paths.store_path(path) {
            let _ = self.store.conn().execute("DELETE FROM library WHERE path = ?", [stored]);
        }
        old
    }

    // ------------------------------------------------------------------ quality upgrade
    /// Give songs this app didn't download a library entry, from their tags (or file and folder
    /// names when the tags can't be read).
    fn adopt(&self, files: impl Iterator<Item = PathBuf>) {
        let _g = self.store_lock.lock().unwrap();
        let known: HashSet<String> = self.library.lock().unwrap().keys().cloned().collect();
        for p in files {
            let key = p.to_string_lossy().into_owned();
            if known.contains(&key) || !p.is_file() {
                continue;
            }
            let b = tags::basic(&p).unwrap_or_default();
            let title = if b.title.is_empty() { stem(&p) } else { b.title };
            let artist = if b.artist.is_empty() {
                p.parent().and_then(Path::parent).and_then(Path::file_name).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                b.artist
            };
            let artists: Vec<String> = artist.split(',').map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect();
            let rec = json!({"artist": artist, "title": title, "album": b.album, "duration": b.duration,
                             "artists": artists, "source": "", "quality": describe(&p)});
            self.library_put(&key, rec);
        }
    }

    /// A song's file was replaced: point the Downloads rows at the new one. A row that had failed
    /// for the same song (`good`) is done now.
    fn relist(&self, old: &str, new: &str, good: Option<(&Track, &str)>) {
        for j in self.jobs() {
            if j.set(|d| d.kind == "upgrade") {
                continue;
            }
            let mut fixed = false;
            for i in j.items() {
                i.set(|d| {
                    if d.file == old {
                        d.file = new.to_owned();
                    }
                    let Some((t, quality)) = good else { return };
                    if d.status == "Failed" && (d.file == new || d.track.label() == t.label()) {
                        d.status = "Done".into();
                        d.progress = 1.0;
                        d.file = new.to_owned();
                        d.quality = quality.to_owned();
                        d.message.clear();
                        fixed = true;
                    }
                });
            }
            if fixed {
                let items = j.items();
                let ok = items.iter().filter(|i| matches!(i.status().as_str(), "Done" | "Skipped")).count();
                j.set(|d| d.report = format!("Checked: {ok} of {} songs OK", items.len()));
                if !j.get().restored {
                    self.write_playlist(&j, true);
                }
            }
        }
    }

    /// Every MP3 in the library folder: the ones this app downloaded, plus older ones (from their tags).
    pub fn upgrade_candidates(&self, mode: &str) -> Vec<String> {
        let root = self.output_dir();
        let mut mp3s = Vec::new();
        self.adopt(extras::walk_audio(&root, &[".mp3"], &[]).into_iter());
        {
            let _g = self.store_lock.lock().unwrap();
            let lib = self.library.lock().unwrap();
            for (p, rec) in lib.iter() {
                if p.to_lowercase().ends_with(".mp3") && Path::new(p).exists() {
                    if mode == "mp3" {
                        // only MP3s that aren't real 320s: re-encoded from YouTube, or a low bitrate
                        let src = rec["source"].as_str().unwrap_or("").to_lowercase();
                        let q = rec["quality"].as_str().map(str::to_owned).unwrap_or_else(|| describe(Path::new(p)));
                        if !(src.contains("youtube") || src.contains("frostwire") || kbps(&q) < 300) {
                            continue;
                        }
                    }
                    mp3s.push(p.clone());
                }
            }
        }
        mp3s.sort();
        mp3s
    }

    /// mode "flac": look for FLAC copies on Soulseek of every MP3. mode "mp3": look for real 320
    /// kbps MP3s of the YouTube and low-bitrate ones. Replaces the ones found.
    pub fn start_upgrade(self: &Arc<Self>, mode: &str, files: Option<Vec<String>>, name: Option<&str>) -> usize {
        let mode = if matches!(mode, "mp3" | "repair") { mode } else { "flac" };
        let files = match files {
            None => self.upgrade_candidates(mode),
            Some(f) => {
                self.adopt(f.iter().map(PathBuf::from)); // makes sure every song has a library entry
                let lib = self.library.lock().unwrap();
                f.into_iter().filter(|p| lib.contains_key(p)).collect()
            }
        };
        if files.is_empty() {
            return 0;
        }
        let job = Job::new(&format!("upgrade:{mode}"));
        let out = self.settings.str("output_dir");
        job.set(|d| {
            d.upgrade_mode = mode.into();
            d.name = name.map(str::to_owned).unwrap_or_else(|| {
                if mode == "flac" { "Upgrade MP3s to FLAC".into() } else { "Upgrade to real 320 kbps MP3s".into() }
            });
            d.kind = "upgrade".into();
            d.source = "soulseek".into();
            d.folder = out;
        });
        let lib = self.library_snapshot();
        for (n, p) in files.iter().enumerate() {
            let r = &lib[p];
            let mut t = Track {
                artist: r["artist"].as_str().unwrap_or("").into(),
                title: r["title"].as_str().unwrap_or("").into(),
                album: r["album"].as_str().unwrap_or("").into(),
                duration: r["duration"].as_f64().unwrap_or(0.0),
                youtube_url: r["youtube_url"].as_str().unwrap_or("").into(),
                number: n as u32 + 1,
                artists: r["artists"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_owned)).collect(),
                cover: r["cover"].as_str().unwrap_or("").into(),
                uri: r["uri"].as_str().unwrap_or("").into(),
                ..Default::default()
            };
            if t.artist.to_lowercase().starts_with("various") {
                // nobody shares songs under that name: the folder has the real artist
                if let Some(a) = Path::new(p).parent().and_then(Path::parent).and_then(Path::file_name) {
                    t.artist = a.to_string_lossy().into_owned();
                    t.artists.clear();
                }
            }
            let it = Item::new(&job, t);

            it.set(|d| {
                d.old_file = p.clone();
                d.file = p.clone();
                d.quality = r["quality"].as_str().unwrap_or("MP3").into();
            });
            job.push_item(it);
        }
        self.jobs.write().unwrap().push(job.clone());
        job.set(|d| d.ready = true);
        self.changed(false);
        self.log(format!(
            "Upgrade: looking for {} of {} song(s).",
            match mode {
                "flac" => "FLAC versions",
                "mp3" => "320 kbps MP3s",
                _ => "good copies",
            },
            files.len()
        ));
        self.schedule();
        files.len()
    }

    fn upgrade_one(self: &Arc<Self>, it: &Arc<Item>) -> Result<(), String> {
        let job = &it.job;
        let cancelled = || job.cancelled() || it.set(|d| d.cancelled);
        if cancelled() {
            it.set(|d| d.status = "Cancelled".into());
            return Ok(());
        }
        let old = it.get().old_file;
        if !Path::new(&old).exists() {
            it.set(|d| {
                d.status = "Skipped".into();
                d.message = "File no longer there".into();
            });
            return Ok(());
        }
        if !self.slsk.connected() && !self.slsk.connect(false, true) {
            it.set(|d| {
                d.status = "Failed".into();
                d.message = "Soulseek isn't connected".into();
            });
            return Ok(());
        }
        let mode = job.get().upgrade_mode;
        let t = it.track();
        let (got, errors) = self.from_soulseek(it, &t, Some(&mode));
        if cancelled() || got.is_none() {
            if let Some(g) = &got {
                let _ = std::fs::remove_file(g);
            }
            let c = cancelled();
            it.set(|d| {
                d.status = if c { "Cancelled" } else { "Skipped" }.into();
                d.message = if c {
                    "Skipped by you".into()
                } else if mode == "flac" {
                    format!("No good FLAC found, kept the MP3 ({})", errors.join("; "))
                } else if mode == "mp3" {
                    format!("No real 320 kbps MP3 found, kept yours ({})", errors.join("; "))
                } else {
                    format!("No good copy found, kept yours ({})", errors.join("; "))
                };
                d.speed = 0.0;
                d.eta = None;
                d.progress = if c { 0.0 } else { 1.0 };
            });
            return Ok(());
        }
        let mut got = got.unwrap();
        let pref = self.settings.str("quality_pref");
        let convert = self.settings.bool("flac_to_mp3") && pref != "flac_first" && pref != "flac_only";
        if mode == "repair" && convert && ext_lower(&got) == ".flac" && ext_lower(Path::new(&old)) != ".flac" {
            got = self.flac_to_mp3(it, &got);
        }
        if let Err(e) = tags::write_track(&got, &t, false) {
            self.log(format!("Upgrade tagging: {e}"));
        }
        if let Err(e) = art::add_cover(&got, &t, false) {
            self.log(format!("Upgrade tagging: {e}"));
        }
        self.extras(&got, &t, Some(it), self.settings.bool("replaygain"), self.settings.bool("lyrics"));
        let old_path = PathBuf::from(&old);
        let new = old_path.with_extension(ext_lower(&got).trim_start_matches('.'));
        if normcase(&new) == normcase(&old_path) {
            replace_file(&got, &new)?; // same name (MP3 -> better MP3): swap in place
        } else {
            move_file(&got, &new)?;
            std::fs::remove_file(&old_path).map_err(|e| e.to_string())?;
            self.repoint_playlists(&old, &new.to_string_lossy());
        }
        let new_s = new.to_string_lossy().into_owned();
        let size = std::fs::metadata(&new).map(|m| m.len()).unwrap_or(0);
        let quality = describe(&new);
        it.set(|d| {
            d.file = new_s.clone();
            d.size = size;
            d.quality = quality.clone();
        });
        {
            let _g = self.store_lock.lock().unwrap();
            let mut rec = self.library_forget(&old).unwrap_or_else(|| json!({}));
            rec["source"] = json!("Soulseek");
            rec["quality"] = json!(quality);
            self.library_put(&new_s, rec);
        }
        it.set(|d| {
            d.status = "Done".into();
            d.message = format!("Upgraded to {quality}");
            d.progress = 1.0;
            d.speed = 0.0;
            d.eta = None;
        });
        self.lib_words.lock().unwrap().1 = None;
        self.relist(&old, &new_s, Some((&t, &quality)));
        self.log(format!("Upgrade: {} is now {quality} ({new_s}).", t.label()));
        Ok(())
    }

    /// Swap a replaced song's path in every playlist file (ours, and a fresh copy for MusicBee).
    fn repoint_playlists(&self, old: &str, new: &str) {
        let ours = self.output_dir().join("Playlists");
        let mb = self.settings.playlist_dir();
        let mut dirs = vec![ours.clone()];
        if !mb.is_empty() {
            dirs.push(PathBuf::from(&mb));
        }
        for d in dirs {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.to_lowercase().ends_with(".m3u8") {
                    continue;
                }
                let p = e.path();
                let Ok(text) = std::fs::read_to_string(&p) else { continue };
                let text = text.trim_start_matches('\u{feff}');
                let original = self.playlist_entry(old, &d);
                if text.contains(&original) {
                    let updated = text.replace(&original, &self.playlist_entry(new, &d));
                    let _ = std::fs::write(&p, format!("\u{feff}{updated}"));
                    // MusicBee turns its copy into its own format; hand it the updated list again
                    if d == ours && !mb.is_empty() && Path::new(&mb).is_dir() {
                        let _ = std::fs::copy(&p, Path::new(&mb).join(&name));
                    }
                }
            }
        }
    }

    pub fn playlist_entry(&self, path: &str, playlist_dir: &Path) -> String {
        if self.paths.portable {
            return relpath(Path::new(path), playlist_dir).replace('\\', "/");
        }
        crate::paths::absolute(Path::new(path)).to_string_lossy().into_owned()
    }

    /// <name>.m3u8 next to the songs and in MusicBee's playlist folder, in playlist order.
    pub fn write_playlist(&self, job: &Arc<Job>, is_final: bool) {
        let s = &self.settings;
        let d = job.get();
        if !s.bool("write_playlists") || !(d.kind == "playlist" || d.kind == "album") {
            return;
        }
        let _g = job.lock.lock().unwrap();
        let out = self.output_dir().join("Playlists");
        let mut lines = vec!["#EXTM3U".to_owned(), format!("#PLAYLIST:{}", d.name)];
        for it in job.items() {
            let i = it.get();
            if (i.status == "Done" || i.status == "Skipped") && !i.file.is_empty() && Path::new(&i.file).exists() {
                let dur = if i.track.duration > 0.0 { i.track.duration as i64 } else { -1 };
                lines.push(format!("#EXTINF:{dur},{}", i.track.label()));
                lines.push(self.playlist_entry(&i.file, &out));
            }
        }
        let text = format!("\u{feff}{}\r\n", lines.join("\r\n"));
        let _ = std::fs::create_dir_all(&out);
        let mut targets = vec![out.join(format!("{}.m3u8", safe(&d.name)))];
        // MusicBee imports a playlist file once it appears, so only hand it over when finished
        let mb = s.playlist_dir();
        if is_final && !mb.is_empty() && Path::new(&mb).is_dir() {
            targets.push(Path::new(&mb).join(format!("{}.m3u8", safe(&d.name))));
        }
        for p in &targets {
            if let Err(e) = std::fs::write(p, &text) {
                self.log(format!("Couldn't write playlist {}: {e}", p.display()));
            }
        }
        if is_final || d.playlist_files.is_empty() {
            let names: Vec<String> = targets.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            self.log(format!("{}{}", if is_final { "Playlist saved: " } else { "Playlist file (updating): " }, names.join(" and ")));
            job.set(|d| d.playlist_files = names);
        }
    }

    fn process_one(self: &Arc<Self>, it: &Arc<Item>) -> Result<(), String> {
        let job = &it.job;
        let cancelled = || job.cancelled() || it.set(|d| d.cancelled);
        if cancelled() {
            it.set(|d| d.status = "Cancelled".into());
            return Ok(());
        }
        let s = &self.settings;
        let t = it.track();
        let existing = if it.set(|d| d.ignore_existing) { None } else { self.find_existing(&t) };
        if let Some(existing) = existing {
            let size = std::fs::metadata(&existing).map(|m| m.len()).unwrap_or(0);
            let quality = describe(&existing);
            it.set(|d| {
                d.status = "Skipped".into();
                d.progress = 1.0;
                d.file = existing.to_string_lossy().into_owned();
                d.message = "Already in your download folder".into();
                d.size = size;
                d.quality = quality;
            });
            return Ok(());
        }
        let mut errors = Vec::new();
        let mut got = None;
        // 1) Soulseek
        if s.bool("use_soulseek") && !s.str("slsk_username").is_empty() {
            if !self.slsk.connected() {
                self.slsk.connect(false, false);
            }
            if self.slsk.connected() {
                let (g, e) = self.from_soulseek(it, &t, None);
                errors = e;
                got = g;
                if let Some(g) = &got {
                    let pref = s.str("quality_pref");
                    if ext_lower(g) == ".flac" && s.bool("flac_to_mp3") && pref != "flac_first" && pref != "flac_only" {
                        got = Some(self.flac_to_mp3(it, g));
                    }
                }
            }
        }
        if got.is_none() && !cancelled() && s.bool("use_youtube") {
            // hand over to the YouTube slots
            it.set(|d| {
                d.errors = errors.clone();
                d.status = "Waiting".into();
                d.message = "Waiting for a YouTube slot...".into();
                d.source = "YouTube".into();
                d.quality.clear();
                d.size = 0;
                d.speed = 0.0;
                d.eta = None;
                d.want_yt = true;
            });
            return Ok(()); // picked up by schedule()
        }
        self.finish(it, got, errors)
    }

    /// FLAC from Soulseek -> MP3 at the chosen bitrate (tags kept). The FLAC isn't kept.
    fn flac_to_mp3(&self, it: &Item, flac: &Path) -> PathBuf {
        let kbps = match self.settings.i64("flac_mp3_kbps") {
            0 => 320,
            n => n,
        };
        let out = flac.with_extension("mp3");
        it.set(|d| d.message = format!("Converting FLAC to MP3 {kbps}..."));
        let mut cmd = procs::command(self.settings.ffmpeg_cmd());
        cmd.args(["-y", "-v", "error", "-i"]).arg(flac);
        cmd.args(["-map", "0:a", "-c:a", "libmp3lame", "-b:a", &format!("{kbps}k"), "-map_metadata", "0", "-id3v2_version", "3"]).arg(&out);
        match procs::output(&mut cmd, Duration::from_secs(600)) {
            Ok(r) if r.status.success() && out.exists() => {
                let _ = std::fs::remove_file(flac);
                it.set(|d| {
                    let src = if d.quality.is_empty() { "FLAC".to_owned() } else { d.quality.replace("-bit/", "/").replace("kHz", "") };
                    d.quality = format!("MP3 {kbps} ← {src}");
                });
                out
            }
            other => {
                let why = match other {
                    Ok(r) => String::from_utf8_lossy(&r.stderr).chars().take(200).collect(),
                    Err(e) => e.to_string(),
                };
                self.log(format!("FLAC to MP3 failed for {}, keeping the FLAC: {why}", it.track().label()));
                flac.to_path_buf()
            }
        }
    }

    fn youtube_stage(self: &Arc<Self>, it: &Arc<Item>) -> Result<(), String> {
        let job = &it.job;
        let s = &self.settings;
        let cancelled = || job.cancelled() || it.set(|d| d.cancelled);
        let mut errors = it.get().errors;
        let mut got = None;
        let mut url = None;
        if !cancelled() && s.bool("use_youtube") {
            it.set(|d| {
                d.status = "Searching".into();
                d.message = "Searching YouTube...".into();
                d.source = "YouTube".into();
            });
            let mut t = it.track();
            let mut found = ytdlp::find_video(s, &mut t);
            if let Err(e) = &found {
                if is_network_error(e) && self.wait_for_internet(it, &cancelled) {
                    it.set(|d| {
                        d.status = "Searching".into();
                        d.message = "Searching YouTube...".into();
                    });
                    found = ytdlp::find_video(s, &mut t);
                }
            }
            match found {
                Ok(Some(u)) => {
                    if t.youtube_url.is_empty() {
                        t.youtube_url = u.clone(); // also gives a cover to fall back on
                    }
                    it.set(|d| d.track = t.clone());
                    url = Some(u);
                }
                Ok(None) => {
                    it.set(|d| d.track = t.clone());
                    errors.push("YouTube: not found".into());
                }
                Err(e) => errors.push(format!("YouTube search: {e}")),
            }
        }
        if let (Some(u), false) = (&url, cancelled()) {
            it.set(|d| {
                d.quality.clear();
                d.size = 0;
                d.status = "Downloading".into();
                d.source = if s.aria2c().is_some() { "YouTube + aria2c".into() } else { "YouTube".into() };
            });
            let report = |u: Update| it.apply(u);
            let paused = || self.is_paused(it);
            let mut res = ytdlp::download(s, u, &report, &cancelled, &paused);
            if let Err(e) = &res {
                if !cancelled() && is_network_error(e) && self.wait_for_internet(it, &cancelled) {
                    it.set(|d| {
                        d.status = "Downloading".into();
                        d.message = "Retrying...".into();
                    });
                    res = ytdlp::download(s, u, &report, &cancelled, &paused);
                }
            }
            match res.and_then(|p| check_length(p, &it.track())) {
                Ok(p) => got = Some(p),
                Err(e) => {
                    if !cancelled() {
                        self.log(format!("YouTube failed for {}: {e}", it.track().label()));
                    }
                    errors.push(format!("YouTube: {e}"));
                }
            }
        }
        self.finish(it, got, errors)
    }

    fn finish(self: &Arc<Self>, it: &Arc<Item>, got: Option<PathBuf>, errors: Vec<String>) -> Result<(), String> {
        let job = &it.job;
        if job.cancelled() || it.set(|d| d.cancelled) {
            if let Some(g) = &got {
                let _ = std::fs::remove_file(g); // finished just as it was skipped: throw it away
            }
            it.set(|d| {
                d.status = "Cancelled".into();
                d.message = "Skipped by you".into();
                d.speed = 0.0;
                d.eta = None;
            });
            return Ok(());
        }
        let Some(got) = got else {
            let msg = if errors.is_empty() { "No source enabled".to_owned() } else { errors.join("; ") };
            it.set(|d| {
                d.status = "Failed".into();
                d.progress = 0.0;
                d.message = msg.clone();
            });
            self.log(format!("FAILED: {} ({msg})", it.track().label()));
            return Ok(());
        };
        let numbered = job.get().kind == "album";
        let final_path = self.library_path(it, &got, numbered);
        let t = it.track();
        let source = it.get().source;
        // Finish the file (tags and cover) BEFORE it enters the library: MusicBee watches the
        // folder, and a file it reads while it's being rewritten shows up blank.
        if let Err(e) = tags::write_track(&got, &t, source != "Soulseek") {
            self.log(format!("Tagging failed for {}: {e}", t.label()));
        }
        match art::add_cover(&got, &t, false) {
            Ok(true) => it.set(|d| d.message.clear()),
            Ok(false) => {}
            Err(e) => self.log(format!("No album art for {}: {e}", t.label())),
        }
        self.extras(&got, &t, Some(it), self.settings.bool("replaygain"), self.settings.bool("lyrics"));
        if let Some(parent) = final_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        if final_path.exists() {
            // the same song downloaded again: swap the new file in
            replace_file(&got, &final_path)?;
        } else {
            move_file(&got, &final_path)?;
        }
        if let Some(tmp) = got.parent() {
            let name = tmp.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if name.starts_with("md98_") && !tmp.to_string_lossy().contains("incomplete") {
                let _ = std::fs::remove_dir_all(tmp);
            }
        }
        let size = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
        let q = describe(&final_path);
        let fp = final_path.to_string_lossy().into_owned();
        it.set(|d| {
            d.size = size;
            if !q.is_empty() {
                d.quality = q;
            }
            d.status = "Done".into();
            d.progress = 1.0;
            d.file = fp.clone();
            d.message.clear();
            d.speed = 0.0;
            d.eta = None;
        });
        self.lib_words.lock().unwrap().1 = None;
        self.log(format!("Saved {fp}"));
        Ok(())
    }

    /// Volume levelling and lyrics for one file (failures are only logged).
    fn extras(&self, path: &Path, t: &Track, it: Option<&Item>, gain: bool, lyrics: bool) {
        if let Err(e) = art::shrink_default(path) {
            self.log(format!("Couldn't shrink the cover of {}: {e}", t.label())); // huge covers crash Rockbox
        }
        if gain {
            if let Some(it) = it {
                it.set(|d| d.message = "Measuring loudness...".into());
            }
            match extras::loudness(path, &self.settings.ffmpeg_cmd()).and_then(|(g, p)| tags::write_gain(path, g, p)) {
                Ok(()) => {}
                Err(e) => self.log(format!("No volume levelling for {}: {e}", t.label())),
            }
        }
        if lyrics {
            if let Some(it) = it {
                it.set(|d| d.message = "Looking for lyrics...".into());
            }
            match extras::fetch_lyrics(&t.artist, &t.title, &t.album, t.duration) {
                Ok(Some(text)) => {
                    if let Err(e) = tags::write_lyrics(path, &text) {
                        self.log(format!("No lyrics for {}: {e}", t.label()));
                    }
                }
                Ok(None) => {}
                Err(e) => self.log(format!("No lyrics for {}: {e}", t.label())),
            }
        }
    }

    // ------------------------------------------------------------------ tools (one at a time)
    fn run_tool(self: &Arc<Self>, name: &str, f: impl FnOnce(&Arc<Engine>) -> Result<Value, String> + Send + 'static) -> bool {
        {
            let mut t = self.tool.lock().unwrap();
            if t["running"] == json!(true) {
                return false;
            }
            *t = new_tool(name, true);
        }
        let e = self.clone();
        let name = name.to_owned();
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&e))).unwrap_or_else(|_| Err("internal error".into()));
            let result = match r {
                Ok(v) => v,
                Err(err) => {
                    e.log(format!("{name} failed: {err}"));
                    json!({"error": err})
                }
            };
            let mut t = e.tool.lock().unwrap();
            t.insert("result".into(), result);
            t.insert("running".into(), json!(false));
        });
        true
    }

    pub fn tool_set(&self, k: &str, v: Value) {
        self.tool.lock().unwrap().insert(k.into(), v);
    }

    pub fn tool_cancelled(&self) -> bool {
        self.tool.lock().unwrap()["cancel"] == json!(true)
    }

    /// (album, year) for a song from Deezer, matching artist and length; empty if unsure.
    fn album_for(artist: &str, title: &str, length: f64) -> String {
        if artist.is_empty() || title.is_empty() {
            return String::new();
        }
        let norm = |x: &str| {
            let re = regex::Regex::new(r"[^\w]+").unwrap();
            re.replace_all(&x.to_lowercase(), " ").trim().to_owned()
        };
        let q1 = format!("artist:\"{artist}\" track:\"{title}\"");
        let mut hits = resolver::deezer_api("/search", &[("q", q1), ("limit", "10".into())]).ok().and_then(|d| d["data"].as_array().cloned()).unwrap_or_default();
        if hits.is_empty() {
            hits = resolver::deezer_api("/search", &[("q", format!("{artist} {title}")), ("limit", "10".into())])
                .ok()
                .and_then(|d| d["data"].as_array().cloned())
                .unwrap_or_default();
        }
        for h in hits {
            let ha = norm(h["artist"]["name"].as_str().unwrap_or(""));
            let a = norm(artist);
            if !ha.contains(&a) && !a.contains(&ha) {
                continue;
            }
            if let Some(d) = h["duration"].as_f64() {
                if length > 0.0 && (d - length).abs() > 5.0 {
                    continue;
                }
            }
            if let Some(al) = h["album"]["title"].as_str().filter(|a| !a.is_empty()) {
                return al.to_owned();
            }
        }
        String::new()
    }

    /// Add volume levelling and lyrics to songs that miss them, fill in missing album names, and
    /// make oversized covers small (they crash Rockbox).
    pub fn fix_library(self: &Arc<Self>) -> bool {
        self.run_tool("Updating library", |e| {
            let files = extras::walk_audio(&e.output_dir(), extras::AUDIO_EXT, &[]);
            e.tool_set("total", json!(files.len()));
            let (mut added, mut albums, mut covers) = (0, 0, 0);
            for (n, p) in files.iter().enumerate() {
                if e.tool_cancelled() {
                    break;
                }
                e.tool_set("done", json!(n + 1));
                if matches!(art::shrink_default(p), Ok(Some(_))) {
                    covers += 1;
                }
                if let Some(b) = tags::basic(p) {
                    if b.album.trim().is_empty() {
                        let title = if b.title.is_empty() { stem(p) } else { b.title.clone() };
                        let album = Some(Self::album_for(b.artist.split(',').next().unwrap_or("").trim(), &title, b.duration))
                            .filter(|a| !a.is_empty())
                            .unwrap_or(title);
                        match tags::set_album(p, &album) {
                            Ok(()) => albums += 1,
                            Err(err) => e.log(format!("Couldn't fill in the album of {}: {err}", p.display())),
                        }
                    }
                }
                let need_gain = e.settings.bool("replaygain") && !tags::has_gain(p);
                let need_lyr = e.settings.bool("lyrics") && !tags::has_lyrics(p);
                if !(need_gain || need_lyr) {
                    continue;
                }
                let Some(b) = tags::basic(p) else { continue };
                let t = Track { artist: b.artist, title: if b.title.is_empty() { stem(p) } else { b.title }, album: b.album, duration: b.duration, ..Default::default() };
                e.extras(p, &t, None, need_gain, need_lyr);
                added += 1;
            }
            e.log(format!("Library: added levelling/lyrics to {added} song(s), album names to {albums}, made {covers} cover(s) smaller."));
            e.lib_words.lock().unwrap().1 = None;
            Ok(json!({"updated": added, "albums": albums, "covers": covers}))
        })
    }

    pub fn duplicates(self: &Arc<Self>) -> bool {
        self.run_tool("Finding duplicates", |e| {
            let root = e.output_dir();
            let groups = extras::find_duplicates(&root, &|| e.tool_cancelled());
            let out: Vec<Value> = groups
                .iter()
                .map(|g| {
                    let best = tags::duration(&g[0]).unwrap_or(0.0);
                    json!(g
                        .iter()
                        .enumerate()
                        .map(|(n, p)| {
                            let len = tags::duration(p).unwrap_or(0.0);
                            // clearly another length may be another version: not for the automatic cleanup
                            json!({"path": p, "size": std::fs::metadata(p).map(|m| m.len()).unwrap_or(0), "duration": len,
                                   "quality": describe(p), "rel": relpath(p, &root), "extra": n > 0 && (len - best).abs() <= 5.0})
                        })
                        .collect::<Vec<_>>())
                })
                .collect();
            e.log(format!("Duplicate finder: {} song(s) found more than once.", out.len()));
            Ok(json!({"groups": out}))
        })
    }

    /// Move duplicates to the Recycle Bin. Each entry is (file to remove, the copy that stays):
    /// playlists and Downloads that used the removed file use the other copy from then on.
    pub fn recycle_duplicates(&self, files: &[(String, Option<String>)]) -> Value {
        let mut moved = Vec::new();
        let mut errors = Vec::new();
        for (path, keep) in files {
            let keep = keep.as_deref().filter(|k| *k != path && Path::new(k).is_file());
            match self.recycle(path) {
                Ok(_) => {
                    if let Some(k) = keep {
                        self.repoint_playlists(path, k);
                        self.relist(path, k, None);
                    }
                    let _g = self.store_lock.lock().unwrap();
                    self.library_forget(path);
                    moved.push(path.clone());
                }
                Err(e) => errors.push(format!("{path}: {e}")),
            }
        }
        self.changed(false);
        json!({"moved": moved, "errors": errors})
    }

    pub fn recycle(&self, path: &str) -> Result<bool, String> {
        let root = self.output_dir();
        let p = Path::new(path);
        if !is_within(p, &root) || crate::paths::real(p) == crate::paths::real(&root) {
            return Err("not in the library".into());
        }
        extras::recycle(p)?;
        self.lib_words.lock().unwrap().1 = None;
        self.log(format!("Moved to the Recycle Bin: {path}"));
        Ok(true)
    }

    pub fn ipod_drives(&self) -> Vec<String> {
        crate::ipod::find_rockbox().into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    fn drive(&self, drive: Option<&str>) -> Result<PathBuf, String> {
        let drives = crate::ipod::find_rockbox();
        let d = match drive.filter(|d| !d.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => drives.into_iter().next().ok_or("No Rockbox iPod found. Plug it in (disk mode) and try again.")?,
        };
        crate::ipod::validate_drive(&d, Some(&self.output_dir()))
    }

    /// Read play counts from the iPod (if plugged in) and rebuild the smart playlists.
    pub fn refresh_playlists(&self, drive: Option<&Path>) -> Result<(), String> {
        if let Some(d) = drive {
            match libtools::import_plays(&self.store, d) {
                Ok((n, 0, _)) => self.log(format!("iPod: read {n} new play(s). No Rockbox database was found that could be read, so no ratings (on the iPod: Settings > General Settings > Database > Initialize Now).")),
                Ok((n, known, rated)) => self.log(format!("iPod: read {n} new play(s). Its database has {known} song(s), {rated} with a rating.")),
                Err(e) => self.log(format!("Couldn't read play counts from the iPod: {e}")),
            }
        }
        if self.settings.bool("smart_playlists") {
            let counts = libtools::write_smart_playlists(self, &self.settings.list("smart_off"))?;
            self.log(format!("Smart playlists: {}", counts.iter().map(|(k, v)| format!("{k} ({v})")).collect::<Vec<_>>().join(", ")));
        }
        Ok(())
    }

    /// Every smart playlist that can be made now, its songs, and whether it's switched on.
    pub fn smart_preview(&self) -> Value {
        let lists = libtools::smart_playlists(self);
        let off = self.settings.list("smart_off");
        let root = self.output_dir();
        json!(lists
            .iter()
            .map(|(k, v)| json!({"name": k, "on": !off.contains(k), "count": v.len(),
                                 "songs": v.iter().take(300).map(|p| {
                                     let r = relpath(p, &root);
                                     let r = Path::new(&r).with_extension("").to_string_lossy().into_owned();
                                     r.replace(['\\', '/'], " / ")
                                 }).collect::<Vec<_>>()}))
            .collect::<Vec<_>>())
    }

    pub fn ipod_plan(&self, drive: Option<&str>) -> Result<Value, String> {
        let d = self.drive(drive)?;
        let _ = self.refresh_playlists(Some(&d));
        let root = self.output_dir();
        let mut p = crate::ipod::plan(&root, &root.join("Playlists"), &d)?;
        p["drive"] = json!(d);
        Ok(p)
    }

    pub fn ipod_sync(self: &Arc<Self>, drive: Option<&str>, playlists: Option<Vec<String>>, loose: bool, drop: Vec<String>) -> Result<Value, String> {
        let d = self.drive(drive)?;
        let name = format!("Syncing iPod {}", d.display());
        Ok(json!(self.run_tool(&name, move |e| {
            let started = Instant::now();
            {
                let mut t = e.tool.lock().unwrap();
                t.insert("started".into(), json!(crate::now()));
                t.insert("bytes".into(), json!(0));
                t.insert("bytes_total".into(), json!(0));
                t.insert("current".into(), json!(""));
            }
            let root = e.output_dir();
            let opts = crate::ipod::SyncOptions {
                delete_extra: e.settings.bool("ipod_delete_extra"),
                only_playlists: playlists,
                loose,
                drop_playlists: drop,
            };
            let prog = |k: &str, v: Value| e.tool_set(k, v);
            let (c, k, del) = crate::ipod::sync(&root, &root.join("Playlists"), &d, &|m| e.log(m), &prog, &|| e.tool_cancelled(), &opts)?;
            e.log(format!("iPod sync {} ({}): {c} copied, {k} already there{}", if e.tool_cancelled() { "stopped" } else { "done" }, d.display(), if del > 0 { format!(", {del} removed.") } else { ".".into() }));
            let bytes = e.tool.lock().unwrap().get("copied_bytes").cloned().unwrap_or(json!(0));
            Ok(json!({"copied": c, "kept": k, "deleted": del, "drive": d, "cancelled": e.tool_cancelled(),
                      "seconds": started.elapsed().as_secs(), "bytes": bytes}))
        })))
    }

    pub fn ipod_eject(&self, drive: Option<&str>) -> Value {
        {
            let t = self.tool.lock().unwrap();
            if t["running"] == json!(true) && t["name"].as_str().unwrap_or("").contains("iPod") {
                return json!({"ok": false, "msg": "Wait for the sync to finish (or cancel it) first."});
            }
        }
        match self.drive(drive) {
            Ok(d) => {
                let (ok, msg) = crate::ipod::eject(&d);
                self.log(&msg);
                json!({"ok": ok, "msg": msg})
            }
            Err(e) => json!({"ok": false, "msg": e}),
        }
    }

    /// Look for cut-off, silent and fake-high-bitrate songs.
    pub fn bad_files(self: &Arc<Self>) -> bool {
        self.run_tool("Checking songs", |e| {
            let root = e.output_dir();
            let files = extras::walk_audio(&root, &[".mp3", ".flac", ".m4a"], &[]);
            e.tool_set("total", json!(files.len()));
            let lib = e.library_snapshot();
            let mut bad = Vec::new();
            let mut checked = 0;
            for (n, p) in files.iter().enumerate() {
                if e.tool_cancelled() {
                    break;
                }
                e.tool_set("done", json!(n + 1));
                checked += 1;
                let expected = lib.get(&p.to_string_lossy().into_owned()).and_then(|r| r["duration"].as_f64()).unwrap_or(0.0);
                let probs = libtools::check_file(p, &e.settings.ffmpeg_cmd(), expected);
                if !probs.is_empty() {
                    bad.push(json!({"path": p, "rel": relpath(p, &root), "problems": probs, "quality": describe(p),
                                    "size": std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)}));
                }
            }
            e.log(format!("Bad file check: {} of {} song(s) have a problem.", bad.len(), files.len()));
            let _ = checked;
            Ok(json!({"bad": bad, "checked": files.len()}))
        })
    }

    /// Replace the given songs with fresh copies from Soulseek (same place in library and playlists).
    pub fn redownload(self: &Arc<Self>, paths: Vec<String>) -> usize {
        self.start_upgrade("repair", Some(paths), Some("Re-download bad songs"))
    }

    pub fn discover(self: &Arc<Self>) -> bool {
        self.run_tool("Finding new music", |e| libtools::discover(e))
    }

    pub fn discover_cached(&self) -> Value {
        self.store.kv_get("discover").unwrap_or_else(|| json!({"artists": []}))
    }

    pub fn download_songs(self: &Arc<Self>, name: &str, songs: &[Value]) -> u64 {
        let tracks = songs
            .iter()
            .enumerate()
            .map(|(n, x)| {
                let artist = x["artist"].as_str().unwrap_or("").to_owned();
                Track {
                    artist: artist.clone(),
                    title: x["title"].as_str().unwrap_or("").into(),
                    album: x["album"].as_str().unwrap_or("").into(),
                    duration: x["duration"].as_f64().unwrap_or(0.0),
                    number: n as u32 + 1,
                    artists: vec![artist],
                    ..Default::default()
                }
            })
            .collect();
        self.add_tracks(name, tracks)
    }

    fn auto_sync_loop(self: Arc<Self>) {
        loop {
            std::thread::sleep(Duration::from_secs(60));
            let s = &self.settings;
            let now = crate::now();
            // wishlist: songs that came from YouTube get another Soulseek try every few days
            let days = s.f64("wishlist_days");
            if s.f64("last_wishlist") == 0.0 {
                let _ = s.set("last_wishlist", json!(now)); // first run: start counting from today
            }
            if days > 0.0 && now - s.f64("last_wishlist") >= days * 86400.0 {
                let _ = s.set("last_wishlist", json!(now));
                let n = self.start_upgrade("mp3", None, Some("Wishlist: real copies of YouTube songs"));
                self.log(format!("Wishlist: trying Soulseek again for {n} song(s) that came from YouTube."));
            }
            // artist follow: new releases once a day
            if s.bool("follow_enabled") && now - s.f64("last_follow") >= 86400.0 {
                let _ = s.set("last_follow", json!(now));
                let names: Vec<String> = s.str("follow_artists").split(['\n', ',']).map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect();
                match libtools::new_releases(&self.store, &names) {
                    Ok(found) => {
                        for (url, label) in found {
                            self.log(format!("New release: {label}"));
                            self.add(&url);
                        }
                    }
                    Err(e) => self.log(format!("Background check failed: {e}")),
                }
            }
            let h = s.f64("auto_sync_hours");
            if h > 0.0 && crate::now() - s.f64("last_auto_sync") >= h * 3600.0 {
                let _ = s.set("last_auto_sync", json!(crate::now()));
                self.log(format!("Auto-sync (every {} h):", tags::fmt_g(h)));
                self.sync_all();
            }
        }
    }

    /// Search Soulseek for songs still waiting in line, so they can start the moment a slot
    /// frees up. At most 2 searches at a time and one new search every 3 s.
    fn presearch_loop(self: Arc<Self>) {
        let busy = Arc::new(AtomicU64::new(0));
        loop {
            std::thread::sleep(Duration::from_secs(3));
            let s = &self.settings;
            if busy.load(Ordering::Relaxed) >= 2 || !(s.bool("use_soulseek") && !s.str("slsk_username").is_empty() && self.slsk.connected()) {
                continue;
            }
            let ahead = s.i64("parallel_downloads").clamp(2, MAX_PARALLEL) as usize;
            let mut waiting = self.upcoming(Stage::Normal, ahead);
            waiting.retain(|i| i.job.set(|d| d.kind != "upgrade"));
            let Some(todo) = waiting.into_iter().find(|i| i.set(|d| matches!(d.pre, Pre::None))) else { continue };
            todo.set(|d| {
                d.pre = Pre::Claimed;
                d.message = "Searching Soulseek ahead...".into();
            });
            busy.fetch_add(1, Ordering::Relaxed);
            let e = self.clone();
            let b = busy.clone();
            std::thread::spawn(move || {
                match e.slsk.search(&todo.track()) {
                    Ok((q, res)) => todo.set(|d| {
                        if d.status == "Queued" {
                            d.message = if res.is_empty() { "Waiting...".into() } else { "Found on Soulseek, waiting for a slot".into() };
                            d.pre = Pre::Found(q, Arc::new(res), Instant::now());
                        }
                    }),
                    Err(_) => todo.set(|d| d.pre = Pre::None),
                }
                b.fetch_sub(1, Ordering::Relaxed);
            });
        }
    }

    /// The connection dropped: wait (up to 10 min) instead of failing every song at once. If the
    /// internet is actually fine (just a slow server), retry straight away.
    fn wait_for_internet(&self, it: &Item, cancelled: &dyn Fn() -> bool) -> bool {
        if online() {
            it.set(|d| d.message = "Retrying...".into());
            return true;
        }
        it.set(|d| {
            d.status = "Waiting".into();
            d.message = "No internet connection, waiting...".into();
        });
        if !self.net_warned.swap(true, Ordering::Relaxed) {
            self.log("Can't reach the internet. Songs will wait for it to come back.");
        }
        // counted in tries, so time asleep doesn't use it up
        for _ in 0..60 {
            if cancelled() {
                break;
            }
            if online() {
                self.net_warned.store(false, Ordering::Relaxed);
                return true;
            }
            std::thread::sleep(Duration::from_secs(10));
        }
        false
    }

    /// Soulseek dropped in the middle of a song: wait a little for it to come back.
    fn soulseek_back(&self, it: &Item, cancelled: &dyn Fn() -> bool) -> bool {
        for _ in 0..45 {
            if self.slsk.connected() {
                return true;
            }
            if cancelled() || self.slsk.gone() || self.closing.load(Ordering::Relaxed) {
                return false;
            }
            it.set(|d| {
                d.message = "Reconnecting to Soulseek...".into();
                d.speed = 0.0;
                d.eta = None;
            });
            self.slsk.connect(false, true);
            std::thread::sleep(Duration::from_secs(2));
        }
        self.slsk.connected()
    }

    /// Search Soulseek and try the best users in turn. Every file is checked before it's accepted:
    /// a broken, cut-off or wrong one is thrown away and the next user is tried. A fake 320 is
    /// also passed over; when nothing better turns up it's kept for a new download, but never
    /// replaces a song you have (`want`). Returns (local file, errors).
    fn from_soulseek(&self, it: &Arc<Item>, t: &Track, want: Option<&str>) -> (Option<PathBuf>, Vec<String>) {
        let s = &self.settings;
        let job = &it.job;
        let cancelled = || job.cancelled() || it.set(|d| d.cancelled);
        self.hold(it);
        let pre = it.set(|d| {
            d.status = "Searching".into();
            d.message = "Searching Soulseek...".into();
            d.source = "Soulseek".into();
            std::mem::take(&mut d.pre)
        });
        let mut searched = match pre {
            Pre::Found(q, r, when) if when.elapsed() < Duration::from_secs(600) => Ok((q, (*r).clone())),
            _ => self.slsk.search(t),
        };
        if searched.is_err() && self.soulseek_back(it, &cancelled) {
            searched = self.slsk.search(t);
        }
        let (mut q, mut results) = match searched {
            Ok(x) => x,
            Err(e) => {
                self.log(format!("Soulseek error for {}: {e}", t.label()));
                return (None, vec![format!("Soulseek: {e}")]);
            }
        };
        let pick = |results: &[SearchResult]| {
            let mut cands = crate::soulseek::rank(t, results, &s.str("quality_pref"), s.i64("slsk_min_mp3_kbps"));
            match want {
                Some("flac") => cands.retain(|c| c.ext == "flac"),
                Some("mp3") => cands.retain(|c| c.ext == "mp3" && kbps(&c.quality) >= 310),
                Some("repair") => cands.retain(|c| c.ext == "flac" || kbps(&c.quality) >= 250),
                _ => {}
            }
            cands
        };
        let mut cands = pick(&results);
        if let (true, false, Some(full)) = (cands.is_empty(), cancelled(), crate::soulseek::full_query(t)) {
            if let Ok((q2, more)) = self.slsk.search_for(full) {
                (q, results) = (q2, more);
                cands = pick(&results);
            }
        }
        let files: usize = results.iter().map(|r| r.files.len()).sum();
        self.log(format!(
            "Soulseek '{q}': {files} files, {} good matches{}",
            cands.len(),
            match want {
                Some("flac") => " in FLAC.",
                Some("mp3") => " as 320 kbps MP3.",
                _ => ".",
            }
        ));
        let max_users = s.i64("slsk_max_users").max(1) as usize;
        let mut tried: HashSet<String> = HashSet::new();
        let mut no_start = 0;
        let mut got = None;
        let mut fake: Option<(PathBuf, String)> = None;
        let (mut fakes, mut broken) = (0, 0);
        for c in &cands {
            self.hold(it);
            if cancelled() || tried.len() >= max_users {
                break;
            }
            if !tried.insert(c.user.clone()) {
                continue; // one attempt per user
            }
            let others_left = cands.iter().any(|x| !tried.contains(&x.user)) && tried.len() < max_users;
            let report = |u: Update| it.apply(u);
            let paused = || self.is_paused(it);
            let mut again = 2;
            let res = loop {
                it.set(|d| {
                    d.status = "Downloading".into();
                    d.quality = c.quality.clone();
                    d.size = c.size;
                });
                let r = self.slsk.download(&c.user, &c.path, c.size, &report, &cancelled, others_left, &paused);
                // the connection dropped (or the computer slept): not this user's fault
                if r.is_err() && again > 0 && !cancelled() && !self.slsk.connected() && self.soulseek_back(it, &cancelled) {
                    again -= 1;
                    continue;
                }
                break r;
            };
            let base = c.path.rsplit(['\\', '/']).next().unwrap_or(&c.path);
            match res {
                Ok(p) => {
                    it.set(|d| {
                        d.message = "Checking the file...".into();
                        d.speed = 0.0;
                        d.eta = None;
                    });
                    let problems = self.problems(&p, t);
                    if problems.is_empty() {
                        self.log(format!("Soulseek: got {base} from {}.", c.user));
                        got = Some(p);
                        break;
                    }
                    self.log(format!("Soulseek: {base} from {} isn't good: {}. Trying next.", c.user, problems.join("; ")));
                    if !problems.iter().all(|x| x.starts_with("fake ")) {
                        broken += 1;
                        let _ = std::fs::remove_file(&p);
                        continue;
                    }
                    fakes += 1;
                    if want.is_none() && fake.is_none() {
                        fake = Some((p, c.quality.clone()));
                    } else {
                        let _ = std::fs::remove_file(&p);
                    }
                    if want.is_none() && fakes >= 3 {
                        break; // probably an old recording with no high treble to find
                    }
                }
                Err(_) if cancelled() => break,
                Err(e) => {
                    self.log(format!("Soulseek: {} failed ({e}), trying next.", c.user));
                    if e.contains("didn't start") {
                        no_start += 1;
                        if no_start >= s.i64("slsk_max_queued") {
                            self.log(format!("Soulseek: {no_start} users kept {} queued, moving on.", t.label()));
                            break;
                        }
                    }
                }
            }
        }
        if let Some((p, q)) = fake {
            if got.is_some() || cancelled() {
                let _ = std::fs::remove_file(&p);
            } else {
                self.log(format!("Soulseek: no better copy of {} found, using the one that came.", t.label()));
                it.set(|d| d.quality = q);
                got = Some(p);
            }
        }
        let mut errors = Vec::new();
        if got.is_none() {
            let bad = broken + fakes;
            errors.push(if cands.is_empty() {
                "Soulseek: not found".into()
            } else if bad > 0 {
                format!("Soulseek: only bad copies found ({bad} thrown away)")
            } else {
                "Soulseek: no source worked".into()
            });
        }
        (got, errors)
    }

    /// What's wrong with a fresh download (empty = good): unreadable, cut off, silent, a fake
    /// bitrate, or clearly longer than the song.
    fn problems(&self, p: &Path, t: &Track) -> Vec<String> {
        let mut out = libtools::check_file(p, &self.settings.ffmpeg_cmd(), t.duration);
        if let (true, Some(len)) = (t.duration > 0.0, tags::duration(p)) {
            if len > t.duration * 1.15 + 15.0 {
                out.push(format!("another version ({len:.0} s instead of {:.0} s)", t.duration));
            }
        }
        out
    }

    /// Keeps the computer awake while songs are downloading, and gets going again after it slept.
    fn awake_loop(self: Arc<Self>) {
        let mut awake = crate::awake::Awake::default();
        let mut last = crate::now();
        while !self.closing.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(3));
            let now = crate::now();
            if now - last > 45.0 {
                self.log("The computer was asleep. Carrying on with the downloads.");
                self.slsk.woke();
                self.schedule();
            }
            last = now;
            let busy = self.running.lock().unwrap().iter().any(|(i, _)| !self.is_paused(i));
            awake.set(busy && self.settings.bool("keep_awake"));
        }
    }

    /// <library>/<Artist>/<Album or Singles>/<NN - >Title.ext. The album comes from the link, else
    /// from the downloaded file's own tags.
    fn library_path(&self, it: &Item, got: &Path, numbered: bool) -> PathBuf {
        let mut t = it.track();
        if t.album.is_empty() {
            if let Some(b) = tags::basic(got) {
                if !b.album.is_empty() {
                    t.album = b.album.clone();
                    it.set(|d| d.track.album = b.album);
                }
            }
        }
        let artist = t.artists.first().cloned().unwrap_or_else(|| {
            let a = t.artist.split(',').next().unwrap_or("").trim().to_owned();
            if a.is_empty() { "Unknown Artist".into() } else { a }
        });
        let name = if numbered && t.number > 0 { format!("{:02} - {}", t.number, safe(&t.title)) } else { safe(&t.title) };
        let ext = ext_lower(got);
        let album = if t.album.is_empty() { "Singles".to_owned() } else { t.album.clone() };
        let dir = self.output_dir().join(safe(&artist)).join(safe(&album));
        let mut path = dir.join(format!("{name}{ext}"));
        if path.exists() && same_song(got, &path) {
            return path; // the same song again: replace it, don't add "Title (2)"
        }
        let mut n = 2;
        while path.exists() {
            // a different song with the same name: keep both
            path = dir.join(format!("{name} ({n}){ext}"));
            n += 1;
        }
        path
    }

    // ------------------------------------------------------------------ already downloaded?
    /// A file already in the download folder that is this song (title words in the file name,
    /// artist in the file or folder name). None when the song is new.
    pub fn find_existing(&self, t: &Track) -> Option<PathBuf> {
        let tw = word_set(&core_title(&t.title));
        let aw = word_set(&t.first_artist());
        if tw.is_empty() {
            return None;
        }
        let mut cache = self.lib_words.lock().unwrap();
        if cache.1.is_none_or(|at| at.elapsed() > Duration::from_secs(30)) {
            let root = self.output_dir();
            let mut lib = Vec::new();
            for p in extras::walk_audio(&root, AUDIO_EXT, &[]) {
                let r = rel(&p, &root);
                lib.push((word_set(&stem(&p)), word_set(&r.to_string_lossy()), p));
            }
            *cache = (lib, Some(Instant::now()));
        }
        for (name_w, path_w, full) in &cache.0 {
            let extra: HashSet<&String> = name_w.iter().filter(|w| !tw.contains(*w) && !aw.contains(*w)).collect();
            if tw.is_subset(name_w)
                && (aw.is_empty() || !aw.is_disjoint(path_w))
                && extra.len() <= 4
                && !extra.iter().any(|w| BAD_WORDS.contains(&w.as_str()))
            {
                return Some(full.clone());
            }
        }
        None
    }

    pub fn shutdown(&self) {
        self.closing.store(true, Ordering::Relaxed);
        self.journal.flush(self, true);
        for j in self.jobs() {
            j.set(|d| d.cancelled = true);
        }
        self.slsk.disconnect();
        procs::kill_all();
    }
}

fn load_library(store: &Store, paths: &Paths) -> HashMap<String, Value> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT path, meta FROM library").unwrap();
    let rows: Vec<(String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect();
    rows.into_iter()
        .filter_map(|(p, m)| Some((paths.load_path(&p)?, serde_json::from_str(&m).ok()?)))
        .collect()
}

fn load_history(store: &Store, paths: &Paths) -> Vec<Value> {
    let conn = store.conn();
    let mut stmt = conn.prepare("SELECT entry FROM history ORDER BY pos").unwrap();
    let rows: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().flatten().collect();
    rows.into_iter()
        .filter_map(|e| serde_json::from_str::<Value>(&e).ok())
        .map(|mut v| {
            if let Some(p) = v["playlist"].as_str() {
                v["playlist"] = json!(paths.load_path(p).unwrap_or_default());
            }
            v
        })
        .collect()
}

pub fn relpath(p: &Path, root: &Path) -> String {
    let a = crate::paths::absolute(p);
    let b = crate::paths::absolute(root);
    if let Ok(r) = a.strip_prefix(&b) {
        return r.to_string_lossy().into_owned();
    }
    // walk up from root until it is a prefix, adding ".."
    let mut up = 0;
    let mut base = b.clone();
    while !a.starts_with(&base) {
        if !base.pop() {
            return a.to_string_lossy().into_owned();
        }
        up += 1;
    }
    let mut out = PathBuf::new();
    for _ in 0..up {
        out.push("..");
    }
    out.push(a.strip_prefix(&base).unwrap_or(&a));
    out.to_string_lossy().into_owned()
}

fn same_song(a: &Path, b: &Path) -> bool {
    match (tags::duration(a), tags::duration(b)) {
        (Some(x), Some(y)) => (x - y).abs() <= 3.0,
        _ => false,
    }
}

/// Reject previews and wrong videos: the file must be at least 80% of the song's length.
fn check_length(path: PathBuf, t: &Track) -> Result<PathBuf, String> {
    if t.duration > 0.0 {
        if let Some(got) = tags::duration(&path) {
            if got < 0.8 * t.duration {
                let _ = std::fs::remove_file(&path);
                return Err(format!("file is only {got:.0}s of {:.0}s (a preview?)", t.duration));
            }
        }
    }
    Ok(path)
}

/// Rename, or copy and delete when the target is on another drive.
pub fn move_file(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst).map_err(|e| format!("Couldn't move the file: {e}"))?;
    let _ = std::fs::remove_file(src);
    Ok(())
}

/// Put `src` in place of an existing `dst` without leaving a half-written file.
pub fn replace_file(src: &Path, dst: &Path) -> Result<(), String> {
    let mut tmp = dst.as_os_str().to_owned();
    tmp.push(".new");
    let tmp = PathBuf::from(tmp);
    move_file(src, &tmp)?;
    std::fs::rename(&tmp, dst).map_err(|e| format!("Couldn't replace {}: {e}", dst.display()))
}
