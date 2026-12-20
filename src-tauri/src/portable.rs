// Look beside the distributed application, never inside a signed bundle or read-only mount.
use std::{
    io,
    path::{Path, PathBuf},
};

fn data_path(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let root = if dir.ends_with("Contents/MacOS") {
        dir.ancestors().nth(3)?
    } else {
        dir
    };
    root.join("portable.mode")
        .is_file()
        .then(|| root.join("Data"))
}

pub fn detect() -> io::Result<Option<PathBuf>> {
    let exe = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    let exe = std::env::var_os("APPIMAGE")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or(exe);
    let path = data_path(&exe);
    if let Some(ref dir) = path {
        std::fs::create_dir_all(dir)?;
        let probe = dir.join(format!(".write-check-{}", std::process::id()));
        std::fs::File::create_new(&probe)?;
        std::fs::remove_file(probe)?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_is_opt_in_and_external() {
        let root = std::env::temp_dir().join(format!("md98-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let marker = root.join("portable.mode");
        assert_eq!(data_path(&root.join("app.exe")), None);
        std::fs::write(&marker, "").unwrap();
        for name in ["app.exe", "app.AppImage", "Music.app/Contents/MacOS/Music"] {
            assert_eq!(data_path(&root.join(name)), Some(root.join("Data")));
        }
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
}
