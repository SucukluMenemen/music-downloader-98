#![cfg_attr(
    all(not(debug_assertions), not(feature = "ui-smoke")),
    windows_subsystem = "windows"
)]

mod audio;
mod links;
mod portable;

use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{ChildStdin, Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tauri::{Manager, State, WebviewWindow};
use tokio::sync::oneshot;

type Reply = Result<Value, String>;
type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Reply>>>>;

struct Engine {
    input: Mutex<Option<ChildStdin>>,
    pending: Pending,
    next: AtomicU64,
}

impl Engine {
    fn launch(resources: &Path, portable_dir: Option<&Path>) -> std::io::Result<Self> {
        let helper = resources
            .join("engine")
            .join(if cfg!(windows) { "md98.exe" } else { "md98" });
        let mut cmd = if helper.is_file() {
            Command::new(helper)
        } else {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
            let python = if cfg!(windows) {
                ".venv/Scripts/python.exe"
            } else {
                ".venv/bin/python"
            };
            let mut cmd = Command::new(root.join(python));
            cmd.arg("-u").arg(root.join("app/desktop.py"));
            cmd
        };
        cmd.env_remove("MD98_PORTABLE_DIR");
        if let Some(dir) = portable_dir {
            cmd.env("MD98_PORTABLE_DIR", dir)
                .env("DENO_DIR", dir.join("Cache/deno"))
                .env("XDG_CACHE_HOME", dir.join("Cache"));
        }
        let tools = resources.join("engine/tools");
        if tools.is_dir() {
            let mut paths = vec![tools];
            paths.extend(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            ));
            cmd.env(
                "PATH",
                std::env::join_paths(paths).map_err(std::io::Error::other)?,
            );
        } else {
            #[cfg(target_os = "macos")]
            cmd.env(
                "PATH",
                format!(
                    "/opt/homebrew/bin:/usr/local/bin:{}",
                    std::env::var("PATH").unwrap_or_default()
                ),
            );
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let mut child = cmd
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let input = Mutex::new(child.stdin.take());
        let output = child.stdout.take().unwrap();
        let pending: Pending = Default::default();
        let requests = pending.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(mut msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let Some(id) = msg["id"].as_u64() else {
                    continue;
                };
                if let Some(tx) = requests.lock().unwrap().remove(&id) {
                    let result = match msg["error"].as_str() {
                        Some(e) => Err(e.to_owned()),
                        None => Ok(msg["result"].take()),
                    };
                    let _ = tx.send(result);
                }
            }
            requests.lock().unwrap().clear();
            let _ = child.wait();
        });
        Ok(Self {
            input,
            pending,
            next: AtomicU64::new(1),
        })
    }

    async fn call(&self, method: String, args: Vec<Value>) -> Reply {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let request = json!({"id":id,"method":method,"args":args});
        let sent = self
            .input
            .lock()
            .unwrap()
            .as_mut()
            .is_some_and(|pipe| writeln!(pipe, "{request}").is_ok());
        if !sent {
            self.pending.lock().unwrap().remove(&id);
            return Err("Download engine unavailable. Restart the app.".into());
        }
        let timeout = match method.as_str() {
            "install_helpers" => 1900,
            "status" => 15,
            _ => 300,
        };
        let response = tokio::time::timeout(Duration::from_secs(timeout), rx).await;
        self.pending.lock().unwrap().remove(&id);
        response
            .map_err(|_| format!("{method} timed out"))?
            .map_err(|_| "Download engine stopped".to_string())?
    }
}

#[tauri::command]
async fn desktop(
    window: WebviewWindow,
    engine: State<'_, Engine>,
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
    let builder = tauri::Builder::default();
    #[cfg(feature = "ui-smoke")]
    let builder = builder.on_page_load(|view, payload| {
        if matches!(payload.event(), tauri::webview::PageLoadEvent::Finished) {
            view.eval(include_str!("../../tests/webview.js")).unwrap();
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
            app.manage(Engine::launch(&app.path().resource_dir()?, portable.as_deref())?);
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
                // EOF gives the engine a chance to cancel downloads and reap its helpers.
                window.state::<Engine>().input.lock().unwrap().take();
            }
        })
        .invoke_handler(tauri::generate_handler![desktop])
        .run(tauri::generate_context!())
        .expect("Could not start Music Downloader 98");
}
