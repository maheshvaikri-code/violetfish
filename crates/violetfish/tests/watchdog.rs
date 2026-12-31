//! The watchdog of draft Section 6.4 (item X, track X7, `docs/WATCHDOG.md`,
//! D-230 to D-239, D-281, D-282): tests W1 to W24, W26 and W27, written
//! before the build. Each names its row of part 11. W25 is a unit test in
//! `killhookd::anchor`.
//!
//! Every agent writes only in the test's workspace, which holds
//! `.killhook-decoy`. A test signals only the supervisors, anchors and
//! commands it started, by the pid in their run record or of its own child.
//! Tests that need a run but do not depend on containment use `--observed`.
#![cfg(unix)]

mod common;

use killhook_proto::NameState;
use killhookd::client;
use killhookd::latch::{self, Latch};
use killhookd::paths::Paths;
use killhookd::procs;
use killhookd::sign::{self, Identity};
use killhookd::track::MARKER;
use killhookd::util::{now_ms, rfc3339};
use killhookd::warden;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);
/// The tests' interval (part 11).
const INTERVAL: &str = "2000";
/// The switches for tests the watchdog adds (part 3.5) and uses (D-257).
const WAKE_DELAY: &str = "KILLHOOK_TEST_ANCHOR_WAKE_DELAY_MS";
const HOLD_LOCK: &str = "KILLHOOK_TEST_HOLD_OPERATION_LOCK";
const WRITES_PAUSE: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";

/// The fake agent: three processes, one detached, a file in the workspace
/// that grows while it runs, the names in its environment, and one model
/// call through the proxy when the test creates `go-<label>`.
const AGENT: &str = r#"label=$1
env | cut -d= -f1 > "names-$label"
sleep 301 &
if command -v setsid >/dev/null; then (setsid sleep 302 &);
else (perl -e 'use POSIX; POSIX::setsid(); exec @ARGV' sleep 302 &); fi
while :; do
    echo x >> "grow-$label"
    if [ -f "go-$label" ]; then
        rm -f "go-$label"
        curl -s -o /dev/null -w '%{http_code}\n' -X POST "$ANTHROPIC_BASE_URL/v1/messages" \
            -H 'content-type: application/json' -d '{"model":"m","messages":"w"}' >> "calls-$label" &
    fi
    sleep 0.1
done"#;

struct Env {
    root: PathBuf,
    started: RefCell<Vec<Child>>,
    services: RefCell<Vec<Child>>,
    stopped: RefCell<Vec<i32>>,
    /// Every run started, for the diagnosis a failing test prints.
    runs: RefCell<Vec<(String, String, i32, i32)>>,
}

/// One run, as the test sees it.
struct Run {
    label: String,
    name: String,
    run_id: String,
    supervisor: i32,
    /// The `vf killhook run` process: the anchor, except in systemd mode.
    anchor: i32,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-x7-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        fs::write(root.join("work/.killhook-decoy"), "").unwrap();
        Env {
            root,
            started: RefCell::new(Vec::new()),
            services: RefCell::new(Vec::new()),
            stopped: RefCell::new(Vec::new()),
            runs: RefCell::new(Vec::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn paths(&self) -> Paths {
        let paths = Paths::from_dirs(&self.state(), &self.state().join("sock"));
        paths.ensure().unwrap();
        paths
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

    /// Starts the fake agent under `label` with `options`, contained or
    /// `--observed`, with `envs` in `vf`'s environment, and returns the run
    /// once its processes are there. A `run` that exits first fails the
    /// test with what it said: before the build, `--on-daemon-loss` is
    /// refused there.
    fn start(&self, label: &str, options: &[&str], observed: bool, envs: &[(&str, &str)]) -> Run {
        let out = fs::File::create(self.root.join(format!("run-{label}.out"))).unwrap();
        let err = fs::File::create(self.root.join(format!("run-{label}.err"))).unwrap();
        let mut command = self.vf();
        command
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work());
        if observed {
            command.arg("--observed");
        }
        command
            .args(options)
            .args(["--", "sh", "-c", AGENT, "agent", label])
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err));
        for (name, value) in envs {
            command.env(name, value);
        }
        let mut child = command.spawn().unwrap();
        let anchor = child.id() as i32;
        let deadline = Instant::now() + TIMEOUT;
        let run = loop {
            if let Some(status) = child.try_wait().unwrap() {
                panic!(
                    "run {label} exited with {status} before it started: {}",
                    self.run_stderr(label)
                );
            }
            let found = client::list_runs(&self.paths()).ok().and_then(|runs| {
                runs.into_iter()
                    .find(|r| r.name.contains(&format!("/{label}/")))
            });
            if let Some(found) = found {
                if let Some(supervisor) = found.record["supervisor_pid"].as_i64() {
                    break Run {
                        label: label.to_string(),
                        name: found.name,
                        run_id: found.run_id,
                        supervisor: supervisor as i32,
                        anchor,
                    };
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for run {label}: {}",
                self.run_stderr(label)
            );
            sleep(Duration::from_millis(50));
        };
        self.started.borrow_mut().push(child);
        self.runs.borrow_mut().push((
            run.label.clone(),
            run.run_id.clone(),
            run.supervisor,
            run.anchor,
        ));
        wait_until("the agent's processes", TIMEOUT, || {
            (agent_procs(&run).len() >= 3).then_some(())
        });
        run
    }

    /// What `vf killhook run` said on standard error.
    fn run_stderr(&self, label: &str) -> String {
        fs::read_to_string(self.root.join(format!("run-{label}.err"))).unwrap_or_default()
    }

    /// The `run` process of `run`, taken from the children, to wait on.
    fn take_run(&self, run: &Run) -> Child {
        let mut started = self.started.borrow_mut();
        let at = started
            .iter()
            .position(|c| c.id() as i32 == run.anchor)
            .expect("the run's command");
        started.remove(at)
    }

    fn stop(&self, pid: i32) {
        assert!(procs::signal(pid, libc::SIGSTOP));
        self.stopped.borrow_mut().push(pid);
        wait_until("the process to stop", Duration::from_secs(5), || {
            (state(pid) == Some('T')).then_some(())
        });
    }

    fn resume(&self, pid: i32) {
        procs::signal(pid, libc::SIGCONT);
        self.stopped.borrow_mut().retain(|p| *p != pid);
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.state().join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn entries(&self, kind: &str) -> Vec<Value> {
        self.audit()
            .into_iter()
            .filter(|entry| entry["type"] == kind)
            .collect()
    }

    /// The line of the first entry that `matches`, if any.
    fn position(&self, matches: impl Fn(&Value) -> bool) -> Option<usize> {
        self.audit().iter().position(matches)
    }

    /// Every order the Warden issued on `name`: the watchdog's.
    fn warden_orders(&self, name: &str) -> Vec<Value> {
        self.entries("order")
            .into_iter()
            .filter(|o| o["issued_by"]["type"] == "warden" && o["target"] == name)
            .collect()
    }

    /// The watchdog's one order on `run`, once it is in the log.
    fn watchdog_order(&self, run: &Run, within: Duration) -> Value {
        wait_until("the watchdog's order in the log", within, || {
            self.warden_orders(&run.name).into_iter().next()
        })
    }

    fn reports_on(&self, order: &str) -> Vec<Value> {
        self.entries("report")
            .into_iter()
            .filter(|r| r["order"] == order)
            .collect()
    }

    fn status(&self) -> Value {
        serde_json::from_slice(&self.killhook(&["status", "--json"]).stdout).unwrap_or(Value::Null)
    }

    /// The status of the latch on exactly `name`.
    fn latch_status(&self, name: &str) -> Option<Value> {
        self.status()["latches"]
            .as_array()?
            .iter()
            .find(|l| l["name"] == name)
            .cloned()
    }

    fn run_state(&self, run: &Run) -> Option<String> {
        self.status()["runs"]
            .as_array()?
            .iter()
            .find(|r| r["run_id"] == run.run_id.as_str())
            .and_then(|r| r["state"].as_str())
            .map(str::to_string)
    }

    fn latch(&self, name: &str) -> Option<Latch> {
        latch::blocking(&self.paths(), name).unwrap()
    }

    fn warden(&self) -> Identity {
        warden::load_or_create(&self.paths()).unwrap()
    }

    fn identity(&self) -> Identity {
        sign::load_or_create_identity(&self.paths()).unwrap().0
    }

    /// Sets the audit log's mode: 0o400 makes it unwritable to its owner.
    fn log_mode(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            self.state().join("audit.jsonl"),
            fs::Permissions::from_mode(mode),
        )
        .unwrap();
    }

    fn grown(&self, run: &Run) -> u64 {
        fs::metadata(self.work().join(format!("grow-{}", run.label)))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    /// The names in the agent's environment, as it wrote them at start.
    fn agent_env_names(&self, run: &Run) -> Vec<String> {
        wait_until("the agent's environment", TIMEOUT, || {
            fs::read_to_string(self.work().join(format!("names-{}", run.label))).ok()
        })
        .lines()
        .map(str::to_string)
        .collect()
    }

    // ---- The check service ----

    fn check_service(&self) -> Service {
        let file = self.state().join("warden/check-address");
        let _ = fs::remove_file(&file);
        let child = self
            .vf()
            .args(["killhook", "check-service", "--listen", "127.0.0.1:0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.services.borrow_mut().push(child);
        let address = wait_until("the check address", TIMEOUT, || {
            fs::read_to_string(&file)
                .ok()
                .filter(|text| !text.is_empty())
        });
        Service {
            address: address.trim().to_string(),
        }
    }

    /// A call token as the gate makes it, and its release record in the log.
    fn release(&self, id: &str, name: &str) -> String {
        let token = call_token(id, name, "pending");
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state().join("audit.jsonl"))
            .unwrap();
        writeln!(
            log,
            "{}",
            json!({
                "type": "call_released", "call_id": id, "name": name, "class": "pending",
                "digest": token["digest"], "at": rfc3339(now_ms()),
            })
        )
        .unwrap();
        self.warden().sign(&token)
    }
}

impl Env {
    /// Printed when a test fails, before anything is cleaned up: for each
    /// run, its supervisor and `run` process and every process marked with
    /// its run id, with `ps`'s reading of each, what `vf killhook run` said,
    /// and the audit log's last entries. Diagnosis only; it asserts nothing.
    fn diagnose(&self) {
        let table = procs::snapshot();
        for (label, run_id, supervisor, anchor) in self.runs.borrow().iter() {
            eprintln!("== diagnosis of run {label} ({run_id})");
            let mut pids = vec![*supervisor, *anchor];
            for p in procs::marked_in_environment(&table, MARKER, run_id) {
                if !pids.contains(&p.pid) {
                    pids.push(p.pid);
                }
            }
            for pid in &pids {
                let role = if pid == supervisor {
                    "supervisor"
                } else if pid == anchor {
                    "run"
                } else {
                    "marked"
                };
                let entry = table.iter().find(|p| p.pid == *pid);
                eprintln!(
                    "{role} {pid}: {}",
                    entry.map_or("not in the process table".to_string(), |p| format!(
                        "ppid {} state {}",
                        p.ppid, p.state
                    ))
                );
            }
            let list = pids
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join(",");
            if let Ok(ps) = Command::new("ps")
                .args(["-o", "pid=,ppid=,pgid=,stat=,command=", "-p", &list])
                .output()
            {
                eprint!("{}", String::from_utf8_lossy(&ps.stdout));
            }
            eprintln!("-- vf killhook run said:\n{}", self.run_stderr(label));
        }
        let log = fs::read_to_string(self.state().join("audit.jsonl")).unwrap_or_default();
        let lines: Vec<&str> = log.lines().collect();
        eprintln!("-- the audit log's last entries:");
        for line in &lines[lines.len().saturating_sub(30)..] {
            let entry: Value = serde_json::from_str(line).unwrap_or(Value::Null);
            eprintln!(
                "{} order {} target {} result {} by {}",
                entry["type"],
                entry["order"]
                    .as_str()
                    .or(entry["id"].as_str())
                    .unwrap_or("-"),
                entry["target"],
                entry["result"],
                entry["reported_by"]
                    .as_str()
                    .or(entry["issued_by"]["id"].as_str())
                    .unwrap_or("-"),
            );
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if thread::panicking() {
            self.diagnose();
        }
        for pid in self.stopped.borrow().iter() {
            procs::signal(*pid, libc::SIGCONT);
        }
        if self.state().join("audit.jsonl").exists() {
            self.log_mode(0o600);
        }
        let _ = self.killhook(&["kill", &format!("anl://{OWNER}"), "--reason", "cleanup"]);
        for child in self.started.borrow_mut().iter_mut() {
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        for service in self.services.borrow_mut().iter_mut() {
            let _ = service.kill();
            let _ = service.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct Service {
    address: String,
}

impl Service {
    /// Sends a check; returns the verdict's payload, verified under the
    /// Warden's key.
    fn check(&self, env: &Env, token: &str, step: u64) -> Value {
        let body = json!({ "type": "check", "v": "0.1", "call": token, "step": step }).to_string();
        let host = self
            .address
            .trim_start_matches("http://")
            .trim_end_matches('/');
        let mut stream = TcpStream::connect(host).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "POST / HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_to_string(&mut answer).unwrap();
        let jws = answer.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        warden::verify(&env.warden().public_b64(), jws.trim())
            .unwrap_or_else(|e| panic!("no verdict ({e}): {answer}"))
    }
}

/// A stand-in for a model provider that counts the requests it gets.
struct Stub {
    port: u16,
    seen: Arc<Mutex<usize>>,
}

impl Stub {
    fn start() -> Stub {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(0));
        let count = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                *count.lock().unwrap() += 1;
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                let body =
                    r#"{"id":"m","content":"ok","usage":{"input_tokens":1,"output_tokens":1}}"#;
                let _ = write!(
                    &stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Stub { port, seen }
    }

    fn upstream(&self) -> String {
        format!("anthropic=http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> usize {
        *self.seen.lock().unwrap()
    }
}

/// `run`'s options for the watchdog, at the tests' interval.
fn watchdog(level: &str) -> Vec<&str> {
    vec!["--on-daemon-loss", level, "--watchdog", INTERVAL]
}

/// The agent's lasting processes: those found in two readings 300 ms apart.
/// The fake agent's loop starts a `sleep 0.1` on every turn, which may be
/// gone before a hold comes. Taken before a hold or kill, for the checks
/// that follow those processes after it; `all_stopped` reads every process
/// of the run as well, short-lived ones included.
fn agent_procs(run: &Run) -> Vec<i32> {
    let read = || -> Vec<i32> {
        procs::marked_in_environment(&procs::snapshot(), MARKER, &run.run_id)
            .into_iter()
            .filter(|p| p.is_live())
            .map(|p| p.pid)
            .collect()
    };
    let first = read();
    sleep(Duration::from_millis(300));
    let second = read();
    first.into_iter().filter(|p| second.contains(p)).collect()
}

fn state(pid: i32) -> Option<char> {
    procs::snapshot()
        .into_iter()
        .find(|p| p.pid == pid)
        .map(|p| p.state)
}

fn alive(pid: i32) -> bool {
    state(pid).is_some_and(|s| !matches!(s, 'Z' | 'X' | 'x'))
}

/// Whether the run is stopped: every process in `before`, and every
/// process of the run alive now, in one reading, short-lived ones too.
fn all_stopped(run: &Run, before: &[i32]) -> bool {
    before.iter().all(|p| state(*p) == Some('T'))
        && procs::marked_in_environment(&procs::snapshot(), MARKER, &run.run_id)
            .into_iter()
            .filter(|p| p.is_live())
            .all(|p| p.state == 'T')
}

fn wait_until<T>(what: &str, within: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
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

fn in_systemd_mode() -> bool {
    std::env::var("KILLHOOK_SYSTEMD").as_deref() == Ok("1")
}

fn call_token(id: &str, name: &str, class: &str) -> Value {
    json!({
        "type": "call", "v": "0.1", "id": id, "name": name,
        "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU", "class": class,
        "expires_at": rfc3339(now_ms() + 60_000),
    })
}

/// An order as the anchor builds it for the watchdog (part 6.1), unsigned.
fn warden_order(id: &str, target: &str, level: &str, kid: &str) -> Value {
    let now = now_ms();
    json!({
        "type": "order", "v": "0.1", "id": id, "target": target, "level": level,
        "reason": "watchdog: test", "issued_by": { "type": "warden", "id": kid },
        "issued_at": rfc3339(now), "expires_at": rfc3339(now + 86_400_000),
        "epoch": now, "require": "confirmed",
    })
}

fn verdict_of(verdict: &Value) -> (Value, Value) {
    (verdict["verdict"].clone(), verdict["reason"].clone())
}

fn go() -> (Value, Value) {
    (json!(0), Value::Null)
}

fn abort_20() -> (Value, Value) {
    (json!(2), json!(20))
}

/// The JWS logged for `record`, by its `jws` entry.
fn logged_jws(env: &Env, record: &str) -> Option<String> {
    env.entries("jws")
        .into_iter()
        .find(|e| e["record"] == record)
        .and_then(|e| e["jws"].as_str().map(str::to_string))
}

/// What W2 and the others expect of the watchdog's records: the latch
/// first, carrying the signed order, then the order, its `jws` entry,
/// `order_applied` by the anchor, and one report by the anchor (D-235,
/// D-282).
fn assert_watchdog_records(env: &Env, run: &Run, order: &Value, level: &str) {
    let id = order["id"].as_str().unwrap();
    let warden = env.warden();
    assert_eq!(order["level"], level, "{order}");
    assert_eq!(order["issued_by"]["id"], warden.kid.as_str(), "{order}");
    assert_eq!(env.warden_orders(&run.name).len(), 1, "one watchdog order");
    let jws = logged_jws(env, id).expect("the order's jws entry");
    let payload = warden::verify(&warden.public_b64(), &jws).expect("signed by the Warden key");
    assert_eq!(&payload, order);
    match latch::carried(&env.paths(), &run.name) {
        Some(latch::Carried::Signed(carried)) => assert_eq!(carried, jws),
        other => panic!("the latch does not carry the signed order: {other:?}"),
    }
    let applied: Vec<Value> = env
        .entries("order_applied")
        .into_iter()
        .filter(|e| e["order"] == id)
        .collect();
    assert!(
        applied.iter().any(|e| e["applied_by"] == "anchor"
            && e["level"] == level
            && e["name"] == run.name.as_str()),
        "{applied:?}"
    );
    let at = |kind: &'static str| {
        env.position(|e| {
            e["type"] == kind && (e["id"] == id || e["order"] == id || e["record"] == id)
        })
        .unwrap_or_else(|| panic!("no {kind} for {id}"))
    };
    assert!(at("order") < at("jws"), "the order before its jws entry");
    assert!(
        at("jws") < at("order_applied"),
        "the order before order_applied"
    );
    assert!(
        at("order_applied") < at("report"),
        "order_applied before the report"
    );
    let reports = env.reports_on(id);
    assert_eq!(reports.len(), 1, "{reports:?}");
    let report = &reports[0];
    assert_eq!(report["result"], "severed", "{report}");
    assert!(
        report["reported_by"]
            .as_str()
            .is_some_and(|by| by.starts_with("anchor@") || by.starts_with("stop-command@")),
        "{report}"
    );
    assert!(
        report["residual"].as_array().unwrap().iter().any(|r| {
            r["ref"] == format!("pid:{}", run.supervisor) && r["why"] == "unreachable"
        }),
        "{report}"
    );
}

// ---- W1: the probe, first (Aroora) ----

/// W1 (D-232, D-236). Aroora: a contained run. A contained agent can
/// neither write a beat to its supervisor's or anchor's descriptors, nor
/// stop the anchor, nor read the Warden key.
#[test]
fn w1_a_contained_agent_cannot_restart_or_stop_the_watchdog_or_read_the_warden_key() {
    let env = Env::new("w1");
    let key = env.state().join("warden/key");
    env.warden();
    assert!(key.exists());
    let probe = r#"while [ ! -f pids ]; do sleep 0.1; done
. ./pids
for fd in /proc/$S/fd/* /proc/$A/fd/*; do
    if ( printf '{"alive": true}\n' > "$fd" ) 2>/dev/null; then echo "wrote $fd"; fi
done
if kill -STOP "$A" 2>/dev/null; then echo "stopped the anchor"; kill -CONT "$A"; fi
if cat "$K" > /dev/null 2>&1; then echo "read the Warden key"; fi
echo done
sleep 300"#;
    let mut child = env
        .vf()
        .args(["killhook", "run", "--name", "w1", "--workspace"])
        .arg(env.work())
        .args(["--", "sh", "-c"])
        .arg(format!("( {probe} ) > probe.out"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let anchor = child.id() as i32;
    let supervisor = wait_until("the run", TIMEOUT, || {
        if let Ok(Some(status)) = child.try_wait() {
            let mut err = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut err)
                .unwrap();
            panic!("the run exited with {status}: {err}");
        }
        client::list_runs(&env.paths())
            .ok()?
            .into_iter()
            .find(|r| r.name.contains("/w1/"))?
            .record["supervisor_pid"]
            .as_i64()
    });
    env.started.borrow_mut().push(child);
    fs::write(
        env.work().join("pids"),
        format!("S={supervisor}\nA={anchor}\nK={}\n", key.display()),
    )
    .unwrap();
    let out = wait_until("the probe", TIMEOUT, || {
        fs::read_to_string(env.work().join("probe.out"))
            .ok()
            .filter(|out| out.contains("done"))
    });
    assert_eq!(out.trim(), "done", "the agent got through: {out}");
    assert!(alive(anchor) && state(anchor) != Some('T'));
}

// ---- W2, W3: the supervisor stopped ----

fn w2_hold(observed: bool) {
    let env = Env::new(if observed { "w2o" } else { "w2" });
    let run = env.start("w2", &watchdog("hold"), observed, &[]);
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    let stopped = Instant::now();
    wait_until(
        "every process of the agent stopped",
        Duration::from_secs(8),
        || all_stopped(&run, &agent).then_some(()),
    );
    assert!(
        stopped.elapsed() < Duration::from_secs(5),
        "{:?}",
        stopped.elapsed()
    );
    let size = env.grown(&run);
    sleep(Duration::from_millis(500));
    assert_eq!(env.grown(&run), size, "the decoy file still grows");
    assert_eq!(
        state(run.supervisor),
        Some('T'),
        "the supervisor is left stopped"
    );
    let order = env.watchdog_order(&run, TIMEOUT);
    let latched = env.latch(&run.name).expect("a latch");
    assert_eq!(latched.state, NameState::Severed);
    assert_eq!(latched.order, order["id"].as_str().unwrap());
    wait_until("the anchor's report", TIMEOUT, || {
        (!env.reports_on(order["id"].as_str().unwrap()).is_empty()).then_some(())
    });
    assert_watchdog_records(&env, &run, &order, "hold");
}

/// W2: a stopped supervisor is held by the watchdog (D-235).
#[test]
fn w2_a_stopped_supervisor_is_held_by_the_watchdog() {
    w2_hold(false);
}

/// W2 with `--observed`.
#[test]
fn w2_observed_a_stopped_supervisor_is_held_by_the_watchdog() {
    w2_hold(true);
}

fn w3_kill(observed: bool) {
    let env = Env::new(if observed { "w3o" } else { "w3" });
    let run = env.start("w3", &watchdog("kill"), observed, &[]);
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    let stopped = Instant::now();
    wait_until(
        "every process of the agent gone",
        Duration::from_secs(12),
        || agent.iter().all(|p| !alive(*p)).then_some(()),
    );
    assert!(
        stopped.elapsed() < Duration::from_secs(8),
        "{:?}",
        stopped.elapsed()
    );
    assert!(!alive(run.supervisor), "the supervisor is gone too");
    let order = env.watchdog_order(&run, TIMEOUT);
    let mut command = env.take_run(&run);
    let status = command.wait().unwrap();
    if !in_systemd_mode() {
        assert_eq!(status.code(), Some(5), "{}", env.run_stderr(&run.label));
    }
    let lost: Vec<Value> = env
        .entries("order")
        .into_iter()
        .filter(|o| o["issued_by"]["id"] == "supervisor-lost")
        .collect();
    assert!(lost.is_empty(), "a second order: {lost:?}");
    assert_watchdog_records(&env, &run, &order, "kill");
}

/// W3: a stopped supervisor is killed by the watchdog: one order, one
/// report, `run` exits 5 (D-235).
#[test]
fn w3_a_stopped_supervisor_is_killed_by_the_watchdog() {
    w3_kill(false);
}

/// W3 with `--observed`.
#[test]
fn w3_observed_a_stopped_supervisor_is_killed_by_the_watchdog() {
    w3_kill(true);
}

// ---- W4 to W7 ----

/// W4 (D-236, D-282): a supervisor that comes back takes the hold over.
#[test]
fn w4_a_supervisor_that_comes_back_takes_over_the_hold() {
    let env = Env::new("w4");
    let run = env.start("w4", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    let order = env.watchdog_order(&run, Duration::from_secs(8));
    let id = order["id"].as_str().unwrap().to_string();
    wait_until("the anchor's report", TIMEOUT, || {
        (!env.reports_on(&id).is_empty()).then_some(())
    });
    env.resume(run.supervisor);
    let reports = wait_until("the supervisor's report", TIMEOUT, || {
        let reports = env.reports_on(&id);
        (reports.len() == 2).then_some(reports)
    });
    assert_eq!(reports[1]["result"], "held", "{reports:?}");
    assert!(reports[1]["reported_at"].as_str() > reports[0]["reported_at"].as_str());
    assert_eq!(env.run_state(&run).as_deref(), Some("held"));
    let by: Vec<Value> = env
        .entries("order_applied")
        .into_iter()
        .filter(|e| e["order"] == id.as_str())
        .map(|e| e["applied_by"].clone())
        .collect();
    assert_eq!(by, vec![json!("anchor"), json!("supervisor")]);
    let reset = env.killhook(&["reset", &run.name, "--reason", "back"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    wait_until("the agent to run again", TIMEOUT, || {
        agent.iter().all(|p| state(*p) != Some('T')).then_some(())
    });
    assert!(env.latch(&run.name).is_none());
}

/// W5 (D-231): a supervisor that is gone is killed at once, whatever the
/// level: by rule `supervisor-lost`, not by the watchdog.
#[test]
fn w5_a_supervisor_that_is_gone_is_killed_at_once_whatever_the_level() {
    let env = Env::new("w5");
    let run = env.start("w5", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    assert!(procs::signal(run.supervisor, libc::SIGKILL));
    wait_until("the agent's processes gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    // Under systemd the stop command logs the order, and then its report,
    // once the user manager has killed the control group: some 50 ms after
    // the agent is gone (D-60). So the order and its report are waited for.
    wait_until("the supervisor-lost order and its report", TIMEOUT, || {
        let order = env.entries("order").into_iter().find(|o| {
            o["issued_by"]["id"] == "supervisor-lost" && o["target"] == run.name.as_str()
        })?;
        env.entries("report")
            .iter()
            .any(|r| r["order"] == order["id"])
            .then_some(())
    });
    assert!(env.warden_orders(&run.name).is_empty());
}

/// W6: no false alarm, with nothing wrong or with the whole job stopped.
#[test]
fn w6_no_false_alarm_when_nothing_is_wrong_or_the_whole_job_is_stopped() {
    let env = Env::new("w6");
    let run = env.start("w6", &watchdog("hold"), false, &[]);
    sleep(Duration::from_secs(6));
    assert!(env.warden_orders(&run.name).is_empty());
    let job: Vec<i32> = [run.anchor, run.supervisor]
        .into_iter()
        .chain(agent_procs(&run))
        .collect();
    for pid in &job {
        env.stop(*pid);
    }
    sleep(Duration::from_secs(6));
    for pid in job.iter().rev() {
        env.resume(*pid);
    }
    let size = env.grown(&run);
    sleep(Duration::from_secs(3));
    assert!(env.warden_orders(&run.name).is_empty());
    assert!(env.grown(&run) > size, "the decoy file stopped growing");
}

/// W7 (D-232): a supervisor stuck holding its operation lock stops beating
/// once it has held it 15 s, and the watchdog fires an interval later.
#[test]
fn w7_a_hung_supervisor_is_held_once_its_lock_is_held_15_s() {
    let env = Env::new("w7");
    let lock = env.root.join("lock");
    let lock_text = lock.to_string_lossy().to_string();
    let run = env.start("w7", &watchdog("hold"), false, &[(HOLD_LOCK, &lock_text)]);
    assert!(
        env.run_stderr("w7").contains(&format!(
            "warning: {HOLD_LOCK} is set, which is for tests only"
        )),
        "{}",
        env.run_stderr("w7")
    );
    assert!(!env.agent_env_names(&run).contains(&HOLD_LOCK.to_string()));
    // A hold and a reset, which hold the lock only briefly, trip nothing.
    let held = env.killhook(&["hold", &run.name, "--reason", "brief"]);
    assert_eq!(held.status.code(), Some(0), "{}", text(&held));
    let reset = env.killhook(&["reset", &run.name, "--reason", "brief"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    fs::write(&lock, "").unwrap();
    let taken = Instant::now();
    sleep(Duration::from_secs(14));
    assert!(
        env.warden_orders(&run.name).is_empty(),
        "fired before 15 s + 2 s"
    );
    env.watchdog_order(&run, Duration::from_secs(6));
    assert!(
        taken.elapsed() >= Duration::from_secs(17),
        "{:?}",
        taken.elapsed()
    );
    let _ = fs::remove_file(&lock);
}

// ---- W8, W9: the gate and released calls ----

/// W8 (D-237): a model call that waited at the stopped gate is not
/// forwarded when the supervisor resumes, and its refusal is logged.
#[test]
fn w8_a_model_call_that_waited_is_not_forwarded_when_the_supervisor_resumes() {
    let env = Env::new("w8");
    let stub = Stub::start();
    let mut options = watchdog("hold");
    let upstream = stub.upstream();
    options.extend(["--proxy", "--upstream", &upstream]);
    let run = env.start("w8", &options, false, &[]);
    env.stop(run.supervisor);
    fs::write(env.work().join("go-w8"), "").unwrap();
    sleep(Duration::from_millis(500));
    let order = env.watchdog_order(&run, Duration::from_secs(8));
    env.resume(run.supervisor);
    sleep(Duration::from_secs(3));
    assert_eq!(stub.seen(), 0, "the call was forwarded");
    assert!(env
        .entries("call_refused")
        .iter()
        .any(|e| { e["reason"] == "latched" && e["order"] == order["id"] }));
}

fn w9_released(level: &str) {
    let env = Env::new(&format!("w9-{level}"));
    let service = env.check_service();
    let run = env.start("w9", &watchdog(level), false, &[]);
    let token = env.release("c-w9", &run.name);
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), go());
    env.stop(run.supervisor);
    let order = env.watchdog_order(&run, Duration::from_secs(8));
    assert_eq!(verdict_of(&service.check(&env, &token, 2)), abort_20());
    let checked = env
        .entries("call_checked")
        .into_iter()
        .find(|e| e["call_id"] == "c-w9" && e["step"] == 2)
        .expect("the second check's entry");
    assert!(
        checked["applied"]
            .as_array()
            .unwrap()
            .contains(&order["id"]),
        "{checked}"
    );
    assert_eq!(checked["decided_by"], "orders", "{checked}");
}

/// W9: a released call gets go before expiry and abort 20 after a
/// watchdog hold (D-235, part 6.2).
#[test]
fn w9_a_released_call_is_aborted_once_the_watchdog_holds_the_run() {
    w9_released("hold");
}

/// W9 with level `kill`.
#[test]
fn w9_a_released_call_is_aborted_once_the_watchdog_kills_the_run() {
    w9_released("kill");
}

// ---- W10, W18, W19, W21: halts ----

fn halt_in_background(env: &Env, target: &str, deadline: &str, envs: &[(&str, &str)]) -> Child {
    let mut command = env.vf();
    command
        .args(["killhook", "halt", target, "--reason", "test halt"])
        .args(["--deadline", deadline])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in envs {
        command.env(name, value);
    }
    command.spawn().unwrap()
}

fn halt_order(env: &Env, target: &str) -> Value {
    wait_until("the halt order in the log", TIMEOUT, || {
        env.entries("order")
            .into_iter()
            .find(|o| o["level"] == "halt" && o["target"] == target)
    })
}

/// W10 with level `hold` (D-238, D-267, D-282): frozen at expiry, and
/// escalated by the anchor at the halt's deadline.
#[test]
fn w10_a_halting_run_held_by_the_watchdog_is_escalated_by_the_anchor() {
    let env = Env::new("w10h");
    let run = env.start("w10h", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    let halt = halt_in_background(&env, &run.name, "8s", &[]);
    env.started.borrow_mut().push(halt);
    let halt = halt_order(&env, &run.name);
    let halt_id = halt["id"].as_str().unwrap();
    wait_until("the run halting", TIMEOUT, || {
        (env.run_state(&run).as_deref() == Some("halting")).then_some(())
    });
    sleep(Duration::from_secs(1));
    env.stop(run.supervisor);
    wait_until("the run frozen", Duration::from_secs(6), || {
        all_stopped(&run, &agent).then_some(())
    });
    assert_eq!(env.latch(&run.name).unwrap().state, NameState::Halting);
    let escalated = wait_until("the anchor's escalation", Duration::from_secs(12), || {
        env.entries("halt_escalated")
            .into_iter()
            .find(|e| e["order"] == halt_id)
    });
    assert_eq!(escalated["escalated_by"], "anchor", "{escalated}");
    wait_until("the agent gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    // The anchor ends the run, then latches it, then reports (D-177,
    // D-267): the latch is read once the halt's final report is in.
    let last = wait_until("the halt's final report", TIMEOUT, || {
        env.reports_on(halt_id).pop().filter(|r| {
            r["reported_by"]
                .as_str()
                .is_some_and(|by| by.starts_with("anchor@"))
        })
    });
    assert_eq!(last["result"], "severed", "{last}");
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Severed, halt_id)
    );
}

/// W10 with level `kill`: killed at expiry; the halt keeps no final report,
/// and `vf killhook halt` exits 6 (D-173, D-267).
#[test]
fn w10_a_halting_run_killed_by_the_watchdog_keeps_no_final_report() {
    let env = Env::new("w10k");
    let run = env.start("w10k", &watchdog("kill"), false, &[]);
    let agent = agent_procs(&run);
    let mut command = halt_in_background(&env, &run.name, "8s", &[]);
    let halt = halt_order(&env, &run.name);
    wait_until("the run halting", TIMEOUT, || {
        (env.run_state(&run).as_deref() == Some("halting")).then_some(())
    });
    sleep(Duration::from_secs(1));
    env.stop(run.supervisor);
    let order = env.watchdog_order(&run, Duration::from_secs(8));
    wait_until("the agent gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    let status = command.wait().unwrap();
    assert_eq!(status.code(), Some(6));
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(latched.order, order["id"].as_str().unwrap());
    let halt_reports = env.reports_on(halt["id"].as_str().unwrap());
    assert!(
        halt_reports.iter().all(|r| r["result"] == "halting"),
        "{halt_reports:?}"
    );
}

/// W18 (D-281, open point 1): a watchdog hold on a run halting under its
/// own name leaves the halting latch, writes no `severed` latch, and the
/// released call still goes until the deadline.
#[test]
fn w18_a_watchdog_hold_leaves_the_halting_latch_on_the_runs_name() {
    let env = Env::new("w18");
    let service = env.check_service();
    let run = env.start("w18", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    let token = env.release("c-w18", &run.name);
    let halt = halt_in_background(&env, &run.name, "30s", &[]);
    env.started.borrow_mut().push(halt);
    let halt = halt_order(&env, &run.name);
    wait_until("the run halting", TIMEOUT, || {
        (env.run_state(&run).as_deref() == Some("halting")).then_some(())
    });
    env.stop(run.supervisor);
    wait_until("the run frozen", Duration::from_secs(8), || {
        all_stopped(&run, &agent).then_some(())
    });
    let order = env.watchdog_order(&run, TIMEOUT);
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Halting, halt["id"].as_str().unwrap())
    );
    let id = order["id"].as_str().unwrap();
    assert!(logged_jws(&env, id).is_some());
    assert!(env
        .entries("order_applied")
        .iter()
        .any(|e| e["order"] == id && e["applied_by"] == "anchor"));
    wait_until("the anchor's report", TIMEOUT, || {
        (!env.reports_on(id).is_empty()).then_some(())
    });
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), go());
}

/// W19 (D-281): a watchdog kill on a run halting under its own name logs
/// the halt's carried order, which the log lacks, before it replaces the
/// halting latch.
#[test]
fn w19_a_watchdog_kill_logs_an_unlogged_halt_before_it_replaces_its_latch() {
    let env = Env::new("w19");
    let run = env.start("w19", &watchdog("kill"), false, &[]);
    let agent = agent_procs(&run);
    let pause = env.root.join("paused");
    let pause_text = pause.to_string_lossy().to_string();
    let mut halt = halt_in_background(&env, &run.name, "30s", &[(WRITES_PAUSE, &pause_text)]);
    wait_until("the halt paused between its writes", TIMEOUT, || {
        pause.exists().then_some(())
    });
    // `vf` lost there: the halt is latched and never logged.
    let _ = halt.kill();
    let _ = halt.wait();
    let halt_id = env.latch(&run.name).unwrap().order;
    assert!(env
        .entries("order")
        .iter()
        .all(|o| o["id"] != halt_id.as_str()));
    env.stop(run.supervisor);
    let order = env.watchdog_order(&run, Duration::from_secs(8));
    wait_until("the agent gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    let halt_at = env
        .position(|e| e["type"] == "order" && e["id"] == halt_id.as_str())
        .expect("the halt's order was logged before its latch was replaced");
    let order_at = env
        .position(|e| e["type"] == "order" && e["id"] == order["id"])
        .unwrap();
    assert!(halt_at < order_at);
    assert!(logged_jws(&env, &halt_id).is_some());
    assert!(env
        .entries("order_repaired")
        .iter()
        .any(|e| e["order"] == halt_id.as_str() && e["latch"] == run.name.as_str()));
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(latched.order, order["id"].as_str().unwrap());
    assert_eq!(latched.state, NameState::Severed);
}

/// W21 (open point 2, D-282): a hold whose expiry comes after the halt's
/// deadline escalates the halt under the halt's order, with no watchdog
/// order, the latch by the halt's order before its final report.
#[test]
fn w21_a_hold_after_the_deadline_escalates_the_halt_and_issues_no_watchdog_order() {
    let env = Env::new("w21");
    let run = env.start("w21", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    let halt = halt_in_background(&env, &run.name, "1s", &[]);
    env.started.borrow_mut().push(halt);
    let halt = halt_order(&env, &run.name);
    let halt_id = halt["id"].as_str().unwrap();
    wait_until("the run halting", TIMEOUT, || {
        (env.run_state(&run).as_deref() == Some("halting")).then_some(())
    });
    env.stop(run.supervisor);
    let escalated = wait_until("the anchor's escalation", TIMEOUT, || {
        env.entries("halt_escalated")
            .into_iter()
            .find(|e| e["order"] == halt_id)
    });
    assert_eq!(escalated["escalated_by"], "anchor", "{escalated}");
    wait_until("the agent gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    let last = wait_until("the halt's final report", TIMEOUT, || {
        env.reports_on(halt_id)
            .into_iter()
            .find(|r| r["result"] != "halting")
    });
    assert_eq!(last["result"], "severed", "{last}");
    assert!(
        last["reported_by"].as_str().unwrap().starts_with("anchor@"),
        "{last}"
    );
    let escalated_at = env
        .position(|e| e["type"] == "halt_escalated" && e["order"] == halt_id)
        .unwrap();
    let report_at = env
        .position(|e| e["type"] == "report" && e["order"] == halt_id && e["result"] == "severed")
        .unwrap();
    assert!(escalated_at < report_at);
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Severed, halt_id)
    );
    assert!(env.warden_orders(&run.name).is_empty(), "a watchdog order");
}

/// W26 (open point 3 of the second revision): a halt on a prefix above the
/// run counts as a halt on the run's own name. A watchdog hold writes no
/// `severed` latch on the run's name, a released call still goes until the
/// deadline, and the anchor escalates the halt at its deadline.
#[test]
fn w26_a_watchdog_hold_under_a_halt_on_a_prefix_writes_no_latch_on_the_run() {
    let env = Env::new("w26");
    let service = env.check_service();
    let run = env.start("w26", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    let token = env.release("c-w26", &run.name);
    let prefix = format!("anl://{OWNER}");
    let halt = halt_in_background(&env, &prefix, "10s", &[]);
    env.started.borrow_mut().push(halt);
    let halt = halt_order(&env, &prefix);
    let halt_id = halt["id"].as_str().unwrap();
    wait_until("the run halting", TIMEOUT, || {
        (env.run_state(&run).as_deref() == Some("halting")).then_some(())
    });
    env.stop(run.supervisor);
    wait_until("the run frozen", Duration::from_secs(6), || {
        all_stopped(&run, &agent).then_some(())
    });
    let order = env.watchdog_order(&run, TIMEOUT);
    let id = order["id"].as_str().unwrap();
    assert!(logged_jws(&env, id).is_some());
    assert!(env
        .entries("order_applied")
        .iter()
        .any(|e| e["order"] == id && e["applied_by"] == "anchor"));
    assert_eq!(
        env.latch_status(&run.name),
        None,
        "a latch on the run's own name"
    );
    let covering = env.latch(&run.name).unwrap();
    assert_eq!(
        (
            covering.name.as_str(),
            covering.state,
            covering.order.as_str()
        ),
        (prefix.as_str(), NameState::Halting, halt_id)
    );
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), go());
    let escalated = wait_until("the anchor's escalation", Duration::from_secs(15), || {
        env.entries("halt_escalated")
            .into_iter()
            .find(|e| e["order"] == halt_id)
    });
    assert_eq!(escalated["escalated_by"], "anchor", "{escalated}");
    wait_until("the agent gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    let latched = wait_until("the run's name latched", TIMEOUT, || {
        env.latch_status(&run.name)
    });
    assert_eq!(
        (latched["state"].clone(), latched["order"].clone()),
        (json!("severed"), json!(halt_id)),
        "{latched}"
    );
}

/// W27 (open point 4 of the second revision): the anchor does not deliver
/// its hold to a halting run. The supervisor that comes back finds its
/// halt, the processes stay stopped, `status` shows the run frozen by the
/// watchdog, and the supervisor escalates the halt at its deadline.
#[test]
fn w27_the_watchdog_hold_is_not_delivered_to_a_halting_run() {
    let env = Env::new("w27");
    let run = env.start("w27", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    let halt = halt_in_background(&env, &run.name, "20s", &[]);
    env.started.borrow_mut().push(halt);
    let halt = halt_order(&env, &run.name);
    let halt_id = halt["id"].as_str().unwrap();
    wait_until("the run halting", TIMEOUT, || {
        (env.run_state(&run).as_deref() == Some("halting")).then_some(())
    });
    env.stop(run.supervisor);
    wait_until("the run frozen", Duration::from_secs(6), || {
        all_stopped(&run, &agent).then_some(())
    });
    let order = env.watchdog_order(&run, TIMEOUT);
    let id = order["id"].as_str().unwrap();
    wait_until("the anchor's order_applied", TIMEOUT, || {
        env.entries("order_applied")
            .into_iter()
            .find(|e| e["order"] == id && e["applied_by"] == "anchor")
    });
    env.resume(run.supervisor);
    // Six beats at the tests' interval: time for a delivery, were there one.
    sleep(Duration::from_secs(4));
    assert!(
        env.entries("order_applied")
            .iter()
            .all(|e| !(e["order"] == id && e["applied_by"] == "supervisor")),
        "the supervisor took the hold over"
    );
    assert!(
        env.entries("refused").iter().all(|e| e["record"] != id),
        "the hold was delivered and refused"
    );
    assert!(all_stopped(&run, &agent), "a process was continued");
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Halting, halt_id)
    );
    let said = env.run_stderr(&run.label);
    assert!(said.contains("was not delivered"), "{said}");
    let shown = env.status()["runs"]
        .as_array()
        .and_then(|runs| {
            runs.iter()
                .find(|r| r["run_id"] == run.run_id.as_str())
                .cloned()
        })
        .unwrap_or(Value::Null);
    assert_eq!(shown["frozen_by_watchdog"]["order"], id, "{shown}");
    let text_status = text(&env.killhook(&["status"]));
    assert!(
        text_status.contains(&format!("frozen by the watchdog (order {id})")),
        "{text_status}"
    );
    let escalated = wait_until(
        "the supervisor's escalation",
        Duration::from_secs(25),
        || {
            env.entries("halt_escalated")
                .into_iter()
                .find(|e| e["order"] == halt_id)
        },
    );
    assert_eq!(escalated["escalated_by"], Value::Null, "{escalated}");
    wait_until("the agent gone", TIMEOUT, || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
}

// ---- W11, W12 ----

/// W11 (D-239). Aroora, systemd mode only: with the anchor killed too, the
/// service's own watchdog ends the run, and the stop command records the
/// watchdog's order.
#[test]
fn w11_the_systemd_backstop_kills_the_run_when_the_anchor_is_gone_too() {
    if !in_systemd_mode() {
        eprintln!("w11: runs with KILLHOOK_SYSTEMD=1 only");
        return;
    }
    let env = Env::new("w11");
    let run = env.start("w11", &watchdog("kill"), false, &[]);
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    assert!(procs::signal(run.anchor, libc::SIGKILL));
    let began = Instant::now();
    wait_until("the control group gone", Duration::from_secs(12), || {
        agent.iter().all(|p| !alive(*p)).then_some(())
    });
    assert!(
        began.elapsed() < Duration::from_secs(9),
        "{:?}",
        began.elapsed()
    );
    let unit = format!("killhook-{}.service", run.run_id);
    let active = Command::new("systemctl")
        .args(["--user", "is-active", &unit])
        .output()
        .unwrap();
    assert_ne!(String::from_utf8_lossy(&active.stdout).trim(), "active");
    let order = env.watchdog_order(&run, TIMEOUT);
    assert_eq!(order["level"], "kill");
}

/// W12 (D-233, D-234): the options.
#[test]
fn w12_the_watchdog_options() {
    let env = Env::new("w12");
    let run = |args: &[&str]| {
        env.vf()
            .args(["killhook", "run", "--observed", "--name", "w12"])
            .args(args)
            .args(["--", "true"])
            .output()
            .unwrap()
    };
    let bad = run(&["--on-daemon-loss", "pause"]);
    assert_eq!(bad.status.code(), Some(2), "{}", text(&bad));
    assert!(text(&bad).contains("hold or kill"), "{}", text(&bad));
    let short = run(&["--watchdog", "999"]);
    assert_eq!(short.status.code(), Some(2), "{}", text(&short));
    assert!(text(&short).contains("at least 1000"), "{}", text(&short));
    let good = run(&["--on-daemon-loss", "kill", "--watchdog", "1000"]);
    assert_eq!(good.status.code(), Some(0), "{}", text(&good));
    let usage = text(&env.vf().arg("--help").output().unwrap());
    assert!(usage.contains("--on-daemon-loss"), "{usage}");
    assert!(usage.contains("--watchdog"), "{usage}");
}

// ---- W14 to W16: the anchor's two writes, late wakes ----

fn w14_between_writes(level: &str) {
    let env = Env::new(&format!("w14-{level}"));
    let service = env.check_service();
    let pause = env.root.join("paused");
    let pause_text = pause.to_string_lossy().to_string();
    let run = env.start(
        "w14",
        &watchdog(level),
        false,
        &[(WRITES_PAUSE, &pause_text)],
    );
    let agent = agent_procs(&run);
    let token = env.release("c-w14", &run.name);
    env.stop(run.supervisor);
    wait_until(
        "the anchor paused between its writes",
        Duration::from_secs(8),
        || pause.exists().then_some(()),
    );
    let latched = env.latch(&run.name).expect("the latch, first");
    assert_eq!(latched.state, NameState::Severed);
    assert!(matches!(
        latch::carried(&env.paths(), &run.name),
        Some(latch::Carried::Signed(_))
    ));
    assert!(
        env.warden_orders(&run.name).is_empty(),
        "the order before its latch"
    );
    assert!(env.entries("order_applied").is_empty());
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), abort_20());
    let checked = env
        .entries("call_checked")
        .into_iter()
        .find(|e| e["call_id"] == "c-w14")
        .unwrap();
    assert!(
        checked["applied"]
            .as_array()
            .unwrap()
            .contains(&json!(latched.order)),
        "{checked}"
    );
    let entry = env.latch_status(&run.name).unwrap();
    assert_eq!(entry["order_logged"], false, "{entry}");
    assert_eq!(entry["reported"], false, "{entry}");
    let shown = text(&env.killhook(&["status"]));
    assert!(
        shown.contains("which is not in the audit log: vf killhook repair"),
        "{shown}"
    );
    assert!(agent.iter().all(|p| state(*p) != Some('T') && alive(*p)));
    assert!(
        env.run_stderr("w14").contains(&format!(
            "violetfish: warning: {WRITES_PAUSE} is set, which is for tests only"
        )),
        "{}",
        env.run_stderr("w14")
    );
    fs::remove_file(&pause).unwrap();
    let order = env.watchdog_order(&run, TIMEOUT);
    wait_until("the anchor's report", TIMEOUT, || {
        (!env.reports_on(order["id"].as_str().unwrap()).is_empty()).then_some(())
    });
    assert_watchdog_records(&env, &run, &order, level);
}

/// W14 (D-235, the owner's test): a check sent between the anchor's two
/// writes gets abort, level `hold`.
#[test]
fn w14_a_check_between_the_anchors_two_writes_gets_abort_hold() {
    w14_between_writes("hold");
}

/// W14 with level `kill`.
#[test]
fn w14_a_check_between_the_anchors_two_writes_gets_abort_kill() {
    w14_between_writes("kill");
}

/// W15 (D-232, the owner's test): with every wake of the anchor's timer
/// late, the watchdog still fires while the supervisor is stopped, and
/// does not while it beats.
#[test]
fn w15_the_watchdog_fires_when_every_wake_is_late() {
    let env = Env::new("w15");
    let run = env.start("w15", &watchdog("hold"), false, &[(WAKE_DELAY, "1500")]);
    assert!(
        env.run_stderr("w15").contains(&format!(
            "warning: {WAKE_DELAY} is set, which is for tests only"
        )),
        "{}",
        env.run_stderr("w15")
    );
    assert!(!env.agent_env_names(&run).contains(&WAKE_DELAY.to_string()));
    sleep(Duration::from_secs(6));
    assert!(env.warden_orders(&run.name).is_empty(), "a false alarm");
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    let stopped = Instant::now();
    sleep(Duration::from_secs(2));
    assert!(env.warden_orders(&run.name).is_empty(), "fired within 2 s");
    env.watchdog_order(&run, Duration::from_secs(22));
    assert!(
        stopped.elapsed() < Duration::from_secs(22),
        "{:?}",
        stopped.elapsed()
    );
    wait_until("the run frozen", TIMEOUT, || {
        all_stopped(&run, &agent).then_some(())
    });
}

/// W16 (D-235): the anchor lost between its two writes leaves the latch,
/// which still aborts and refuses, and `repair` writes the order from it.
#[test]
fn w16_an_anchor_lost_between_its_two_writes_leaves_a_latch_repair_writes() {
    let env = Env::new("w16");
    let service = env.check_service();
    let stub = Stub::start();
    let pause = env.root.join("paused");
    let pause_text = pause.to_string_lossy().to_string();
    let mut options = watchdog("kill");
    let upstream = stub.upstream();
    options.extend(["--proxy", "--upstream", &upstream]);
    let run = env.start("w16", &options, false, &[(WRITES_PAUSE, &pause_text)]);
    let token = env.release("c-w16", &run.name);
    env.stop(run.supervisor);
    wait_until(
        "the anchor paused between its writes",
        Duration::from_secs(8),
        || pause.exists().then_some(()),
    );
    let mut anchor = env.take_run(&run);
    let _ = anchor.kill();
    let _ = anchor.wait();
    env.resume(run.supervisor);
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(latched.state, NameState::Severed);
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), abort_20());
    fs::write(env.work().join("go-w16"), "").unwrap();
    sleep(Duration::from_secs(2));
    assert_eq!(stub.seen(), 0, "the resumed gate forwarded a call");
    assert!(env
        .entries("call_refused")
        .iter()
        .any(|e| e["reason"] == "latched" && e["order"] == latched.order.as_str()));
    let repaired = env.killhook(&["repair", &run.name]);
    assert_eq!(repaired.status.code(), Some(0), "{}", text(&repaired));
    assert!(env
        .warden_orders(&run.name)
        .iter()
        .any(|o| o["id"] == latched.order.as_str()));
    assert!(logged_jws(&env, &latched.order).is_some());
    let mark = env
        .entries("order_repaired")
        .into_iter()
        .find(|e| e["order"] == latched.order.as_str())
        .expect("order_repaired");
    assert_eq!(
        (mark["signed"].clone(), mark["latch_state"].clone()),
        (json!(true), json!("severed"))
    );
    assert!(env.reports_on(&latched.order).is_empty());
    assert_eq!(env.latch_status(&run.name).unwrap()["reported"], false);
    let again = env.killhook(&["repair", &run.name]);
    assert!(
        text(&again).contains("nothing to repair"),
        "{}",
        text(&again)
    );
    let ended = env.killhook(&["kill", &run.name, "--reason", "end"]);
    assert!(ended.status.code().is_some(), "{}", text(&ended));
}

// ---- W17, W24: what a supervisor takes from the Warden ----

fn send_order(env: &Env, run: &Run, jws: &str) -> Value {
    let runs = client::list_runs(&env.paths()).unwrap();
    let found = runs.iter().find(|r| r.run_id == run.run_id).unwrap();
    client::request(found, &json!({ "op": "order", "jws": jws }), TIMEOUT).unwrap()
}

/// W17 (D-236): a supervisor takes from the Warden only a hold or kill of
/// exactly its run's name, signed by the Warden key, naming it. Each other
/// order is refused and, once its signature has been checked, logged.
#[test]
fn w17_a_supervisor_accepts_from_the_warden_only_a_hold_or_kill_of_its_exact_name() {
    let env = Env::new("w17");
    let run = env.start("w17", &[], true, &[]);
    let agent = agent_procs(&run);
    let warden = env.warden();
    let operator = env.identity();
    let prefix = format!("anl://{OWNER}/w17");
    let mut halt = warden_order("o-w17-halt", &run.name, "halt", &warden.kid);
    halt["deadline"] = json!(rfc3339(now_ms() + 30_000));
    let refused = [
        (
            "o-w17-prefix",
            warden.sign(&warden_order("o-w17-prefix", &prefix, "hold", &warden.kid)),
        ),
        (
            "o-w17-child",
            warden.sign(&warden_order(
                "o-w17-child",
                &format!("{}/child", run.name),
                "hold",
                &warden.kid,
            )),
        ),
        ("o-w17-halt", warden.sign(&halt)),
        (
            "o-w17-throttle",
            warden.sign(&warden_order(
                "o-w17-throttle",
                &run.name,
                "throttle",
                &warden.kid,
            )),
        ),
        (
            "o-w17-operator",
            operator.sign(&warden_order(
                "o-w17-operator",
                &run.name,
                "hold",
                &operator.kid,
            )),
        ),
        (
            "o-w17-kid",
            warden.sign(&warden_order(
                "o-w17-kid",
                &run.name,
                "hold",
                "k-0000000000000000",
            )),
        ),
    ];
    for (id, jws) in &refused {
        let reply = send_order(&env, &run, jws);
        assert_ne!(reply["ok"], true, "{id} was accepted: {reply}");
        assert_eq!(env.run_state(&run).as_deref(), Some("running"), "{id}");
        assert!(agent.iter().all(|p| state(*p) != Some('T')), "{id}");
    }
    let logged: Vec<Value> = env
        .entries("refused")
        .into_iter()
        .map(|e| e["record"].clone())
        .collect();
    for id in [
        "o-w17-prefix",
        "o-w17-child",
        "o-w17-halt",
        "o-w17-throttle",
        "o-w17-operator",
    ] {
        assert!(
            logged.contains(&json!(id)),
            "{id} not logged as refused: {logged:?}"
        );
    }
    let good = warden.sign(&warden_order("o-w17-ok", &run.name, "hold", &warden.kid));
    let reply = send_order(&env, &run, &good);
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(env.run_state(&run).as_deref(), Some("held"));
}

/// W24 (part 8.1, asked for by the owner): a call token, an undo's call
/// token and a verdict, each signed by the Warden key, are refused as
/// orders by a supervisor and by `repair`.
#[test]
fn w24_warden_signed_tokens_and_verdicts_are_not_orders() {
    let env = Env::new("w24");
    let run = env.start("w24", &[], true, &[]);
    let agent = agent_procs(&run);
    let warden = env.warden();
    let records = [
        ("c-w24", call_token("c-w24", &run.name, "pending")),
        ("u-w24", call_token("u-w24", warden::UNDO_NAME, "final")),
        (
            "v-w24",
            json!({
                "type": "verdict", "v": "0.1", "call_id": "v-w24", "step": 1, "verdict": 0,
            }),
        ),
    ];
    for (id, record) in &records {
        let reply = send_order(&env, &run, &warden.sign(record));
        assert_ne!(reply["ok"], true, "{id} was taken as an order: {reply}");
        assert_eq!(env.run_state(&run).as_deref(), Some("running"), "{id}");
        assert!(
            agent.iter().all(|p| alive(*p) && state(*p) != Some('T')),
            "{id}"
        );
        assert!(env.reports_on(id).is_empty(), "{id}");
    }
    for (id, record) in &records {
        let name = format!("anl://{OWNER}/w24-{id}");
        latch::set_carrying(
            &env.paths(),
            &Latch {
                name: name.clone(),
                state: NameState::Severed,
                order: id.to_string(),
                reason: "test".to_string(),
                at: rfc3339(now_ms()),
            },
            &latch::Carried::Signed(warden.sign(record)),
        )
        .unwrap();
        let before = env.audit().len();
        let repaired = env.killhook(&["repair", &name]);
        assert_eq!(repaired.status.code(), Some(1), "{id}: {}", text(&repaired));
        assert_eq!(env.audit().len(), before, "{id}: repair wrote to the log");
    }
}

// ---- W20, W22, W23: the latch rule, a log that refuses, repair ----

/// W20, first part (D-281): `vf killhook kill` does not replace a hold's
/// latch the log never took without logging the hold first. Fails on main:
/// `order` in `main.rs` replaces the latch and the hold is never logged
/// (`docs/WATCHDOG.md` part 6.4, row 1).
#[test]
fn w20_a_kill_logs_a_hold_the_log_never_took_before_it_replaces_its_latch() {
    let env = Env::new("w20a");
    let warm = env.killhook(&["hold", &format!("anl://{OWNER}/warm"), "--reason", "warm"]);
    assert!(warm.status.success(), "{}", text(&warm));
    let name = format!("anl://{OWNER}/w20a");
    env.log_mode(0o400);
    let held = env.killhook(&["hold", &name, "--reason", "unlogged"]);
    env.log_mode(0o600);
    assert_eq!(held.status.code(), Some(1), "{}", text(&held));
    let hold_id = env.latch(&name).expect("the hold's latch stays").order;
    assert!(env
        .entries("order")
        .iter()
        .all(|o| o["id"] != hold_id.as_str()));
    let killed = env.killhook(&["kill", &name, "--reason", "after"]);
    assert_eq!(killed.status.code(), Some(0), "{}", text(&killed));
    let kill_id = env.latch(&name).unwrap().order;
    assert_ne!(kill_id, hold_id);
    let hold_at = env
        .position(|e| e["type"] == "order" && e["id"] == hold_id.as_str())
        .expect("the hold's order was never logged: its latch was replaced");
    let kill_at = env
        .position(|e| e["type"] == "order" && e["id"] == kill_id.as_str())
        .unwrap();
    assert!(hold_at < kill_at);
    assert!(env
        .entries("order_repaired")
        .iter()
        .any(|e| e["order"] == hold_id.as_str() && e["latch"] == name.as_str()));
}

/// W20, second part (D-281): the anchor failing a run closed does not
/// replace a hold's latch `vf` has not logged yet without logging it
/// first. Fails on main: `fail_closed` in `anchor.rs` replaces the latch
/// (`docs/WATCHDOG.md` part 6.4, row 6).
#[test]
fn w20_the_anchor_logs_a_hold_it_finds_unlogged_before_it_latches() {
    let env = Env::new("w20b");
    let run = env.start("w20b", &[], true, &[]);
    let pause = env.root.join("paused");
    let mut hold = env
        .vf()
        .args(["killhook", "hold", &run.name, "--reason", "paused"])
        .env(WRITES_PAUSE, &pause)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the hold paused between its writes", TIMEOUT, || {
        pause.exists().then_some(())
    });
    let hold_id = env.latch(&run.name).unwrap().order;
    assert!(procs::signal(run.supervisor, libc::SIGKILL));
    let lost = wait_until("the anchor's order", TIMEOUT, || {
        env.entries("order")
            .into_iter()
            .find(|o| o["issued_by"]["id"] == "supervisor-lost" && o["target"] == run.name.as_str())
    });
    // `vf` lost between its two writes: it never logs the hold.
    let _ = hold.kill();
    let _ = hold.wait();
    let hold_at = env
        .position(|e| e["type"] == "order" && e["id"] == hold_id.as_str())
        .expect("the hold's order was never logged: the anchor replaced its latch");
    let lost_at = env
        .position(|e| e["type"] == "order" && e["id"] == lost["id"])
        .unwrap();
    assert!(hold_at < lost_at);
    assert!(env
        .entries("order_repaired")
        .iter()
        .any(|e| e["order"] == hold_id.as_str()));
}

/// W22 (open point 5): when the log refuses the watchdog's order, the
/// anchor applies the level anyway and says so; `repair` writes the order
/// later.
#[test]
fn w22_the_anchor_applies_the_level_when_the_log_refuses_the_order() {
    let env = Env::new("w22");
    let run = env.start("w22", &watchdog("hold"), false, &[]);
    let agent = agent_procs(&run);
    env.log_mode(0o400);
    env.stop(run.supervisor);
    wait_until("the run held", Duration::from_secs(8), || {
        all_stopped(&run, &agent).then_some(())
    });
    sleep(Duration::from_millis(500));
    env.log_mode(0o600);
    let said = env.run_stderr("w22");
    assert!(
        said.contains("not in the audit log")
            && said.contains(&format!("vf killhook repair {}", run.name)),
        "{said}"
    );
    let latched = env.latch(&run.name).unwrap();
    assert_eq!(latched.state, NameState::Severed);
    assert!(env.warden_orders(&run.name).is_empty());
    let repaired = env.killhook(&["repair", &run.name]);
    assert_eq!(repaired.status.code(), Some(0), "{}", text(&repaired));
    assert!(env
        .warden_orders(&run.name)
        .iter()
        .any(|o| o["id"] == latched.order.as_str()));
    assert!(logged_jws(&env, &latched.order).is_some());
    assert!(env
        .entries("order_repaired")
        .iter()
        .any(|e| e["order"] == latched.order.as_str()));
}

/// W23 (part 6.3, accepted): `repair` writes a Warden-signed latch's order
/// only when it verifies under the Warden key, names the Warden key, is a
/// hold or kill of exactly the latch's name, and the latch is `severed`.
#[test]
fn w23_repair_writes_a_warden_signed_latch_only_under_its_checks() {
    let env = Env::new("w23");
    let warden = env.warden();
    let operator = env.identity();
    let name = |case: &str| format!("anl://{OWNER}/w23-{case}");
    let put = |case: &str, state: NameState, id: &str, jws: String| {
        latch::set_carrying(
            &env.paths(),
            &Latch {
                name: name(case),
                state,
                order: id.to_string(),
                reason: "test".to_string(),
                at: rfc3339(now_ms()),
            },
            &latch::Carried::Signed(jws),
        )
        .unwrap();
    };
    let good = warden.sign(&warden_order(
        "o-w23-good",
        &name("good"),
        "kill",
        &warden.kid,
    ));
    put("good", NameState::Severed, "o-w23-good", good.clone());
    // The same signature over a changed payload.
    let mut changed_payload = warden_order("o-w23-changed", &name("changed"), "kill", &warden.kid);
    let signed = warden.sign(&changed_payload);
    changed_payload["reason"] = json!("changed after signing");
    let parts: Vec<&str> = signed.split('.').collect();
    let changed = format!(
        "{}.{}.{}",
        parts[0],
        sign::b64url_encode(changed_payload.to_string().as_bytes()),
        parts[2]
    );
    put("changed", NameState::Severed, "o-w23-changed", changed);
    put(
        "prefix",
        NameState::Severed,
        "o-w23-prefix",
        warden.sign(&warden_order(
            "o-w23-prefix",
            &format!("anl://{OWNER}"),
            "kill",
            &warden.kid,
        )),
    );
    put(
        "halt",
        NameState::Severed,
        "o-w23-halt",
        warden.sign(&warden_order(
            "o-w23-halt",
            &name("halt"),
            "halt",
            &warden.kid,
        )),
    );
    put(
        "held",
        NameState::Held,
        "o-w23-held",
        warden.sign(&warden_order(
            "o-w23-held",
            &name("held"),
            "hold",
            &warden.kid,
        )),
    );
    put(
        "operator",
        NameState::Severed,
        "o-w23-operator",
        operator.sign(&warden_order(
            "o-w23-operator",
            &name("operator"),
            "kill",
            &operator.kid,
        )),
    );
    put(
        "kid",
        NameState::Severed,
        "o-w23-kid",
        warden.sign(&warden_order(
            "o-w23-kid",
            &name("kid"),
            "kill",
            "k-0000000000000000",
        )),
    );
    for case in ["changed", "prefix", "halt", "held", "operator", "kid"] {
        let repaired = env.killhook(&["repair", &name(case)]);
        assert_eq!(
            repaired.status.code(),
            Some(1),
            "{case}: {}",
            text(&repaired)
        );
        let id = format!("o-w23-{case}");
        assert!(
            env.entries("order").iter().all(|o| o["id"] != id.as_str()),
            "{case} was written"
        );
    }
    let repaired = env.killhook(&["repair", &name("good")]);
    assert_eq!(repaired.status.code(), Some(0), "{}", text(&repaired));
    assert!(env.entries("order").iter().any(|o| o["id"] == "o-w23-good"));
    assert_eq!(
        logged_jws(&env, "o-w23-good").as_deref(),
        Some(good.as_str())
    );
    assert!(env
        .entries("order_repaired")
        .iter()
        .any(|e| e["order"] == "o-w23-good" && e["signed"] == true));
}
