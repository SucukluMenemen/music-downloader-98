//! Start the engine against the data folder in %APPDATA% (or $HOME config) and call a few
//! operations the window uses. `--slsk "Artist - Title"` also logs in and searches Soulseek.
use md98_core::{api, engine::Engine, paths::Paths};
use serde_json::{json, Value};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let slsk = args.iter().position(|a| a == "--slsk").and_then(|i| args.get(i + 1)).cloned();
    let paths = Paths::new(None, None, None).expect("data dir");
    println!("data: {}", paths.data_dir.display());
    let t = Instant::now();
    let e = Engine::start(paths, slsk.is_some()).expect("engine");
    println!("started in {:?}", t.elapsed());
    let call = |m: &str, a: Vec<Value>| {
        let t = Instant::now();
        let r = api::call(&e, m, &a);
        let text = match &r {
            Ok(v) => v.to_string(),
            Err(err) => format!("ERROR {err}"),
        };
        println!("{m} ({:?}): {}", t.elapsed(), text.chars().take(400).collect::<String>());
        r
    };
    call("status", vec![json!(0)]).ok();
    let s = call("get_settings", vec![]).unwrap();
    println!("found: {}", s["_found"]);
    call("history", vec![]).ok();
    let cat = call("music_catalog", vec![]).unwrap();
    println!("catalog: {} tracks, {} playlists", cat["tracks"].as_array().map_or(0, |a| a.len()), cat["playlists"].as_array().map_or(0, |a| a.len()));
    let t = Instant::now();
    let cat2 = api::call(&e, "music_catalog", &[]).unwrap();
    println!("catalog again: {:?}, {} tracks", t.elapsed(), cat2["tracks"].as_array().map_or(0, |a| a.len()));
    call("smart_preview", vec![]).ok();
    call("ipod_drives", vec![]).ok();
    call("discover_cached", vec![]).ok();
    if let Some(q) = slsk {
        call("slsk_connect", vec![]).ok();
        let (artist, title) = q.split_once(" - ").unwrap_or(("", &q));
        let track = md98_core::track::Track { artist: artist.into(), title: title.into(), ..Default::default() };
        let t = Instant::now();
        match e.slsk.search(&track) {
            Ok((q, res)) => {
                let files: usize = res.iter().map(|r| r.files.len()).sum();
                println!("search '{q}' ({:?}): {} users, {files} files", t.elapsed(), res.len());
                let c = md98_core::soulseek::rank(&track, &res, "best_mp3", 256);
                for x in c.iter().take(5) {
                    println!("  {:.1} {} {} {}", x.score, x.user, x.quality, x.path);
                }
                if args.iter().any(|a| a == "--download") {
                    for x in c.iter().take(4) {
                        let report = |u: md98_core::progress::Update| println!("    {:?} {}", u.frac, u.msg);
                        match e.slsk.download(&x.user, &x.path, x.size, &report, &|| false, true, &|| false) {
                            Ok(p) => {
                                println!("  downloaded {} ({} bytes)", p.display(), std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0));
                                let _ = std::fs::remove_file(p);
                                break;
                            }
                            Err(err) => println!("  {} failed: {err}", x.user),
                        }
                    }
                }
            }
            Err(err) => println!("search failed: {err}"),
        }
        println!("status: {}", e.slsk.status());
    }
    for line in e.log.since(0).0 {
        println!("log: {line}");
    }
    e.shutdown();
}
