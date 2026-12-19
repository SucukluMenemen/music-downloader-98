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
