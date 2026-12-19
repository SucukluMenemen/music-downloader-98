#![cfg_attr(
    all(not(debug_assertions), not(feature = "ui-smoke")),
    windows_subsystem = "windows"
)]

mod audio;
mod links;
mod portable;

use md98_core::engine::Engine;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use tauri::{Manager, State, WebviewWindow};

type Reply = Result<Value, String>;

/// The engine starts in the background (reading the library takes a moment); calls wait for it.
#[derive(Default)]
struct Core(Arc<OnceLock<Result<Arc<Engine>, String>>>);

/// The bundled helpers (yt-dlp, ffmpeg, aria2c, deno): beside the app on Windows, in
/// usr/lib/music-downloader-98 in the Linux AppImage, in Contents/Resources on a Mac.
fn tools_dir(resources: Option<&Path>) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let mut places: Vec<PathBuf> = resources.map(|r| vec![r.join("tools"), r.join("engine/tools")]).unwrap_or_default();
    places.extend([dir.join("tools"), dir.join("../lib/music-downloader-98/tools"), dir.join("../Resources/tools")]);
    places.into_iter().find(|d| d.is_dir()).map(|d| md98_core::paths::strip_verbatim(md98_core::paths::absolute(&d)))
}

fn open_engine(resources: Option<&Path>, portable_dir: Option<&Path>, connect: bool) -> Result<Arc<Engine>, String> {
    // while developing, helpers can sit in the checkout's tools/ folder
    let project = cfg!(debug_assertions)
        .then(|| Path::new(env!("CARGO_MANIFEST_DIR")).parent().map(Path::to_path_buf))
        .flatten();
    if let Some(dir) = portable_dir {
        // keep yt-dlp's and Deno's caches on the portable drive too
        std::env::set_var("DENO_DIR", dir.join("Cache/deno"));
        std::env::set_var("XDG_CACHE_HOME", dir.join("Cache"));
    }
    md98_core::paths::Paths::new(portable_dir, tools_dir(resources), project)
        .map_err(|e| format!("Could not open the app's data folder: {e}"))
        .and_then(|paths| Engine::start(paths, connect))
}

/// `--engine-check`: start the engine without a window and print what the packaging checks
/// need (helpers found, songs and a cover from the library), as JSON.
fn engine_check() -> i32 {
    let run = || -> Result<Value, String> {
        let portable = portable::detect().map_err(|e| e.to_string())?;
        let e = open_engine(None, portable.as_deref(), false)?;
        let call = |m: &str, a: Vec<Value>| md98_core::api::call(&e, m, &a);
        let settings = call("get_settings", vec![])?;
        let status = call("status", vec![json!(0)])?;
        let catalog = call("music_catalog", vec![])?;
        let tracks = catalog["tracks"].as_array().cloned().unwrap_or_default();
        let cover = match tracks.first() {
            Some(t) => call("song_cover", vec![t["id"].clone()])?,
            None => json!(""),
        };
        let out = json!({"found": settings["_found"], "output_dir": settings["output_dir"], "portable": settings["_portable"],
                         "jobs": status["jobs"], "titles": tracks.iter().map(|t| t["title"].clone()).collect::<Vec<_>>(),
                         "playlists": catalog["playlists"].as_array().map_or(0, |p| p.len()), "cover": cover,
                         "data_dir": e.paths.data_dir});
        e.shutdown();
        Ok(out)
    };
    match run() {
        Ok(v) => {
            println!("{v}");
            0
        }
        Err(e) => {
            eprintln!("Engine check failed: {e}");
            1
        }
    }
}

impl Core {
    fn start(&self, resources: &Path, portable_dir: Option<PathBuf>) {
        let cell = self.0.clone();
        let resources = resources.to_path_buf();
        std::thread::spawn(move || {
            let _ = cell.set(open_engine(Some(&resources), portable_dir.as_deref(), true));
        });
    }

    fn engine(&self) -> Result<Arc<Engine>, String> {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(r) = self.0.get() {
                return r.clone();
            }
            if Instant::now() > end {
                return Err("The download engine is still starting. Try again in a moment.".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    async fn call(&self, method: String, args: Vec<Value>) -> Reply {
        let cell = Core(self.0.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let engine = cell.engine()?;
            md98_core::api::call(&engine, &method, &args)
        })
        .await
        .map_err(|_| "The download engine hit an internal error.".to_string())?
    }
}

#[tauri::command]
async fn desktop(
    window: WebviewWindow,
    engine: State<'_, Core>,
    method: String,
    args: Vec<Value>,
) -> Reply {
    let result = match method.as_str() {
        "app_info" => {
            return Ok(json!({
                "version": window.app_handle().package_info().version.to_string(),
                "platform": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "revision": option_env!("GITHUB_SHA").or(option_env!("MD98_REVISION")),
            }))
        }
        #[cfg(feature = "ui-smoke")]
        "test_audio" => return Ok(json!(std::env::var_os("MD98_TEST_AUDIO").is_some())),
        #[cfg(feature = "ui-smoke")]
        "test_frame" => {
            return window
                .is_decorated()
                .map(|v| json!(v))
                .map_err(|e| e.to_string())
        }
        #[cfg(feature = "ui-smoke")]
        "test_log" => {
            eprintln!("UI: {}", args.first().and_then(Value::as_str).unwrap_or_default());
            return Ok(Value::Null);
        }
        #[cfg(feature = "ui-smoke")]
        "test_finished" => {
            eprintln!("Webview smoke: {}", args[0]);
            window
                .app_handle()
                .exit(if args[0] == "ok" { 0 } else { 1 });
            return Ok(Value::Null);
        }
        "add" | "sync" => {
            let urls = links::parse(args.first().and_then(Value::as_str).unwrap_or_default())?;
            if method == "sync" && urls.len() != 1 {
                return Err("Select one saved link to sync.".into());
            }
            let payload = if method == "add" {
                json!(urls)
            } else {
                json!(urls[0])
            };
            return engine.call(method, vec![payload]).await;
        }
        "song_path" => return Err("Internal catalog operation.".into()),
        "audio" => {
            let action = args
                .first()
                .and_then(Value::as_str)
                .ok_or("Missing player action")?;
            let options = args.get(1).cloned().unwrap_or(Value::Null);
            let player = window.state::<audio::Playback>();
            let path = if action == "load" {
                let key = options["id"]
                    .as_str()
                    .ok_or("Choose a song from Library.")?;
                let result = engine.call("song_path".into(), vec![json!(key)]).await?;
                Some(result.as_str().ok_or("Song not available.")?.into())
            } else {
                None
            };
            return player.run(action.to_owned(), path, options).await;
        }
        "fullscreen" => {
            let current = window.is_fullscreen().map_err(|e| e.to_string())?;
            if let Some(enabled) = args.first().and_then(Value::as_bool) {
                if enabled != current {
                    window.set_fullscreen(enabled).map_err(|e| e.to_string())?;
                }
            }
            return Ok(json!(current));
        }
        "native_frame" => window.set_decorations(args.first() == Some(&Value::Bool(true))),
        "minimize" => window.minimize(),
        "toggle_maximize" => {
            if window.is_maximized().unwrap_or(false) {
                window.unmaximize()
            } else {
                window.maximize()
            }
        }
        "resize" => {
            let size = |i: usize, min: f64| {
                args.get(i)
                    .and_then(Value::as_f64)
                    .unwrap_or(min)
                    .clamp(min, 16384.)
            };
            window.set_size(tauri::LogicalSize::new(size(0, 740.), size(1, 520.)))
        }
        "close" => window.close(),
        "confirm_change" => {
            let choice = rfd::AsyncMessageDialog::new()
                .set_title("Music Downloader 98")
                .set_description(args.first().and_then(Value::as_str).unwrap_or("Continue?"))
                .set_level(rfd::MessageLevel::Warning)
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show()
                .await;
            return Ok(json!(choice == rfd::MessageDialogResult::Ok));
        }
        "browse_folder" => {
            let folder = rfd::AsyncFileDialog::new().pick_folder().await;
            return Ok(json!(folder.map(|f| f.path().to_owned())));
        }
        _ => return engine.call(method, args).await,
    };
    result.map(|_| Value::Null).map_err(|e| e.to_string())
}

fn main() {
    if std::env::args().any(|a| a == "--engine-check") {
        std::process::exit(engine_check());
    }
    let builder = tauri::Builder::default();
    #[cfg(feature = "ui-smoke")]
    let builder = builder.on_page_load(|view, payload| {
        if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
            // MD98_UI_SCRIPT runs another script instead, for a manual walk through the screens
            let script = std::env::var_os("MD98_UI_SCRIPT")
                .and_then(|p| std::fs::read_to_string(p).ok())
                .unwrap_or_else(|| include_str!("../../tests/webview.js").to_owned());
            view.eval(&script).unwrap();
        }
    });
    builder
        .setup(|app| {
            let portable = portable::detect().map_err(|error| {
                rfd::MessageDialog::new()
                    .set_title("Portable storage unavailable")
                    .set_description(format!("Move the portable folder to a writable location and reopen the app. {error}"))
                    .set_level(rfd::MessageLevel::Error).show();
                error
            })?;
            app.manage(audio::Playback::spawn(app.handle().clone()));
            let core = Core::default();
            core.start(&app.path().resource_dir()?, portable.clone());
            app.manage(core);
            let mut window = tauri::WebviewWindowBuilder::from_config(app, &app.config().app.windows[0])?;
            #[cfg(feature = "ui-smoke")]
            { window = window.incognito(true); }
            if portable.is_some() {
                window = window.incognito(true)
                    .initialization_script("window.md98Portable = true;")
                    .title("Music Downloader 98 — Portable");
            }
            window.build()?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                // Always quit, even mid-download or mid-login: save and tidy up for a few
                // seconds at most, end the helpers (yt-dlp, ffmpeg, ...), then end the app.
                if let Some(Ok(engine)) = window.state::<Core>().0.get().cloned() {
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        engine.shutdown();
                        let _ = tx.send(());
                    });
                    let _ = rx.recv_timeout(Duration::from_secs(3));
                }
                md98_core::procs::kill_all();
                std::process::exit(0);
            }
        })
        .invoke_handler(tauri::generate_handler![desktop])
        .run(tauri::generate_context!())
        .expect("Could not start Music Downloader 98");
}
