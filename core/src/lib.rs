//! Music Downloader 98's engine, with no user interface: link reading, Soulseek and YouTube
//! downloads, tags and artwork, the library, Listen state and iPod sync. All state lives in one
//! SQLite database. The desktop app calls it through [`api`].
#![recursion_limit = "256"]
pub mod api;
pub mod art;
pub mod awake;
pub mod db;
pub mod downloads;
pub mod engine;
pub mod extras;
pub mod http;
pub mod ipod;
pub mod libtools;
pub mod listening;
pub mod log;
pub mod paths;
pub mod procs;
pub mod progress;
pub mod resolver;
pub mod settings;
pub mod soulseek;
pub mod tags;
pub mod text;
pub mod track;
pub mod upnp;
pub mod ytdlp;

use std::path::PathBuf;

/// A new, empty folder in the system's temporary folder.
pub fn tempdir(prefix: &str) -> Result<PathBuf, String> {
    use rand::RngCore;
    let mut b = [0u8; 6];
    rand::rng().fill_bytes(&mut b);
    let name: String = b.iter().map(|x| format!("{x:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("{prefix}{name}"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make a temporary folder: {e}"))?;
    Ok(dir)
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}
