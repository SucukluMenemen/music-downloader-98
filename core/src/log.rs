//! The Log tab (last 500 lines) and app.log on disk.
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

pub struct Log {
    file: PathBuf,
    inner: Mutex<Inner>,
}

struct Inner {
    lines: Vec<String>,
    /// lines ever logged (the window asks only for the new ones)
    total: u64,
    out: Option<std::fs::File>,
}

impl Log {
    pub fn new(file: PathBuf) -> Self {
        // Keep the file from growing forever: start over once it passes 5 MB.
        if std::fs::metadata(&file).map(|m| m.len() > 5_000_000).unwrap_or(false) {
            let _ = std::fs::rename(&file, file.with_extension("log.old"));
        }
        let out = OpenOptions::new().create(true).append(true).open(&file).ok();
        Log { file, inner: Mutex::new(Inner { lines: Vec::new(), total: 0, out }) }
    }

    pub fn path(&self) -> &PathBuf {
        &self.file
    }

    pub fn log(&self, msg: impl AsRef<str>) {
        let msg = msg.as_ref();
        let now = chrono::Local::now();
        let line = format!("{}  {msg}", now.format("%H:%M:%S"));
        let mut g = self.inner.lock().unwrap();
        g.lines.push(line);
        if g.lines.len() > 500 {
            let cut = g.lines.len() - 500;
            g.lines.drain(..cut);
        }
        g.total += 1;
        if let Some(f) = g.out.as_mut() {
            let _ = writeln!(f, "{} INFO md98: {msg}", now.format("%Y-%m-%d %H:%M:%S,%3f"));
        }
    }

    /// Only written to app.log (details that would flood the Log tab).
    pub fn debug(&self, msg: impl AsRef<str>) {
        let mut g = self.inner.lock().unwrap();
        if let Some(f) = g.out.as_mut() {
            let _ = writeln!(f, "{} DEBUG md98: {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S,%3f"), msg.as_ref());
        }
    }

    /// (new lines since `from`, total)
    pub fn since(&self, from: u64) -> (Vec<String>, u64) {
        let g = self.inner.lock().unwrap();
        let new = (g.total.saturating_sub(from) as usize).min(g.lines.len());
        (g.lines[g.lines.len() - new..].to_vec(), g.total)
    }
}
