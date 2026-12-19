//! Every operation the window can ask for, by name, with JSON arguments and a JSON result: the
//! same names and shapes the earlier engine used, so the screens didn't change.
use crate::engine::Engine;
use crate::listening::{path_key, Lookup};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const PROJECT_PAGE: &str = "https://github.com/SucukluMenemen/music-downloader-98";

/// Run one operation. Errors come back as text for the window to show.
pub fn call(e: &Arc<Engine>, method: &str, args: &[Value]) -> Result<Value, String> {
    let null = Value::Null;
    let a = |i: usize| args.get(i).unwrap_or(&null);
    let s = |i: usize| a(i).as_str().unwrap_or("").to_owned();
    let id = |i: usize| a(i).as_u64().or_else(|| a(i).as_str().and_then(|x| x.parse().ok())).ok_or_else(|| "Missing id".to_string());
    let opt_str = |i: usize| a(i).as_str().filter(|x| !x.is_empty()).map(str::to_owned);
    let strings = |i: usize| a(i).as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect::<Vec<_>>());
    let root = || e.output_dir();
    Ok(match method {
        // ---------------------------------------------------------------- downloads
        "status" => e.status(a(0).as_u64().unwrap_or(0), a(1).as_u64()),
        "add" => {
            // the window parses and checks the whole paste before sending one batch
            let links = strings(0).ok_or("Expected a list of links")?;
            json!(links.iter().map(|u| e.add(u)).collect::<Vec<_>>())
        }
        "sync" => json!(e.add(&s(0))),
        "sync_all" => json!(e.sync_all()),
        "pause" => {
            e.pause(a(0).as_u64(), a(1).as_bool().unwrap_or(true));
            Value::Null
        }
        "cancel" => {
            e.cancel(id(0)?);
            Value::Null
        }
        "skip_item" => {
            e.skip_item(id(0)?);
            Value::Null
        }
        "remove_item" => {
            e.remove_item(id(0)?);
            Value::Null
        }
        "remove" => {
            e.remove(id(0)?);
            Value::Null
        }
        "retry" => {
            e.retry(id(0)?, a(1).as_bool().unwrap_or(false))?;
            Value::Null
        }
        "retry_item" => {
            e.retry_item(id(0)?)?;
            Value::Null
        }
        "retry_failed" => json!(e.retry_failed()),
        "clear_finished" => {
            e.clear_finished();
            Value::Null
        }
        "history" => json!({"entries": e.history(), "upgradable": e.upgrade_candidates("flac").len(),
                            "upgradable_mp3": e.upgrade_candidates("mp3").len()}),
        "history_remove" => {
            e.history_remove(&s(0));
            Value::Null
        }
        "start_upgrade" => json!(e.start_upgrade(a(0).as_str().unwrap_or("flac"), None, None)),
        "download_songs" => json!(e.download_songs(&s(0), a(1).as_array().map(Vec::as_slice).unwrap_or(&[]))),
        "redownload" => json!(e.redownload(strings(0).unwrap_or_default())),

        // ---------------------------------------------------------------- tools
        "tool_status" => Value::Object(e.tool.lock().unwrap().clone()),
        "tool_cancel" => {
            e.tool_set("cancel", json!(true));
            Value::Null
        }
        "fix_library" => json!(e.fix_library()),
        "duplicates" => json!(e.duplicates()),
        "recycle" => json!(e.recycle(&s(0))?),
        "recycle_duplicates" => {
            let list = a(0).as_array().ok_or("Expected a list of files")?;
            let files: Vec<_> = list.iter().filter_map(|x| Some((x["path"].as_str()?.to_owned(), x["keep"].as_str().map(str::to_owned)))).collect();
            e.recycle_duplicates(&files)
        }
        "bad_files" => json!(e.bad_files()),
        "discover" => json!(e.discover()),
        "discover_cached" => e.discover_cached(),
        "smart_preview" => e.smart_preview(),
        "smart_playlists" => match e.refresh_playlists(None) {
            Ok(()) => json!(true),
            Err(err) => json!({"error": err}),
        },
        "ipod_drives" => json!(e.ipod_drives()),
        "ipod_plan" => e.ipod_plan(opt_str(0).as_deref()).unwrap_or_else(|err| json!({"error": err})),
        "ipod_sync" => e
            .ipod_sync(opt_str(0).as_deref(), strings(1), a(2).as_bool().unwrap_or(true), strings(3).unwrap_or_default())
            .unwrap_or_else(|err| json!({"error": err})),
        "ipod_eject" => e.ipod_eject(opt_str(0).as_deref()),

        // ---------------------------------------------------------------- files
        "open_file" => {
            let p = PathBuf::from(s(0));
            if !matches!(crate::paths::ext_lower(&p).as_str(), ".m3u8" | ".m3u") {
                return Err("Expected a playlist".into());
            }
            open_path(&p, false)?;
            Value::Null
        }
        "open_folder" => {
            let folder = opt_str(0).map(|p| crate::paths::expand_user(&p)).unwrap_or_else(root);
            std::fs::create_dir_all(&folder).map_err(|err| err.to_string())?;
            open_path(&folder, false)?;
            Value::Null
        }
        "show_file" => {
            open_path(Path::new(&s(0)), true)?;
            Value::Null
        }
        "open_log" => {
            open_path(e.log.path(), false)?;
            Value::Null
        }
        "copy_log" => match copy_text(&read_tail(e.log.path(), 500_000)) {
            Ok(()) => json!({"ok": true}),
            Err(err) => json!({"ok": false, "error": err}),
        },
        "project_page" => json!(open_url(PROJECT_PAGE).is_ok()),
        "install_helpers" => install_helpers(e),

        // ---------------------------------------------------------------- settings
        "get_settings" => settings(e),
        "save_settings" => {
            let mut values: Map<String, Value> = a(0).as_object().cloned().ok_or("Expected settings")?;
            // empty secret fields mean "keep what's saved"
            for k in ["slsk_password", "spotify_client_secret"] {
                if values.get(k).is_none_or(|v| v.as_str().unwrap_or("").is_empty()) {
                    values.remove(k);
                }
            }
            let st = &e.settings;
            let old_user = st.str("slsk_username");
            let old_share = st.bool("slsk_share_downloads");
            st.update(&values)?;
            if values.keys().any(|k| k.starts_with("spotify_")) {
                e.spotify.forget_token();
            }
            if values.contains_key("slsk_password") || old_user != st.str("slsk_username") {
                e.slsk.disconnect();
            } else if old_share != st.bool("slsk_share_downloads") && e.slsk.connected() {
                // sharing on or off needs a fresh login
                let sl = e.slsk.clone();
                std::thread::spawn(move || {
                    sl.disconnect();
                    sl.connect(true, true);
                });
            } else {
                e.slsk.apply_upload_limits(); // limits apply right away
            }
            settings(e)
        }
        "slsk_connect" => {
            e.slsk.disconnect();
            e.settings.retry_secret("slsk_password");
            let ok = e.slsk.connect(true, true);
            json!({"ok": ok, "status": e.slsk.status()})
        }
        "slsk_disconnect" => {
            e.slsk.disconnect();
            Value::Null
        }
        "spotify_login" => match e.spotify.login(&|u| {
            let _ = open_url(u);
        }) {
            Ok(()) => json!({"ok": true}),
            Err(err) => json!({"ok": false, "error": err}),
        },
        "spotify_playlists" => {
            e.settings.retry_secret("spotify_refresh_token");
            if !e.spotify.logged_in() {
                if e.settings.secret_locked("spotify_refresh_token") {
                    json!({"error": "Saved Spotify login is unavailable. Unlock it and try again."})
                } else {
                    json!({"error": "Log in to Spotify first (Settings > Spotify > Log in to Spotify...)."})
                }
            } else {
                match e.spotify.my_playlists() {
                    Ok(p) => json!({"playlists": p}),
                    Err(err) => json!({"error": err}),
                }
            }
        }
        "spotify_logout" => {
            e.settings.set("spotify_refresh_token", json!(""))?;
            e.spotify.forget_token();
            Value::Null
        }

        // ---------------------------------------------------------------- Listen
        "music_catalog" => e.listening.catalog(&root(), &e.library_snapshot()),
        "download_selection" => download_selection(e, a(0).as_u64(), a(1).as_u64())?,
        "song_path" => json!(e.listening.path(&s(0), &root())?),
        "song_cover" => json!(e.listening.cover(&s(0), a(1).as_bool().unwrap_or(false), &root())),
        "song_mark" => e.listening.mark(&s(0), &s(1))?,
        "song_reveal" => {
            open_path(&e.listening.path(&s(0), &root())?, true)?;
            Value::Null
        }
        "edit_mix" => e.listening.edit_mix(&s(0), &s(1), a(2))?,
        "save_session" => e.listening.save_session(a(0))?,
        _ => return Err("Unknown desktop operation".into()),
    })
}

fn settings(e: &Engine) -> Value {
    let s = &e.settings;
    let mut d = s.public();
    let found = |p: Option<PathBuf>| p.map(|p| p.display().to_string()).unwrap_or_default();
    d.insert("_found".into(), json!({"aria2c": found(s.aria2c()), "ffmpeg": found(s.ffmpeg_dir()), "yt_dlp": found(s.yt_dlp()), "deno": found(s.deno())}));
    // Reporting the saved session must never prompt for access to it.
    let logged_in = !s.str("spotify_client_id").is_empty() && d.get("spotify_refresh_token_set") == Some(&json!(true)) && d.get("spotify_refresh_token_locked") != Some(&json!(true));
    d.insert("_spotify_logged_in".into(), json!(logged_in));
    Value::Object(d)
}

/// The playable part of one download, keeping repeated songs and order.
fn download_selection(e: &Engine, job_id: Option<u64>, item_id: Option<u64>) -> Result<Value, String> {
    let lookup = Lookup::new(e.listening.paths.lock().unwrap().iter().map(|(k, p)| (path_key(p), k.clone())).collect());
    for job in e.jobs() {
        let items = job.items();
        if Some(job.id) != job_id && item_id.is_none_or(|iid| items.iter().all(|i| i.id != iid)) {
            continue;
        }
        let mut ids = Vec::new();
        let mut selected = None;
        for it in &items {
            let d = it.get();
            if !(d.status == "Done" || d.status == "Skipped") || d.file.is_empty() {
                continue;
            }
            if let Some(song) = lookup.get(&path_key(Path::new(&d.file))) {
                if Some(it.id) == item_id {
                    selected = Some(ids.len());
                }
                ids.push(song.clone());
            }
        }
        if !ids.is_empty() && (item_id.is_none() || selected.is_some()) {
            return Ok(json!({"ids": ids, "index": selected.unwrap_or(0)}));
        }
    }
    Err("Song unavailable in this library. Check the download folder.".into())
}

// ---------------------------------------------------------------------------- desktop helpers
/// Open a file or folder with its usual app, or show it in the file manager (`reveal`).
pub fn open_path(path: &Path, reveal: bool) -> Result<(), String> {
    let path = crate::paths::strip_verbatim(path.canonicalize().map_err(|_| "File not found.".to_string())?);
    let mut cmd = if cfg!(windows) {
        if reveal {
            #[cfg_attr(not(windows), allow(unused_mut))]
            let mut c = std::process::Command::new("explorer");
            // Explorer wants only the path in quotes; quoting the whole argument opens Documents
            #[cfg(windows)]
            std::os::windows::process::CommandExt::raw_arg(&mut c, format!("/select,\"{}\"", path.display()));
            c
        } else {
            let mut c = std::process::Command::new("explorer");
            c.arg(&path);
            c
        }
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("/usr/bin/open");
        if reveal {
            c.arg("-R");
        }
        c.arg(&path);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(if reveal { path.parent().unwrap_or(&path) } else { &path });
        c
    };
    cmd.stdin(std::process::Stdio::null()).spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Not a web link".into());
    }
    let mut cmd = if cfg!(windows) {
        let mut c = crate::procs::command("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("/usr/bin/open");
        c.arg(url);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(std::process::Stdio::null()).spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn read_tail(path: &Path, max: usize) -> String {
    let data = std::fs::read(path).unwrap_or_default();
    let start = data.len().saturating_sub(max);
    String::from_utf8_lossy(&data[start..]).into_owned()
}

/// Put text on the clipboard with the system's own tool.
fn copy_text(text: &str) -> Result<(), String> {
    let (program, args, bytes): (&str, &[&str], Vec<u8>) = if cfg!(windows) {
        ("clip", &[], text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect())
    } else if cfg!(target_os = "macos") {
        ("pbcopy", &[], text.as_bytes().to_vec())
    } else if crate::settings::which("wl-copy").is_some() {
        ("wl-copy", &[], text.as_bytes().to_vec())
    } else {
        ("xclip", &["-selection", "clipboard"], text.as_bytes().to_vec())
    };
    let mut cmd = crate::procs::command(program);
    cmd.args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    {
        use std::io::Write;
        let mut pipe = child.stdin.take().ok_or("no pipe")?;
        pipe.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() { Ok(()) } else { Err(format!("{program} failed")) }
}

/// Install the free helpers the app needs (ffmpeg, yt-dlp, Deno) with the system's installer.
fn install_helpers(e: &Engine) -> Value {
    let s = &e.settings;
    let ready = || s.ffmpeg_dir().is_some() && s.deno().is_some() && s.yt_dlp().is_some();
    if ready() {
        return json!({"ok": true, "msg": "Everything is already installed."});
    }
    if cfg!(windows) {
        let need: Vec<&str> = [("Gyan.FFmpeg", s.ffmpeg_dir().is_some()), ("DenoLand.Deno", s.deno().is_some()), ("yt-dlp.yt-dlp", s.yt_dlp().is_some())]
            .iter()
            .filter(|(_, ok)| !ok)
            .map(|(p, _)| *p)
            .collect();
        for pkg in &need {
            let mut cmd = crate::procs::command("winget");
            cmd.args(["install", "-e", "--id", pkg, "--accept-source-agreements", "--accept-package-agreements"]);
            if let Err(err) = crate::procs::output(&mut cmd, Duration::from_secs(900)) {
                return json!({"ok": false, "msg": format!("Couldn't install ({err}). Install them by hand: winget install {}", need.join(" "))});
            }
        }
    } else if cfg!(target_os = "macos") && crate::settings::which("brew").is_some() {
        let mut cmd = crate::procs::command("brew");
        cmd.args(["install", "ffmpeg", "deno", "aria2", "yt-dlp"]);
        match crate::procs::output(&mut cmd, Duration::from_secs(900)) {
            Ok(o) if o.status.success() => {}
            Ok(o) => return json!({"ok": false, "msg": String::from_utf8_lossy(&o.stderr).trim().to_owned()}),
            Err(err) => return json!({"ok": false, "msg": err.to_string()}),
        }
    } else {
        return json!({"ok": false, "msg": "Install ffmpeg, yt-dlp, deno and aria2 with your package manager."});
    }
    let ok = ready();
    json!({"ok": ok, "msg": if ok { "Installed." } else { "Installed, but not found yet: restart the app." }})
}
