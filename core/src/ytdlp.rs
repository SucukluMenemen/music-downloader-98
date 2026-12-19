//! YouTube through the standalone yt-dlp program (with aria2c for faster downloads when present).
use crate::procs;
use crate::progress::{Check, Report, Update};
use crate::settings::{which, Settings};
use crate::text::{norm, words};
use crate::track::Track;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// aria2c's built-in DNS can ask these servers directly (the PC's own lookup was slow).
pub const DNS_SERVERS: &[&str] = &["192.168.1.1", "1.1.1.1", "8.8.8.8"];

fn program(s: &Settings) -> Result<PathBuf, String> {
    s.yt_dlp().ok_or_else(|| "yt-dlp not found. Use Settings > Install helpers, or set its path.".to_string())
}

/// Options every yt-dlp run gets.
fn base(s: &Settings) -> Result<Command, String> {
    let mut cmd = procs::command(program(s)?);
    cmd.env("PYTHONUTF8", "1").env("PYTHONIOENCODING", "utf-8");
    // IPv4 only: YouTube over IPv6 was several times slower on this connection.
    cmd.args(["--ignore-config", "--no-warnings", "--source-address", "0.0.0.0"]);
    if let Some(deno) = s.deno() {
        cmd.arg("--js-runtimes").arg(format!("deno:{}", deno.display()));
    } else if let Some(node) = which(&crate::settings::exe_name("node")) {
        cmd.arg("--js-runtimes").arg(format!("node:{}", node.display()));
    }
    if let Some(ff) = s.ffmpeg_dir() {
        cmd.arg("--ffmpeg-location").arg(ff);
    }
    Ok(cmd)
}

fn last_error(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.lines().filter(|l| !l.trim().is_empty()).collect();
    let line = lines.iter().rev().find(|l| l.starts_with("ERROR")).or(lines.last()).copied().unwrap_or("yt-dlp failed");
    line.trim_start_matches("ERROR: ").chars().take(300).collect()
}

fn run_json(mut cmd: Command, timeout: u64) -> Result<Value, String> {
    let out = procs::output(&mut cmd, Duration::from_secs(timeout)).map_err(|e| format!("yt-dlp: {e}"))?;
    if !out.status.success() {
        return Err(last_error(&String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("yt-dlp gave no readable answer ({e})"))
}

/// Link info without downloading. `flat`: list a playlist's videos without reading each one.
pub fn info(s: &Settings, url: &str, flat: bool, single: bool) -> Result<Value, String> {
    let mut cmd = base(s)?;
    cmd.args(["-J", "--skip-download"]);
    if flat {
        cmd.arg("--flat-playlist");
    }
    if single {
        cmd.arg("--no-playlist");
    }
    cmd.arg(url);
    run_json(cmd, 300)
}

/// Pick the best YouTube video for a track. Fills in artist and title for a search link.
pub fn find_video(s: &Settings, track: &mut Track) -> Result<Option<String>, String> {
    if !track.youtube_url.is_empty() {
        return Ok(Some(track.youtube_url.clone()));
    }
    static FEAT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\s*[\(\[]feat.*?[\)\]]").unwrap());
    let artist = track.artists.first().cloned().unwrap_or_else(|| track.artist.clone());
    let title = FEAT.replace_all(&track.title, "").into_owned();
    let q = if artist.is_empty() { format!("{title} audio") } else { format!("{artist} - {title} audio") };
    let res = info(s, &format!("ytsearch8:{q}"), true, false)?;
    let tw: HashSet<String> = words(&title).into_iter().collect();
    let aw: HashSet<String> = words(&artist).into_iter().collect();
    let own = norm(&track.title);
    let mut best: Option<&Value> = None;
    let mut best_score = f64::MIN;
    for e in res["entries"].as_array().into_iter().flatten() {
        if e.is_null() {
            continue;
        }
        let et = norm(e["title"].as_str().unwrap_or(""));
        let ch = e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or("");
        let ew: HashSet<String> = et.split(' ').chain(norm(ch).split(' ').collect::<Vec<_>>()).map(str::to_owned).collect();
        let mut score = 30.0 * tw.intersection(&ew).count() as f64 / tw.len().max(1) as f64;
        score += 15.0 * aw.intersection(&ew).count() as f64 / aw.len().max(1) as f64;
        if ch.ends_with(" - Topic") {
            score += 25.0;
        }
        if et.contains("audio") {
            score += 5.0;
        }
        for bad in ["live", "remix", "cover", "karaoke", "sped up", "slowed", "reaction", "8d", "nightcore", "instrumental"] {
            if et.contains(bad) && !own.contains(bad) {
                score -= 25.0;
            }
        }
        if let (true, Some(d)) = (track.duration > 0.0, e["duration"].as_f64()) {
            let diff = (d - track.duration).abs();
            score -= if diff > 15.0 { 40.0 } else { diff };
        }
        if score > best_score {
            best = Some(e);
            best_score = score;
        }
    }
    let Some(best) = best else { return Ok(None) };
    if track.artist.is_empty() {
        // came from a search link: name the song after what was found
        let ch = best["channel"].as_str().or(best["uploader"].as_str()).unwrap_or("");
        let (a, t) = crate::resolver::split_title(best["title"].as_str().unwrap_or(""), ch);
        track.artist = a;
        track.title = t;
        track.duration = best["duration"].as_f64().unwrap_or(0.0);
    }
    Ok(Some(video_url(best)))
}

pub fn video_url(e: &Value) -> String {
    match e["url"].as_str() {
        Some(u) if u.starts_with("http") => u.to_owned(),
        _ => format!("https://www.youtube.com/watch?v={}", e["id"].as_str().unwrap_or("")),
    }
}

/// MP3 bitrate that keeps what YouTube's stream has: ~1.4x for Opus and ~1.2x for AAC, rounded up
/// to a standard MP3 bitrate.
pub fn match_bitrate(acodec: &str, abr: f64) -> u32 {
    let factor = if acodec.starts_with("opus") { 1.4 } else { 1.2 };
    let want = abr * factor;
    [128, 160, 192, 224, 256, 320].into_iter().find(|b| *b as f64 >= want).unwrap_or(320)
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase()).unwrap_or_default()
}

fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            !n.ends_with(".mp3") && !n.ends_with(".aria2") && !n.ends_with(".json")
        })
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

/// Download the best audio as MP3 into a temporary folder; returns the file.
pub fn download(s: &Settings, url: &str, progress: Report, cancelled: Check, paused: Check) -> Result<PathBuf, String> {
    let setting = match s.get("youtube_mp3_kbps") {
        Value::String(v) if !v.is_empty() => v,
        Value::Number(n) => n.to_string(),
        _ => "auto".into(),
    };
    let tmp = crate::tempdir("md98_")?;
    // Read the video's formats first: the size and codec show progress with aria2c, and "auto"
    // picks the MP3 bitrate from the stream's.
    let mut cmd = base(s)?;
    cmd.args(["-J", "-f", "bestaudio/best", "--no-playlist", url]);
    let meta = run_json(cmd, 120)?;
    if cancelled() {
        return Err("cancelled".into());
    }
    let info_file = tmp.join("info.json");
    std::fs::write(&info_file, meta.to_string()).map_err(|e| e.to_string())?;
    let acodec = meta["acodec"].as_str().unwrap_or("").split('.').next().unwrap_or("").to_owned();
    let abr = meta["abr"].as_f64().unwrap_or(0.0);
    let kbps = if setting == "auto" {
        if abr > 0.0 { match_bitrate(&acodec, abr).to_string() } else { "192".into() }
    } else {
        setting.clone()
    };
    let quality = if !acodec.is_empty() && abr > 0.0 {
        format!("MP3 {kbps} ← YT {} {:.0}k", cap(&acodec), abr)
    } else {
        format!("MP3 {kbps}")
    };
    let total = meta["filesize"].as_u64().or(meta["filesize_approx"].as_f64().map(|f| f as u64)).unwrap_or(0);
    let limit = s.i64("max_download_kbps").max(0) / s.i64("youtube_parallel").max(1);
    let aria = s.aria2c();
    let attempt = |use_aria: bool| -> Result<(), String> {
        let mut cmd = base(s)?;
        cmd.arg("--load-info-json").arg(&info_file);
        cmd.args(["-f", "bestaudio/best", "--no-playlist", "-x", "--audio-format", "mp3", "--audio-quality"]);
        cmd.arg(format!("{kbps}K"));
        cmd.arg("-o").arg(tmp.join("%(id)s.%(ext)s"));
        cmd.args(["--newline", "--progress", "--progress-template"]);
        cmd.arg("download:MD98 %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(progress.speed)s %(progress.eta)s");
        if limit > 0 {
            cmd.arg("-r").arg(format!("{limit}K"));
        }
        if let (true, Some(a)) = (use_aria, &aria) {
            let mut args = vec!["-x 4", "-s 4", "-k 1M", "--console-log-level=warn", "--summary-interval=0", "--async-dns=true"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            args.push(format!("--async-dns-server={}", DNS_SERVERS.join(",")));
            if limit > 0 {
                args.push(format!("--max-download-limit={limit}K"));
            }
            cmd.arg("--downloader").arg(a);
            cmd.arg("--downloader-args").arg(format!("aria2c:{}", args.join(" ")));
        }
        run_download(cmd, &tmp, use_aria && aria.is_some(), total, &quality, progress, cancelled, paused)
    };
    let mut result = attempt(true);
    if result.is_err() && !cancelled() && aria.is_some() {
        // aria2c can't handle every stream type; try again with yt-dlp's own downloader
        result = attempt(false);
    }
    if cancelled() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err("cancelled".into());
    }
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    let mp3 = std::fs::read_dir(&tmp)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mp3")));
    mp3.ok_or_else(|| "yt-dlp produced no file".to_string())
}

#[allow(clippy::too_many_arguments)]
fn run_download(
    mut cmd: Command,
    tmp: &Path,
    with_aria: bool,
    total: u64,
    quality: &str,
    progress: Report,
    cancelled: Check,
    paused: Check,
) -> Result<(), String> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = procs::spawn(&mut cmd).map_err(|e| format!("yt-dlp: {e}"))?;
    let pid = child.id();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let errors = Arc::new(Mutex::new(String::new()));
    let err_sink = errors.clone();
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        *err_sink.lock().unwrap() = s;
    });
    // (downloaded, total, speed, eta, converting)
    let state: Arc<Mutex<(u64, u64, f64, Option<f64>, bool)>> = Arc::new(Mutex::new((0, 0, 0.0, None, false)));
    let st = state.clone();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(rest) = line.strip_prefix("MD98 ") {
                let f: Vec<&str> = rest.split(' ').collect();
                let n = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok());
                let mut g = st.lock().unwrap();
                g.0 = n(0).unwrap_or(0.0) as u64;
                g.1 = n(1).or(n(2)).unwrap_or(0.0) as u64;
                g.2 = n(3).unwrap_or(0.0);
                g.3 = n(4);
            } else if line.starts_with("[ExtractAudio]") {
                st.lock().unwrap().4 = true;
            }
        }
    });
    let mut suspended = false;
    let mut samples: Vec<(Instant, u64)> = Vec::new();
    let status = loop {
        if let Ok(Some(status)) = child.try_wait() {
            break status;
        }
        if cancelled() {
            procs::kill_tree(pid);
            let _ = child.wait();
            procs::forget(pid);
            return Err("cancelled".into());
        }
        let want_pause = paused();
        if want_pause != suspended {
            suspended = want_pause;
            procs::suspend_tree(pid, suspended);
        }
        if suspended {
            progress(Update::new(None, "Paused").idle());
            samples.clear();
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        let (done, tot, speed, eta, converting) = *state.lock().unwrap();
        if converting {
            progress(Update::new(Some(0.99), "Converting to MP3...").quality(quality).idle());
        } else if with_aria {
            let got = dir_bytes(tmp);
            if got > 0 {
                let now = Instant::now();
                samples.push((now, got));
                samples.retain(|s| now.duration_since(s.0).as_secs_f64() <= 3.0);
                let dt = now.duration_since(samples[0].0).as_secs_f64();
                let sp = if dt > 0.4 { (got - samples[0].1.min(got)) as f64 / dt } else { 0.0 };
                let frac = if total > 0 { (got as f64 / total as f64).min(0.99) } else { 0.0 };
                let eta = if sp > 0.0 && total > 0 { Some(total.saturating_sub(got) as f64 / sp) } else { None };
                progress(Update::new(Some(frac), format!("YouTube {:.0}% (aria2c)", frac * 100.0)).quality(quality).size(total).speed(sp).eta(eta));
            }
        } else if tot > 0 || done > 0 {
            let frac = if tot > 0 { done as f64 / tot as f64 } else { 0.0 };
            let msg = if tot > 0 { format!("YouTube {:.0}%", frac * 100.0) } else { "YouTube downloading...".into() };
            progress(Update::new(Some(frac), msg).quality(quality).size(tot).speed(speed).eta(eta));
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    procs::forget(pid);
    if status.success() {
        Ok(())
    } else {
        std::thread::sleep(Duration::from_millis(100));
        Err(last_error(&errors.lock().unwrap()))
    }
}
