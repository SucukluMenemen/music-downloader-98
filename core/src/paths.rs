//! Where the app keeps its data and finds its helper programs.
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Paths {
    /// Settings, database and log.
    pub data_dir: PathBuf,
    /// Portable mode keeps everything in `data_dir` and stores library paths relative to it.
    pub portable: bool,
    /// Bundled helper programs (yt-dlp, ffmpeg, aria2c, deno).
    pub tools_dir: Option<PathBuf>,
    /// The source checkout while developing (for `tools/` and `aria2-*` there).
    pub project_dir: Option<PathBuf>,
}

impl Paths {
    pub fn new(portable_dir: Option<&Path>, tools_dir: Option<PathBuf>, project_dir: Option<PathBuf>) -> std::io::Result<Self> {
        let data_dir = match portable_dir {
            Some(dir) => {
                if !dir.is_absolute() {
                    return Err(std::io::Error::other("Portable storage needs an absolute path."));
                }
                std::fs::create_dir_all(dir)?;
                dir.canonicalize().map(strip_verbatim)?
            }
            None => default_data_dir(),
        };
        std::fs::create_dir_all(&data_dir)?;
        Ok(Paths { data_dir, portable: portable_dir.is_some(), tools_dir, project_dir })
    }

    pub fn log_file(&self) -> PathBuf {
        self.data_dir.join("app.log")
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join("md98.sqlite")
    }

    pub fn portable_music(&self) -> PathBuf {
        self.data_dir.join("Music")
    }

    /// Paths saved in portable mode are relative to the data folder, so the drive letter can change.
    pub fn store_path(&self, path: &str) -> Option<String> {
        if !self.portable || path.is_empty() {
            return Some(path.to_owned());
        }
        if !is_within(Path::new(path), &self.portable_music()) {
            return None;
        }
        let rel = Path::new(path).strip_prefix(&self.data_dir).ok()?;
        Some(rel.to_string_lossy().replace('\\', "/"))
    }

    pub fn load_path(&self, stored: &str) -> Option<String> {
        if !self.portable || stored.is_empty() {
            return Some(stored.to_owned());
        }
        let full = absolute(&self.data_dir.join(stored));
        if !is_within(&full, &self.portable_music()) {
            return None;
        }
        Some(full.to_string_lossy().into_owned())
    }
}

fn default_data_dir() -> PathBuf {
    let home = home_dir();
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home).join("MusicDownloader98")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support/MusicDownloader98")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
            .join("MusicDownloader98")
    }
}

pub fn home_dir() -> PathBuf {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn expand_user(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        home_dir().join(rest)
    } else if p == "~" {
        home_dir()
    } else {
        PathBuf::from(p)
    }
}

/// `\\?\C:\x` -> `C:\x`, so paths look the way people and other programs expect.
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        p
    }
}

/// Like os.path.abspath: absolute and with `.` and `..` folded, without touching the disk.
pub fn absolute(p: &Path) -> PathBuf {
    let base = if p.is_absolute() { PathBuf::new() } else { std::env::current_dir().unwrap_or_default() };
    let mut out = PathBuf::new();
    for c in base.join(p).components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve links when the path exists (fall back to the folded path when it doesn't).
pub fn real(p: &Path) -> PathBuf {
    match p.canonicalize() {
        Ok(r) => strip_verbatim(r),
        Err(_) => {
            // Resolve the deepest folder that exists, keep the rest as written.
            let abs = absolute(p);
            let mut head = abs.clone();
            let mut tail = Vec::new();
            while !head.exists() {
                match (head.file_name().map(|n| n.to_owned()), head.parent()) {
                    (Some(name), Some(parent)) => {
                        tail.push(name);
                        head = parent.to_path_buf();
                    }
                    _ => return abs,
                }
            }
            let mut out = head.canonicalize().map(strip_verbatim).unwrap_or(head);
            for n in tail.into_iter().rev() {
                out.push(n);
            }
            out
        }
    }
}

/// Case-folded on Windows and macOS file systems, as written elsewhere.
pub fn normcase(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(windows) {
        s.replace('/', "\\").to_lowercase()
    } else {
        s.into_owned()
    }
}

/// `path` is `root` or inside it, after resolving links. Compares path parts, never string prefixes.
pub fn is_within(path: &Path, root: &Path) -> bool {
    let p = real(path);
    let r = real(root);
    let pc: Vec<String> = p.components().map(|c| normcase(Path::new(c.as_os_str()))).collect();
    let rc: Vec<String> = r.components().map(|c| normcase(Path::new(c.as_os_str()))).collect();
    pc.len() >= rc.len() && pc[..rc.len()] == rc[..]
}

/// relpath for a path inside `root`; falls back to the whole path.
pub fn rel(path: &Path, root: &Path) -> PathBuf {
    path.strip_prefix(root).map(Path::to_path_buf).unwrap_or_else(|_| {
        let a = absolute(path);
        let b = absolute(root);
        a.strip_prefix(&b).map(Path::to_path_buf).unwrap_or(a)
    })
}

pub fn ext_lower(p: &Path) -> String {
    p.extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default()
}

pub fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within() {
        let tmp = std::env::temp_dir();
        assert!(is_within(&tmp.join("a/b"), &tmp));
        assert!(!is_within(&tmp, &tmp.join("a")));
        assert!(!is_within(&tmp.join("../outside"), &tmp));
    }
}
