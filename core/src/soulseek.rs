//! A Soulseek client: log in, search, and download from other users. Plain threads and blocking
//! sockets; the engine calls `search` and `download` from its worker threads.
//!
//! One search makes hundreds of other users connect to us (or ask us to connect to them) to hand
//! over their results. A home router's connection table fills up and the rest of the PC loses the
//! internet, so search-result connections ('P') are capped and new ones are paced to a few per
//! second. File transfers ('F') are never limited.
use crate::log::Log;
use crate::progress::Update;
use crate::settings::Settings;
use crate::text::{norm, words, BAD_WORDS};
use crate::track::Track;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

const SERVER: &str = "server.slsknet.org:2242";
const VERSION: u32 = 160;
const MINOR_VERSION: u32 = 1;
/// seconds between searches: the server drops clients that search too fast
const SEARCH_GAP: f64 = 6.0;
/// a search-result connection that says nothing for this long is closed (a peer sends its results
/// right away), so the slots free up quickly
const P_IDLE: Duration = Duration::from_secs(8);
const MAX_MESSAGE: usize = 64 << 20;

// ---------------------------------------------------------------------------- wire format
struct Msg(Vec<u8>);

impl Msg {
    /// server and peer messages: length, u32 code, payload
    fn new(code: u32) -> Self {
        let mut v = vec![0u8; 4];
        v.extend_from_slice(&code.to_le_bytes());
        Msg(v)
    }
    /// peer init messages: length, u8 code, payload
    fn init(code: u8) -> Self {
        Msg(vec![0, 0, 0, 0, code])
    }
    fn u8(mut self, x: u8) -> Self {
        self.0.push(x);
        self
    }
    fn u32(mut self, x: u32) -> Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn str(mut self, s: &str) -> Self {
        self.0.extend_from_slice(&(s.len() as u32).to_le_bytes());
        self.0.extend_from_slice(s.as_bytes());
        self
    }
    fn bytes(mut self) -> Vec<u8> {
        let n = (self.0.len() - 4) as u32;
        self.0[..4].copy_from_slice(&n.to_le_bytes());
        self.0
    }
}

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8]) -> Self {
        Rd { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes(b.try_into().unwrap()))
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        let b = self.take(n)?;
        Some(match std::str::from_utf8(b) {
            Ok(s) => s.to_owned(),
            Err(_) => b.iter().map(|&c| c as char).collect(), // old clients send Latin-1
        })
    }
    fn rest(&self) -> &'a [u8] {
        &self.b[self.p.min(self.b.len())..]
    }
}

/// One framed message (without its length).
fn read_frame(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_MESSAGE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "message too big"));
    }
    let mut buf = vec![0u8; n];
    s.read_exact(&mut buf)?;
    Ok(buf)
}

fn ip(x: u32) -> Ipv4Addr {
    Ipv4Addr::from(x)
}

// ---------------------------------------------------------------------------- search results
#[derive(Clone, Debug, Default)]
pub struct SharedFile {
    pub name: String,
    pub size: u64,
    pub ext: String,
    /// 0 bitrate, 1 length (s), 2 VBR, 4 sample rate, 5 bit depth
    pub attrs: Vec<(u32, u32)>,
}

impl SharedFile {
    fn attr(&self, code: u32) -> Option<u32> {
        self.attrs.iter().find(|a| a.0 == code).map(|a| a.1).filter(|v| *v > 0)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchResult {
    pub user: String,
    pub files: Vec<SharedFile>,
    pub free_slot: bool,
    pub speed: u32,
    pub queue: u32,
}

fn parse_results(payload: &[u8]) -> Option<(u32, SearchResult)> {
    let mut data = Vec::new();
    flate2::read::ZlibDecoder::new(payload).take(32 << 20).read_to_end(&mut data).ok()?;
    let mut r = Rd::new(&data);
    let user = r.str()?;
    let token = r.u32()?;
    let n = r.u32()?.min(100_000);
    let mut files = Vec::new();
    for _ in 0..n {
        r.u8()?;
        let name = r.str()?;
        let size = r.u64()?;
        let ext = r.str()?;
        let na = r.u32()?.min(64);
        let mut attrs = Vec::new();
        for _ in 0..na {
            attrs.push((r.u32()?, r.u32()?));
        }
        files.push(SharedFile { name, size, ext, attrs });
    }
    let free_slot = r.u8().unwrap_or(0) != 0;
    let speed = r.u32().unwrap_or(0);
    let queue = r.u32().unwrap_or(0);
    Some((token, SearchResult { user, files, free_slot, speed, queue }))
}

pub fn search_query(t: &Track) -> String {
    let title = crate::text::bare_title(&t.title);
    let artist = t.first_artist();
    // Soulseek ignores very short words and punctuation; keep it simple
    let q: Vec<String> = norm(&format!("{artist} {title}")).split(' ').filter(|w| w.len() > 1).map(str::to_owned).collect();
    q.join(" ").chars().take(120).collect()
}

/// The search with its one-letter words kept ("t rex debora", "a ha take on me"), when that differs.
pub fn full_query(t: &Track) -> Option<String> {
    let q = norm(&format!("{} {}", t.first_artist(), crate::text::bare_title(&t.title)));
    let q: String = q.chars().take(120).collect();
    (q != search_query(t)).then_some(q)
}

#[derive(Clone, Debug)]
pub struct Cand {

    pub score: f64,
    pub user: String,
    pub path: String,
    pub ext: String,
    pub size: u64,
    pub quality: String,
}

/// The files that are this song, best first.
pub fn rank(t: &Track, results: &[SearchResult], pref: &str, min_mp3_kbps: i64) -> Vec<Cand> {
    let tw: HashSet<String> = words(&crate::text::bare_title(&t.title)).into_iter().collect();
    let aw: HashSet<String> = words(&t.first_artist()).into_iter().collect();
    let title_words: Vec<String> = norm(&t.title).split(' ').map(str::to_owned).collect();
    let mut cands = Vec::new();
    for r in results {
        for f in &r.files {
            let path = &f.name;
            let ext = if f.ext.is_empty() { path.rsplit('.').next().unwrap_or("") } else { f.ext.as_str() };
            let ext = ext.trim_start_matches('.').to_lowercase();
            if ext != "flac" && ext != "mp3" {
                continue;
            }
            let base = path.replace('\\', "/");
            let base = base.rsplit('/').next().unwrap_or("");
            let bw: HashSet<String> = words(base).into_iter().collect();
            let pw: HashSet<String> = words(path).into_iter().collect();
            if tw.is_empty() || !tw.is_subset(&bw) {
                continue;
            }
            if !aw.is_empty() && aw.is_disjoint(&pw) {
                continue;
            }
            if BAD_WORDS.iter().any(|b| bw.contains(*b) && !aw.contains(*b) && !title_words.iter().any(|w| w == b)) {
                continue;
            }
            let dur = f.attr(1).map(|d| d as f64);
            if let (true, Some(d)) = (t.duration > 0.0, dur) {
                if (d - t.duration).abs() > 5.0 {
                    continue;
                }
            }
            let bitrate = f.attr(0).map(|b| b as f64).or_else(|| dur.map(|d| f.size as f64 * 8.0 / 1000.0 / d)).unwrap_or(0.0);
            let mut score = 0.0;
            if ext == "flac" {
                if f.size > 250_000_000 || pref == "mp3_320_only" {
                    continue;
                }
                score += match pref {
                    "mp3_first" => 60.0,
                    "fastest" => 80.0,
                    "best_mp3" => 90.0,
                    _ => 100.0,
                };
            } else {
                if bitrate > 0.0 && bitrate < (min_mp3_kbps - 6) as f64 {
                    continue;
                }
                if pref == "flac_only" || (pref == "mp3_320_only" && bitrate < 310.0) {
                    continue;
                }
                score += if pref == "best_mp3" {
                    // real 320 MP3 > FLAC (made into 320 MP3) > lower MP3
                    if bitrate >= 310.0 { 100.0 } else { 70.0 }
                } else if bitrate >= 310.0 {
                    80.0
                } else {
                    65.0
                };
            }
            if dur.is_none() && t.duration > 0.0 {
                score -= 10.0;
            }
            score += if r.free_slot { 40.0 } else { 0.0 };
            score -= r.queue.min(50) as f64 * 0.8;
            score += (r.speed.max(1) as f64).log10().min(7.0) * 4.0;
            score -= bw.iter().filter(|w| !tw.contains(*w) && !aw.contains(*w)).count() as f64 * 0.5; // prefer tidy filenames
            let quality = if ext == "flac" {
                match (f.attr(5), f.attr(4)) {
                    (Some(depth), Some(rate)) => format!("FLAC {depth}-bit/{}kHz", crate::tags::fmt_g(rate as f64 / 1000.0)),
                    _ if bitrate > 0.0 => format!("FLAC ~{bitrate:.0}k"),
                    _ => "FLAC".into(),
                }
            } else if bitrate > 0.0 {
                format!("MP3 {bitrate:.0}k{}", if f.attr(2).is_some() { " VBR" } else { "" })
            } else {
                "MP3".into()
            };
            cands.push(Cand { score, user: r.user.clone(), path: path.clone(), ext, size: f.size, quality });
        }
    }
    cands.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    cands
}

// ---------------------------------------------------------------------------- transfers
#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// asked the user for the file, waiting for them to start sending
    Queued,
    /// they agreed, the file connection is on its way
    Starting,
    Downloading,
    Paused,
    Done,
    Failed(String),
}

struct Transfer {
    user: String,
    filename: String,
    local: PathBuf,
    state: Mutex<TState>,
    /// set to close the file connection (pause, cancel, failure)
    stop: AtomicBool,
}

struct TState {
    phase: Phase,
    bytes: u64,
    size: u64,
    place: u32,
}

impl Transfer {
    fn phase(&self) -> Phase {
        self.state.lock().unwrap().phase.clone()
    }
    fn set_phase(&self, p: Phase) {
        self.state.lock().unwrap().phase = p;
    }
}

// ---------------------------------------------------------------------------- session
/// One login. A new login makes a new session; the old one's threads notice and end.
struct Session {
    user: String,
    /// the server holds back searches for the first seconds after a login
    since: Instant,
    alive: AtomicBool,
    server: Mutex<TcpStream>,
    token: AtomicU32,
    searches: Mutex<HashMap<u32, Vec<SearchResult>>>,
    /// open 'P' connections by user, for sending
    peers: Mutex<HashMap<String, (u64, Arc<Mutex<TcpStream>>)>>,
    /// every open socket, so stopping closes them all
    sockets: Mutex<HashMap<u64, TcpStream>>,
    next_id: AtomicU64,
    addr_waits: Mutex<HashMap<String, Vec<Sender<Option<SocketAddrV4>>>>>,
    pierce_waits: Mutex<HashMap<u32, Sender<Option<TcpStream>>>>,
    downloads: Mutex<HashMap<(String, String), Arc<Transfer>>>,
    by_token: Mutex<HashMap<(String, u32), Arc<Transfer>>>,
    p_open: AtomicUsize,
    /// shared files: virtual name (lower case) -> (virtual name, file, size)
    shares: Mutex<HashMap<String, (String, PathBuf, u64)>>,
    uploads: Mutex<Uploads>,
    transfer_waits: Mutex<HashMap<u32, Sender<bool>>>,
    owner: Weak<Soulseek>,
}

struct Pacer {
    tokens: f64,
    at: Instant,
}

struct Bucket {
    allowance: f64,
    at: Instant,
}

struct State {
    status: String,
    next_try: f64,
    down_since: f64,
    backoff: f64,
}

pub struct Soulseek {
    s: Arc<Settings>,
    log: Arc<Log>,
    state: Mutex<State>,
    connecting: Mutex<()>,
    session: Mutex<Option<Arc<Session>>>,
    last_search: Mutex<f64>,
    pacer: Mutex<Pacer>,
    max_p: AtomicUsize,
    per_second: Mutex<f64>,
    download_cap: Mutex<Bucket>,
    me: Weak<Soulseek>,
}

fn now() -> f64 {
    crate::now()
}

fn clock(t: f64) -> String {
    chrono::DateTime::from_timestamp(t as i64, 0).map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default()
}

/// First free port from `start` (the configured one is often taken by another Soulseek app).
fn free_port(start: u16) -> u16 {
    for p in start..start.saturating_add(40) {
        if TcpListener::bind(("0.0.0.0", p)).is_ok() {
            return p;
        }
    }
    start
}

impl Soulseek {
    pub fn new(settings: Arc<Settings>, log: Arc<Log>) -> Arc<Self> {
        Arc::new_cyclic(|me| Soulseek {
            s: settings,
            log,
            state: Mutex::new(State { status: "Not connected".into(), next_try: 0.0, down_since: 0.0, backoff: 0.0 }),
            connecting: Mutex::new(()),
            session: Mutex::new(None),
            last_search: Mutex::new(0.0),
            pacer: Mutex::new(Pacer { tokens: 4.0, at: Instant::now() }),
            max_p: AtomicUsize::new(60),
            per_second: Mutex::new(4.0),
            download_cap: Mutex::new(Bucket { allowance: 0.0, at: Instant::now() }),
            me: me.clone(),
        })
    }

    pub fn status(&self) -> String {
        self.state.lock().unwrap().status.clone()
    }

    fn set_status(&self, s: impl Into<String>) {
        self.state.lock().unwrap().status = s.into();
    }

    pub fn connected(&self) -> bool {
        self.status() == "Connected"
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.session.lock().unwrap().clone().filter(|s| s.alive.load(Ordering::Relaxed))
    }

    /// force: the Connect button (ignores the retry pause). wait=false: download workers don't
    /// queue up behind a login that's already in progress, they just carry on without Soulseek.
    pub fn connect(&self, force: bool, wait: bool) -> bool {
        if !force && now() < self.state.lock().unwrap().next_try {
            return self.connected();
        }
        let _g = if wait {
            self.connecting.lock().unwrap()
        } else {
            match self.connecting.try_lock() {
                Ok(g) => g,
                Err(_) => return self.connected(),
            }
        };
        if self.connected() && self.session().is_some() {
            return true;
        }
        self.stop_session();
        let user = self.s.str("slsk_username");
        let pw = self.s.str("slsk_password");
        if user.is_empty() || pw.is_empty() {
            self.set_status(if self.s.secret_locked("slsk_password") { "Password unavailable. Retry Connect in Settings" } else { "No account set" });
            return false;
        }
        self.apply_upload_limits();
        let was_down = self.status().starts_with("Reconnecting");
        self.set_status("Connecting...");
        match self.login(&user, &pw) {
            Ok(()) => {
                let mut st = self.state.lock().unwrap();
                st.status = "Connected".into();
                st.backoff = 0.0;
                let down = st.down_since;
                st.down_since = 0.0;
                drop(st);
                if was_down && down > 0.0 {
                    self.log.log(format!("Soulseek: reconnected after {:.0} s.", now() - down));
                } else {
                    self.log.log(format!("Soulseek: logged in as {user}."));
                }
                true
            }
            Err(e) => {
                self.stop_session();
                // The server drops logins that come too often: wait longer each time (1, 2, 4... 10 min)
                let mut st = self.state.lock().unwrap();
                st.backoff = (st.backoff * 2.0).clamp(60.0, 600.0);
                st.next_try = now() + st.backoff;
                if st.down_since == 0.0 {
                    st.down_since = now();
                }
                st.status = format!("Login failed ({e}), retrying at {}", clock(st.next_try));
                let msg = format!("Soulseek: {} Trying again in {:.0} min; songs use YouTube meanwhile.", st.status, st.backoff / 60.0);
                drop(st);
                self.log.log(msg);
                false
            }
        }
    }

    fn login(&self, user: &str, pw: &str) -> Result<(), String> {
        let want = self.s.i64("slsk_listen_port").clamp(1024, 65000) as u16;
        let port = free_port(want);
        if port != want {
            self.log.log(format!("Soulseek: port {want} is busy, using {port} instead."));
        }
        let listener = TcpListener::bind(("0.0.0.0", port)).map_err(|e| format!("can't listen on port {port}: {e}"))?;
        let addr = std::net::ToSocketAddrs::to_socket_addrs(SERVER).map_err(|_| "no internet".to_string())?.next().ok_or("no internet")?;
        let mut server = TcpStream::connect_timeout(&addr, Duration::from_secs(20)).map_err(|e| format!("can't reach the server: {e}"))?;
        let _ = server.set_nodelay(true);
        use md5::Digest;
        let hash: String = md5::Md5::digest(format!("{user}{pw}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let login = Msg::new(1).str(user).str(pw).u32(VERSION).str(&hash).u32(MINOR_VERSION).bytes();
        server.write_all(&login).map_err(|e| e.to_string())?;
        server.set_read_timeout(Some(Duration::from_secs(30))).ok();
        // the reply to Login comes first
        loop {
            let frame = read_frame(&mut server).map_err(|_| "no reply from the server".to_string())?;
            let mut r = Rd::new(&frame);
            if r.u32() != Some(1) {
                continue;
            }
            if r.u8() != Some(1) {
                let reason = r.str().unwrap_or_default();
                return Err(match reason.as_str() {
                    "INVALIDPASS" => "wrong password".into(),
                    "INVALIDUSERNAME" => "that user name isn't allowed".into(),
                    "SVRFULL" => "the server is full".into(),
                    "" => "refused".into(),
                    other => other.to_lowercase(),
                });
            }
            break;
        }
        server.set_read_timeout(None).ok();
        let shared = 0u32;
        for m in [
            Msg::new(2).u32(port as u32).bytes(),            // SetWaitPort
            Msg::new(35).u32(shared).u32(shared).bytes(),    // SharedFoldersFiles
            Msg::new(71).u8(1).bytes(),                      // HaveNoParent: we don't relay searches
            Msg::new(100).u8(0).bytes(),                     // AcceptChildren: no
            Msg::new(28).u32(2).bytes(),                     // SetStatus: online
        ] {
            server.write_all(&m).map_err(|e| e.to_string())?;
        }
        let reader = server.try_clone().map_err(|e| e.to_string())?;
        let sess = Arc::new(Session {
            user: user.to_owned(),
            since: Instant::now(),
            alive: AtomicBool::new(true),
            server: Mutex::new(server),
            token: AtomicU32::new(rand::random::<u32>() & 0x7fff_ffff),
            searches: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            sockets: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            addr_waits: Mutex::new(HashMap::new()),
            pierce_waits: Mutex::new(HashMap::new()),
            downloads: Mutex::new(HashMap::new()),
            by_token: Mutex::new(HashMap::new()),
            p_open: AtomicUsize::new(0),
            shares: Mutex::new(HashMap::new()),
            uploads: Mutex::new(Uploads::default()),
            transfer_waits: Mutex::new(HashMap::new()),
            owner: self.me.clone(),
        });
        *self.session.lock().unwrap() = Some(sess.clone());
        {
            let s = sess.clone();
            std::thread::Builder::new().name("slsk-server".into()).spawn(move || s.server_loop(reader)).map_err(|e| e.to_string())?;
        }
        {
            let s = sess.clone();
            listener.set_nonblocking(true).ok();
            std::thread::Builder::new().name("slsk-listen".into()).spawn(move || s.listen_loop(listener)).map_err(|e| e.to_string())?;
        }
        {
            let s = sess.clone();
            std::thread::Builder::new()
                .name("slsk-ping".into())
                .spawn(move || {
                    let mut n = 0u64;
                    while s.alive.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_secs(1));
                        n += 1;
                        if n % 120 == 0 {
                            s.send_server(Msg::new(32).bytes()); // ServerPing keeps the login alive
                        }
                    }
                })
                .ok();
        }
        if self.s.bool("slsk_share_downloads") {
            let s = sess.clone();
            let root = self.s.output_dir();
            std::thread::spawn(move || s.scan_shares(&root));
        }
        let log = self.log.clone();
        std::thread::spawn(move || {
            if let Err(e) = crate::upnp::map_port(port) {
                log.debug(format!("UPnP: {e}"));
            }
        });
        Ok(())
    }

    fn stop_session(&self) {
        if let Some(s) = self.session.lock().unwrap().take() {
            s.stop();
        }
    }

    /// The server dropped us (or kicked us): stop this session and let the watchdog log back in.
    fn lost(&self, sess: &Session, kicked: bool) {
        let mine = self.session.lock().unwrap().as_ref().is_some_and(|s| std::ptr::eq(Arc::as_ptr(s), sess));
        sess.stop();
        if !mine {
            return;
        }
        let mut st = self.state.lock().unwrap();
        if kicked {
            st.status = "Kicked (logged in elsewhere, e.g. Nicotine+?)".into();
            drop(st);
            self.log.log("Soulseek: the server logged us out. Is Nicotine+ or SoulseekQt running with the same account?");
        } else if st.status == "Connected" {
            st.status = "Reconnecting (connection to the server dropped)...".into();
            st.down_since = now();
            drop(st);
            self.log.log("Soulseek: lost the connection to the server, reconnecting...");
            if let Some(me) = self.me.upgrade() {
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(5));
                    if me.status().starts_with("Reconnecting") {
                        me.connect(false, false);
                    }
                });
            }
        }
    }

    /// Someone else logged in with this account, or it was switched off: waiting won't help.
    pub fn gone(&self) -> bool {
        let st = self.status();
        st.starts_with("Kicked") || st == "Not connected" || st == "No account set" || st.starts_with("Password")
    }

    /// The computer just woke up: the old connection is dead even if it doesn't know it yet.
    pub fn woke(&self) {
        {
            let mut st = self.state.lock().unwrap();
            st.next_try = 0.0;
            st.backoff = 0.0;
        }
        if let Some(sess) = self.session() {
            self.lost(&sess, false);
        }
    }

    /// Background: log back in once a retry is due, so Soulseek comes back even when no song is
    /// asking for it, and warn when it has been down a long time.
    pub fn watchdog(&self) {
        let mut warned = false;
        loop {
            std::thread::sleep(Duration::from_secs(15));
            let st = self.status();
            if !(self.s.bool("use_soulseek") && !self.s.str("slsk_username").is_empty())
                || self.s.secret_locked("slsk_password")
                || st == "Not connected"
                || st == "No account set"
                || st.starts_with("Kicked")
            {
                continue;
            }
            if self.connected() {
                warned = false;
                continue;
            }
            let down = self.state.lock().unwrap().down_since;
            if !warned && down > 0.0 && now() - down > 900.0 {
                warned = true;
                self.log.log("Soulseek has been down for 15 minutes. Songs are coming from YouTube meanwhile. Check the internet connection, or that Nicotine+ isn't using the same account.");
            }
            self.connect(false, false);
        }
    }

    pub fn disconnect(&self) {
        let _g = self.connecting.lock().unwrap();
        self.stop_session();
        self.set_status("Not connected");
    }

    /// Apply the connection limits and the download speed cap (also while connected).
    pub fn apply_upload_limits(&self) {
        self.max_p.store(self.s.i64("slsk_max_connections").max(30) as usize, Ordering::Relaxed);
        *self.per_second.lock().unwrap() = self.s.f64("slsk_new_per_second").max(0.5);
    }

    /// Wait for a token to open a new connection; false if none came before the deadline.
    fn pace(&self, deadline: Instant) -> bool {
        loop {
            let rate = *self.per_second.lock().unwrap();
            {
                let mut p = self.pacer.lock().unwrap();
                let t = Instant::now();
                p.tokens = (p.tokens + t.duration_since(p.at).as_secs_f64() * rate).min(rate * 2.0);
                p.at = t;
                if p.tokens >= 1.0 {
                    p.tokens -= 1.0;
                    return true;
                }
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_secs_f64(1.0 / rate));
        }
    }

    /// Hold a download back to the speed cap (shared by all downloads).
    fn throttle(&self, n: usize) {
        let kbps = self.s.f64("max_download_kbps");
        if kbps <= 0.0 {
            return;
        }
        let rate = kbps * 1024.0;
        let wait = {
            let mut b = self.download_cap.lock().unwrap();
            let t = Instant::now();
            b.allowance = (b.allowance + t.duration_since(b.at).as_secs_f64() * rate).min(rate);
            b.at = t;
            b.allowance -= n as f64;
            if b.allowance < 0.0 { -b.allowance / rate } else { 0.0 }
        };
        if wait > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(wait.min(5.0)));
        }
    }

    // ------------------------------------------------------------------------ search
    pub fn search(&self, t: &Track) -> Result<(String, Vec<SearchResult>), String> {
        self.search_for(search_query(t))
    }

    pub fn search_for(&self, q: String) -> Result<(String, Vec<SearchResult>), String> {
        let seconds = self.s.f64("slsk_search_seconds").clamp(3.0, 60.0);
        {
            // one search start every SEARCH_GAP s, across all songs
            let mut last = self.last_search.lock().unwrap();
            let wait = *last + SEARCH_GAP - now();
            if wait > 0.0 {
                std::thread::sleep(Duration::from_secs_f64(wait));
            }
            *last = now();
        }
        let sess = self.session().ok_or("not connected")?;
        // a search sent in the first seconds after logging in is answered too late
        let settle = Duration::from_secs(12).saturating_sub(sess.since.elapsed());
        std::thread::sleep(settle);
        let token = sess.new_token();
        sess.searches.lock().unwrap().insert(token, Vec::new());
        sess.send_server(Msg::new(26).u32(token).str(&q).bytes());
        let end = Instant::now() + Duration::from_secs_f64(seconds);
        while Instant::now() < end && sess.alive.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(200));
        }
        let results = sess.searches.lock().unwrap().remove(&token).unwrap_or_default();
        if !sess.alive.load(Ordering::Relaxed) && results.is_empty() {
            return Err("disconnected during the search".into());
        }
        Ok((q, results))
    }

    // ------------------------------------------------------------------------ download
    /// Blocking. Returns the downloaded file (in a temporary folder), or why it failed.
    #[allow(clippy::too_many_arguments)]
    pub fn download(
        &self,
        user: &str,
        path: &str,
        filesize: u64,
        progress: &(dyn Fn(Update) + Sync),
        cancelled: &(dyn Fn() -> bool + Sync),
        may_switch: bool,
        paused: &(dyn Fn() -> bool + Sync),
    ) -> Result<PathBuf, String> {
        let sess = self.session().ok_or("not connected")?;
        // half-finished files stay outside the library so music players never see them
        let dir = std::env::temp_dir().join("md98_incomplete");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let base = crate::text::safe(path.rsplit(['\\', '/']).next().unwrap_or("song"));
        let local = dir.join(format!("{:08x}-{base}", rand::random::<u32>()));
        let t = Arc::new(Transfer {
            user: user.to_owned(),
            filename: path.to_owned(),
            local: local.clone(),
            state: Mutex::new(TState { phase: Phase::Queued, bytes: 0, size: filesize, place: 0 }),
            stop: AtomicBool::new(false),
        });
        let key = (user.to_owned(), path.to_owned());
        sess.downloads.lock().unwrap().insert(key.clone(), t.clone());
        let result = self.watch(&sess, &t, filesize, progress, cancelled, may_switch, paused);
        sess.downloads.lock().unwrap().remove(&key);
        sess.by_token.lock().unwrap().retain(|_, v| !Arc::ptr_eq(v, &t));
        t.stop.store(true, Ordering::Relaxed);
        if result.is_err() {
            std::thread::sleep(Duration::from_millis(300)); // let the file connection close
            let _ = std::fs::remove_file(&local);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn watch(
        &self,
        sess: &Arc<Session>,
        t: &Arc<Transfer>,
        filesize: u64,
        progress: &(dyn Fn(Update) + Sync),
        cancelled: &(dyn Fn() -> bool + Sync),
        may_switch: bool,
        paused: &(dyn Fn() -> bool + Sync),
    ) -> Result<PathBuf, String> {
        let queue = |s: &Arc<Session>| {
            let s2 = s.clone();
            let (user, file) = (t.user.clone(), t.filename.clone());
            std::thread::spawn(move || s2.send_peer(&user, Msg::new(43).str(&file).bytes(), true));
        };
        if !paused() {
            queue(sess);
        }
        let stall = self.s.f64("slsk_stall_seconds").max(10.0);
        let start_limit = self.s.f64("slsk_start_seconds").max(5.0);
        let min_speed = self.s.f64("slsk_min_speed_kbps") * 1024.0;
        let mut began = Instant::now();
        let mut last_bytes = 0u64;
        let mut last_change = Instant::now();
        let mut samples: Vec<(Instant, u64)> = Vec::new();
        let mut dl_start: Option<(Instant, u64)> = None;
        let mut asked_place = false;
        let mut tick = now();
        loop {
            // the computer was asleep: that time doesn't count as waiting or stalling
            if now() - tick > 15.0 {
                began = Instant::now();
                last_change = began;
                dl_start = None;
                samples.clear();
            }
            tick = now();
            if cancelled() {
                return Err("cancelled".into());
            }
            if !sess.alive.load(Ordering::Relaxed) {
                return Err("disconnected from Soulseek".into());
            }
            let (phase, b, size, place) = {
                let st = t.state.lock().unwrap();
                (st.phase.clone(), st.bytes, if st.size > 0 { st.size } else { filesize.max(1) }, st.place)
            };
            if paused() {
                if matches!(phase, Phase::Downloading | Phase::Starting) {
                    t.stop.store(true, Ordering::Relaxed);
                }
                if phase != Phase::Done {
                    t.set_phase(Phase::Paused);
                }
                progress(Update::new(Some(if b > 0 { b as f64 / size as f64 } else { 0.0 }), "Paused").idle());
                began = Instant::now(); // pausing doesn't count as stalling
                last_change = began;
                dl_start = None;
                samples.clear();
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            if phase == Phase::Paused {
                // ask again; the file continues where it stopped
                t.stop.store(false, Ordering::Relaxed);
                t.set_phase(Phase::Queued);
                queue(sess);
                continue;
            }
            let now_t = Instant::now();
            if b != last_bytes {
                last_bytes = b;
                last_change = now_t;
            }
            match &phase {
                Phase::Done => return Ok(t.local.clone()),
                Phase::Failed(why) => return Err(why.clone()),
                Phase::Downloading => {
                    let start = *dl_start.get_or_insert((now_t, b));
                    let avg_t = now_t.duration_since(start.0).as_secs_f64();
                    let avg = if avg_t > 0.0 { (b - start.1.min(b)) as f64 / avg_t } else { 0.0 };
                    if may_switch && min_speed > 0.0 && avg_t > 20.0 && avg < min_speed && (size.saturating_sub(b)) as f64 / avg.max(1.0) > 120.0 {
                        return Err(format!("too slow ({:.0} KB/s), trying someone faster", avg / 1024.0));
                    }
                    samples.push((now_t, b));
                    samples.retain(|x| now_t.duration_since(x.0).as_secs_f64() <= 3.0);
                    let dt = samples.last().unwrap().0.duration_since(samples[0].0).as_secs_f64();
                    let speed = if dt > 0.4 { (samples.last().unwrap().1 - samples[0].1) as f64 / dt } else { 0.0 };
                    let eta = if speed > 0.0 { Some((size.saturating_sub(b)) as f64 / speed) } else { None };
                    let frac = b as f64 / size as f64;
                    progress(Update::new(Some(frac), format!("Soulseek {:.0}% from {}", frac * 100.0, t.user)).size(size).speed(speed).eta(eta));
                }
                _ => {
                    if !asked_place && now_t.duration_since(began) > Duration::from_secs(4) {
                        asked_place = true;
                        let s2 = sess.clone();
                        let (user, file) = (t.user.clone(), t.filename.clone());
                        std::thread::spawn(move || s2.send_peer(&user, Msg::new(51).str(&file).bytes(), false));
                    }
                    let q = if place > 0 { format!(" (queue #{place})") } else { String::new() };
                    progress(Update::new(Some(0.0), format!("Soulseek: waiting on {}{q}", t.user)).size(size).idle());
                }
            }
            if b == 0 && phase != Phase::Downloading && now_t.duration_since(began).as_secs_f64() > start_limit {
                // Many users queue or ignore people who share nothing: don't wait, try someone else
                return Err(format!("didn't start within {start_limit:.0}s (queued or refused)"));
            }
            if b > 0 && now_t.duration_since(last_change).as_secs_f64() > stall {
                return Err("stalled".into());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

impl Session {
    fn new_token(&self) -> u32 {
        self.token.fetch_add(1, Ordering::Relaxed)
    }

    fn live(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    fn owner(&self) -> Option<Arc<Soulseek>> {
        self.owner.upgrade()
    }

    fn log(&self, m: impl AsRef<str>) {
        if let Some(o) = self.owner() {
            o.log.debug(m);
        }
    }

    fn stop(&self) {
        if !self.alive.swap(false, Ordering::Relaxed) {
            return;
        }
        let _ = self.server.lock().unwrap().shutdown(Shutdown::Both);
        for (_, s) in self.sockets.lock().unwrap().drain() {
            let _ = s.shutdown(Shutdown::Both);
        }
        for (_, t) in self.downloads.lock().unwrap().iter() {
            t.stop.store(true, Ordering::Relaxed);
        }
        self.pierce_waits.lock().unwrap().clear();
        self.addr_waits.lock().unwrap().clear();
    }

    fn send_server(&self, bytes: Vec<u8>) {
        let mut s = self.server.lock().unwrap();
        let _ = s.write_all(&bytes);
    }

    /// Track a socket so stopping the session closes it. Returns its id.
    fn track(&self, s: &TcpStream) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if let Ok(c) = s.try_clone() {
            self.sockets.lock().unwrap().insert(id, c);
        }
        id
    }

    fn untrack(&self, id: u64) {
        self.sockets.lock().unwrap().remove(&id);
    }

    // ------------------------------------------------------------------------ server messages
    fn server_loop(self: Arc<Self>, mut reader: TcpStream) {
        let mut kicked = false;
        while self.live() {
            let Ok(frame) = read_frame(&mut reader) else { break };
            let mut r = Rd::new(&frame);
            let Some(code) = r.u32() else { continue };
            if std::env::var_os("MD98_SLSK_DEBUG").is_some() { self.log(format!("server msg {code} ({} bytes){}", frame.len(), if code == 18 { format!(" {:02x?}", &frame[..frame.len().min(64)]) } else { String::new() })); }
            match code {
                3 => {
                    // GetPeerAddress
                    let (Some(user), Some(a), Some(port)) = (r.str(), r.u32(), r.u32()) else { continue };
                    let addr = (a != 0 && port != 0).then(|| SocketAddrV4::new(ip(a), port as u16));
                    for w in self.addr_waits.lock().unwrap().remove(&user).unwrap_or_default() {
                        let _ = w.send(addr);
                    }
                }
                18 => {
                    // ConnectToPeer: someone can't reach us, so we connect to them
                    let (Some(user), Some(typ), Some(a), Some(port), Some(token)) = (r.str(), r.str(), r.u32(), r.u32(), r.u32()) else { continue };
                    let addr = SocketAddrV4::new(ip(a), port as u16);
                    let s = self.clone();
                    std::thread::spawn(move || s.answer_connect(user, typ, addr, token));
                }
                22 => {
                    // a private message: acknowledge it, or the server sends it again at every login
                    if let Some(id) = r.u32() {
                        self.send_server(Msg::new(23).u32(id).bytes());
                    }
                }
                41 => {
                    kicked = true;
                    break;
                }
                1001 => {
                    // CantConnectToPeer
                    if let Some(token) = r.u32() {
                        if let Some(w) = self.pierce_waits.lock().unwrap().remove(&token) {
                            let _ = w.send(None);
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(o) = self.owner() {
            if self.live() || kicked {
                o.lost(&self, kicked);
            }
        }
    }

    fn peer_address(&self, user: &str) -> Option<SocketAddrV4> {
        let (tx, rx) = channel();
        self.addr_waits.lock().unwrap().entry(user.to_owned()).or_default().push(tx);
        self.send_server(Msg::new(3).str(user).bytes());
        rx.recv_timeout(Duration::from_secs(10)).ok().flatten()
    }

    /// Answer a ConnectToPeer: connect to them and say which request it's for.
    fn answer_connect(self: Arc<Self>, user: String, typ: String, addr: SocketAddrV4, token: u32) {
        let Some(o) = self.owner() else { return };
        match typ.as_str() {
            "F" => {}
            "P" => {
                // wait for a free slot and a token instead of opening hundreds at once; give up
                // after 12 s, by then the search is over anyway
                let end = Instant::now() + Duration::from_secs(12);
                let wanted = self.downloads.lock().unwrap().keys().any(|k| k.0 == user);
                while !wanted && self.p_open.load(Ordering::Relaxed) >= o.max_p.load(Ordering::Relaxed) {
                    if Instant::now() > end {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                if !wanted && !o.pace(end) {
                    return;
                }
            }
            _ => return, // the search relay network: we don't take part
        }
        if std::env::var_os("MD98_SLSK_DEBUG").is_some() { self.log(format!("connect to {user} {typ} {addr}")); }
        let Ok(mut s) = TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_secs(8)) else {
            self.send_server(Msg::new(1001).u32(token).str(&user).bytes());
            return;
        };
        if s.write_all(&Msg::init(0).u32(token).bytes()).is_err() {
            return;
        }
        match typ.as_str() {
            "F" => self.file_conn(s),
            _ => self.peer_conn(user, s, false),
        }
    }

    fn listen_loop(self: Arc<Self>, listener: TcpListener) {
        while self.live() {
            match listener.accept() {
                Ok((s, _)) => {
                    let Some(o) = self.owner() else { break };
                    if self.sockets.lock().unwrap().len() >= o.max_p.load(Ordering::Relaxed) * 2 + 20 {
                        continue; // full: drop it
                    }
                    let _ = s.set_nonblocking(false);
                    let me = self.clone();
                    std::thread::spawn(move || me.incoming(s));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(100)),
                Err(_) => std::thread::sleep(Duration::from_millis(500)),
            }
        }
    }

    /// Someone connected to us: the first message says who and what for.
    fn incoming(self: Arc<Self>, mut s: TcpStream) {
        if std::env::var_os("MD98_SLSK_DEBUG").is_some() { self.log(format!("incoming {:?}", s.peer_addr())); }
        s.set_read_timeout(Some(Duration::from_secs(10))).ok();
        let Ok(frame) = read_frame(&mut s) else { return };
        let mut r = Rd::new(&frame);
        match r.u8() {
            Some(0) => {
                // PierceFirewall: the answer to our own ConnectToPeer
                let Some(token) = r.u32() else { return };
                if let Some(w) = self.pierce_waits.lock().unwrap().remove(&token) {
                    let _ = w.send(Some(s));
                }
            }
            Some(1) => {
                // PeerInit
                let (Some(user), Some(typ)) = (r.str(), r.str()) else { return };
                match typ.as_str() {
                    "P" => self.peer_conn(user, s, false),
                    "F" => self.file_conn(s),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// A 'P' connection to `user`, reusing an open one, else direct and then through the server.
    fn connect_peer(self: &Arc<Self>, user: &str) -> Option<Arc<Mutex<TcpStream>>> {
        if let Some((_, w)) = self.peers.lock().unwrap().get(user) {
            return Some(w.clone());
        }
        let token = self.new_token();
        let mut stream = None;
        if let Some(addr) = self.peer_address(user) {
            if let Ok(mut s) = TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_secs(6)) {
                if s.write_all(&Msg::init(1).str(&self.user).str("P").u32(token).bytes()).is_ok() {
                    stream = Some(s);
                }
            }
        }
        if stream.is_none() {
            // ask the server to tell them to connect to us
            let (tx, rx) = channel();
            self.pierce_waits.lock().unwrap().insert(token, tx);
            self.send_server(Msg::new(18).u32(token).str(user).str("P").bytes());
            stream = rx.recv_timeout(Duration::from_secs(20)).ok().flatten();
            self.pierce_waits.lock().unwrap().remove(&token);
        }
        let s = stream?;
        let writer = Arc::new(Mutex::new(s.try_clone().ok()?));
        let me = self.clone();
        let u = user.to_owned();
        let w2 = writer.clone();
        std::thread::spawn(move || me.peer_loop(u, s, w2, true));
        Some(writer)
    }

    /// Send a message to a user, connecting first if needed. `retry`: once more on a fresh
    /// connection if the open one turned out dead.
    fn send_peer(self: &Arc<Self>, user: &str, bytes: Vec<u8>, retry: bool) {
        for _ in 0..if retry { 2 } else { 1 } {
            let Some(w) = self.connect_peer(user) else { break };
            let ok = w.lock().unwrap().write_all(&bytes).is_ok();
            if ok {
                return;
            }
            self.peers.lock().unwrap().remove(user);
        }
        if retry {
            // can't reach them: the download fails at the start time limit
            self.log(format!("Soulseek: couldn't reach {user}."));
        }
    }

    fn peer_conn(self: Arc<Self>, user: String, s: TcpStream, ours: bool) {
        let Ok(w) = s.try_clone() else { return };
        self.peer_loop(user, s, Arc::new(Mutex::new(w)), ours);
    }

    fn peer_loop(self: Arc<Self>, user: String, mut s: TcpStream, writer: Arc<Mutex<TcpStream>>, ours: bool) {
        let id = self.track(&s);
        self.p_open.fetch_add(1, Ordering::Relaxed);
        self.peers.lock().unwrap().insert(user.clone(), (id, writer.clone()));
        while self.live() {
            // connections for our own downloads stay open longer
            let wanted = ours || self.downloads.lock().unwrap().keys().any(|k| k.0 == user);
            s.set_read_timeout(Some(if wanted { Duration::from_secs(120) } else { P_IDLE })).ok();
            let Ok(frame) = read_frame(&mut s) else { break };
            let mut r = Rd::new(&frame);
            let Some(code) = r.u32() else { continue };
            self.peer_message(&user, code, &mut r, &writer);
        }
        let _ = s.shutdown(Shutdown::Both);
        {
            let mut p = self.peers.lock().unwrap();
            if p.get(&user).is_some_and(|(i, _)| *i == id) {
                p.remove(&user);
            }
        }
        self.untrack(id);
        self.p_open.fetch_sub(1, Ordering::Relaxed);
    }

    fn peer_message(self: &Arc<Self>, user: &str, code: u32, r: &mut Rd, writer: &Mutex<TcpStream>) {
        let reply = |b: Vec<u8>| {
            let _ = writer.lock().unwrap().write_all(&b);
        };
        match code {
            4 => {
                // SharedFileListRequest: the folders we share
                let mut m = Msg::new(5);
                m.0.extend(self.share_list());
                reply(m.bytes());
            }
            9 => {
                // FileSearchResponse
                if let Some((token, res)) = parse_results(r.rest()) {
                    if let Some(list) = self.searches.lock().unwrap().get_mut(&token) {
                        if !res.files.is_empty() {
                            list.push(res);
                        }
                    }
                }
            }
            15 => {
                // UserInfoRequest
                let (slots, queued, free) = self.upload_info();
                reply(Msg::new(16).str("").u8(0).u32(slots).u32(queued).u8(free as u8).bytes())
            }
            40 => {
                // TransferRequest: they're ready to send us a file
                let (Some(dir), Some(token), Some(file)) = (r.u32(), r.u32(), r.str()) else { return };
                let size = if dir == 1 { r.u64().unwrap_or(0) } else { 0 };
                let t = self.downloads.lock().unwrap().get(&(user.to_owned(), file.clone())).cloned();
                match (dir, t) {
                    (1, Some(t)) if !matches!(t.phase(), Phase::Paused | Phase::Done | Phase::Failed(_)) => {
                        {
                            let mut st = t.state.lock().unwrap();
                            if size > 0 {
                                st.size = size;
                            }
                            st.phase = Phase::Starting;
                        }
                        self.by_token.lock().unwrap().insert((user.to_owned(), token), t);
                        reply(Msg::new(41).u32(token).u8(1).bytes());
                    }
                    (1, _) => reply(Msg::new(41).u32(token).u8(0).str("Cancelled").bytes()),
                    _ => reply(Msg::new(41).u32(token).u8(0).str("File not shared.").bytes()),
                }
            }
            41 => {
                // TransferResponse: may we send them the file now?
                let (Some(token), Some(ok)) = (r.u32(), r.u8()) else { return };
                if let Some(w) = self.transfer_waits.lock().unwrap().remove(&token) {
                    let _ = w.send(ok == 1);
                }
            }
            43 => {
                // QueueUpload: they want a file from us
                let Some(file) = r.str() else { return };
                if self.shared_file(&file).is_none() {
                    reply(Msg::new(50).str(&file).str("File not shared.").bytes());
                    return;
                }
                {
                    let mut u = self.uploads.lock().unwrap();
                    if u.queue.iter().any(|q| q.0 == user && q.1 == file) || u.queue.len() >= 500 {
                        return;
                    }
                    u.queue.push_back((user.to_owned(), file));
                }
                self.next_upload();
            }
            51 => {
                // PlaceInQueueRequest
                let Some(file) = r.str() else { return };
                let place = self.uploads.lock().unwrap().queue.iter().position(|q| q.0 == user && q.1 == file).map(|p| p + 1).unwrap_or(0);
                reply(Msg::new(44).str(&file).u32(place as u32).bytes());
            }
            44 => {
                // PlaceInQueueResponse
                let (Some(file), Some(place)) = (r.str(), r.u32()) else { return };
                if let Some(t) = self.downloads.lock().unwrap().get(&(user.to_owned(), file)) {
                    t.state.lock().unwrap().place = place;
                }
            }
            46 | 50 => {
                // UploadFailed / UploadDenied
                let Some(file) = r.str() else { return };
                let reason = if code == 50 { r.str().unwrap_or_default() } else { "upload failed".into() };
                if let Some(t) = self.downloads.lock().unwrap().get(&(user.to_owned(), file)) {
                    if t.phase() != Phase::Done {
                        t.set_phase(Phase::Failed(format!("refused: {}", if reason.is_empty() { "denied" } else { &reason })));
                    }
                }
            }
            _ => {}
        }
    }

    /// A file connection: the sender says which transfer, we say where to start, then the bytes.
    fn file_conn(self: Arc<Self>, mut s: TcpStream) {
        let id = self.track(&s);
        let res = self.receive(&mut s);
        let _ = s.shutdown(Shutdown::Both);
        self.untrack(id);
        if let Err(e) = res {
            self.log(format!("Soulseek file connection: {e}"));
        }
    }

    fn receive(&self, s: &mut TcpStream) -> Result<(), String> {
        s.set_read_timeout(Some(Duration::from_secs(30))).ok();
        let mut tok = [0u8; 4];
        s.read_exact(&mut tok).map_err(|e| e.to_string())?;
        let token = u32::from_le_bytes(tok);
        let t = {
            let map = self.by_token.lock().unwrap();
            map.iter().find(|((_, k), _)| *k == token).map(|(_, v)| v.clone())
        };
        let Some(t) = t else { return Err(format!("unknown transfer {token}")) };
        if t.stop.load(Ordering::Relaxed) && t.phase() != Phase::Starting {
            return Ok(());
        }
        t.stop.store(false, Ordering::Relaxed);
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&t.local).map_err(|e| e.to_string())?;
        let offset = f.metadata().map(|m| m.len()).unwrap_or(0);
        s.write_all(&offset.to_le_bytes()).map_err(|e| e.to_string())?;
        let size = t.state.lock().unwrap().size;
        {
            let mut st = t.state.lock().unwrap();
            st.bytes = offset;
            st.phase = Phase::Downloading;
        }
        let stall = self.owner().map(|o| o.s.f64("slsk_stall_seconds")).unwrap_or(60.0).max(10.0);
        s.set_read_timeout(Some(Duration::from_secs_f64(stall))).ok();
        let mut got = offset;
        let mut buf = vec![0u8; 64 * 1024];
        while size == 0 || got < size {
            if t.stop.load(Ordering::Relaxed) || !self.live() {
                return Ok(()); // paused or given up: the watcher decides what's next
            }
            let n = match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    let mut st = t.state.lock().unwrap();
                    if st.phase == Phase::Downloading {
                        st.phase = Phase::Failed(format!("connection lost ({e})"));
                    }
                    return Ok(());
                }
            };
            let n = if size > 0 { n.min((size - got) as usize) } else { n };
            f.write_all(&buf[..n]).map_err(|e| {
                t.set_phase(Phase::Failed(format!("can't write the file: {e}")));
                e.to_string()
            })?;
            got += n as u64;
            t.state.lock().unwrap().bytes = got;
            if let Some(o) = self.owner() {
                o.throttle(n);
            }
        }
        f.flush().ok();
        drop(f);
        let mut st = t.state.lock().unwrap();
        if size > 0 && got >= size {
            st.phase = Phase::Done;
        } else if st.phase == Phase::Downloading {
            st.phase = Phase::Failed("the other user closed the connection".into());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------- sharing
/// Uploads waiting for a free slot, and how many are running.
#[derive(Default)]
struct Uploads {
    queue: std::collections::VecDeque<(String, String)>,
    active: usize,
}

const SHARE_ROOT: &str = "Music Downloader 98";

struct UploadSlot(Arc<Session>);

impl Drop for UploadSlot {
    fn drop(&mut self) {
        self.0.uploads.lock().unwrap().active -= 1;
        self.0.next_upload();
    }
}

impl Session {
    /// Share the download folder: index its songs and tell the server how many there are (other
    /// users see the count, and some only upload to people who share).
    fn scan_shares(&self, root: &std::path::Path) {
        let mut map = HashMap::new();
        let mut dirs = HashSet::new();
        for f in crate::extras::walk_audio(root, crate::extras::AUDIO_EXT, &["Playlists"]) {
            let rel = crate::paths::rel(&f, root);
            let name = format!("{SHARE_ROOT}\\{}", rel.to_string_lossy().replace('/', "\\"));
            if let Some((dir, _)) = name.rsplit_once('\\') {
                dirs.insert(dir.to_owned());
            }
            let size = std::fs::metadata(&f).map(|m| m.len()).unwrap_or(0);
            map.insert(name.to_lowercase(), (name, f, size));
        }
        let files = map.len() as u32;
        *self.shares.lock().unwrap() = map;
        self.send_server(Msg::new(35).u32(dirs.len() as u32).u32(files).bytes());
        self.log(format!("Soulseek: sharing {files} songs."));
    }

    fn shared_file(&self, name: &str) -> Option<(PathBuf, u64)> {
        let s = self.shares.lock().unwrap();
        let (_, path, size) = s.get(&name.replace('/', "\\").to_lowercase())?;
        Some((path.clone(), *size))
    }

    /// SharedFileListResponse body: every shared folder with its files, compressed.
    fn share_list(&self) -> Vec<u8> {
        let mut by_dir: std::collections::BTreeMap<String, Vec<(String, u64)>> = Default::default();
        for (name, _, size) in self.shares.lock().unwrap().values() {
            if let Some((dir, file)) = name.rsplit_once('\\') {
                by_dir.entry(dir.to_owned()).or_default().push((file.to_owned(), *size));
            }
        }
        let mut m = Msg(Vec::new()).u32(by_dir.len() as u32);
        for (dir, files) in &by_dir {
            m = m.str(dir).u32(files.len() as u32);
            for (file, size) in files {
                let ext = file.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
                m = m.u8(1).str(file);
                m.0.extend_from_slice(&size.to_le_bytes());
                m = m.str(&ext).u32(0);
            }
        }
        m = m.u32(0).u32(0); // unknown, private folders
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        let _ = z.write_all(&m.0);
        z.finish().unwrap_or_default()
    }

    fn slots(&self) -> usize {
        self.owner().map(|o| o.s.i64("slsk_upload_slots").clamp(1, 20) as usize).unwrap_or(1)
    }

    /// (upload slots, people waiting, a slot is free)
    fn upload_info(&self) -> (u32, u32, bool) {
        let u = self.uploads.lock().unwrap();
        let slots = self.slots();
        (slots as u32, u.queue.len() as u32, u.active < slots)
    }

    /// Start the next waiting upload if a slot is free.
    fn next_upload(self: &Arc<Self>) {
        if !self.live() {
            return;
        }
        let job = {
            let mut u = self.uploads.lock().unwrap();
            if u.active >= self.slots() {
                return;
            }
            let Some(job) = u.queue.pop_front() else { return };
            u.active += 1;
            job
        };
        let me = self.clone();
        std::thread::spawn(move || {
            let slot = UploadSlot(me.clone());
            if let Err(e) = me.upload(&job.0, &job.1) {
                me.log(format!("Soulseek: upload to {} failed: {e}", job.0));
                let _ = me.peers.lock().unwrap().get(&job.0).map(|(_, w)| w.lock().unwrap().write_all(&Msg::new(46).str(&job.1).bytes()));
            }
            drop(slot);
        });
    }

    fn upload(self: &Arc<Self>, user: &str, name: &str) -> Result<(), String> {
        let (path, _) = self.shared_file(name).ok_or("no longer shared")?;
        let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
        let token = self.new_token();
        let (tx, rx) = channel();
        self.transfer_waits.lock().unwrap().insert(token, tx);
        let w = self.connect_peer(user).ok_or("can't reach them")?;
        let mut req = Msg::new(40).u32(1).u32(token).str(name);
        req.0.extend_from_slice(&size.to_le_bytes());
        w.lock().unwrap().write_all(&req.bytes()).map_err(|e| e.to_string())?;
        let ok = rx.recv_timeout(Duration::from_secs(60)).unwrap_or(false);
        self.transfer_waits.lock().unwrap().remove(&token);
        if !ok {
            return Ok(()); // they no longer want it
        }
        // the file connection: direct first, else ask them to connect to us
        let mut stream = None;
        if let Some(addr) = self.peer_address(user) {
            if let Ok(mut s) = TcpStream::connect_timeout(&SocketAddr::V4(addr), Duration::from_secs(8)) {
                if s.write_all(&Msg::init(1).str(&self.user).str("F").u32(0).bytes()).is_ok() {
                    stream = Some(s);
                }
            }
        }
        if stream.is_none() {
            let t2 = self.new_token();
            let (tx, rx) = channel();
            self.pierce_waits.lock().unwrap().insert(t2, tx);
            self.send_server(Msg::new(18).u32(t2).str(user).str("F").bytes());
            stream = rx.recv_timeout(Duration::from_secs(20)).ok().flatten();
            self.pierce_waits.lock().unwrap().remove(&t2);
        }
        let mut s = stream.ok_or("no file connection")?;
        let id = self.track(&s);
        let res = (|| -> std::io::Result<()> {
            s.set_read_timeout(Some(Duration::from_secs(30)))?;
            s.write_all(&token.to_le_bytes())?;
            let mut off = [0u8; 8];
            s.read_exact(&mut off)?;
            let offset = u64::from_le_bytes(off).min(size);
            let mut f = std::fs::File::open(&path)?;
            std::io::Seek::seek(&mut f, std::io::SeekFrom::Start(offset))?;
            let mut buf = vec![0u8; 32 * 1024];
            let started = Instant::now();
            let mut sent = 0u64;
            loop {
                if !self.live() {
                    break;
                }
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                s.write_all(&buf[..n])?;
                sent += n as u64;
                // upload speed limit
                let kbps = self.owner().map(|o| o.s.f64("slsk_upload_kbps")).unwrap_or(0.0);
                if kbps > 0.0 {
                    let ahead = sent as f64 / (kbps * 1024.0) - started.elapsed().as_secs_f64();
                    if ahead > 0.0 {
                        std::thread::sleep(Duration::from_secs_f64(ahead.min(5.0)));
                    }
                }
            }
            // let them finish reading before closing
            let _ = s.shutdown(Shutdown::Write);
            let _ = s.read(&mut [0u8; 1]);
            Ok(())
        })();
        self.untrack(id);
        res.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames() {
        let b = Msg::new(26).u32(7).str("abc").bytes();
        assert_eq!(&b[..4], &(b.len() as u32 - 4).to_le_bytes());
        let mut r = Rd::new(&b[4..]);
        assert_eq!((r.u32(), r.u32(), r.str()), (Some(26), Some(7), Some("abc".into())));
    }

    #[test]
    fn ranking() {
        let t = Track { artist: "Tarkan".into(), title: "Şımarık".into(), duration: 240.0, ..Default::default() };
        let f = |name: &str, br: u32| SharedFile { name: name.into(), size: 9_000_000, ext: "mp3".into(), attrs: vec![(0, br), (1, 241)] };
        let r = SearchResult { user: "u".into(), files: vec![f("Music\\Tarkan\\Simarik.mp3", 320), f("Music\\Tarkan\\Simarik (Remix).mp3", 320), f("Music\\Tarkan\\Simarik 128.mp3", 128)], free_slot: true, speed: 100000, queue: 0 };
        let c = rank(&t, &[r], "best_mp3", 256);
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].quality, "MP3 320k");
    }

    #[test]
    fn query() {
        let t = Track { artist: "Daft Punk".into(), title: "One More Time (Radio Edit) - Remastered".into(), ..Default::default() };
        assert_eq!(search_query(&t), "daft punk one more time");
        assert_eq!(full_query(&t), None);
        assert_eq!(full_query(&Track::new("T. Rex", "Debora")).as_deref(), Some("t rex debora"));
    }
}
