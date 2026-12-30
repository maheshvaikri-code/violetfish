//! D-281: no writer hides an order, and none writes a lower latch.
//!
//! Each writer of a latch file, before it replaces a latch carrying an
//! order the audit log does not hold, writes that order to the log as
//! `vf killhook repair` writes it, under its checks; one that fails them is
//! named in the log instead (`latch_replaced`). A reset does the same
//! before it removes a latch (`latch_removed`). No writer replaces a latch
//! with a lower one. The writers are listed in `docs/DECISIONS.md`, D-281:
//! rows 1, 2, 4, 6, 7 and 8 are set up here, and rows 3 and 5, which only a
//! race reaches, are tested in `killhookd::latch`. Runs are observed
//! (`--observed`), as `Env::start` says.
#![cfg(unix)]

mod common;

use killhook_proto::NameState;
use killhookd::client;
use killhookd::latch::{self, Latch};
use killhookd::paths::Paths;
use killhookd::sign::{self, Identity};
use killhookd::util::{now_ms, rfc3339};
use killhookd::warden;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);
const WRITES_PAUSE: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";

struct Env {
    root: PathBuf,
    /// Runs and commands started in the background.
    started: RefCell<Vec<Child>>,
    /// Supervisors this test stopped with SIGSTOP, given SIGCONT at the end.
    stopped: RefCell<Vec<i64>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-lr-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: RefCell::new(Vec::new()),
            stopped: RefCell::new(Vec::new()),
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
            .env("KH_LOG", self.work().join("log"))
            .env("KH_OUT", self.work().join("out"))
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

    /// `vf killhook <args>` in the background, stopped between its two
    /// writes, its latch and its record in the log, until `pause` goes.
    fn paused(&self, args: &[&str], pause: &Path) -> Child {
        let child = self
            .vf()
            .arg("killhook")
            .args(args)
            .env(WRITES_PAUSE, pause)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        wait_until("the command to stop between its two writes", || {
            pause.exists().then_some(())
        });
        child
    }

    /// `vf killhook <args>` in the background, its output kept.
    fn background(&self, args: &[&str]) -> Child {
        self.vf()
            .arg("killhook")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// Starts a fake agent in the background and returns its run's name.
    /// Observed, not contained: what D-281 changes is the writers of the
    /// latch files, which are the same either way, and an observed run
    /// can be set up where a contained one cannot.
    fn start(&self, label: &str, options: &[&str], script: &str, args: &[&str]) -> String {
        let child = self
            .vf()
            .args([
                "killhook",
                "run",
                "--observed",
                "--name",
                label,
                "--workspace",
            ])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_LOG", "--env", "KH_OUT"])
            .args(options)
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
        wait_until(&format!("run {label} to start"), || {
            let run = self.status()["runs"]
                .as_array()?
                .iter()
                .find(|run| run["name"].as_str().is_some_and(|n| n.starts_with(&marker)))?
                .clone();
            let started = run["pids"].as_array().is_some_and(|p| !p.is_empty());
            started.then(|| run["name"].as_str().unwrap().to_string())
        })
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

    fn status(&self) -> Value {
        let output = self.killhook(&["status", "--json"]);
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    fn run_state(&self, name: &str) -> Option<String> {
        self.status()["runs"]
            .as_array()?
            .iter()
            .find(|run| run["name"] == name)
            .and_then(|run| run["state"].as_str())
            .map(str::to_string)
    }

    fn supervisor(&self, name: &str) -> i64 {
        client::list_runs(&self.paths())
            .unwrap()
            .into_iter()
            .find(|run| run.name == name)
            .and_then(|run| run.record["supervisor_pid"].as_i64())
            .expect("the run records its supervisor")
    }

    /// Stops the run's supervisor with SIGSTOP, so that it answers nothing.
    fn stop_supervisor(&self, name: &str) {
        let pid = self.supervisor(name);
        signal("-STOP", pid);
        self.stopped.borrow_mut().push(pid);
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

    /// Where in the log the first entry that fits is, counted in entries.
    fn position(&self, fits: impl Fn(&Value) -> bool) -> Option<usize> {
        self.audit().iter().position(fits)
    }

    fn order_at(&self, id: &str) -> Option<usize> {
        self.position(|e| e["type"] == "order" && e["id"] == id)
    }

    fn orders_with(&self, id: &str) -> usize {
        self.entries("order")
            .iter()
            .filter(|o| o["id"] == id)
            .count()
    }

    /// The latch on exactly `name`.
    fn latch(&self, name: &str) -> Option<Latch> {
        latch::covering(&self.paths(), name)
            .unwrap()
            .into_iter()
            .find(|l| l.name == name)
    }

    fn warden(&self) -> Identity {
        warden::load_or_create(&self.paths()).unwrap()
    }

    /// Makes sure the audit log exists, so that its mode can be set.
    fn warm(&self) {
        let warm = self.killhook(&["hold", &format!("anl://{OWNER}/warm"), "--reason", "warm"]);
        assert!(warm.status.success(), "{}", text(&warm));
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

    /// `vf killhook <level> <name>` with the audit log unwritable: it exits
    /// 1 and leaves its latch, carrying an order the log does not hold.
    /// Returns that order's id.
    fn unlogged(&self, level: &str, name: &str) -> String {
        self.log_mode(0o400);
        let out = self.killhook(&[level, name, "--reason", "the log refused it"]);
        self.log_mode(0o600);
        assert_eq!(out.status.code(), Some(1), "{}", text(&out));
        let id = self.latch(name).expect("the latch stays").order;
        assert_eq!(self.orders_with(&id), 0, "the log took {id}");
        id
    }

    /// `vf killhook <level> <name>` lost between its two writes: stopped
    /// there by D-257's switch, then killed. It leaves its latch, carrying
    /// an order the log does not hold, and sent the order to no run. Used
    /// for a kill, which the log no longer stops (D-283). Returns the
    /// order's id.
    fn lost(&self, level: &str, name: &str) -> String {
        let pause = self.root.join(format!("paused-{level}"));
        let mut child = self.paused(
            &[level, name, "--reason", "lost between its writes"],
            &pause,
        );
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_file(&pause);
        let id = self.latch(name).expect("the latch stays").order;
        assert_eq!(self.orders_with(&id), 0, "the log took {id}");
        id
    }

    /// A latch on `name` carrying an order nothing vouches for: unsigned,
    /// and issued by an operator, not a rule. `repair` refuses it.
    fn unvouched(&self, name: &str, id: &str) {
        let now = now_ms();
        let record = json!({
            "type": "order", "v": "0.1", "id": id, "target": name, "level": "hold",
            "reason": "test", "issued_by": { "type": "operator", "id": "k-nobody" },
            "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000),
            "epoch": now, "require": "confirmed",
        });
        latch::set_carrying(
            &self.paths(),
            &Latch {
                name: name.to_string(),
                state: NameState::Held,
                order: id.to_string(),
                reason: "test".to_string(),
                at: rfc3339(now),
            },
            &latch::Carried::Record(record),
        )
        .unwrap();
    }

    fn repaired(&self, order: &str, name: &str) -> bool {
        self.entries("order_repaired")
            .iter()
            .any(|e| e["order"] == order && e["latch"] == name)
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
        self.started.borrow_mut().push(child);
        let address = wait_until("the check address", || {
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
        let token = json!({
            "type": "call", "v": "0.1", "id": id, "name": name,
            "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU", "class": "pending",
            "expires_at": rfc3339(now_ms() + 60_000),
        });
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state().join("audit.jsonl"))
            .unwrap();
        let entry = json!({
            "type": "call_released", "call_id": id, "name": name, "class": "pending",
            "digest": token["digest"], "at": rfc3339(now_ms()),
        });
        writeln!(log, "{entry}").unwrap();
        self.warden().sign(&token)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::set_permissions(
            self.state().join("audit.jsonl"),
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        );
        for pid in self.stopped.borrow_mut().drain(..) {
            let _ = Command::new("kill")
                .args(["-CONT", &pid.to_string()])
                .status();
        }
        let _ = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "test cleanup",
        ]);
        for mut child in self.started.borrow_mut().drain(..) {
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

struct Service {
    address: String,
}

impl Service {
    /// Sends a check; returns the verdict's payload, verified under the
    /// Warden's key.
    fn check(&self, env: &Env, token: &str) -> Value {
        let body = json!({ "type": "check", "v": "0.1", "call": token, "step": 1 }).to_string();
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

/// A stand-in for a model provider: every call is answered 200.
fn stub_provider() -> String {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let _ = answer_stub(stream);
            });
        }
    });
    format!("anthropic=http://127.0.0.1:{port}")
}

fn answer_stub(stream: TcpStream) -> std::io::Result<()> {
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let reply = r#"{"id":"msg_1","content":"ok","usage":{"input_tokens":100,"output_tokens":50}}"#;
    write!(
        writer,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    )
}

/// A stand-in for a model provider that keeps every call it is sent until
/// `answer`, then answers 200 with no usage.
struct HeldProvider {
    port: u16,
    seen: Arc<Mutex<usize>>,
    go: Arc<(Mutex<bool>, Condvar)>,
}

impl HeldProvider {
    fn start() -> HeldProvider {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(0));
        let go = Arc::new((Mutex::new(false), Condvar::new()));
        let (count, gate) = (Arc::clone(&seen), Arc::clone(&go));
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (count, gate) = (Arc::clone(&count), Arc::clone(&gate));
                thread::spawn(move || {
                    let _ = answer_held(stream, &count, &gate);
                });
            }
        });
        HeldProvider { port, seen, go }
    }

    fn upstream(&self) -> String {
        format!("anthropic=http://127.0.0.1:{}", self.port)
    }

    /// How many calls have reached it.
    fn seen(&self) -> usize {
        *self.seen.lock().unwrap()
    }

    /// Lets every call it keeps, and every later one, be answered.
    fn answer(&self) {
        let (answered, wake) = &*self.go;
        *answered.lock().unwrap() = true;
        wake.notify_all();
    }
}

fn answer_held(
    stream: TcpStream,
    seen: &Mutex<usize>,
    go: &(Mutex<bool>, Condvar),
) -> std::io::Result<()> {
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    *seen.lock().unwrap() += 1;
    let (answered, wake) = go;
    let mut answered = answered.lock().unwrap();
    while !*answered {
        answered = wake.wait(answered).unwrap();
    }
    drop(answered);
    let reply = r#"{"id":"msg_1","content":"ok"}"#;
    write!(
        writer,
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
        reply.len()
    )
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
        sleep(Duration::from_millis(25));
    }
}

/// Whether `pid` is a process that has not ended: there, and not a zombie.
fn alive(pid: i32) -> bool {
    killhookd::procs::snapshot()
        .iter()
        .any(|proc| proc.pid == pid && proc.is_live())
}

fn signal(which: &str, pid: i64) {
    let sent = Command::new("kill")
        .args([which, &pid.to_string()])
        .status()
        .unwrap();
    assert!(sent.success(), "kill {which} {pid}");
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The payload of a compact JWS, unchecked.
fn jws_payload(jws: &str) -> Value {
    let payload = jws.split('.').nth(1).expect("a compact JWS");
    serde_json::from_slice(&sign::b64url_decode(payload).unwrap()).unwrap()
}

/// The order the latch on exactly `name` carries, which must be signed.
fn carried_signed(env: &Env, name: &str) -> Value {
    match latch::carried(&env.paths(), name) {
        Some(latch::Carried::Signed(jws)) => jws_payload(&jws),
        other => panic!("the latch on {name} does not carry a signed order: {other:?}"),
    }
}

/// The halt order `vf` logged on `target`.
fn halt_order(env: &Env, target: &str) -> Value {
    wait_until("the halt order in the log", || {
        env.entries("order")
            .into_iter()
            .rev()
            .find(|o| o["level"] == "halt" && o["target"] == target)
    })
}

// ---- Row 1: `vf killhook hold` and `kill` ----

/// LR1 (W20, first part): a kill does not replace a hold's latch the log
/// never took without logging the hold first.
#[test]
fn lr1_a_kill_logs_a_hold_the_log_never_took_before_it_replaces_its_latch() {
    let env = Env::new("lr1");
    env.warm();
    let name = format!("anl://{OWNER}/lr1");
    let hold = env.unlogged("hold", &name);
    let killed = env.killhook(&["kill", &name, "--reason", "after"]);
    assert_eq!(killed.status.code(), Some(0), "{}", text(&killed));
    let kill = env.latch(&name).unwrap().order;
    assert_ne!(kill, hold);
    let hold_at = env
        .order_at(&hold)
        .expect("the hold's order was never logged: its latch was replaced");
    assert!(hold_at < env.order_at(&kill).unwrap());
    assert!(
        env.repaired(&hold, &name),
        "{:?}",
        env.entries("order_repaired")
    );
}

/// LR2 (D-281 c): a latch whose carried order fails `repair`'s checks is
/// replaced, its order is not logged as an order, and an entry names the
/// latch, its state and its order id, before the new order.
#[test]
fn lr2_a_kill_over_a_latch_whose_order_fails_the_checks_names_that_latch_in_the_log() {
    let env = Env::new("lr2");
    let name = format!("anl://{OWNER}/lr2");
    env.unvouched(&name, "o-lr2-unvouched");
    let killed = env.killhook(&["kill", &name, "--reason", "after"]);
    assert_eq!(killed.status.code(), Some(0), "{}", text(&killed));
    assert!(
        text(&killed).contains("o-lr2-unvouched"),
        "{}",
        text(&killed)
    );
    let kill = env.latch(&name).unwrap().order;
    assert_eq!(env.orders_with("o-lr2-unvouched"), 0);
    let named_at = env
        .position(|e| {
            e["type"] == "latch_replaced"
                && e["latch"] == name.as_str()
                && e["latch_state"] == "held"
                && e["order"] == "o-lr2-unvouched"
                && e["replaced_by"] == kill.as_str()
        })
        .unwrap_or_else(|| panic!("no latch_replaced entry: {:?}", env.audit()));
    assert!(named_at < env.order_at(&kill).unwrap());
}

/// LR3 (D-283, which amends D-258 for a kill, and D-281 a): with the log
/// unwritable, a kill over a hold the log never took is delivered all the
/// same. The run's processes end; the latch reads killed, by the kill; the
/// hold's latch is set aside, so that `repair` later writes the hold and
/// then the kill; `vf` exits 9, "applied, log incomplete", naming both
/// orders; and a check of a call released before the kill gets abort,
/// reason 20.
#[test]
fn lr3_a_kill_is_delivered_when_the_log_will_take_neither_the_hold_it_replaces_nor_the_kill() {
    let env = Env::new("lr3");
    let service = env.check_service();
    let name = env.start("lr3", &[], "finish_soon.sh", &["300"]);
    let pids = env.pids(&name);
    assert!(!pids.is_empty());
    let token = env.release("c-lr3", &name);
    let hold = env.unlogged("hold", &name);
    env.log_mode(0o400);
    let killed = env.killhook(&["kill", &name, "--reason", "after"]);
    env.log_mode(0o600);
    assert_eq!(killed.status.code(), Some(9), "{}", text(&killed));
    let latched = env.latch(&name).unwrap();
    assert_eq!(latched.state, NameState::Killed, "{latched:?}");
    let kill = latched.order;
    assert_ne!(kill, hold);
    assert!(
        text(&killed).contains(&hold) && text(&killed).contains(&kill),
        "{}",
        text(&killed)
    );
    wait_until("the run's processes to end", || {
        pids.iter().all(|pid| !alive(*pid)).then_some(())
    });
    let verdict = service.check(&env, &token);
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(20)),
        "{verdict}"
    );
    assert_eq!((env.orders_with(&hold), env.orders_with(&kill)), (0, 0));
    let repaired = env.killhook(&["repair", &name]);
    assert_eq!(repaired.status.code(), Some(0), "{}", text(&repaired));
    let hold_at = env
        .order_at(&hold)
        .expect("repair did not write the hold from its set-aside latch");
    let kill_at = env.order_at(&kill).expect("repair did not write the kill");
    assert!(hold_at < kill_at, "the kill was written before the hold");
    assert_eq!((env.orders_with(&hold), env.orders_with(&kill)), (1, 1));
}

// ---- Row 2: the other route, when the target is a child ----

/// LR4: a kill of a child whose run's supervisor does not answer latches
/// the whole run severed. A hold of the run the log never took is logged
/// first.
#[test]
fn lr4_the_other_route_for_a_child_logs_the_runs_unlogged_hold_before_it_latches_the_run() {
    let env = Env::new("lr4");
    let name = env.start("lr4", &[], "ignore_stop.sh", &[]);
    let hold = env.unlogged("hold", &name);
    env.stop_supervisor(&name);
    let child = format!("{name}/c1");
    let killed = env.killhook(&["kill", &child, "--reason", "the child"]);
    assert!(
        matches!(killed.status.code(), Some(5 | 6)),
        "{}",
        text(&killed)
    );
    let run_latch = env.latch(&name).unwrap();
    assert_eq!(run_latch.state, NameState::Severed, "{run_latch:?}");
    assert_ne!(run_latch.order, hold);
    assert_eq!(env.orders_with(&hold), 1, "the run's hold was never logged");
    assert!(
        env.repaired(&hold, &name),
        "{:?}",
        env.entries("order_repaired")
    );
}

// ---- Row 4: a halt's other route ----

/// LR5 (D-281 d): a halt whose supervisor does not answer ends the run by
/// the other route, and the run's `severed` latch carries the signed halt,
/// so that `repair` can act on it.
#[test]
fn lr5_a_halts_other_route_latches_the_run_carrying_the_halt() {
    let env = Env::new("lr5");
    let name = env.start("lr5", &[], "ignore_stop.sh", &[]);
    env.stop_supervisor(&name);
    let halted = env.killhook(&["halt", &name, "--reason", "test", "--deadline", "30s"]);
    assert!(
        matches!(halted.status.code(), Some(5 | 6)),
        "{}",
        text(&halted)
    );
    let order = halt_order(&env, &name);
    let latched = env.latch(&name).unwrap();
    assert_eq!(latched.state, NameState::Severed);
    assert_eq!(latched.order, order["id"].as_str().unwrap());
    let carried = carried_signed(&env, &name);
    assert_eq!(carried["id"], order["id"], "{carried}");
    assert_eq!(carried["level"], "halt", "{carried}");
}

/// LR6: a halt still waiting takes the other route after its deadline, over
/// a kill of the run the log never took. The kill is logged first.
///
/// It accepts one of two latches on the run's name at the end, each
/// `severed`: by the halt's order, which the halt's other route writes; or,
/// under systemd only (D-60), by a `supervisor-lost` order, which the
/// service's stop command writes once that route has ended the run's
/// processes, and which can come after the halt's latch. D-281 lets it
/// replace that latch, whose order the log holds. After either the test
/// asserts the same things: the halt's order is in the log, the kill was
/// logged from its latch, and a check of a call released before the halt
/// gets abort, reason 20. That the halt's other route carries the signed
/// halt is LR5's.
#[test]
fn lr6_a_halts_other_route_logs_an_unlogged_kill_before_it_latches_the_run() {
    let env = Env::new("lr6");
    let service = env.check_service();
    let name = env.start("lr6", &[], "ignore_stop.sh", &[]);
    let token = env.release("c-lr6", &name);
    let mut halt = env.background(&["halt", &name, "--reason", "test", "--deadline", "3s"]);
    let order = halt_order(&env, &name);
    let id = order["id"].as_str().unwrap().to_string();
    wait_until("the run to be halting", || {
        (env.run_state(&name).as_deref() == Some("halting")).then_some(())
    });
    env.stop_supervisor(&name);
    let kill = env.lost("kill", &name);
    // At its deadline, plus five seconds and the reply timeout, `vf`
    // gives up on the stopped supervisor and takes the other route.
    wait_for("the halt to end", Duration::from_secs(40), || {
        halt.try_wait().ok().flatten().map(|_| ())
    });
    let output = halt.wait_with_output().unwrap();
    assert!(
        matches!(output.status.code(), Some(5 | 6)),
        "{}",
        text(&output)
    );
    // The stop command latches first and logs its order after (D-258), so
    // its latch is waited for until its order is in the log.
    let systemd = std::env::var("KILLHOOK_SYSTEMD").as_deref() == Ok("1");
    let by_stop_command = |latched: &Latch| {
        systemd
            && env.entries("order").iter().any(|o| {
                o["id"] == latched.order.as_str() && o["issued_by"]["id"] == "supervisor-lost"
            })
    };
    let accepted = wait_for("one of the two latches", Duration::from_secs(5), || {
        env.latch(&name).filter(|latched| {
            latched.state == NameState::Severed && (latched.order == id || by_stop_command(latched))
        })
    });
    assert_eq!(accepted.state, NameState::Severed);
    assert_eq!(
        env.orders_with(&id),
        1,
        "the halt's order is not in the log"
    );
    assert_eq!(env.orders_with(&kill), 1, "the kill was never logged");
    assert!(
        env.repaired(&kill, &name),
        "{:?}",
        env.entries("order_repaired")
    );
    let verdict = service.check(&env, &token);
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(20)),
        "{verdict}"
    );
}

// ---- Row 6: the anchor failing a run closed ----

/// LR7 (W20, second part): a hold stopped between its two writes, then the
/// supervisor lost: the anchor logs the hold before it latches the run
/// severed by its own order. The agent ends on SIGTERM: under systemd
/// (D-60) the stop command, which latches the run, runs only once the
/// service's processes are gone, and one that ignores SIGTERM keeps it
/// waiting for the user manager's stop timeout, 90 seconds.
#[test]
fn lr7_the_anchor_logs_a_hold_it_finds_unlogged_before_it_latches() {
    let env = Env::new("lr7");
    let name = env.start("lr7", &[], "finish_soon.sh", &["300"]);
    let pause = env.root.join("paused");
    let mut hold = env.paused(&["hold", &name, "--reason", "paused"], &pause);
    let hold_id = env.latch(&name).unwrap().order;
    signal("-KILL", env.supervisor(&name));
    let lost = wait_until("the anchor's order", || {
        env.entries("order")
            .into_iter()
            .find(|o| o["issued_by"]["id"] == "supervisor-lost" && o["target"] == name.as_str())
    });
    // `vf` lost between its two writes: it never logs the hold itself.
    let _ = hold.kill();
    let _ = hold.wait();
    let hold_at = env
        .order_at(&hold_id)
        .expect("the hold's order was never logged: the anchor replaced its latch");
    assert!(hold_at < env.order_at(lost["id"].as_str().unwrap()).unwrap());
    assert!(
        env.repaired(&hold_id, &name),
        "{:?}",
        env.entries("order_repaired")
    );
    assert_eq!(env.orders_with(&hold_id), 1);
}

// ---- Row 7: a halt's end, with the halt on a prefix above the run ----

/// LR8: a halt on a prefix above the run, a kill of the run's own name the
/// log never took, then the halt's escalation at its deadline: the kill is
/// logged before the halt's latch replaces it, and that latch carries the
/// signed halt (D-281 d).
#[test]
fn lr8_a_halts_end_logs_an_unlogged_kill_of_the_run_and_latches_carrying_the_halt() {
    let env = Env::new("lr8");
    let name = env.start("lr8", &[], "ignore_stop.sh", &[]);
    let prefix = format!("anl://{OWNER}/lr8");
    let mut halt = env.background(&["halt", &prefix, "--reason", "test", "--deadline", "4s"]);
    let order = halt_order(&env, &prefix);
    let id = order["id"].as_str().unwrap().to_string();
    wait_until("the run to be halting", || {
        (env.run_state(&name).as_deref() == Some("halting")).then_some(())
    });
    let kill = env.lost("kill", &name);
    let ended = wait_for("the halt's final report", Duration::from_secs(20), || {
        env.position(|e| {
            e["type"] == "report" && e["order"] == id.as_str() && e["result"] == "killed"
        })
    });
    let _ = halt.wait();
    let kill_at = env.order_at(&kill).expect("the kill was never logged");
    assert!(kill_at < ended);
    assert!(
        env.repaired(&kill, &name),
        "{:?}",
        env.entries("order_repaired")
    );
    let latched = env.latch(&name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Killed, id.as_str())
    );
    assert_eq!(carried_signed(&env, &name)["id"], id.as_str());
}

// ---- Row 8: a breaker's hold ----

/// LR9 (the owner's test for row 8): a kill stopped between `vf`'s two
/// writes; the loop breaker trips; `vf` is killed. The latch still reads
/// killed, by the kill, and a check of a call released before gets abort,
/// reason 20.
///
/// The breaker trips on a model call already in flight when `vf` wrote the
/// kill's latch, whose answer carries no usage under a token budget
/// (D-143). A route a real run takes: the gate refuses every call once the
/// latch is there (D-237), but reads the latches only before a call goes.
#[test]
fn lr9_a_breaker_does_not_write_held_over_a_kill_between_vfs_two_writes() {
    let env = Env::new("lr9");
    let service = env.check_service();
    let provider = HeldProvider::start();
    let trigger = env.work().join("go");
    let name = env.start(
        "lr9",
        &["--upstream", &provider.upstream(), "--budget", "1000tok"],
        "calls_when.sh",
        &[trigger.to_str().unwrap(), "1"],
    );
    let token = env.release("c-lr9", &name);
    fs::write(&trigger, b"go").unwrap();
    wait_until("the call to reach the provider", || {
        (provider.seen() == 1).then_some(())
    });
    let pause = env.root.join("paused");
    let mut kill = env.paused(&["kill", &name, "--reason", "paused"], &pause);
    let kill_id = env.latch(&name).unwrap().order;
    provider.answer();
    wait_until("the breaker to hold the run", || {
        (env.run_state(&name).as_deref() == Some("held")).then_some(())
    });
    let _ = kill.kill();
    let _ = kill.wait();
    let latched = env.latch(&name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Killed, kill_id.as_str()),
        "the breaker wrote over the kill"
    );
    let verdict = service.check(&env, &token);
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(20)),
        "{verdict}"
    );
}

// ---- A reset's removal ----

/// LR10 (the owner's test for the reset): a reset does not remove a hold's
/// latch the log never took without logging the hold first.
#[test]
fn lr10_a_reset_logs_a_hold_the_log_never_took_before_it_removes_its_latch() {
    let env = Env::new("lr10");
    env.warm();
    let name = format!("anl://{OWNER}/lr10");
    let hold = env.unlogged("hold", &name);
    let reset = env.killhook(&["reset", &name, "--reason", "carry on"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    assert!(env.latch(&name).is_none());
    assert_eq!(
        env.orders_with(&hold),
        1,
        "the hold's order was never logged: the reset removed its latch"
    );
    assert!(
        env.repaired(&hold, &name),
        "{:?}",
        env.entries("order_repaired")
    );
}

/// LR11 (D-281 c): a reset removes a latch whose carried order fails the
/// checks only after an entry names the latch, its state, its order id and
/// the reset.
#[test]
fn lr11_a_reset_names_a_latch_whose_order_fails_the_checks_before_it_removes_it() {
    let env = Env::new("lr11");
    let name = format!("anl://{OWNER}/lr11");
    env.unvouched(&name, "o-lr11-unvouched");
    let reset = env.killhook(&["reset", &name, "--reason", "carry on"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    assert!(env.latch(&name).is_none());
    assert_eq!(env.orders_with("o-lr11-unvouched"), 0);
    let reset_id = env
        .entries("reset")
        .last()
        .map(|r| r["id"].clone())
        .unwrap();
    assert!(
        env.entries("latch_removed").iter().any(|e| {
            e["latch"] == name.as_str()
                && e["latch_state"] == "held"
                && e["order"] == "o-lr11-unvouched"
                && e["reset"] == reset_id
        }),
        "{:?}",
        env.audit()
    );
}

// ---- D-283: a kill is never stopped by the log ----

/// LR13 (D-283): the anchor fails a run closed over a hold the log never
/// took, with the log taking nothing. The hold's latch is set aside, the
/// run is latched severed by the anchor's own order, not left with the
/// hold's latch, and its processes end. `repair` then writes the hold, then
/// the anchor's order.
#[test]
fn lr13_the_anchor_latches_severed_over_a_hold_the_log_will_not_take() {
    let env = Env::new("lr13");
    let name = env.start("lr13", &[], "finish_soon.sh", &["300"]);
    let pids = env.pids(&name);
    assert!(!pids.is_empty());
    let hold = env.unlogged("hold", &name);
    env.log_mode(0o400);
    signal("-KILL", env.supervisor(&name));
    wait_until("the run's processes to end", || {
        pids.iter().all(|pid| !alive(*pid)).then_some(())
    });
    let latched = wait_until("the run to be latched severed", || {
        env.latch(&name).filter(|l| l.state == NameState::Severed)
    });
    env.log_mode(0o600);
    assert_ne!(latched.order, hold, "{latched:?}");
    let repaired = env.killhook(&["repair", &name]);
    assert_eq!(repaired.status.code(), Some(0), "{}", text(&repaired));
    let hold_at = env
        .order_at(&hold)
        .expect("repair did not write the hold from its set-aside latch");
    let lost_at = env
        .order_at(&latched.order)
        .expect("repair did not write the anchor's order");
    assert!(
        hold_at < lost_at,
        "the anchor's order was written before the hold"
    );
    assert_eq!(
        env.entries("order")
            .iter()
            .find(|o| o["id"] == latched.order.as_str())
            .map(|o| o["issued_by"]["id"].clone()),
        Some(json!("supervisor-lost"))
    );
}

/// LR14 (D-283): a kill whose latch cannot be written is delivered all the
/// same. The latch file's place is taken by a directory, as a stand-in for
/// a latches directory that will not take a file. The run's processes end,
/// the kill's order is in the log, and `vf` exits 10, "applied, not
/// latched", saying so.
#[test]
fn lr14_a_kill_whose_latch_cannot_be_written_is_delivered() {
    let env = Env::new("lr14");
    let name = env.start("lr14", &[], "finish_soon.sh", &["300"]);
    let pids = env.pids(&name);
    assert!(!pids.is_empty());
    let stem = name.trim_start_matches("anl://").replace('/', "+");
    let blocker = env.state().join("latches").join(format!("{stem}.json"));
    fs::create_dir_all(blocker.join("in-the-way")).unwrap();
    let killed = env.killhook(&["kill", &name, "--reason", "unlatchable"]);
    let _ = fs::remove_dir_all(&blocker);
    assert_eq!(killed.status.code(), Some(10), "{}", text(&killed));
    assert!(text(&killed).contains("not latched"), "{}", text(&killed));
    wait_until("the run's processes to end", || {
        pids.iter().all(|pid| !alive(*pid)).then_some(())
    });
    assert!(
        env.entries("order")
            .iter()
            .any(|o| o["level"] == "kill" && o["target"] == name.as_str()),
        "{:?}",
        env.entries("order")
    );
}

// ---- D-284: the lock on a name, held by a stopped process ----

/// A process this test started, holding the lock on a name's latch, stopped
/// with SIGSTOP: a writer stopped while it held the lock. Killed when
/// dropped.
struct LockHolder(Child);

impl Drop for LockHolder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Env {
    fn stopped_lock_holder(&self, name: &str) -> LockHolder {
        let stem = name.trim_start_matches("anl://").replace('/', "+");
        let path = self.state().join("latches").join(format!("{stem}.lock"));
        let mut child = Command::new("perl")
            .args([
                "-e",
                r#"use Fcntl qw(:flock); open(my $f, ">>", $ARGV[0]) or die "$!"; flock($f, LOCK_EX) or die "$!"; $| = 1; print "locked\n"; sleep 300"#,
            ])
            .arg(&path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "locked");
        let holder = LockHolder(child);
        signal("-STOP", holder.0.id() as i64);
        holder
    }
}

/// LR15 (D-284): while a stopped process holds the lock on a run's name, a
/// hold writes no latch, exits 1 and sends nothing.
#[test]
fn lr15_a_hold_writes_and_sends_nothing_while_a_stopped_process_holds_the_lock() {
    let env = Env::new("lr15");
    let name = env.start("lr15", &[], "finish_soon.sh", &["300"]);
    let _holder = env.stopped_lock_holder(&name);
    let began = Instant::now();
    let held = env.killhook(&["hold", &name, "--reason", "locked"]);
    assert_eq!(held.status.code(), Some(1), "{}", text(&held));
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "{:?}",
        began.elapsed()
    );
    assert!(env.latch(&name).is_none(), "{:?}", env.latch(&name));
    assert!(
        !env.entries("order")
            .iter()
            .any(|o| o["level"] == "hold" && o["target"] == name.as_str()),
        "{:?}",
        env.entries("order")
    );
    assert_eq!(env.run_state(&name).as_deref(), Some("running"));
}

/// LR16 (D-284): while a stopped process holds the lock on a run's name, a
/// kill lands within the supervisor's kill window plus the two seconds it
/// waits for the lock. Its latch reads killed, and an entry
/// `latch_unlocked` says it was written without the lock.
#[test]
fn lr16_a_kill_lands_while_a_stopped_process_holds_the_lock_and_says_so() {
    let env = Env::new("lr16");
    let name = env.start("lr16", &[], "finish_soon.sh", &["300"]);
    let pids = env.pids(&name);
    assert!(!pids.is_empty());
    let _holder = env.stopped_lock_holder(&name);
    let began = Instant::now();
    let killed = env.killhook(&["kill", &name, "--reason", "locked"]);
    assert_eq!(killed.status.code(), Some(0), "{}", text(&killed));
    wait_until("the run's processes to end", || {
        pids.iter().all(|pid| !alive(*pid)).then_some(())
    });
    assert!(
        began.elapsed() < Duration::from_secs(7),
        "the kill took {:?}",
        began.elapsed()
    );
    let latched = env.latch(&name).unwrap();
    assert_eq!(latched.state, NameState::Killed, "{latched:?}");
    assert!(
        env.entries("latch_unlocked")
            .iter()
            .any(|e| e["latch"] == name.as_str() && e["order"] == latched.order.as_str()),
        "{:?}",
        env.audit()
    );
}

/// LR17 (D-284 with D-281 b): a kill stopped between `vf`'s two writes, a
/// stopped process holding the lock on the run's name, then the loop
/// breaker trips: the breaker holds the run, and the latch still reads
/// killed, by the kill. The breaker trips as in LR9.
#[test]
fn lr17_a_breakers_trip_leaves_a_killed_latch_while_a_stopped_process_holds_the_lock() {
    let env = Env::new("lr17");
    let _service = env.check_service();
    let provider = HeldProvider::start();
    let trigger = env.work().join("go");
    let name = env.start(
        "lr17",
        &["--upstream", &provider.upstream(), "--budget", "1000tok"],
        "calls_when.sh",
        &[trigger.to_str().unwrap(), "1"],
    );
    fs::write(&trigger, b"go").unwrap();
    wait_until("the call to reach the provider", || {
        (provider.seen() == 1).then_some(())
    });
    let pause = env.root.join("paused");
    let mut kill = env.paused(&["kill", &name, "--reason", "paused"], &pause);
    let kill_id = env.latch(&name).unwrap().order;
    let _holder = env.stopped_lock_holder(&name);
    provider.answer();
    wait_until("the breaker to hold the run", || {
        (env.run_state(&name).as_deref() == Some("held")).then_some(())
    });
    let _ = kill.kill();
    let _ = kill.wait();
    let latched = env.latch(&name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Killed, kill_id.as_str()),
        "the breaker wrote over the kill"
    );
}

/// LR18 (the owner's decision of 29 December, item 1): the trigger LR9 and
/// LR17 used before D-237 was built. A kill stopped between `vf`'s two
/// writes; the agent then makes two model calls under a budget of one call.
/// Each gets 403 and a `call_refused` entry, reason `latched`, naming the
/// kill. Neither is counted, so the budget breaker does not trip: the run
/// is not held, no rule's order is logged, and the latch still reads
/// killed, by the kill.
#[test]
fn lr18_model_calls_under_a_kill_between_vfs_two_writes_are_refused_latched_and_trip_no_breaker() {
    let env = Env::new("lr18");
    let upstream = stub_provider();
    let trigger = env.work().join("go");
    let name = env.start(
        "lr18",
        &["--upstream", &upstream, "--budget", "1calls"],
        "calls_when.sh",
        &[trigger.to_str().unwrap(), "2"],
    );
    let pause = env.root.join("paused");
    let mut kill = env.paused(&["kill", &name, "--reason", "paused"], &pause);
    let kill_id = env.latch(&name).unwrap().order;
    fs::write(&trigger, b"go").unwrap();
    let log = env.work().join("log");
    let codes = wait_until("the agent's two calls", || {
        let text = fs::read_to_string(&log).ok()?;
        let lines: Vec<String> = text.lines().map(str::to_string).collect();
        lines.iter().any(|line| line == "done").then(|| {
            lines
                .into_iter()
                .filter(|line| line != "done")
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(codes, ["403", "403"], "the agent's calls");
    let refused = env.entries("call_refused");
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert!(
        refused.iter().all(|e| e["reason"] == "latched"
            && e["order"] == kill_id.as_str()
            && e["status"] == 403),
        "{refused:?}"
    );
    sleep(Duration::from_millis(500));
    assert_eq!(
        env.run_state(&name).as_deref(),
        Some("running"),
        "the breaker tripped"
    );
    assert!(
        !env.entries("order")
            .iter()
            .any(|o| o["issued_by"]["type"] == "rule"),
        "{:?}",
        env.entries("order")
    );
    let latched = env.latch(&name).unwrap();
    assert_eq!(
        (latched.state, latched.order.as_str()),
        (NameState::Killed, kill_id.as_str()),
    );
    let _ = kill.kill();
    let _ = kill.wait();
}
