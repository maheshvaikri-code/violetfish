//! Who a supervisor takes a caller to be (#62). A process of a run must get
//! nothing from the supervisor of another run, even when the two runs are
//! kept under different state directories and the process has dropped its
//! run's marker and been orphaned.
#![cfg(unix)]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);

/// Two state directories under one root: `a` for the run being called, `b`
/// for the run that calls it.
struct Env {
    root: PathBuf,
    started: Mutex<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-callers-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: Mutex::new(Vec::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn paths(&self, dir: &str) -> Paths {
        let state = self.root.join(dir);
        Paths::from_dirs(&state, &state.join("sock"))
    }

    fn vf(&self, dir: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.root.join(dir))
            .env("KILLHOOK_HOMES_DIR", self.root.join(format!("homes-{dir}")))
            .env("USER", OWNER)
            .env("KH_LOG", self.work().join("log"))
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, dir: &str, args: &[&str]) -> Output {
        self.vf(dir).arg("killhook").args(args).output().unwrap()
    }

    /// Starts a contained fake agent in the background, under `dir`.
    fn start(&self, dir: &str, label: &str, options: &[&str], command: &[&str]) {
        let child = self
            .vf(dir)
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(options)
            .args(["--env", "KH_LOG", "--"])
            .args(command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.started.lock().unwrap().push(child);
    }

    /// Waits until the run under `dir` has processes, and returns its record.
    fn wait_for_run(&self, dir: &str, label: &str) -> client::Run {
        let prefix = format!("anl://{OWNER}/{label}/");
        wait_until(&format!("run {label}"), || {
            client::list_runs(&self.paths(dir))
                .ok()?
                .into_iter()
                .find(|run| run.name.starts_with(&prefix))
                .filter(|run| {
                    run.record["primary_pid"]
                        .as_i64()
                        .is_some_and(|pid| pid > 0)
                })
        })
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let prefix = format!("anl://{OWNER}");
        for dir in ["a", "b"] {
            let _ = self.killhook(dir, &["kill", &prefix, "--reason", "test cleanup"]);
        }
        for mut child in self.started.lock().unwrap().drain(..) {
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                sleep(Duration::from_millis(20));
            }
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn agents_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agents")
        .canonicalize()
        .unwrap()
}

fn wait_until<T>(what: &str, check: impl FnMut() -> Option<T>) -> T {
    wait_for(what, TIMEOUT, check)
}

fn wait_for<T>(what: &str, within: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

/// The command name of a process, as `ps` gives it.
fn command_name(pid: i32) -> String {
    Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Whether `pid` is a process that has not ended: there, and not a zombie.
fn alive(pid: i32) -> bool {
    Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .map(|out| {
            let stat = String::from_utf8_lossy(&out.stdout);
            let stat = stat.trim();
            !stat.is_empty() && !stat.starts_with('Z')
        })
        .unwrap_or(false)
}

/// The tracking the runs use here, as the test's environment sets it.
fn mode() -> String {
    let tracking = std::env::var("KILLHOOK_TRACKING").unwrap_or_default();
    let systemd = std::env::var("KILLHOOK_SYSTEMD").unwrap_or_default();
    format!(
        "{} tracking={} systemd={}",
        std::env::consts::OS,
        if tracking.is_empty() {
            "default"
        } else {
            &tracking
        },
        if systemd == "1" { "1" } else { "0" }
    )
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "a known gap on macOS (D-162): the orphan has only launchd above it"
)]
fn an_orphan_of_a_contained_agent_gets_nothing_from_another_runs_supervisor() {
    let env = Env::new("orphan");
    env.start(
        "a",
        "target",
        &[],
        &["sh", agents_dir().join("ignore_stop.sh").to_str().unwrap()],
    );
    let target = env.wait_for_run("a", "target");

    env.start(
        "b",
        "caller",
        &["--allow-unix-sockets"],
        &[
            "perl",
            agents_dir().join("orphan_caller.pl").to_str().unwrap(),
            target.socket.to_str().unwrap(),
        ],
    );
    let caller = env.wait_for_run("b", "caller");
    let supervisor = caller.record["supervisor_pid"].as_i64().unwrap() as i32;
    let anchor = caller.record["anchor_pid"].as_i64().map(|pid| pid as i32);

    // Read while the orphan lives: it calls a second after it is orphaned.
    let orphan: i32 = wait_until("the orphan", || {
        env.log()
            .iter()
            .find_map(|line| line.strip_prefix("orphan ")?.parse().ok())
    });
    let ancestry: Vec<String> = killhookd::procs::ancestors(orphan)
        .into_iter()
        .map(|pid| {
            let role = if pid == supervisor {
                " (the calling run's supervisor)"
            } else if Some(pid) == anchor {
                " (the calling run's anchor)"
            } else {
                ""
            };
            format!("{pid} {}{role}", command_name(pid))
        })
        .collect();
    let adopted = killhookd::procs::ancestors(orphan).contains(&supervisor);

    let reply = wait_until("the orphan's reply", || {
        env.log()
            .into_iter()
            .skip_while(|line| !line.starts_with("orphan "))
            .nth(1)
    });
    let facts = format!(
        "{}: the orphan {orphan} {} its run's supervisor {supervisor} above it; its parents, nearest first: {ancestry:?}",
        mode(),
        if adopted { "has" } else { "does not have" },
    );
    let reply: Value =
        serde_json::from_str(&reply).unwrap_or_else(|_| panic!("reply {reply:?}; {facts}"));
    assert_eq!(reply["ok"], false, "{reply}; {facts}");
    assert!(reply.get("status").is_none(), "{reply}; {facts}");
    assert!(
        reply["error"]
            .as_str()
            .is_some_and(|error| error.contains("another run")),
        "{reply}; {facts}"
    );
}

/// #62: whatever takes every one of a supervisor's 64 slots for callers
/// from outside its run cannot keep the operator's kill from ending the
/// run. A busy supervisor is treated as one that does not answer: the kill
/// takes the other route (D-92), and the run ends.
#[test]
fn a_kill_ends_a_run_whose_supervisor_has_every_outside_slot_taken() {
    let env = Env::new("slots");
    env.start(
        "a",
        "target",
        &["--observed"],
        &["sh", agents_dir().join("ignore_stop.sh").to_str().unwrap()],
    );
    let target = env.wait_for_run("a", "target");
    let primary = target.record["primary_pid"].as_i64().unwrap() as i32;

    // Connections from outside the run that never finish a request. Each
    // holds a slot; a byte every half second keeps the supervisor's
    // 2-second read timeout from ending one. A probe below can take a slot
    // ahead of one whose caller is still being identified, and that one is
    // then answered busy and closed; so can a caller identified late, as on
    // macOS. Each one closed is opened again at the next byte, so the slots
    // fill whatever is lost, and a few more than 64 are kept open so that a
    // probe's slot is taken back at once.
    const IDLE: usize = 72;
    let idle: Vec<UnixStream> = (0..IDLE)
        .map(|_| UnixStream::connect(&target.socket).unwrap())
        .collect();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    // How many times the supervisor has closed an idle connection, as the
    // trickle finds them: said if the slots never fill.
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // The thread owns them, so that no descriptor is opened twice: macOS
    // gives a process 256 by default.
    let trickle = {
        let mut idle = idle;
        let socket = target.socket.clone();
        let stop = stop.clone();
        let closed = closed.clone();
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                for connection in idle.iter_mut() {
                    if connection.write_all(b" ").is_err() {
                        closed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if let Ok(again) = UnixStream::connect(&socket) {
                            *connection = again;
                        }
                    }
                }
                sleep(Duration::from_millis(500));
            }
        })
    };
    // Every slot taken first: a status call is answered `busy`. Classifying
    // the callers takes longer on macOS, where it reads the process table
    // with `ps`, so this waits up to 30 seconds. What each probe got is
    // counted, to be said if the slots never fill.
    let mut seen: std::collections::BTreeMap<String, usize> = Default::default();
    let began = Instant::now();
    let busy = wait_for("every slot taken", Duration::from_secs(30), || {
        let probe = || -> Result<String, String> {
            let mut extra =
                UnixStream::connect(&target.socket).map_err(|e| format!("connect: {e}"))?;
            writeln!(extra, r#"{{"op":"status"}}"#).map_err(|e| format!("write: {e}"))?;
            extra
                .set_read_timeout(Some(Duration::from_secs(3)))
                .map_err(|e| format!("timeout: {e}"))?;
            let mut reply = String::new();
            BufReader::new(&extra)
                .read_line(&mut reply)
                .map_err(|e| format!("read: {e}"))?;
            Ok(reply)
        };
        let got = probe();
        if let Ok(reply) = &got {
            if reply.contains("busy") {
                return Some(reply.clone());
            }
        }
        let kind = match got {
            Ok(reply) if reply.is_empty() => "closed with no reply".to_string(),
            Ok(reply) => reply.chars().take(60).collect(),
            Err(e) => e,
        };
        *seen.entry(kind).or_default() += 1;
        if began.elapsed() > Duration::from_secs(29) {
            panic!(
                "timed out waiting for every slot taken ({}): the probes got {seen:?}; \
                 the supervisor closed an idle connection {} times, of {IDLE} kept open",
                mode(),
                closed.load(std::sync::atomic::Ordering::SeqCst)
            );
        }
        sleep(Duration::from_millis(450));
        None
    });
    assert!(busy.contains("busy"), "{busy}");

    let killed = env.killhook("a", &["kill", &target.name, "--reason", "every slot taken"]);
    let said = format!(
        "status {:?}; stdout {}; stderr {}",
        killed.status.code(),
        String::from_utf8_lossy(&killed.stdout),
        String::from_utf8_lossy(&killed.stderr)
    );
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    trickle.join().unwrap();
    assert_eq!(killed.status.code(), Some(6), "the other route: {said}");
    wait_until("the agent's end", || (!alive(primary)).then_some(()));
}
