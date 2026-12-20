//! The engine through the same operations the window calls, in a throwaway portable folder.
use md98_core::{api, engine::Engine, paths::Paths};
use serde_json::{json, Value};
use std::path::PathBuf;

fn folder(name: &str) -> PathBuf {
    let dir = md98_core::tempdir(&format!("md98-{name}-")).unwrap();
    md98_core::paths::strip_verbatim(dir.canonicalize().unwrap())
}

fn start(dir: &PathBuf) -> std::sync::Arc<Engine> {
    Engine::start(Paths::new(Some(dir), None, None).unwrap(), false).unwrap()
}

#[test]
fn portable_settings_import_and_restart() {
    let dir = folder("portable");
    // saved by the old version of the app
    std::fs::write(dir.join("settings.json"), r#"{"parallel_downloads": 5, "youtube_parallel": 6}"#).unwrap();
    std::fs::write(dir.join("history.json"), r#"[{"artist": "Mira", "title": "Dawn", "status": "done", "time": 1}]"#).unwrap();
    let e = start(&dir);
    let call = |m: &str, a: Vec<Value>| api::call(&e, m, &a).unwrap_or_else(|err| panic!("{m}: {err}"));
    let s = call("get_settings", vec![]);
    assert_eq!(s["parallel_downloads"], 5, "old settings were imported");
    assert_eq!(s["youtube_parallel"], 6);
    let music = PathBuf::from(s["output_dir"].as_str().unwrap());
    assert_eq!(music, dir.join("Music"), "portable music stays in the folder");
    assert!(dir.join("md98.sqlite").is_file());
    assert!(dir.join("settings.json").is_file(), "old files are left in place");
    assert!(!call("history", vec![]).to_string().is_empty());
    // portable mode keeps its own music folder whatever is sent
    let outside = folder("elsewhere");
    call("save_settings", vec![json!({"output_dir": outside.to_string_lossy(), "parallel_downloads": 2})]);
    assert_eq!(call("get_settings", vec![])["parallel_downloads"], 2, "saved in this run");
    assert_eq!(call("get_settings", vec![])["output_dir"].as_str().map(PathBuf::from), Some(dir.join("Music")));
    let st = call("status", vec![json!(0)]);
    assert!(st.get("jobs").is_some(), "status has jobs: {st}");
    let cat = call("music_catalog", vec![]);
    assert_eq!(cat["tracks"].as_array().map(|a| a.len()), Some(0));
    e.shutdown();
    drop(e);
    let e = start(&dir);
    assert_eq!(api::call(&e, "get_settings", &[]).unwrap()["parallel_downloads"], 2, "settings survive a restart");
    // changing the old file later doesn't import it again
    std::fs::write(dir.join("settings.json"), r#"{"parallel_downloads": 9}"#).unwrap();
    e.shutdown();
    drop(e);
    let e = start(&dir);
    assert_eq!(api::call(&e, "get_settings", &[]).unwrap()["parallel_downloads"], 2);
    e.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn unknown_and_unsafe_calls_are_refused() {
    let dir = folder("refuse");
    let e = start(&dir);
    assert!(api::call(&e, "no_such_method", &[]).is_err());
    assert_eq!(api::call(&e, "song_cover", &[json!("../md98.sqlite")]).unwrap_or_default(), json!(""), "no files outside the library");
    assert!(api::call(&e, "song_reveal", &[json!("../md98.sqlite")]).is_err());
    e.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

/// About `frames` * 26 ms of silent MP3 behind the given ID3v2.3 frames.
fn mp3(path: &std::path::Path, tag: &[(&[u8; 4], &[u8])], frames: usize) {
    let mut body = Vec::new();
    for (id, data) in tag {
        body.extend_from_slice(*id);
        body.extend_from_slice(&(data.len() as u32).to_be_bytes());
        body.extend_from_slice(&[0, 0]);
        body.extend_from_slice(data);
    }
    let n = body.len() as u32;
    let mut out = b"ID3\x03\x00\x00".to_vec();
    out.extend_from_slice(&[(n >> 21) as u8 & 127, (n >> 14) as u8 & 127, (n >> 7) as u8 & 127, n as u8 & 127]);
    out.extend(body);
    for _ in 0..frames {
        out.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x64]);
        out.extend_from_slice(&[0; 413]);
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, out).unwrap();
}

#[test]
fn odd_tags_dont_make_a_song_unreadable() {
    use md98_core::tags;
    let dir = folder("tags");
    let p = dir.join("a.mp3");
    // a rating cut short (found in real shared files): the whole file used to count as damaged
    mp3(&p, &[(b"TIT2", b"\0Re"), (b"TPE1", b"\0Mira"), (b"POPM", &[0, 0xAA])], 200);
    let b = tags::basic(&p).expect("readable");
    assert_eq!((b.title.as_str(), b.artist.as_str()), ("Re", "Mira"));
    assert!(b.duration > 4.0);
    tags::write_gain(&p, -3.0, 0.9).unwrap();
    assert!(tags::has_gain(&p));
    // a comment without a language code: nothing could be written to it
    mp3(&p, &[(b"TIT2", b"\0Re"), (b"COMM", b"\0\0\0\0\0hello")], 200);
    tags::write_gain(&p, -3.0, 0.9).unwrap();
    assert_eq!(tags::basic(&p).unwrap().title, "Re");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_paused_link_lets_the_others_go_on() {
    use md98_core::track::Track;
    let dir = folder("queue");
    let e = start(&dir);
    let call = |m: &str, a: Vec<Value>| api::call(&e, m, &a).unwrap_or_else(|err| panic!("{m}: {err}"));
    // no sources: a song that gets its turn fails at once, without the internet
    call("save_settings", vec![json!({"use_soulseek": false, "use_youtube": false, "parallel_downloads": 1})]);
    let old = dir.join("Music/Mira/Light/Dusk.mp3");
    mp3(&old, &[(b"TIT2", b"\0Dusk"), (b"TPE1", b"\0Mira")], 200);
    call("pause", vec![Value::Null, json!(true)]);
    assert_eq!(e.start_upgrade("repair", Some(vec![old.to_string_lossy().into_owned()]), None), 1);
    let songs = |p: &str, n: usize| (0..n).map(|i| Track::new("Nobody", format!("{p} {i}"))).collect::<Vec<_>>();
    let big = e.add_tracks("Big", songs("big", 20));
    let small = e.add_tracks("Small", songs("small", 2));
    let job = |id: u64| call("status", vec![json!(0)])["jobs"].as_array().unwrap().iter().find(|j| j["id"] == json!(id)).cloned().unwrap();
    assert!(job(small)["items"][0]["order"].is_null(), "paused songs have no place in line");
    // only the small one resumed: it runs although the big one came first
    call("pause", vec![json!(small), json!(false)]);
    for _ in 0..100 {
        if job(small)["counts"]["Failed"] == json!(2) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(job(small)["counts"]["Failed"], json!(2), "the small link finished");
    assert_eq!(job(big)["counts"]["Queued"], json!(20), "the big one is still paused");
    assert_eq!(call("retry_failed", vec![]), json!(2));
    e.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)] // the others need a desktop's trash
#[test]
fn removing_duplicates_keeps_playlists_working() {
    let dir = folder("dupes");
    let e = start(&dir);
    let music = dir.join("Music");
    let (keep, extra) = (music.join("Mira/Light/Dusk.mp3"), music.join("Mira/Singles/Dusk.mp3"));
    mp3(&keep, &[(b"TIT2", b"\0Dusk"), (b"TPE1", b"\0Mira")], 220);
    mp3(&extra, &[(b"TIT2", b"\0Dusk"), (b"TPE1", b"\0Mira")], 200);
    let list = music.join("Playlists/Mix.m3u8");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(&list, "#EXTM3U\n../Mira/Singles/Dusk.mp3\n").unwrap();
    let (k, x) = (keep.to_string_lossy().into_owned(), extra.to_string_lossy().into_owned());
    let r = api::call(&e, "recycle_duplicates", &[json!([{"path": x, "keep": k}])]).unwrap();
    assert_eq!(r, json!({"moved": [x], "errors": []}));
    assert!(keep.is_file() && !extra.exists());
    let text = std::fs::read_to_string(&list).unwrap().replace('\\', "/");
    assert!(text.contains("Mira/Light/Dusk.mp3") && !text.contains("Singles"), "{text}");
    // nothing outside the music folder
    let other = dir.join("other.mp3");
    std::fs::write(&other, b"x").unwrap();
    let r = api::call(&e, "recycle_duplicates", &[json!([{"path": other.to_string_lossy(), "keep": null}])]).unwrap();
    assert_eq!(r["moved"], json!([]));
    assert!(other.exists());
    e.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn duplicates_keep_the_plain_name_and_the_album() {
    let dir = folder("keep");
    let song: &[(&[u8; 4], &[u8])] = &[(b"TIT2", b"\0Dusk"), (b"TPE1", b"\0Mira")];
    // the numbered and Singles copies are larger, but the sound is the same
    for (name, frames) in [("Light/Dusk.mp3", 200), ("Light/Dusk (2).mp3", 204), ("Light/Dusk (3).mp3", 206), ("Singles/Dusk.mp3", 208)] {
        mp3(&dir.join("Mira").join(name), song, frames);
    }
    let groups = md98_core::extras::find_duplicates(&dir, &|| false);
    assert_eq!(groups.len(), 1);
    let names: Vec<_> = groups[0].iter().map(|p| p.strip_prefix(dir.join("Mira")).unwrap().to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(names, ["Light/Dusk.mp3", "Singles/Dusk.mp3", "Light/Dusk (3).mp3", "Light/Dusk (2).mp3"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A Rockbox database (index and file names) with [(path, plays, rating, deleted)].
fn rockbox_db(dir: &std::path::Path, songs: &[(&str, i32, i32, bool)]) {
    std::fs::create_dir_all(dir).unwrap();
    let (mut idx, mut names) = (Vec::new(), Vec::new());
    let int = |out: &mut Vec<u8>, n: i32| out.extend_from_slice(&n.to_le_bytes());
    for n in [0x54434810, songs.len() as i32 * 96, songs.len() as i32, 99, 1, 0] {
        int(&mut idx, n);
    }
    for n in [0x54434810, 0, songs.len() as i32] {
        int(&mut names, n);
    }
    for (i, (path, plays, rating, deleted)) in songs.iter().enumerate() {
        for tag in 0..23 {
            int(&mut idx, match tag { 4 => names.len() as i32, 15 => *plays, 16 => *rating, _ => 7 });
        }
        int(&mut idx, *deleted as i32);
        int(&mut names, path.len() as i32 + 1);
        int(&mut names, i as i32);
        names.extend_from_slice(path.as_bytes());
        names.push(0);
    }
    std::fs::write(dir.join("database_idx.tcd"), idx).unwrap();
    std::fs::write(dir.join("database_4.tcd"), names).unwrap();
}

#[test]
fn ipod_plays_and_ratings_reach_the_library() {
    let dir = folder("ipod");
    let e = start(&dir);
    let music = dir.join("Music");
    let tag = |t: &'static [u8]| [(b"TIT2", t), (b"TPE1", &b"\0x"[..])];
    mp3(&music.join("Şebnem Ferah/Kelebek/Sigara.mp3"), &tag(b"\0Sigara"), 200);
    mp3(&music.join("Mira/Light/Dusk.mp3"), &tag(b"\0Dusk"), 200);
    mp3(&music.join("Mira/Light/Dawn.mp3"), &tag(b"\0Dawn"), 200);
    let pod = dir.join("pod");
    let rb = pod.join(".rockbox");
    rockbox_db(&rb, &[
        ("/<HDD0>/Music/Sebnem Ferah/Kelebek/Sigara.mp3", 5, 9, false),
        ("/Music/Mira/Old name/Dusk.mp3", 2, 0, false),
        ("/Music/Mira/Light/Dawn.mp3", 50, 10, true),
    ]);
    std::fs::write(rb.join("playback.log"), "# log\n1734536354:200000:210000:/<HDD0>/Music/Sebnem Ferah/Kelebek/Sigara.mp3\n1734536355:1000:210000:/Music/Mira/Light/Dawn.mp3\n").unwrap();
    std::fs::write(rb.join("database_changelog.txt"), "## Changelog version 1\nartist=\"Mira\" filename=\"/<HDD0>/Music/Dawn.mp3\" playcount=\"3\" rating=\"6\" lastplayed=\"12\" \n").unwrap();
    let import = || md98_core::libtools::import_plays(&e.store, &pod).unwrap();
    import();
    let song = |title: &str| {
        let c = api::call(&e, "music_catalog", &[]).unwrap();
        c["tracks"].as_array().unwrap().iter().find(|t| t["title"] == json!(title)).cloned().unwrap()
    };
    let got = |title: &str| { let t = song(title); (t["plays"].as_i64().unwrap(), t["rating"].as_i64().unwrap()) };
    assert_eq!(got("Sigara"), (5, 9), "plain letters on the iPod");
    assert_eq!(got("Dusk"), (2, 0), "another folder on the iPod");
    assert_eq!(got("Dawn"), (3, 6), "the export file, and not the removed entry");
    assert_eq!(song("Dusk")["quality"], json!("MP3 128k"));
    assert_eq!(import(), (0, 2, 1), "nothing is counted twice");
    // a rating chosen here stays until the iPod's changes
    let id = song("Sigara")["id"].clone();
    assert_eq!(api::call(&e, "song_mark", &[id.clone(), json!("rate:4")]).unwrap(), json!(4));
    assert!(api::call(&e, "song_mark", &[id.clone(), json!("rate:11")]).is_err());
    api::call(&e, "song_mark", &[id, json!("played")]).unwrap();
    import();
    assert_eq!(got("Sigara"), (6, 4));
    rockbox_db(&rb, &[("/Music/Sebnem Ferah/Kelebek/Sigara.mp3", 6, 8, false)]);
    import();
    assert_eq!(got("Sigara"), (7, 8));
    e.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}
