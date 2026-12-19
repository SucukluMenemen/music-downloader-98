//! Web requests (Spotify, Deezer, LRCLIB, cover art) and the "is the internet there?" check.
use serde_json::Value;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::OnceLock;
use std::time::Duration;

pub const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36";

pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .timeout_connect(Some(Duration::from_secs(15)))
            .user_agent("MusicDownloader98 (personal use)")
            .build();
        ureq::Agent::new_with_config(config)
    })
}

pub struct Reply {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: String,
}

impl Reply {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|e| format!("Unexpected answer: {e}"))
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

fn finish(r: Result<ureq::http::Response<ureq::Body>, ureq::Error>) -> Result<Reply, String> {
    let mut r = r.map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    let content_type = r
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let body = r.body_mut().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())?;
    Ok(Reply { status, body, content_type })
}

pub fn get(url: &str, query: &[(&str, String)], headers: &[(&str, &str)], timeout: u64) -> Result<Reply, String> {
    let mut req = agent().get(url).config().timeout_global(Some(Duration::from_secs(timeout))).build();
    for (k, v) in query {
        req = req.query(*k, v);
    }
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    finish(req.call())
}

pub fn post_form(url: &str, form: &[(&str, &str)], headers: &[(&str, &str)]) -> Result<Reply, String> {
    let mut req = agent().post(url);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    finish(req.send_form(form.iter().copied()))
}

/// GET that must answer 2xx with JSON.
pub fn get_json(url: &str, query: &[(&str, String)], timeout: u64) -> Result<Value, String> {
    let r = get(url, query, &[], timeout)?;
    if !r.ok() {
        return Err(format!("HTTP {} from {}", r.status, host(url)));
    }
    r.json()
}

fn host(url: &str) -> &str {
    url.split("//").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url)
}

const NET_ERRORS: &[&str] = &[
    "getaddrinfo", "failed to resolve", "temporary failure in name resolution", "timed out", "timeout",
    "network is unreachable", "no route to host", "connection reset", "connection aborted", "dns",
    "connection refused", "host unreachable", "io error", "10060", "unable to resolve",
];

pub fn is_network_error(msg: &str) -> bool {
    let m = msg.to_lowercase();
    NET_ERRORS.iter().any(|e| m.contains(e))
}

/// Is the internet reachable right now? True if any of a few quick checks works, so one slow DNS
/// server isn't mistaken for no internet.
pub fn online() -> bool {
    let tries: [&dyn Fn() -> Option<std::net::SocketAddr>; 2] = [
        &|| ("www.youtube.com", 443).to_socket_addrs().ok()?.find(|a| a.is_ipv4()),
        &|| Some(([1, 1, 1, 1], 443).into()),
    ];
    tries.iter().any(|f| f().is_some_and(|addr| TcpStream::connect_timeout(&addr, Duration::from_secs(4)).is_ok()))
}

/// Save a (possibly large) file to `dest`, through a temporary name.
pub fn download(url: &str, dest: &std::path::Path) -> Result<(), String> {
    let mut r = agent().get(url).config().timeout_global(Some(Duration::from_secs(1800))).build().call().map_err(|e| e.to_string())?;
    if !(200..300).contains(&r.status().as_u16()) {
        return Err(format!("{url}: HTTP {}", r.status()));
    }
    let tmp = dest.with_extension("download");
    let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    std::io::copy(&mut r.body_mut().as_reader(), &mut out).map_err(|e| e.to_string())?;
    drop(out);
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())
}
