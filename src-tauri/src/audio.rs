//! Native playback. The UI can request catalog IDs only. No localhost server, URL
//! handler or webview file permission is needed, even for long, lossless tracks.
use crate::Reply;
use rodio::{Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, Source};
use serde_json::{json, Value};
use std::{
    fs::File,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
        Arc,
    },
    time::{Duration, Instant},
};
use tauri::Emitter;
use tokio::sync::oneshot;

struct Request {
    command: String,
    path: Option<PathBuf>,
    options: Value,
    result: oneshot::Sender<Reply>,
}

pub struct Playback(mpsc::SyncSender<Request>);

impl Playback {
    pub fn spawn(app: tauri::AppHandle) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Request>(32);
        std::thread::spawn(move || {
            // Keep the OS device on one worker. Idle download sessions never open it.
            let mut audio = Transport::default();
            let mut idle = Instant::now();
            loop {
                let active = audio.track.as_ref().is_some_and(|t| !t.player.is_paused());
                let interval = if active { 50 } else { 1000 };
                match rx.recv_timeout(Duration::from_millis(interval)) {
                    Ok(request) => {
                        let result = audio.run(&request.command, request.path, &request.options);
                        let _ = request.result.send(result);
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => (),
                }
                if audio.disconnected.swap(false, Ordering::Relaxed) {
                    if let Some(track) = audio.track.take() {
                        let _ = app.emit("audio-unavailable", track.serial);
                    }
                    audio.device = None;
                }
                if let Some(track) = &audio.track {
                    idle = Instant::now();
                    if track.player.empty() {
                        let _ = app.emit("track-ended", track.serial);
                        audio.track = None;
                    }
                } else if idle.elapsed() > Duration::from_secs(3) {
                    audio.device = None;
                }
            }
        });
        Self(tx)
    }

    pub async fn run(&self, command: String, path: Option<PathBuf>, options: Value) -> Reply {
        let (result, rx) = oneshot::channel();
        self.0
            .try_send(Request {
                command,
                path,
                options,
                result,
            })
            .map_err(|_| "Player busy. Try again.")?;
        tokio::time::timeout(Duration::from_secs(15), rx)
            .await
            .map_err(|_| "Audio device timed out.")?
            .map_err(|_| "Player stopped. Restart Music Downloader 98.".to_owned())?
    }
}

struct Playing {
    player: Player,
    serial: u64,
    offset: f64,
    length: f64,
}

#[derive(Default)]
struct Transport {
    track: Option<Playing>,
    device: Option<MixerDeviceSink>,
    disconnected: Arc<AtomicBool>,
}

impl Transport {
    fn player(&mut self) -> Result<Player, String> {
        // Hosted runners can lack a sound card. Still exercise the real decoder,
        // mixer, elapsed time, pause, seek and end events with a clocked output.
        #[cfg(any(test, feature = "ui-smoke"))]
        if std::env::var_os("MD98_TEST_AUDIO").is_some() {
            let (mixer, mut output) =
                rodio::mixer::mixer(1.try_into().unwrap(), 44100.try_into().unwrap());
            let player = Player::connect_new(&mixer);
            std::thread::spawn(move || {
                // A sound card consumes 441 mono frames every 10 ms. Use
                // absolute deadlines so late wakes on shared runners do not
                // accumulate into slower and slower playback.
                let mut next = Instant::now();
                while output.nth(440).is_some() {
                    next += Duration::from_millis(10);
                    if let Some(delay) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(delay);
                    }
                }
            });
            return Ok(player);
        }
        if self.device.is_none() {
            // Some Bluetooth outputs reject a fixed 50 ms buffer. Keep the system's
            // buffer and never silently switch from headphones to a different device.
            let disconnected = self.disconnected.clone();
            let mut device = DeviceSinkBuilder::from_default_device()
                .and_then(|b| {
                    b.with_buffer_size(rodio::cpal::BufferSize::Default)
                        .with_error_callback(move |error| {
                            use rodio::CpalErrorKind::{DeviceNotAvailable, HostUnavailable};
                            if matches!(error.kind(), DeviceNotAvailable | HostUnavailable) {
                                disconnected.store(true, Ordering::Relaxed);
                            }
                        })
                        .open_stream()
                })
                .map_err(|e| {
                    eprintln!("Output device: {e:?}");
                    "No audio output is available. Check the system output device."
                })?;
            device.log_on_drop(false);
            self.device = Some(device);
        }
        Ok(Player::connect_new(self.device.as_ref().unwrap().mixer()))
    }

    fn run(&mut self, command: &str, path: Option<PathBuf>, options: &Value) -> Reply {
        let gain = || options["volume"].as_f64().unwrap_or(0.7).clamp(0., 1.) as f32;
        let serial = options["serial"].as_u64().unwrap_or_default();
        match command {
            "load" => {
                self.track = None;
                let file = File::open(path.ok_or("Choose a song from Library.")?)
                    .map_err(|_| "Cannot open this song. Refresh Library and try again.")?;
                let mut source = Decoder::try_from(file).map_err(|_| {
                    "Cannot decode this song. Check its format or try a different file."
                })?;
                let length = source
                    .total_duration()
                    .map(|d| d.as_secs_f64())
                    .unwrap_or_default();
                let mut offset = options["position"]
                    .as_f64()
                    .unwrap_or_default()
                    .clamp(0., 604800.);
                if length > 0. && offset >= length {
                    offset = (length - 0.05).max(0.);
                }
                if offset > 0. {
                    // Seek before attaching, off the audio callback and the UI thread.
                    source
                        .try_seek(Duration::from_secs_f64(offset))
                        .map_err(|_| "This file cannot seek to that position.")?;
                }
                let player = self.player()?;
                player.set_volume(gain());
                if options["paused"] == true {
                    player.pause();
                }
                player.append(source);
                self.track = Some(Playing {
                    player,
                    serial,
                    offset,
                    length,
                });
            }
            "stop" => {
                self.track = None;
                return Ok(Value::Null);
            }
            _ => {
                let Some(t) = &self.track else {
                    return Ok(Value::Null);
                };
                if t.serial != serial {
                    return Ok(Value::Null);
                }
                match command {
                    "play" => t.player.play(),
                    "pause" => t.player.pause(),
                    "volume" => t.player.set_volume(gain()),
                    "position" => (),
                    _ => return Err("Unknown playback action.".into()),
                }
            }
        }
        let t = self.track.as_ref().unwrap();
        Ok(json!({
            "serial": t.serial, "duration": t.length,
            "position": t.offset + t.player.get_pos().as_secs_f64(),
            "paused": t.player.is_paused()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_or_invalid_audio_before_opening_a_device() {
        let mut transport = Transport::default();
        assert!(transport.run("load", None, &json!({})).is_err());
        assert!(transport
            .run("load", Some("Cargo.toml".into()), &json!({}))
            .is_err());
        assert!(transport.device.is_none());
        assert_eq!(
            transport.run("position", None, &json!({})).unwrap(),
            Value::Null
        );
    }

    #[test]
    #[ignore = "Requires a local library index in MD98_AUDIO_INDEX"]
    fn library_decoders() {
        let path = std::env::var_os("MD98_AUDIO_INDEX").unwrap();
        let data: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let tracks = data.as_object().unwrap();
        let mut decoded = 0;
        let mut seekable = 0;
        for path in tracks.keys() {
            if let Ok(file) = File::open(path) {
                if let Ok(mut decoder) = Decoder::try_from(file) {
                    decoded += usize::from(decoder.next().is_some());
                    if decoder.try_seek(Duration::from_secs(1)).is_ok() {
                        seekable += usize::from(decoder.next().is_some());
                    }
                }
            }
        }
        eprintln!(
            "{} indexed, {decoded} decoded, {seekable} seekable",
            tracks.len()
        );
        assert_eq!(decoded, tracks.len());
        assert_eq!(seekable, tracks.len());
    }

    #[test]
    #[ignore = "Requires a physical audio output and MD98_AUDIO_FIXTURE"]
    fn device_smoke() {
        let path = PathBuf::from(std::env::var_os("MD98_AUDIO_FIXTURE").unwrap());
        let mut transport = Transport::default();
        let options = json!({"serial":1, "volume":0.0, "position":0.5});
        let loaded = transport.run("load", Some(path), &options).unwrap();
        assert!(loaded["duration"].as_f64().unwrap() > 1.);
        std::thread::sleep(Duration::from_millis(500));
        let paused = transport.run("pause", None, &options).unwrap();
        assert!(paused["position"].as_f64().unwrap() > 0.6 && paused["paused"] == true);
        let stale = transport.run("play", None, &json!({"serial":0})).unwrap();
        assert!(stale.is_null());
        let resumed = transport.run("play", None, &options).unwrap();
        assert_eq!(resumed["paused"], false);
        transport.run("stop", None, &options).unwrap();
        assert!(transport.track.is_none());
    }
}
