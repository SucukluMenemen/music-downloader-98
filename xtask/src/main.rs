//! Build helpers for the release packages, the same on Windows, macOS and Linux:
//!
//!   cargo run -p xtask -- helpers <tools-dir> [--cache <dir>]
//!       Put the pinned helper programs (yt-dlp, ffmpeg, ffprobe, aria2c, deno) in a new folder.
//!       Downloads are checked against packaging/helpers.lock.json before anything is used.
//!   cargo run -p xtask -- seed-music <music-dir> [--ffmpeg <path>]
//!       Two short test songs with tags and covers, and a playlist.
//!   cargo run -p xtask -- check <tools-dir> <app> [--music <dir>]
//!       Run every helper, then start the packaged app's engine (`--engine-check`) in an empty
//!       profile with only system folders on PATH, and check it finds the helpers and the songs.
//!   cargo run -p xtask -- bundle-libs <AppDir>     (Linux)
//!   cargo run -p xtask -- licenses <AppDir>        (Linux)
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

type R<T> = Result<T, String>;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(PathBuf::from);
    let pos: Vec<&String> = {
        let mut out = Vec::new();
        let mut skip = false;
        for a in &args {
            if skip {
                skip = false;
            } else if a.starts_with("--") {
                skip = true;
            } else {
                out.push(a);
            }
        }
        out
    };
    let arg = |i: usize| pos.get(i).map(PathBuf::from).unwrap_or_else(|| usage());
    let result = match pos.first().map(|s| s.as_str()) {
        Some("helpers") => helpers(&arg(1), &flag("--cache").unwrap_or_else(|| repo().join("work/helper-cache"))),
        Some("seed-music") => seed_music(&arg(1), &flag("--ffmpeg").unwrap_or_else(|| PathBuf::from("ffmpeg"))),
        Some("check") => check(&arg(1), &arg(2), flag("--music")),
        Some("bundle-libs") => bundle_libs(&arg(1)),
        Some("licenses") => licenses(&arg(1)),
        _ => usage(),
    };
    if let Err(e) = result {
        eprintln!("xtask: {e}");
        std::process::exit(1);
    }
}

fn usage() -> ! {
    eprintln!("usage: xtask helpers <tools-dir> [--cache <dir>] | seed-music <dir> [--ffmpeg <path>] | check <tools-dir> <app> [--music <dir>] | bundle-libs <AppDir> | licenses <AppDir>");
    std::process::exit(2)
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn os() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn run(cmd: &mut Command) -> R<String> {
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| format!("{cmd:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!("{cmd:?} failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn which(name: &str) -> R<PathBuf> {
    md98_core::settings::which(name).ok_or_else(|| format!("{name} isn't installed"))
}

fn sha256(path: &Path) -> R<String> {
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = std::io::Read::read(&mut f, &mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02X}")).collect())
}

#[cfg(unix)]
fn executable(p: &Path) -> R<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

#[cfg(not(unix))]
fn executable(_: &Path) -> R<()> {
    Ok(())
}

// ---------------------------------------------------------------------------- helpers
fn helpers(dest: &Path, cache: &Path) -> R<()> {
    if dest.exists() {
        return Err(format!("{} already exists: give a new folder", dest.display()));
    }
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let notices = dest.parent().unwrap_or(Path::new(".")).join("ThirdParty");
    std::fs::create_dir_all(&notices).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let lock_file = repo().join("packaging/helpers.lock.json");
    let lock: Vec<Value> = serde_json::from_slice(&std::fs::read(&lock_file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut sources = String::new();
    for e in lock.iter().filter(|e| e["os"] == os()) {
        let s = |k: &str| e[k].as_str().unwrap_or("").to_owned();
        let (name, url) = (s("name"), s("url"));
        let file = url.rsplit('/').next().unwrap_or("download");
        let archive = cache.join(format!("{}-{}-{file}", name, s("version")));
        if !archive.exists() {
            println!("Downloading {url}");
            md98_core::http::download(&url, &archive)?;
        }
        if sha256(&archive)? != s("sha256").to_uppercase() {
            return Err(format!("Checksum mismatch for {}: delete it and investigate", archive.display()));
        }
        let folder = notices.join(&name);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let exes: Vec<String> = e["executables"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_owned)).collect();
        if file.ends_with(".zip") {
            unzip(&archive, dest, &folder, &exes)?;
        } else {
            let target = dest.join(&exes[0]);
            std::fs::copy(&archive, &target).map_err(|e| e.to_string())?;
            executable(&target)?;
        }
        if !s("license").is_empty() {
            md98_core::http::download(&s("license"), &folder.join("LICENSE.txt"))?;
        }
        sources.push_str(&format!("{name} {}: {}\n", s("version"), s("source")));
    }
    match os() {
        "linux" => {
            // Ubuntu's own builds, with their libraries bundled later by bundle-libs
            for tool in ["ffmpeg", "ffprobe", "aria2c", "deno"] {
                let target = dest.join(tool);
                std::fs::copy(which(tool)?, &target).map_err(|e| e.to_string())?;
                executable(&target)?;
            }
            sources.push_str("FFmpeg, aria2: Ubuntu packages (https://archive.ubuntu.com/ubuntu/pool/)\nDeno: https://github.com/denoland/deno\n");
        }
        "macos" => mac_tools(dest, &notices)?,
        _ => sources.push_str("Helper archive SHA-256 values match Microsoft winget-pkgs versioned manifests.\n"),
    }
    std::fs::copy(&lock_file, notices.join("helpers.lock.json")).map_err(|e| e.to_string())?;
    std::fs::write(notices.join("SOURCES.txt"), sources).map_err(|e| e.to_string())?;
    println!("Helpers ready in {}", dest.display());
    Ok(())
}

/// The named programs and any DLLs go to `dest`; documentation goes to `docs`.
fn unzip(archive: &Path, dest: &Path, docs: &Path, exes: &[String]) -> R<()> {
    let f = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut found: HashMap<String, usize> = HashMap::new();
    for i in 0..z.len() {
        let mut entry = z.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let Some(rel) = entry.enclosed_name() else { return Err("Unsafe path in archive".into()) };
        let base = rel.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let ext = rel.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let target = if exes.iter().any(|x| x.to_lowercase() == base) {
            *found.entry(base.clone()).or_default() += 1;
            dest.join(&base)
        } else if ext == "dll" {
            dest.join(&base)
        } else if ext == "exe" {
            continue;
        } else {
            docs.join(&rel)
        };
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
        }
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut data).map_err(|e| e.to_string())?;
        if ext == "dll" && target.exists() && std::fs::read(&target).map_err(|e| e.to_string())? != data {
            return Err(format!("Conflicting helper DLL: {base}"));
        }
        std::fs::write(&target, data).map_err(|e| e.to_string())?;
    }
    for x in exes {
        if found.get(&x.to_lowercase()) != Some(&1) {
            return Err(format!("Expected exactly one {x} in {}", archive.display()));
        }
    }
    Ok(())
}

/// macOS: copy Homebrew's tools with every library they link, rewritten to load from beside
/// them, so a Mac without Homebrew can run them.
fn mac_tools(dest: &Path, notices: &Path) -> R<()> {
    let linked = |p: &Path| -> R<Vec<String>> {
        Ok(run(Command::new("otool").arg("-L").arg(p))?
            .lines()
            .skip(1)
            .filter(|l| l.starts_with('\t'))
            .map(|l| l.trim().split(" (compatibility version").next().unwrap_or("").to_owned())
            .collect())
    };
    let real = |p: &Path| p.canonicalize().map_err(|e| format!("{}: {e}", p.display()));
    let mut queue: Vec<PathBuf> = Vec::new();
    for t in ["ffmpeg", "ffprobe", "aria2c", "deno"] {
        queue.push(real(&which(t)?)?);
    }
    // aria2 opens this OpenSSL provider with dlopen, so otool doesn't list it.
    let aria = queue.iter().find(|p| p.file_name().is_some_and(|n| n == "aria2c")).cloned().unwrap();
    let crypto: Vec<String> = linked(&aria)?.into_iter().filter(|d| d.contains("libcrypto.") && d.ends_with(".dylib")).collect();
    if crypto.len() != 1 {
        return Err(format!("Expected one OpenSSL library for aria2c, found {crypto:?}"));
    }
    let provider = real(&real(Path::new(&crypto[0]))?.parent().unwrap().join("ossl-modules/legacy.dylib"))?;
    queue.push(provider.clone());
    let mut origins: HashMap<String, PathBuf> = HashMap::new();
    let mut versions = serde_json::Map::new();
    while let Some(src) = queue.pop() {
        let name = src.file_name().unwrap().to_string_lossy().into_owned();
        if let Some(o) = origins.get(&name) {
            if *o != src {
                return Err(format!("Conflicting libraries for {name}"));
            }
            continue;
        }
        origins.insert(name.clone(), src.clone());
        let keg = src.ancestors().find(|p| p.join("INSTALL_RECEIPT.json").exists()).ok_or(format!("{} isn't from Homebrew", src.display()))?;
        let formula = keg.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        if !versions.contains_key(&formula) {
            versions.insert(formula.clone(), keg.file_name().unwrap().to_string_lossy().into());
            let folder = notices.join(&formula);
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            for item in std::fs::read_dir(keg).map_err(|e| e.to_string())?.flatten() {
                let n = item.file_name().to_string_lossy().to_uppercase();
                if item.path().is_file() && ["LICENSE", "COPYING", "NOTICE", "AUTHORS"].iter().any(|p| n.starts_with(p)) {
                    std::fs::copy(item.path(), folder.join(item.file_name())).map_err(|e| e.to_string())?;
                }
            }
        }
        let target = dest.join(&name);
        std::fs::copy(&src, &target).map_err(|e| e.to_string())?;
        executable(&target)?;
        let mut edits: Vec<String> = Vec::new();
        if name.ends_with(".dylib") && src != provider {
            edits.extend(["-id".into(), format!("@loader_path/{name}")]);
        }
        for dep in linked(&src)? {
            if dep.starts_with("/System/") || dep.starts_with("/usr/lib/") {
                continue;
            }
            if !dep.starts_with('/') {
                return Err(format!("Unexpected dependency {dep} in {}", src.display()));
            }
            let lib = real(Path::new(&dep))?;
            if lib != src {
                edits.extend(["-change".into(), dep.clone(), format!("@loader_path/{}", lib.file_name().unwrap().to_string_lossy())]);
                queue.push(lib);
            }
        }
        if !edits.is_empty() {
            run(Command::new("install_name_tool").args(&edits).arg(&target))?;
        }
        run(Command::new("strip").arg("-x").arg(&target))?;
        run(Command::new("codesign").args(["--force", "--sign", "-"]).arg(&target))?;
    }
    std::fs::write(notices.join("versions.json"), serde_json::to_string_pretty(&versions).unwrap() + "\n").map_err(|e| e.to_string())?;
    for item in std::fs::read_dir(dest).map_err(|e| e.to_string())?.flatten() {
        if item.file_name() == "yt-dlp" {
            continue; // a standalone program with no libraries of its own
        }
        for dep in linked(&item.path())? {
            if dep.starts_with("/System/") || dep.starts_with("/usr/lib/") {
                continue;
            }
            let ok = dep.strip_prefix("@loader_path/").is_some_and(|n| dest.join(n).is_file());
            if !ok {
                return Err(format!("Nonportable dependency {}: {dep}", item.file_name().to_string_lossy()));
            }
        }
    }
    // Point aria2 at its OpenSSL provider and the system's certificates, also from a moved folder.
    std::fs::rename(dest.join("aria2c"), dest.join("aria2c-bin")).map_err(|e| e.to_string())?;
    std::fs::copy(repo().join("packaging/mac_aria2c.sh"), dest.join("aria2c")).map_err(|e| e.to_string())?;
    executable(&dest.join("aria2c"))
}

// ---------------------------------------------------------------------------- test music
fn seed_music(music: &Path, ffmpeg: &Path) -> R<()> {
    let album = music.join("Mira").join("Light");
    if album.exists() {
        return Err(format!("{} already exists", album.display()));
    }
    std::fs::create_dir_all(&album).map_err(|e| e.to_string())?;
    for (n, (title, color)) in [("Dawn", [0xfb, 0x8d, 0x39]), ("Dusk", [0x38, 0x6c, 0xc9])].into_iter().enumerate() {
        let song = album.join(format!("{title}.mp3"));
        run(Command::new(ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", &format!("sine=frequency={}:duration=3", 330 + 110 * n), "-c:a", "libmp3lame"])
            .arg(&song))?;
        let track = md98_core::track::Track { artist: "Mira".into(), title: title.into(), album: "Light".into(), ..Default::default() };
        md98_core::tags::write_track(&song, &track, true)?;
        let img = image::RgbImage::from_pixel(240, 240, image::Rgb(color));
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgb8(img).write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
        md98_core::tags::set_cover(&song, jpeg)?;
    }
    let lists = music.join("Playlists");
    std::fs::create_dir_all(&lists).map_err(|e| e.to_string())?;
    std::fs::write(lists.join("Evening.m3u8"), "\u{feff}#EXTM3U\n../Mira/Light/Dusk.mp3\n../Mira/Light/Dawn.mp3\n").map_err(|e| e.to_string())?;
    println!("Seeded test songs in {}", music.display());
    Ok(())
}

// ---------------------------------------------------------------------------- packaged app check
fn check(tools: &Path, app: &Path, music: Option<PathBuf>) -> R<()> {
    let tools = tools.canonicalize().map_err(|e| format!("{}: {e}", tools.display()))?;
    let app = &std::path::absolute(app).map_err(|e| e.to_string())?; // it is started from another folder
    let profile = md98_core::tempdir("md98-check-")?;
    let system_path = if cfg!(windows) {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(r"{root}\System32;{root}")
    } else {
        "/usr/bin:/bin".into()
    };
    let clean = |cmd: &mut Command| {
        cmd.env_clear().env("PATH", &system_path).current_dir(&profile);
        for k in ["HOME", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME", "TMPDIR", "TEMP", "TMP"] {
            cmd.env(k, &profile);
        }
        for k in ["SystemRoot", "WINDIR", "DISPLAY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        if cfg!(target_os = "macos") {
            // a build Mac has Homebrew's OpenSSL providers; a clean Mac doesn't
            cmd.env("OPENSSL_MODULES", profile.join("missing-providers"));
        }
    };
    let exe = |n: &str| tools.join(md98_core::settings::exe_name(n));
    for (tool, flag) in [("ffmpeg", "-version"), ("ffprobe", "-version"), ("aria2c", "--version"), ("deno", "--version"), ("yt-dlp", "--version")] {
        let mut c = Command::new(exe(tool));
        c.arg(flag);
        clean(&mut c);
        run(&mut c).map_err(|e| format!("bundled {tool} doesn't run: {e}"))?;
    }
    let music = music.unwrap_or_else(|| profile.join("Music").join("Downloader"));
    seed_music(&music, &exe("ffmpeg"))?;
    let mut c = Command::new(app);
    c.arg("--engine-check");
    clean(&mut c);
    let out = run(&mut c)?;
    let v: Value = serde_json::from_str(out.lines().last().unwrap_or("")).map_err(|e| format!("engine check printed no result ({e}): {out}"))?;
    for key in ["ffmpeg", "aria2c", "deno", "yt_dlp"] {
        let found = v["found"][key].as_str().unwrap_or("");
        let inside = !found.is_empty() && Path::new(found).canonicalize().is_ok_and(|p| p.starts_with(&tools));
        if !inside {
            return Err(format!("the app didn't find the bundled {key}: {found:?}"));
        }
    }
    let titles: BTreeSet<&str> = v["titles"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !(titles.contains("Dawn") && titles.contains("Dusk")) || v["playlists"].as_u64() != Some(1) {
        return Err(format!("the app didn't read the test songs: {v}"));
    }
    let cover = v["cover"].as_str().unwrap_or("");
    let data = cover.strip_prefix("data:image/jpeg;base64,").ok_or("no cover")?;
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|e| e.to_string())?;
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    if img.width() > 128 || img.height() > 128 {
        return Err("cover thumbnail is too big".into());
    }
    let _ = std::fs::remove_dir_all(&profile);
    println!("Bundled helpers, engine discovery, song indexing and covers passed ({}).", app.display());
    Ok(())
}

// ---------------------------------------------------------------------------- Linux AppImage
const HOST_LIBS: &[&str] = &[
    "ld-linux", "libc.so.", "libm.so.", "libpthread.so.", "libdl.so.", "librt.so.", "libresolv.so.", "libutil.so.", "libanl.so.", "libnss_",
    "libBrokenLocale.so.", "libthread_db.so.", "libGL.so.", "libGLX.so.", "libGLdispatch.so.", "libEGL.so.", "libGLES", "libgbm.so.", "libdrm",
    "libvulkan.so.",
];

fn is_elf(p: &Path) -> bool {
    let mut b = [0u8; 4];
    std::fs::File::open(p).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b)).is_ok() && &b == b"\x7fELF"
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            files(&e.path(), out);
        } else if ft.is_file() {
            out.push(e.path());
        }
    }
}

/// Copy every shared library the app, WebKit and the helpers need into usr/lib (except glibc and
/// the graphics drivers, which stay the host's), and point them at it with RPATH.
fn bundle_libs(appdir: &Path) -> R<()> {
    let lib = appdir.join("usr/lib");
    let mut all = Vec::new();
    files(appdir, &mut all);
    let mut queue: Vec<PathBuf> = all.into_iter().filter(|p| is_elf(p)).collect();
    let mut seen = BTreeSet::new();
    let mut copied = Vec::new();
    let re = |line: &str| -> Option<String> {
        let start = line.find('/')?;
        let rest = &line[start..];
        Some(rest.split(" (").next()?.trim().to_owned())
    };
    while let Some(bin) = queue.pop() {
        if !seen.insert(bin.clone()) {
            continue;
        }
        let out = Command::new("ldd").arg(&bin).output().map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&out.stdout);
        if text.contains("not found") {
            return Err(format!("Unresolved library for {}:\n{text}", bin.display()));
        }
        for line in text.lines() {
            let Some(src) = re(line) else { continue };
            let src = PathBuf::from(src);
            let name = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if HOST_LIBS.iter().any(|h| name.starts_with(h)) {
                continue;
            }
            let target = lib.join(&name);
            if !target.exists() {
                std::fs::copy(src.canonicalize().map_err(|e| e.to_string())?, &target).map_err(|e| e.to_string())?;
                copied.push(src.display().to_string());
                queue.push(target);
            }
        }
    }
    for bin in &seen {
        let dynamic = run(Command::new("readelf").arg("-d").arg(bin))?;
        if !dynamic.contains("(NEEDED)") {
            continue;
        }
        let rel = relative(&lib, bin.parent().unwrap());
        let old = run(Command::new("patchelf").arg("--print-rpath").arg(bin))?;
        let mut paths = vec!["$ORIGIN".to_owned(), format!("$ORIGIN/{rel}")];
        paths.extend(old.trim().split(':').filter(|p| p.starts_with("$ORIGIN")).map(str::to_owned));
        let mut uniq = Vec::new();
        for p in paths {
            if !uniq.contains(&p) {
                uniq.push(p);
            }
        }
        run(Command::new("patchelf").arg("--set-rpath").arg(uniq.join(":")).arg(bin))?;
    }
    copied.sort();
    std::fs::write(appdir.join("bundled-libraries.txt"), copied.join("\n") + "\n").map_err(|e| e.to_string())?;
    let elf: Vec<String> = seen.iter().map(|p| p.strip_prefix(appdir).unwrap_or(p).display().to_string()).collect();
    std::fs::write(appdir.join("elf-files.txt"), elf.join("\n") + "\n").map_err(|e| e.to_string())?;
    println!("Checked {} ELF files; copied {} shared libraries", seen.len(), copied.len());
    Ok(())
}

fn relative(to: &Path, from: &Path) -> String {
    let a: Vec<_> = to.components().collect();
    let b: Vec<_> = from.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut parts: Vec<String> = vec!["..".into(); b.len() - common];
    parts.extend(a[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
    if parts.is_empty() { ".".into() } else { parts.join("/") }
}

/// The Debian copyright notices of every package whose files went into the AppImage.
fn licenses(appdir: &Path) -> R<()> {
    let mut sources: Vec<String> = std::fs::read_to_string(appdir.join("bundled-libraries.txt")).unwrap_or_default().lines().map(str::to_owned).collect();
    for t in ["ffmpeg", "ffprobe", "aria2c", "deno"] {
        if let Ok(p) = which(t) {
            sources.push(p.display().to_string());
        }
    }
    let mut packages = BTreeSet::new();
    for s in sources.iter().filter(|s| !s.is_empty()) {
        if let Ok(out) = run(Command::new("dpkg-query").arg("-S").arg(s)) {
            for line in out.lines() {
                if let Some(pkg) = line.split(": ").next() {
                    packages.insert(pkg.split(':').next().unwrap_or(pkg).to_owned());
                }
            }
        }
    }
    let dest = appdir.join("usr/share/doc/music-downloader-98/licenses");
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    for p in packages {
        let notice = Path::new("/usr/share/doc").join(&p).join("copyright");
        if notice.exists() {
            std::fs::copy(&notice, dest.join(format!("{p}.copyright"))).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
