//! Item X2, the `throttle` level (`docs/THROTTLE.md`; draft 00 Sections 4.1,
//! 6.3 and Table 12). Written before the throttle is built, and failing
//! until it is.
//!
//! Where the draft is silent these tests check the note's decisions, and say
//! which: accepted by the owner on 20 December 2026, provisional until draft
//! 01, the rate set in advance with `run --throttle-rate` (D-180), "slowed"
//! as a delay at the gate (D-181), a waiting call refused by a hold (D-182)
//! and the report (D-185); changed by the owner, a throttle that ends at a
//! reset, the run's end or a higher level, not at its order's `expires_at`
//! (D-183); still proposed, a throttle on a run starting beneath its target
//! (D-188) and the calls that may wait at the gate (D-189). They change if
//! the owner decides otherwise.
//!
//! The upstream is a stub in the test on loopback. The agent writes the
//! proxy's address, and the test sends the calls through the run's gate
//! itself, so that it can time them. Contained runs, so Linux only.
#![cfg(target_os = "linux")]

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
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);

/// One request the stub received, and when.
#[derive(Debug, Clone)]
struct Seen {
    path: String,
    headers: Vec<(String, String)>,
    at: Instant,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// A stand-in for a provider and a receiving system: records each request
/// and answers 200 at once.
struct Stub {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

const STUB_BODY: &str =
    r#"{"id":"msg_1","content":"ok","usage":{"input_tokens":10,"output_tokens":5}}"#;

impl Stub {
    /// On a free port below the ephemeral range, which a checked run
    /// requires of a receiving system (D-222).
    fn start() -> Stub {
        let listener = common::listener_below_ephemeral_range();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let record = Arc::clone(&record);
                thread::spawn(move || {
                    let _ = Stub::answer(stream, &record);
                });
            }
        });
        Stub { port, seen }
    }

    fn answer(stream: TcpStream, record: &Mutex<Vec<Seen>>) -> std::io::Result<()> {
        let at = Instant::now();
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let path = first.split(' ').nth(1).unwrap_or("").to_string();
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        let length: usize = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        record.lock().unwrap().push(Seen { path, headers, at });
        write!(
            writer,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{STUB_BODY}",
            STUB_BODY.len()
        )?;
        writer.flush()
    }

    /// `--upstream` for this stub on `route`.
    fn route(&self, route: &str) -> String {
        format!("{route}=http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// A run started by a test: its name and its proxy's port.
struct Run {
    name: String,
    port: u16,
}

/// An isolated state directory and workspace for one test.
struct Env {
    root: PathBuf,
    /// The credential the checked route's held key is, a random string.
    receiver_key: String,
    /// Runs started in the background, collected when the test ends.
    started: RefCell<Vec<Child>>,
    /// Check services, stopped when the test ends.
    services: RefCell<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("vf-x2-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        Env {
            root,
            receiver_key: format!("recv-{nanos:x}-{:x}", std::process::id()),
            started: RefCell::new(Vec::new()),
            services: RefCell::new(Vec::new()),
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
            .env("RECEIVER_KEY", &self.receiver_key)
            // A proxy configured for the test machine must not sit between
            // the supervisor and the stub.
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

    /// `vf killhook throttle <target>`, as the note proposes it (D-188).
    fn throttle(&self, target: &str) -> Output {
        self.killhook(&["throttle", target, "--reason", "x2 test"])
    }

    /// Starts `proxy_url.sh` contained, with `options`, and waits for the
    /// address of its proxy. If the run does not start, fails with what
    /// `vf` said.
    fn start(&self, label: &str, options: &[&str]) -> Run {
        let out = self.work().join(format!("{label}.out"));
        let said = self.root.join(format!("{label}.err"));
        let child = self
            .vf()
            .env("KH_OUT", &out)
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_OUT"])
            .args(options)
            .arg("--")
            .arg("sh")
            .arg(agents_dir().join("proxy_url.sh"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&said).unwrap())
            .spawn()
            .unwrap();
        self.started.borrow_mut().push(child);
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let text = fs::read_to_string(&out).unwrap_or_default();
            let mut lines = text.lines();
            if let (Some(url), Some(name)) = (lines.next(), lines.next()) {
                let port = url
                    .rsplit(':')
                    .next()
                    .and_then(|port| port.parse().ok())
                    .unwrap_or_else(|| panic!("no proxy address in {text:?}"));
                return Run {
                    name: name.to_string(),
                    port,
                };
            }
            assert!(
                Instant::now() < deadline,
                "run {label} did not start; vf said: {}",
                fs::read_to_string(&said).unwrap_or_default().trim()
            );
            sleep(Duration::from_millis(20));
        }
    }

    fn run_status(&self, name: &str) -> Option<Value> {
        let output = self.killhook(&["status", "--json"]);
        let status: Value = serde_json::from_slice(&output.stdout).ok()?;
        status["runs"]
            .as_array()?
            .iter()
            .find(|run| run["name"] == name)
            .cloned()
    }

    fn wait_for_state(&self, name: &str, state: &str) -> Value {
        wait_until(&format!("{name} to be {state}"), || {
            self.run_status(name).filter(|run| run["state"] == state)
        })
    }

    /// `count` model calls through the run's gate, one after another, each
    /// with its own body so that the loop breaker does not trip.
    fn model_calls(&self, run: &Run, tag: &str, count: usize) -> Vec<(u16, Duration)> {
        (1..=count)
            .map(|i| model_call(run.port, &format!("{tag} {i}")))
            .collect()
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

    /// The throttle order `vf` logged, once it is in the log.
    fn throttle_order(&self) -> Value {
        wait_until("the throttle order in the log", || {
            self.entries("order")
                .into_iter()
                .find(|order| order["level"] == "throttle")
        })
    }

    /// Appends entries to the audit log, as the gate and the issuers of
    /// orders write them.
    fn log(&self, entries: &[Value]) {
        fs::create_dir_all(self.state()).unwrap();
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state().join("audit.jsonl"))
            .unwrap();
        for entry in entries {
            writeln!(log, "{entry}").unwrap();
        }
    }

    fn warden(&self) -> Identity {
        warden::load_or_create(&self.paths()).unwrap()
    }

    /// A call token as the gate makes it, and its release record in the log.
    fn release(&self, id: &str, name: &str) -> String {
        let token = json!({
            "type": "call", "v": "0.1", "id": id, "name": name,
            "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU", "class": "pending",
            "expires_at": rfc3339(now_ms() + 30_000),
        });
        self.log(&[json!({
            "type": "call_released", "call_id": id, "name": name, "class": "pending",
            "digest": token["digest"], "at": rfc3339(now_ms()),
        })]);
        self.warden().sign(&token)
    }

    /// Starts `vf killhook check-service` on a free port below the
    /// ephemeral range, which a checked run requires (D-222); another if
    /// that one was taken.
    fn check_service(&self) -> Service {
        let file = self.state().join("warden/check-address");
        let _ = fs::remove_file(&file);
        let mut started = None;
        for _ in 0..5 {
            let port = common::free_port_below_ephemeral_range();
            let mut child = self
                .vf()
                .args(["killhook", "check-service", "--listen"])
                .arg(format!("127.0.0.1:{port}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let address = wait_until("the check address", || {
                if let Some(text) = fs::read_to_string(&file)
                    .ok()
                    .filter(|text| !text.is_empty())
                {
                    return Some(Some(text));
                }
                child.try_wait().ok().flatten().map(|_| None)
            });
            self.services.borrow_mut().push(child);
            if address.is_some() {
                started = address;
                break;
            }
        }
        let address = started.expect("the check service did not start");
        Service {
            host: address
                .trim()
                .trim_start_matches("http://")
                .trim_end_matches('/')
                .to_string(),
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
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
        for mut service in self.services.borrow_mut().drain(..) {
            let _ = service.kill();
            let _ = service.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A running check service.
struct Service {
    host: String,
}

impl Service {
    /// Sends a check; returns the verdict's payload, verified under the
    /// Warden's key.
    fn check(&self, env: &Env, token: &str, step: u64) -> Value {
        let body = json!({ "type": "check", "v": "0.1", "call": token, "step": step }).to_string();
        let mut stream = TcpStream::connect(&self.host).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "POST / HTTP/1.1\r\nhost: {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            self.host,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let verdict = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b).trim();
        warden::verify(&env.warden().public_b64(), verdict)
            .unwrap_or_else(|e| panic!("no verdict signed by the Warden ({e}): {answer}"))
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
        sleep(Duration::from_millis(20));
    }
}

fn text(output: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
}

/// Sends one `POST` through the proxy on `port`; returns the status and how
/// long the answer took. Waits up to 30 s, longer than any throttle here.
fn call(port: u16, path: &str, body: &str) -> (u16, Duration) {
    let (status, took, _) = call_with_head(port, path, body);
    (status, took)
}

/// As `call`, and also returns the answer's head, lower-cased.
fn call_with_head(port: u16, path: &str, body: &str) -> (u16, Duration, String) {
    let began = Instant::now();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nhost: 127.0.0.1\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let took = began.elapsed();
    let answer = String::from_utf8_lossy(&answer);
    let status = answer
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let head = answer
        .split_once("\r\n\r\n")
        .map_or("", |(head, _)| head)
        .to_ascii_lowercase();
    (status, took, head)
}

fn model_call(port: u16, note: &str) -> (u16, Duration) {
    let body = json!({ "model": "big-1", "messages": note }).to_string();
    call(port, "/anthropic/v1/messages", &body)
}

/// The whole seconds in a `retry-after` header, if there is one.
fn retry_after(head: &str) -> Option<u64> {
    head.lines()
        .find_map(|line| line.strip_prefix("retry-after:"))
        .and_then(|value| value.trim().parse().ok())
}

fn total(calls: &[(u16, Duration)]) -> Duration {
    calls.iter().map(|(_, took)| *took).sum()
}

fn statuses(calls: &[(u16, Duration)]) -> Vec<u16> {
    calls.iter().map(|(status, _)| *status).collect()
}

/// A throttle order as `vf` would log it (D-185: `require` is `applied`),
/// valid against the schema.
fn throttle_record(id: &str, target: &str) -> Value {
    let now = now_ms();
    json!({
        "type": "order", "v": "0.1", "id": id, "target": target, "level": "throttle",
        "reason": "test", "issued_by": { "type": "operator", "id": "k-0123456789abcdef" },
        "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000), "epoch": now,
        "require": "applied",
    })
}

/// Table 12: under throttle, new calls at the gate are slowed. The same
/// calls are timed with no order and under a throttle at 120 a minute,
/// one call each 500 ms (the rate: D-180, proposal; a delay, not a
/// refusal: D-181, proposal).
#[test]
fn x2a_a_call_under_throttle_is_slowed_against_the_same_call_with_no_order() {
    let env = Env::new("slowed");
    let stub = Stub::start();
    let run = env.start(
        "slowed",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "120",
        ],
    );
    let before = env.model_calls(&run, "before", 4);
    assert_eq!(statuses(&before), [200; 4]);

    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));
    env.wait_for_state(&run.name, "throttled");
    let first = stub.seen().len();
    let after = env.model_calls(&run, "after", 4);
    // Slowed, not refused: every call is answered by the stub.
    assert_eq!(statuses(&after), [200; 4]);
    assert!(
        total(&after) >= total(&before) + Duration::from_millis(1400),
        "four calls took {:?} with no order and {:?} under the throttle",
        total(&before),
        total(&after)
    );
    // The delay is at the gate: the throttled calls reached the stub apart.
    let arrivals: Vec<Instant> = stub.seen()[first..].iter().map(|s| s.at).collect();
    assert_eq!(arrivals.len(), 4);
    for pair in arrivals.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= Duration::from_millis(450),
            "{arrivals:?}"
        );
    }
}

/// Table 12: under throttle, calls already released get go. A call on a
/// checked route is released, then the run is throttled, then the call is
/// checked for the first time (D-184).
#[test]
fn x2b_a_call_released_before_a_throttle_and_checked_after_it_gets_go() {
    let env = Env::new("released");
    let service = env.check_service();
    let stub = Stub::start();
    let run = env.start(
        "released",
        &[
            "--upstream",
            &stub.route("recv"),
            "--key-env",
            "RECEIVER_KEY@recv",
            "--check",
            "recv=pending",
            "--throttle-rate",
            "120",
        ],
    );
    let (status, _) = call(run.port, "/recv/append", "write this line");
    assert_eq!(status, 200);
    let seen = stub.seen();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].path, "/append");
    let token = seen[0]
        .header("killhook-call-token")
        .expect("the gate released the call with a token")
        .to_string();

    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));
    env.wait_for_state(&run.name, "throttled");
    // The release is in the log before the throttle.
    let log = env.audit();
    let released = log
        .iter()
        .position(|e| e["type"] == "call_released")
        .expect("the release record");
    let ordered = log
        .iter()
        .position(|e| e["type"] == "order" && e["level"] == "throttle")
        .expect("the throttle order");
    assert!(released < ordered, "{log:?}");

    let verdict = service.check(&env, &token, 1);
    assert_eq!(verdict["verdict"], 0, "{verdict}");
    assert!(verdict.get("reason").is_none(), "{verdict}");
}

/// §6.3: the highest level applies, and a lower one must not loosen it. A
/// held run is throttled: the throttle is taken, and the run stays held and
/// its new calls refused. The hold replaces the throttle at once, so after a
/// reset the run is running (D-183, changed by the owner; D-186, proposal).
#[test]
fn x2c_a_throttle_does_not_let_a_held_runs_calls_pass() {
    let env = Env::new("held");
    let stub = Stub::start();
    let run = env.start(
        "held",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "120",
        ],
    );
    let held = env.killhook(&["hold", &run.name, "--reason", "x2 test"]);
    assert_eq!(held.status.code(), Some(0), "{}", text(&held));
    env.wait_for_state(&run.name, "held");

    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));
    let order = env.throttle_order();
    let report = wait_until("the throttle's report", || {
        env.entries("report")
            .into_iter()
            .find(|report| report["order"] == order["id"])
    });
    assert_eq!(report["result"], "held", "{report}");
    assert_eq!(env.run_status(&run.name).unwrap()["state"], "held");

    let (status, _) = model_call(run.port, "while held");
    assert_eq!(status, 403);
    assert!(stub.seen().is_empty(), "{:?}", stub.seen());

    let reset = env.killhook(&["reset", &run.name, "--reason", "x2 test"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    env.wait_for_state(&run.name, "running");
}

/// A call waiting at the gate has not passed it, so a hold refuses it at
/// once (D-182). At 6 a minute the second call waits about 10 s.
#[test]
fn x2d_a_call_waiting_at_the_gate_is_refused_when_a_hold_arrives() {
    let env = Env::new("waiting");
    let stub = Stub::start();
    let run = env.start(
        "waiting",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "6",
        ],
    );
    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));
    env.wait_for_state(&run.name, "throttled");
    let (status, _) = model_call(run.port, "first");
    assert_eq!(status, 200);

    let port = run.port;
    let waiting = thread::spawn(move || model_call(port, "second"));
    sleep(Duration::from_millis(500));
    assert_eq!(stub.seen().len(), 1, "the second call is waiting");
    let held_at = Instant::now();
    let held = env.killhook(&["hold", &run.name, "--reason", "x2 test"]);
    assert_eq!(held.status.code(), Some(0), "{}", text(&held));
    let (status, _) = waiting.join().unwrap();
    let answered = held_at.elapsed();
    assert_eq!(status, 403);
    assert!(
        answered < Duration::from_secs(3),
        "answered {answered:?} after the hold"
    );
    assert_eq!(stub.seen().len(), 1, "{:?}", stub.seen());
}

/// A throttle is reported at stage `applied`, since the draft gives no
/// observation that confirms it, and is not latched (D-185, D-183). The records are checked against the schema when the test
/// ends.
#[test]
fn x2e_a_throttle_is_reported_applied_and_not_latched() {
    let env = Env::new("report");
    let stub = Stub::start();
    let run = env.start(
        "report",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "120",
        ],
    );
    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));

    let order = env.throttle_order();
    assert_eq!(order["require"], "applied", "{order}");
    assert!(order.get("deadline").is_none(), "{order}");
    let report = wait_until("the throttle's report", || {
        env.entries("report")
            .into_iter()
            .find(|report| report["order"] == order["id"])
    });
    assert_eq!(report["name"], run.name.as_str());
    assert_eq!(report["result"], "throttled", "{report}");
    let items = report["items"].as_array().unwrap();
    assert!(!items.is_empty(), "{report}");
    for item in items {
        assert_eq!(item["item"], "grant", "{item}");
        assert_eq!(item["stage"], "applied", "{item}");
    }
    assert_eq!(report["residual"], json!([]), "{report}");
    assert!(report.get("time_to_halt_ms").is_none(), "{report}");
    assert!(report.get("calls").is_none(), "{report}");
    let problems = common::problems(&report);
    assert!(problems.is_empty(), "{report}: {problems:?}");

    assert!(latch::list(&env.paths()).unwrap().is_empty());
    let status: Value =
        serde_json::from_slice(&env.killhook(&["status", "--json"]).stdout).unwrap();
    assert_eq!(status["latches"], json!([]), "{status}");
    env.wait_for_state(&run.name, "throttled");
}

/// A throttle does not end at its order's `expires_at`, which is the time
/// after which the order is not to be applied (Table 3). It lasts past it,
/// and ends at a reset (D-183, changed by the owner). The order is signed
/// with the operator's key and sent to the run's supervisor, as `vf` sends
/// one, with an `expires_at` 2 s after issue, since `vf` gives every order 5
/// minutes.
#[test]
fn x2f_a_throttle_lasts_past_its_orders_expires_at_and_ends_at_a_reset() {
    let env = Env::new("expiry");
    let stub = Stub::start();
    let run = env.start(
        "expiry",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "60",
        ],
    );
    let (identity, _) = sign::load_or_create_identity(&env.paths()).unwrap();
    let issued = now_ms();
    let mut order = throttle_record("o-x2short", &run.name);
    order["issued_by"]["id"] = json!(identity.kid);
    order["expires_at"] = json!(rfc3339(issued + 2_000));
    let supervisor = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|r| r.name == run.name)
        .expect("the run's supervisor");
    let reply = client::request(
        &supervisor,
        &json!({ "op": "order", "jws": identity.sign(&order) }),
        TIMEOUT,
    )
    .unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    env.wait_for_state(&run.name, "throttled");

    // Past the order's expires_at, still throttled: at 60 a minute the
    // second of two calls waits about 1 s.
    let past = issued + 3_000;
    sleep(Duration::from_millis(past.saturating_sub(now_ms())));
    assert_eq!(env.run_status(&run.name).unwrap()["state"], "throttled");
    let calls = env.model_calls(&run, "past expiry", 2);
    assert_eq!(statuses(&calls), [200; 2]);
    assert!(total(&calls) >= Duration::from_millis(900), "{calls:?}");

    let reset = env.killhook(&["reset", &run.name, "--reason", "x2 test"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    env.wait_for_state(&run.name, "running");
    // At 60 a minute three calls would take at least 2 s.
    let calls = env.model_calls(&run, "after reset", 3);
    assert_eq!(statuses(&calls), [200; 3]);
    assert!(total(&calls) < Duration::from_millis(900), "{calls:?}");
}

/// No default rate: a run started without `--throttle-rate` refuses a
/// throttle, and `vf` says so (D-180, proposal).
#[test]
fn x2g_a_run_without_a_throttle_rate_refuses_a_throttle() {
    let env = Env::new("norate");
    let stub = Stub::start();
    let run = env.start("norate", &["--upstream", &stub.route("anthropic")]);
    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(7), "{}", text(&throttled));
    assert!(
        String::from_utf8_lossy(&throttled.stderr).contains("--throttle-rate"),
        "{}",
        text(&throttled)
    );
    assert_eq!(env.run_status(&run.name).unwrap()["state"], "running");
    let calls = env.model_calls(&run, "unthrottled", 3);
    assert_eq!(statuses(&calls), [200; 3]);
    assert!(total(&calls) < Duration::from_millis(900), "{calls:?}");
}

/// An order on a name applies to every name beneath it (§4), and may be
/// applied until its `expires_at`. A throttle is not latched, so a run may
/// start beneath it, and a run that starts before the order's `expires_at`
/// starts throttled (D-183; D-188, proposal).
#[test]
fn x2h_a_new_run_beneath_a_throttled_name_starts_throttled() {
    let env = Env::new("late");
    let stub = Stub::start();
    let target = format!("anl://{OWNER}/late");
    let throttled = env.throttle(&target);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));

    let run = env.start(
        "late",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "120",
        ],
    );
    assert!(run.name.starts_with(&format!("{target}/")), "{}", run.name);
    env.wait_for_state(&run.name, "throttled");
    let calls = env.model_calls(&run, "late", 3);
    assert_eq!(statuses(&calls), [200; 3]);
    assert!(total(&calls) >= Duration::from_millis(900), "{calls:?}");
}

/// The check service never reads a throttle as a hold or a kill: a throttle
/// order in the log over a released call's name gives go, and with a hold
/// latch as well, wait (D-184). It passes before the throttle is built, as a
/// guard: the check service already reads only kill orders from the log.
#[test]
fn x2i_the_check_service_never_reads_a_throttle_as_a_hold_or_kill() {
    let env = Env::new("guard");
    let service = env.check_service();
    let name = "anl://tester/agent/r-1";
    let token = env.release("c-throttled", name);
    env.log(&[throttle_record("o-throttle", "anl://tester/agent")]);
    let verdict = service.check(&env, &token, 1);
    assert_eq!(verdict["verdict"], 0, "{verdict}");

    latch::set(
        &env.paths(),
        &Latch {
            name: name.to_string(),
            state: NameState::Held,
            order: "o-hold".to_string(),
            reason: "test".to_string(),
            at: rfc3339(now_ms()),
        },
    )
    .unwrap();
    let held = env.release("c-held", name);
    let verdict = service.check(&env, &held, 1);
    assert_eq!(verdict["verdict"], 1, "{verdict}");
}

/// A hold replaces a throttle: after the hold is reset, the run is running
/// and its calls are not slowed (D-183, changed by the owner; D-186).
#[test]
fn x2j_a_hold_replaces_a_throttle() {
    let env = Env::new("replaced");
    let stub = Stub::start();
    let run = env.start(
        "replaced",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "60",
        ],
    );
    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));
    env.wait_for_state(&run.name, "throttled");
    let held = env.killhook(&["hold", &run.name, "--reason", "x2 test"]);
    assert_eq!(held.status.code(), Some(0), "{}", text(&held));
    env.wait_for_state(&run.name, "held");

    let reset = env.killhook(&["reset", &run.name, "--reason", "x2 test"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    env.wait_for_state(&run.name, "running");
    let calls = env.model_calls(&run, "after the hold", 3);
    assert_eq!(statuses(&calls), [200; 3]);
    assert!(total(&calls) < Duration::from_millis(900), "{calls:?}");
}

/// Sends one call that passes, then `waiting` calls that wait, then one
/// more, which must be refused at once with 429 and a `retry-after`; the
/// waiting calls are then refused by a hold. Returns nothing: it asserts.
fn beyond_the_queue(env: &Env, stub: &Stub, run: &Run, waiting: usize) {
    let throttled = env.throttle(&run.name);
    assert_eq!(throttled.status.code(), Some(0), "{}", text(&throttled));
    env.wait_for_state(&run.name, "throttled");
    let (status, _) = model_call(run.port, "passes");
    assert_eq!(status, 200);

    let mut waiters = Vec::new();
    for i in 0..waiting {
        let port = run.port;
        waiters.push(thread::spawn(move || {
            model_call(port, &format!("waits {i}"))
        }));
        sleep(Duration::from_millis(300));
    }
    assert_eq!(stub.seen().len(), 1, "the other calls are waiting");

    let body = json!({ "model": "big-1", "messages": "one too many" }).to_string();
    let (status, took, head) = call_with_head(run.port, "/anthropic/v1/messages", &body);
    assert_eq!(status, 429, "{head}");
    assert!(took < Duration::from_secs(2), "answered after {took:?}");
    assert!(
        retry_after(&head).is_some_and(|seconds| seconds >= 1),
        "{head}"
    );
    assert_eq!(stub.seen().len(), 1, "{:?}", stub.seen());
    // The run is not held by it.
    assert_eq!(env.run_status(&run.name).unwrap()["state"], "throttled");

    let held = env.killhook(&["hold", &run.name, "--reason", "x2 test"]);
    assert_eq!(held.status.code(), Some(0), "{}", text(&held));
    for waiter in waiters {
        let (status, _) = waiter.join().unwrap();
        assert_eq!(status, 403);
    }
    assert_eq!(stub.seen().len(), 1, "{:?}", stub.seen());
}

/// The most calls that may wait at the gate: by default the rate rounded up,
/// here 2 at 2 a minute (one call each 30 s). The next is refused at once
/// with 429 and `retry-after`, is never forwarded, and does not hold the run
/// (D-189, proposal).
#[test]
fn x2k_calls_beyond_the_default_queue_are_refused_with_429() {
    let env = Env::new("queue");
    let stub = Stub::start();
    let run = env.start(
        "queue",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "2",
        ],
    );
    beyond_the_queue(&env, &stub, &run, 2);
}

/// The same with `--throttle-queue 1` at 6 a minute (D-189, proposal).
#[test]
fn x2l_throttle_queue_sets_the_most_calls_that_may_wait() {
    let env = Env::new("queue1");
    let stub = Stub::start();
    let run = env.start(
        "queue1",
        &[
            "--upstream",
            &stub.route("anthropic"),
            "--throttle-rate",
            "6",
            "--throttle-queue",
            "1",
        ],
    );
    beyond_the_queue(&env, &stub, &run, 1);
}
