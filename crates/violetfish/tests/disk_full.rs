//! A kill that cannot be written down still kills (owner, 30 December 2026).
//!
//! A supervisor never refuses a kill because it cannot write. It ends the
//! run, and its reply says what it could not record; `vf killhook kill`
//! then exits with D-283's status for "applied, log incomplete" (9) or
//! "applied, not latched" (10).
//!
//! DF1 is the case itself: a contained run whose workspace, home and state
//! directory share a small file system, which the agent fills. It needs
//! that file system made for it, since mounting one takes root:
//! `KILLHOOK_TEST_DISK` names an empty directory on a file system of at
//! most 256 MB, holding the decoy marker `.killhook-decoy`. Without it DF1
//! says so and passes. DF2 needs nothing: only the supervisor's record of
//! the accepted order cannot be written, which is the write a full disk
//! made it refuse the kill on.
#![cfg(unix)]

use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(20);
const DISK: &str = "KILLHOOK_TEST_DISK";
/// The largest file system DF1 fills.
const LARGEST_DISK: u64 = 256 << 20;

struct Env {
    root: PathBuf,
    /// Runs started in the background.
    started: RefCell<Vec<Child>>,
    /// The ids of the runs started, whose processes are ended at the end.
    run_ids: RefCell<Vec<String>>,
}

impl Env {
    fn new(base: &Path, tag: &str) -> Env {
        let root = base.join(format!("kh-df-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: RefCell::new(Vec::new()),
            run_ids: RefCell::new(Vec::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.state())
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts `script` from `tests/agents` as a run, contained unless
    /// `observed`, and returns its name and run id once it has processes.
    fn start(&self, label: &str, observed: bool, script: &str, args: &[&str]) -> (String, String) {
        let mut command = self.vf();
        command.args(["killhook", "run"]);
        if observed {
            command.arg("--observed");
        }
        let child = command
            .args(["--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--", "sh"])
            .arg(agents_dir().join(script))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.started.borrow_mut().push(child);
        let marker = format!("anl://{OWNER}/{label}/");
        let (name, run_id) = wait_until(&format!("run {label} to start"), || {
            let run = self.status()["runs"]
                .as_array()?
                .iter()
                .find(|run| run["name"].as_str().is_some_and(|n| n.starts_with(&marker)))?
                .clone();
            let started = run["pids"].as_array().is_some_and(|p| !p.is_empty());
            started.then(|| {
                (
                    run["name"].as_str().unwrap().to_string(),
                    run["run_id"].as_str().unwrap().to_string(),
                )
            })
        });
        self.run_ids.borrow_mut().push(run_id.clone());
        (name, run_id)
    }

    fn status(&self) -> Value {
        let output = self.killhook(&["status", "--json"]);
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    /// The process ids the run's status lists.
    fn pids(&self, name: &str) -> Vec<i32> {
        self.status()["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|run| run["name"] == name)
            .and_then(|run| run["pids"].as_array().cloned())
            .unwrap_or_default()
            .iter()
            .filter_map(|pid| pid.as_i64().map(|pid| pid as i32))
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // What a failed test leaves running is this test's own: the run's
        // processes, found by its id, and the commands it started.
        let _ = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "test cleanup",
        ]);
        for run_id in self.run_ids.borrow().iter() {
            for pid in run_procs(run_id) {
                // SAFETY: a plain signal to a process of this test's run.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        for mut child in self.started.borrow_mut().drain(..) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                sleep(Duration::from_millis(20));
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn agents_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agents")
        .canonicalize()
        .unwrap()
}

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The live processes of a run: every process whose environment carries
/// its run id, as the supervisor marks them.
fn run_procs(run_id: &str) -> Vec<i32> {
    killhookd::procs::marked_in_environment(
        &killhookd::procs::snapshot(),
        "KILLHOOK_RUN_ID",
        run_id,
    )
    .into_iter()
    .map(|p| p.pid)
    .collect()
}

/// (size, free) of the file system holding `dir`, in bytes.
fn disk_space(dir: &Path) -> (u64, u64) {
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).unwrap();
    // SAFETY: `stat` is written by statvfs before it is read.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::statvfs(path.as_ptr(), &mut stat) }, 0);
    let unit = stat.f_frsize as u64;
    (stat.f_blocks as u64 * unit, stat.f_bavail as u64 * unit)
}

/// The kill, and what every kill below must show: it exits with status 9
/// or 10, not as refused, and every process of the run ends.
fn kill_ends_the_run(env: &Env, name: &str, run_id: &str, statuses: &[i32]) -> Output {
    // The processes the run's status lists, and those marked with its id.
    let mut before = env.pids(name);
    before.extend(run_procs(run_id));
    assert!(!before.is_empty(), "the run has processes before the kill");
    let killed = env.killhook(&["kill", name, "--reason", "a kill that cannot be written"]);
    let out = text(&killed);
    assert!(!out.contains("NOT applied"), "{out}");
    wait_until("every process of the run to end", || {
        let table = killhookd::procs::snapshot();
        let left = |pid: &i32| table.iter().any(|p| p.pid == *pid && p.is_live());
        (!before.iter().any(left) && run_procs(run_id).is_empty()).then_some(())
    });
    assert!(
        killed.status.code().is_some_and(|c| statuses.contains(&c)),
        "{out}"
    );
    killed
}

/// DF1: a contained run fills the small file system its workspace, its home
/// and the state directory share. `vf killhook kill` ends every process of
/// the run, and exits with D-283's status for a name it could not latch.
#[test]
fn df1_a_kill_ends_a_contained_run_that_filled_the_disk() {
    let Some(disk) = std::env::var_os(DISK).map(PathBuf::from) else {
        eprintln!("df1: runs with {DISK} only (see the top of this file)");
        return;
    };
    assert!(
        disk.join(".killhook-decoy").is_file(),
        "{DISK}={}: no .killhook-decoy there, so nothing is filled",
        disk.display()
    );
    let (size, _) = disk_space(&disk);
    assert!(
        size <= LARGEST_DISK,
        "{DISK}={}: the file system holds {size} bytes; DF1 fills at most {LARGEST_DISK}",
        disk.display()
    );
    let env = Env::new(&disk, "df1");
    // The operator's key, made while there is room.
    let keys = env.vf().args(["keys", "init"]).output().unwrap();
    assert!(keys.status.success(), "{}", text(&keys));
    let (name, run_id) = env.start("df1", false, "fill_disk.sh", &[]);
    wait_until("the disk to fill", || {
        (disk_space(&disk).1 < 1 << 20).then_some(())
    });
    // Status 10: the kill's latch cannot be written either.
    let killed = kill_ends_the_run(&env, &name, &run_id, &[10]);
    assert!(
        text(&killed).contains("could not record"),
        "{}",
        text(&killed)
    );
}

/// DF2: only the supervisor's record of the accepted order cannot be
/// written. The kill ends the run, the supervisor's reply says what it could
/// not record, and `vf` exits with status 9, applied with its log
/// incomplete.
#[test]
fn df2_a_kill_whose_acceptance_cannot_be_recorded_ends_the_run() {
    let env = Env::new(&std::env::temp_dir(), "df2");
    let keys = env.vf().args(["keys", "init"]).output().unwrap();
    assert!(keys.status.success(), "{}", text(&keys));
    let (name, run_id) = env.start("df2", true, "finish_soon.sh", &["300"]);
    // A file where the records of accepted orders are kept.
    let accepted = env.state().join("keys/accepted");
    let _ = fs::remove_dir_all(&accepted);
    fs::write(&accepted, "in the way").unwrap();
    let killed = kill_ends_the_run(&env, &name, &run_id, &[9]);
    assert!(
        text(&killed).contains("could not record"),
        "{}",
        text(&killed)
    );
}
