//! Child registration for contained runs on Linux.
//!
//! A contained agent cannot open a UNIX socket (see `scope`), so it cannot
//! reach the supervisor's control socket to register a child agent. It asks
//! through a named pipe instead, and is answered with a signal:
//!
//! 1. The supervisor makes the pipe in the agent's private directory before
//!    the agent starts, and keeps it open.
//! 2. `violetfish killhook child` writes one line, `{"pid":…,"label":…}`,
//!    and keeps its end open.
//! 3. The supervisor checks that the process named is in the run and really
//!    holds the pipe open, so one process cannot register another. Then it
//!    registers the child and sends that process a signal carrying a code.
//!
//! Other systems keep using the control socket; nothing here is built there.
#![cfg(target_os = "linux")]

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The variable that tells the agent where the pipe is.
pub const VARIABLE: &str = "KILLHOOK_REGISTER";

pub const OK: u32 = 0;
pub const LATCHED: u32 = 1;
pub const IN_USE: u32 = 2;
pub const NOT_RUNNING: u32 = 3;
pub const BAD_LABEL: u32 = 4;
pub const REFUSED: u32 = 9;

/// What the code in the answering signal means, for the user.
pub fn describe(code: u32) -> &'static str {
    match code {
        OK => "registered",
        LATCHED => "that name is latched; it needs a reset before it can be used again",
        IN_USE => "that name is in use by a live child",
        NOT_RUNNING => "the run or the parent agent is not running",
        BAD_LABEL => "the label is not a valid name segment",
        _ => "the supervisor refused; see `violetfish killhook status`",
    }
}

/// The supervisor's end of the pipe.
pub struct Pipe {
    pub path: PathBuf,
    pub file: fs::File,
    dev: u64,
    ino: u64,
}

/// Makes the pipe in `dir`, which the agent will be able to write to, before
/// the agent exists. Refuses to follow a link left there by an earlier run.
pub fn create(dir: &Path) -> io::Result<Pipe> {
    match fs::symlink_metadata(dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(io::Error::other(format!(
                "{} is not a directory",
                dir.display()
            )))
        }
        Ok(_) => {}
        Err(_) => fs::create_dir(dir)?,
    }
    let path = dir.join("register");
    // Removing a name never follows a link.
    let _ = fs::remove_file(&path);
    let c_path =
        std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(io::Error::other)?;
    // SAFETY: c_path is a valid NUL-terminated string.
    if unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // Read and write, so that reading never ends when the last writer goes.
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let meta = file.metadata()?;
    Ok(Pipe {
        path,
        file,
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

impl Pipe {
    /// True if the process has this pipe open. Read from the kernel's view
    /// of the process, not from anything the process says.
    pub fn held_by(&self, pid: i32) -> bool {
        let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
            return false;
        };
        entries
            .flatten()
            .filter_map(|entry| fs::metadata(entry.path()).ok())
            .any(|meta| meta.dev() == self.dev && meta.ino() == self.ino)
    }
}

/// Answers a registration request by signalling the process that made it.
pub fn answer(pid: i32, code: u32) {
    let value = libc::sigval {
        sival_ptr: code as usize as *mut libc::c_void,
    };
    // SAFETY: plain system call with valid arguments.
    unsafe {
        libc::sigqueue(pid, libc::SIGUSR1, value);
    }
}

/// The agent's side: asks the supervisor to register the calling process
/// under `label` and waits for the answer. Returns the answer's code.
pub fn request(pipe: &Path, label: &str, timeout: Duration) -> io::Result<u32> {
    // SAFETY: the signal set is initialised before use; all pointers are to
    // live locals.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        let mut old: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGUSR1);
        // Blocked first, so the answer waits for us however quickly it comes.
        if libc::pthread_sigmask(libc::SIG_BLOCK, &set, &mut old) != 0 {
            return Err(io::Error::last_os_error());
        }
        let outcome = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(pipe)?;
            let line = serde_json::json!({ "pid": std::process::id(), "label": label });
            file.write_all(format!("{line}\n").as_bytes())?;
            let wait = libc::timespec {
                tv_sec: timeout.as_secs() as libc::time_t,
                tv_nsec: timeout.subsec_nanos() as libc::c_long,
            };
            let mut info: libc::siginfo_t = std::mem::zeroed();
            // The pipe stays open until the answer: that is how the
            // supervisor knows the request is ours.
            if libc::sigtimedwait(&set, &mut info, &wait) < 0 {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the supervisor did not answer",
                ));
            }
            drop(file);
            Ok(info.si_value().sival_ptr as usize as u32)
        })();
        // The command that follows must not inherit a blocked signal.
        libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_seen_and_its_sender_is_identified() {
        let dir = std::env::temp_dir().join(format!("kh-register-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let pipe = create(&dir.join("k")).unwrap();
        let me = std::process::id() as i32;
        assert!(!pipe.held_by(1), "another process does not hold it");

        let path = pipe.path.clone();
        // The answer is a signal to the whole process, which a test binary
        // with many threads cannot receive safely. So here the request goes
        // unanswered; the answer is covered by the integration tests.
        let client =
            std::thread::spawn(move || request(&path, "worker", Duration::from_millis(400)));
        use std::io::{BufRead, BufReader};
        let mut line = String::new();
        BufReader::new(&pipe.file).read_line(&mut line).unwrap();
        let asked: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(asked["label"], "worker");
        assert_eq!(asked["pid"], me);
        assert!(pipe.held_by(me), "the asker holds the pipe while it waits");
        let unanswered = client.join().unwrap().unwrap_err();
        assert_eq!(unanswered.kind(), io::ErrorKind::TimedOut);

        // A link planted where the directory should be is not followed.
        let trap = dir.join("trap");
        std::os::unix::fs::symlink("/tmp", &trap).unwrap();
        assert!(create(&trap).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
