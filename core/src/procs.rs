//! Running helper programs (yt-dlp, ffmpeg, aria2c, deno, ...).
//!
//! Helpers never get the app's stdin or stdout: an earlier version lost requests to a helper that
//! read from the shared pipe. Every helper runs with stdin closed and no console window, and the
//! whole tree of processes a helper starts can be paused, resumed or ended together. On Windows
//! they all belong to one job object, so they end when the app ends, even if it crashes.
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

static LIVE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// A command with the app's safe defaults.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    cmd.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0); // its own group: pause and stop reach its helpers too
    }
    cmd
}

/// Start a helper and keep track of it until `forget` (or the app's exit).
pub fn spawn(cmd: &mut Command) -> std::io::Result<Child> {
    let child = cmd.spawn()?;
    #[cfg(windows)]
    win::assign(&child);
    LIVE.lock().unwrap().push(child.id());
    Ok(child)
}

pub fn forget(pid: u32) {
    LIVE.lock().unwrap().retain(|p| *p != pid);
}

/// Run to the end and collect the output, ending the helper after `timeout`.
pub fn output(cmd: &mut Command, timeout: Duration) -> std::io::Result<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = spawn(cmd)?;
    let pid = child.id();
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut err, &mut b);
        b
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > timeout {
            kill_tree(pid);
            let _ = child.wait();
            forget(pid);
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "helper timed out"));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    forget(pid);
    Ok(Output { status, stdout: t_out.join().unwrap_or_default(), stderr: t_err.join().unwrap_or_default() })
}

/// End a helper and everything it started.
pub fn kill_tree(pid: u32) {
    #[cfg(windows)]
    win::for_tree(pid, |h| unsafe {
        windows_sys::Win32::System::Threading::TerminateProcess(h, 1);
    });
    #[cfg(unix)]
    unsafe {
        libc::killpg(pid as i32, libc::SIGKILL);
    }
}

pub fn suspend_tree(pid: u32, pause: bool) {
    #[cfg(windows)]
    win::for_tree(pid, |h| unsafe {
        if pause {
            win::NtSuspendProcess(h);
        } else {
            win::NtResumeProcess(h);
        }
    });
    #[cfg(unix)]
    unsafe {
        libc::killpg(pid as i32, if pause { libc::SIGSTOP } else { libc::SIGCONT });
    }
}

/// On quit: end every helper still running.
pub fn kill_all() {
    let pids: Vec<u32> = LIVE.lock().unwrap().drain(..).collect();
    for pid in pids {
        #[cfg(unix)]
        unsafe {
            libc::killpg(pid as i32, libc::SIGCONT);
        }
        kill_tree(pid);
    }
}

#[cfg(windows)]
mod win {
    use std::collections::HashMap;
    use std::os::windows::io::AsRawHandle;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME, PROCESS_TERMINATE};

    #[link(name = "ntdll")]
    extern "system" {
        pub fn NtSuspendProcess(handle: HANDLE) -> i32;
        pub fn NtResumeProcess(handle: HANDLE) -> i32;
    }

    struct Job(HANDLE);
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    fn job() -> Option<&'static Job> {
        static JOB: OnceLock<Option<Job>> = OnceLock::new();
        JOB.get_or_init(|| unsafe {
            let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if h.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                h,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            Some(Job(h))
        })
        .as_ref()
    }

    pub fn assign(child: &std::process::Child) {
        if let Some(j) = job() {
            unsafe { AssignProcessToJobObject(j.0, child.as_raw_handle() as HANDLE) };
        }
    }

    /// Call `f` with a handle to `pid` and each of its descendants (children first found, parent first).
    pub fn for_tree(pid: u32, f: impl Fn(HANDLE)) {
        let mut parents: HashMap<u32, Vec<u32>> = HashMap::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap != INVALID_HANDLE_VALUE {
                let mut e: PROCESSENTRY32W = std::mem::zeroed();
                e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
                if Process32FirstW(snap, &mut e) != 0 {
                    loop {
                        parents.entry(e.th32ParentProcessID).or_default().push(e.th32ProcessID);
                        if Process32NextW(snap, &mut e) == 0 {
                            break;
                        }
                    }
                }
                CloseHandle(snap);
            }
        }
        let mut order = vec![pid];
        let mut i = 0;
        while i < order.len() {
            if let Some(kids) = parents.get(&order[i]) {
                for k in kids {
                    if !order.contains(k) && *k != 0 {
                        order.push(*k);
                    }
                }
            }
            i += 1;
        }
        for p in order {
            unsafe {
                let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SUSPEND_RESUME, 0, p);
                if !h.is_null() {
                    f(h);
                    CloseHandle(h);
                }
            }
        }
    }
}
