//! Keep the computer from falling asleep by itself while songs are downloading. Closing the lid or
//! choosing Sleep still works; downloads carry on after it wakes up.

/// Only use one from a single thread that stays alive (Windows ties the request to the thread).
#[derive(Default)]
pub struct Awake {
    on: bool,
    #[cfg(not(windows))]
    helper: Option<std::process::Child>,
}

impl Awake {
    pub fn set(&mut self, on: bool) {
        if on != self.on {
            self.on = on;
            self.apply(on);
        }
    }

    #[cfg(windows)]
    fn apply(&mut self, on: bool) {
        use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
        unsafe {
            SetThreadExecutionState(if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS });
        }
    }

    /// The system's own tool holds the request, and ends with the app.
    #[cfg(not(windows))]
    fn apply(&mut self, on: bool) {
        if let Some(mut c) = self.helper.take() {
            crate::procs::kill_tree(c.id());
            crate::procs::forget(c.id());
            let _ = c.wait();
        }
        if !on {
            return;
        }
        let pid = std::process::id();
        let mut cmd = if cfg!(target_os = "macos") {
            let mut c = crate::procs::command("/usr/bin/caffeinate");
            c.args(["-i", "-w", &pid.to_string()]);
            c
        } else {
            let mut c = crate::procs::command("systemd-inhibit");
            let until_exit = format!("while kill -0 {pid} 2>/dev/null; do sleep 5; done");
            c.args(["--what=idle:sleep", "--who=Music Downloader 98", "--why=Downloading songs", "--mode=block", "sh", "-c", &until_exit]);
            c
        };
        cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        self.helper = crate::procs::spawn(&mut cmd).ok();
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        self.set(false);
    }
}
