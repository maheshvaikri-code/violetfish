//! The `halt` level (item X1, `docs/HALT.md`, D-170 to D-179): draft 00
//! Sections 6.2 and 6.3, Table 4, Section 7.4 and Table 12.
//!
//! Fake agents in tests/agents, a stub provider inside the test, and the
//! check service on loopback. No real provider or credential.
#![cfg(unix)]

mod common;

use killhook_proto::NameState;
use killhookd::client;
use killhookd::latch::{self, Latch};
use killhookd::paths::Paths;
use killhookd::sign::{self, Identity};
use killhookd::util::{now_ms, parse_rfc3339, rfc3339};
use killhookd::warden;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);

struct Env {
    root: PathBuf,
    /// Runs and halts started in the background.
    started: RefCell<Vec<Child>>,
    /// Check services started by the test.
    services: RefCell<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-halt-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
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
            .env("KH_LOG", self.work().join("log"))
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

    /// The `run` command for a contained fake agent.
    fn run_command(&self, label: &str, options: &[&str], script: &str, args: &[&str]) -> Command {
        let mut command = self.vf();
        command
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_LOG"])
            .args(options)
            .args(["--", "sh"])
            .arg(agents_dir().join(script))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Starts a fake agent in the background and returns its run's name.
    fn start(&self, label: &str, options: &[&str], script: &str, args: &[&str]) -> String {
        let child = self
            .run_command(label, options, script, args)
            .spawn()
            .unwrap();
        self.started.borrow_mut().push(child);
        wait_until(&format!("run {label} to start"), || {
            let run = self.run(label)?;
            let started = run["pids"].as_array().is_some_and(|p| !p.is_empty());
            started.then(|| run["name"].as_str().unwrap().to_string())
        })
    }

    fn status(&self) -> Value {
        let output = self.killhook(&["status", "--json"]);
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    /// The live status of the run labelled `label`.
    fn run(&self, label: &str) -> Option<Value> {
        let marker = format!("anl://{OWNER}/{label}/");
        self.status()["runs"]
            .as_array()?
            .iter()
            .find(|run| run["name"].as_str().is_some_and(|n| n.starts_with(&marker)))
            .cloned()
    }

    fn wait_for_state(&self, label: &str, state: &str) -> Value {
        wait_until(&format!("{label} to be {state}"), || {
            self.run(label).filter(|run| run["state"] == state)
        })
    }

    fn wait_gone(&self, label: &str) {
        wait_until(&format!("{label} to end"), || {
            self.run(label).is_none().then_some(())
        });
    }

    /// `vf killhook halt`, in the background: it waits for the halt to end.
    fn halt_in_background(&self, target: &str, deadline: &str) -> Child {
        let child = self
            .vf()
            .args(["killhook", "halt", target, "--reason", "test halt"])
            .args(["--deadline", deadline])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
    }

    /// Sends a raw request to the supervisor of the run labelled `label`.
    fn send(&self, label: &str, request: &Value) -> Value {
        let name = self.run(label).unwrap()["name"]
            .as_str()
            .unwrap()
            .to_string();
        let runs = client::list_runs(&self.paths()).unwrap();
        let run = runs.iter().find(|run| run.name == name).unwrap();
        client::request(run, request, TIMEOUT).unwrap()
    }

    fn identity(&self) -> Identity {
        sign::load_or_create_identity(&self.paths()).unwrap().0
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

    /// The halt order `vf` issued on `target`, as it logged it.
    fn halt_order(&self, target: &str) -> Value {
        wait_until("the halt order in the log", || {
            self.entries("order")
                .into_iter()
                .rev()
                .find(|o| o["level"] == "halt" && o["target"] == target)
        })
    }

    fn reports_for(&self, order: &Value) -> Vec<Value> {
        self.entries("report")
            .into_iter()
            .filter(|r| r["order"] == *order)
            .collect()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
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
        let address = wait_until("the check address", || {
            fs::read_to_string(&file)
                .ok()
                .filter(|text| !text.is_empty())
        });
        Service {
            address: address.trim().to_string(),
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
            "expires_at": rfc3339(now_ms() + 60_000),
        });
        self.append(&[json!({
            "type": "call_released", "call_id": id, "name": name, "class": "pending",
            "digest": token["digest"], "at": rfc3339(now_ms()),
        })]);
        self.warden().sign(&token)
    }

    fn append(&self, entries: &[Value]) {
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

    fn latch(&self, name: &str, state: NameState, order: &str) {
        latch::set(
            &self.paths(),
            &Latch {
                name: name.to_string(),
                state,
                order: order.to_string(),
                reason: "test".to_string(),
                at: rfc3339(now_ms()),
            },
        )
        .unwrap();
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
        let verdict = warden::verify(&env.warden().public_b64(), jws.trim())
            .unwrap_or_else(|e| panic!("no verdict ({e}): {answer}"));
        let problems = common::problems_as("verdict", &verdict);
        assert!(problems.is_empty(), "{verdict}: {problems:?}");
        verdict
    }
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
        sleep(Duration::from_millis(25));
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A halt order as an issuer builds it, unsigned.
fn halt_record(id: &str, target: &str, kid: &str, issued_ms: u64, deadline: Value) -> Value {
    let mut order = json!({
        "type": "order", "v": "0.1", "id": id, "target": target, "level": "halt",
        "reason": "test", "issued_by": { "type": "operator", "id": kid },
        "issued_at": rfc3339(issued_ms), "expires_at": rfc3339(issued_ms + 300_000),
        "epoch": issued_ms, "require": "confirmed",
    });
    if !deadline.is_null() {
        order["deadline"] = deadline;
    }
    order
}

fn hold_record(id: &str, target: &str, kid: &str) -> Value {
    let now = now_ms();
    json!({
        "type": "order", "v": "0.1", "id": id, "target": target, "level": "hold",
        "reason": "test", "issued_by": { "type": "operator", "id": kid },
        "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000),
        "epoch": now, "require": "confirmed",
    })
}

fn deadline_ms(order: &Value) -> u64 {
    parse_rfc3339(order["deadline"].as_str().unwrap()).unwrap()
}

/// What every halt report must say, and the final one in particular.
fn assert_final_report(env: &Env, order: &Value, result: &str) -> Value {
    let reports = env.reports_for(&order["id"]);
    assert!(!reports.is_empty(), "no report for the halt");
    for report in &reports {
        let problems = common::problems(report);
        assert!(problems.is_empty(), "{report}: {problems:?}");
    }
    let last = reports.last().unwrap().clone();
    assert_eq!(last["result"], result, "{last}");
    if result == "killed" {
        let issued = parse_rfc3339(order["issued_at"].as_str().unwrap()).unwrap();
        let time = last["time_to_halt_ms"]
            .as_u64()
            .unwrap_or_else(|| panic!("no time_to_halt_ms: {last}"));
        assert!(time <= now_ms() - issued, "{last}");
        assert!(last["residual"].as_array().unwrap().is_empty(), "{last}");
    }
    last
}

// ---- H1: the owner's pair, and the third check ----

/// One released call, checked before a halt of its run (go), after the halt
/// is accepted and before its deadline (go), and after the deadline (abort,
/// reason 20). The halt escalates to a kill at the deadline (6.3).
#[test]
fn h1_the_same_released_call_goes_before_and_during_a_halt_and_aborts_after_its_deadline() {
    let env = Env::new("pair");
    let service = env.check_service();
    let name = env.start("pair", &[], "ignore_stop.sh", &[]);
    let token = env.release("c-pair", &name);

    // Before the halt is accepted.
    let before = service.check(&env, &token, 1);
    assert_eq!(verdict_of(&before), go(), "{before}");

    let halt = env.halt_in_background(&name, "4s");
    env.wait_for_state("pair", "halting");
    let order = env.halt_order(&name);
    let accepted = env.entries("halt_accepted");
    assert!(
        accepted.iter().any(|a| a["order"] == order["id"]),
        "the supervisor logged no acceptance: {accepted:?}"
    );

    // After it is accepted, before its deadline: the same call, go.
    let during = service.check(&env, &token, 1);
    assert!(
        now_ms() < deadline_ms(&order),
        "checked too late to show it"
    );
    assert_eq!(verdict_of(&during), go(), "{during}");

    // The halt ends at its deadline: escalated to a kill.
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(now_ms() >= deadline_ms(&order));
    let escalated = env.entries("halt_escalated");
    assert!(
        escalated
            .iter()
            .any(|e| e["order"] == order["id"] && e["name"] == name.as_str()),
        "{escalated:?}"
    );

    // After the deadline: abort, reason 20.
    let after = service.check(&env, &token, 1);
    assert_eq!(verdict_of(&after), abort_20(), "{after}");

    let reports = env.reports_for(&order["id"]);
    assert_eq!(reports[0]["result"], "halting", "{reports:?}");
    assert!(reports[0].get("time_to_halt_ms").is_none(), "{reports:?}");
    let last = assert_final_report(&env, &order, "killed");
    let issued = parse_rfc3339(order["issued_at"].as_str().unwrap()).unwrap();
    assert!(
        last["time_to_halt_ms"].as_u64().unwrap() >= deadline_ms(&order) - issued,
        "{last}"
    );
    let calls = last["calls"].as_array().expect("calls in the report");
    assert!(calls.iter().any(|c| c["call_id"] == "c-pair"), "{last}");
    env.wait_gone("pair");
}

// ---- H2: the check service's rules, from latches and the log ----

fn logged_halt(id: &str, target: &str, deadline: u64) -> Value {
    let issued = deadline.min(now_ms()) - 1_000;
    let mut order = halt_record(
        id,
        target,
        "k-0123456789abcdef",
        issued,
        json!(rfc3339(deadline)),
    );
    // Valid for as long as the test needs it.
    order["expires_at"] = json!(rfc3339(now_ms() + 300_000));
    order
}

#[test]
fn h2_check_service_verdicts_under_a_halt() {
    let env = Env::new("rules");
    let service = env.check_service();
    let later = now_ms() + 60_000;
    let past = now_ms() - 1;

    // A halting latch before its deadline: go.
    let a = env.release("c-a", "anl://tester/a/r-1");
    env.append(&[logged_halt("o-ha", "anl://tester/a", later)]);
    env.latch("anl://tester/a", NameState::Halting, "o-ha");
    assert_eq!(verdict_of(&service.check(&env, &a, 1)), go());

    // A halting latch after its deadline: abort, 20, though nobody escalated.
    let b = env.release("c-b", "anl://tester/b/r-1");
    env.append(&[logged_halt("o-hb", "anl://tester/b", past)]);
    env.latch("anl://tester/b", NameState::Halting, "o-hb");
    assert_eq!(verdict_of(&service.check(&env, &b, 1)), abort_20());

    // The name latched killed by a halt that completed: go until its deadline.
    let c = env.release("c-c", "anl://tester/c/r-1");
    env.append(&[logged_halt("o-hc", "anl://tester/c", later)]);
    env.latch("anl://tester/c/r-1", NameState::Killed, "o-hc");
    assert_eq!(verdict_of(&service.check(&env, &c, 1)), go());

    // No latch (reset): a call released before a halt is aborted after its
    // deadline; one released after it is not.
    let d = env.release("c-d", "anl://tester/d/r-1");
    let soon = now_ms() + 1_500;
    env.append(&[logged_halt("o-hd", "anl://tester/d", soon)]);
    let e = env.release("c-e", "anl://tester/d/r-1");
    assert_eq!(verdict_of(&service.check(&env, &d, 1)), go());
    while now_ms() <= soon {
        sleep(Duration::from_millis(50));
    }
    assert_eq!(verdict_of(&service.check(&env, &d, 1)), abort_20());
    assert_eq!(verdict_of(&service.check(&env, &e, 1)), go());

    // A hold and a halt both covering: wait, the stricter (D-178).
    let f = env.release("c-f", "anl://tester/f/r-1");
    env.append(&[logged_halt("o-hf", "anl://tester/f", later)]);
    env.latch("anl://tester/f", NameState::Halting, "o-hf");
    env.latch("anl://tester/f/r-1", NameState::Held, "o-held");
    assert_eq!(
        verdict_of(&service.check(&env, &f, 1)),
        (json!(1), Value::Null)
    );

    // A halting latch whose order is not in the log: abort, 20.
    let g = env.release("c-g", "anl://tester/g/r-1");
    env.latch("anl://tester/g", NameState::Halting, "o-nowhere");
    assert_eq!(verdict_of(&service.check(&env, &g, 1)), abort_20());

    // A halt known only from the supervisor's acceptance entry.
    let h = env.release("c-h", "anl://tester/h/r-1");
    env.append(&[json!({ "type": "halt_accepted", "order": "o-hh",
                         "target": "anl://tester/h", "name": "anl://tester/h/r-1",
                         "deadline": rfc3339(past), "at": rfc3339(now_ms()) })]);
    assert_eq!(verdict_of(&service.check(&env, &h, 1)), abort_20());

    // An escalation is read as a kill (D-86), also with no halt order known.
    let i = env.release("c-i", "anl://tester/i/r-1");
    env.append(&[json!({ "type": "halt_escalated", "order": "o-hi",
                         "name": "anl://tester/i/r-1", "deadline": rfc3339(later),
                         "at": rfc3339(now_ms()) })]);
    assert_eq!(verdict_of(&service.check(&env, &i, 1)), abort_20());
}

// ---- H3: a halt that completes ----

#[test]
fn h3_a_halt_whose_agent_ends_by_itself_completes_and_is_not_escalated() {
    let env = Env::new("complete");
    let name = env.start("complete", &[], "finish_soon.sh", &["3"]);
    let halt = env.halt_in_background(&name, "30s");
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(text(&output).contains("halting"), "{}", text(&output));
    let order = env.halt_order(&name);
    let last = assert_final_report(&env, &order, "killed");
    let issued = parse_rfc3339(order["issued_at"].as_str().unwrap()).unwrap();
    assert!(
        last["time_to_halt_ms"].as_u64().unwrap() < deadline_ms(&order) - issued,
        "{last}"
    );
    assert!(
        !env.entries("halt_escalated")
            .iter()
            .any(|e| e["order"] == order["id"]),
        "a completed halt was escalated"
    );
    assert!(now_ms() < deadline_ms(&order), "it waited for the deadline");
    let latched = latch::blocking(&env.paths(), &name).unwrap().unwrap();
    assert_eq!(latched.state, NameState::Killed);
    assert_eq!(latched.order, order["id"].as_str().unwrap());
}

// ---- H4: what a halting name looks like, and a kill during a halt ----

#[test]
fn h4_a_halting_name_shows_its_deadline_starts_nothing_and_a_kill_ends_it() {
    let env = Env::new("halting");
    let name = env.start("halting", &[], "ignore_stop.sh", &[]);
    let prefix = format!("anl://{OWNER}/halting");
    let halt = env.halt_in_background(&prefix, "30s");
    let run = env.wait_for_state("halting", "halting");
    let order = env.halt_order(&prefix);
    assert_eq!(run["halt"]["order"], order["id"], "{run}");
    assert_eq!(run["halt"]["deadline"], order["deadline"], "{run}");
    let status = env.status();
    let latches = status["latches"].as_array().unwrap();
    let latched = latches
        .iter()
        .find(|l| l["name"] == prefix.as_str())
        .unwrap_or_else(|| panic!("{status}"));
    assert_eq!(latched["state"], "halting", "{status}");
    assert_eq!(latched["deadline"], order["deadline"], "{status}");
    let human = env.killhook(&["status"]);
    assert!(text(&human).contains("halting until"), "{}", text(&human));

    // No new use begins: a new run under the name does not start.
    let refused = env
        .run_command("halting", &[], "ignore_stop.sh", &[])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3), "{}", text(&refused));

    // A kill during the halt applies at once and ends the halt.
    let kill = env.killhook(&["kill", &name, "--reason", "kill during halt"]);
    assert_eq!(kill.status.code(), Some(0), "{}", text(&kill));
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert_final_report(&env, &order, "killed");
    assert!(now_ms() < deadline_ms(&order));
    env.wait_gone("halting");
}

// ---- H5: a call in flight through the gate finishes, then escalation ----

/// A stand-in provider whose `/v1/stream` sends `EVENTS` events,
/// `EVENT_GAP` apart.
const EVENTS: usize = 8;
const EVENT_GAP: Duration = Duration::from_millis(250);

fn slow_provider() -> (u16, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(0));
    let count = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            *count.lock().unwrap() += 1;
            thread::spawn(move || {
                let mut writer = stream.try_clone().unwrap();
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let _ = write!(
                    writer,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
                );
                for n in 0..EVENTS {
                    let event = format!(
                        "data: {{\"type\":\"content_block_delta\",\"delta\":{{\"text\":\"e{n}\"}}}}\n\n"
                    );
                    let _ = write!(writer, "{:x}\r\n{event}\r\n", event.len());
                    let _ = writer.flush();
                    sleep(EVENT_GAP);
                }
                let _ = write!(writer, "0\r\n\r\n");
            });
        }
    });
    (port, seen)
}

#[test]
fn h5_a_call_in_flight_when_a_halt_is_accepted_finishes_then_the_halt_escalates() {
    let env = Env::new("inflight");
    let (port, seen) = slow_provider();
    let upstream = format!("anthropic=http://127.0.0.1:{port}");
    let name = env.start(
        "inflight",
        &["--upstream", &upstream],
        "stream_call.sh",
        &[],
    );
    let events = |log: &[String]| log.iter().filter(|l| l.contains(" data:")).count();
    wait_until("the stream to start", || {
        (events(&env.log()) >= 1).then_some(())
    });

    let halt = env.halt_in_background(&name, "8s");
    env.wait_for_state("inflight", "halting");
    let order = env.halt_order(&name);
    let at_halt = events(&env.log());
    assert!(
        at_halt < EVENTS,
        "the stream had ended before the halt was accepted: {:?}",
        env.log()
    );

    // In-flight use may finish until the deadline (Table 4): every event
    // arrives, and the stream ends as complete.
    let log = wait_until("the stream to end", || {
        let log = env.log();
        (log.last().map(String::as_str) == Some("done")).then_some(log)
    });
    assert_eq!(events(&log), EVENTS, "{log:?}");
    assert!(
        now_ms() < deadline_ms(&order),
        "the stream ended only at the deadline"
    );
    assert_eq!(*seen.lock().unwrap(), 1);

    // The agent then idles; at the deadline the halt escalates.
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(env
        .entries("halt_escalated")
        .iter()
        .any(|e| e["order"] == order["id"]));
    assert_final_report(&env, &order, "killed");
    env.wait_gone("inflight");
}

// ---- H6: the deadline, checked on receipt ----

fn assert_refused(env: &Env, reply: &Value, id: &str, says: &str) {
    assert_eq!(reply["ok"], false, "{reply}");
    let error = reply["error"].as_str().unwrap();
    assert!(error.contains(says), "{says:?} not in {error:?}");
    assert!(
        env.entries("refused").iter().any(|r| r["record"] == id),
        "the refusal of {id} is not logged"
    );
}

#[test]
fn h6_a_halt_is_refused_without_a_usable_deadline_and_leaves_its_id_unused() {
    let env = Env::new("deadline");
    env.start("deadline", &[], "ignore_stop.sh", &[]);
    let name = env.run("deadline").unwrap()["name"]
        .as_str()
        .unwrap()
        .to_string();
    let identity = env.identity();
    let now = now_ms();
    let cases = [
        ("o-nodeadline", Value::Null, "deadline"),
        ("o-notatime", json!("soon"), "RFC 3339"),
        ("o-beforeissue", json!(rfc3339(now - 60_000)), "D-172"),
        ("o-afterexpiry", json!(rfc3339(now + 600_000)), "D-172"),
    ];
    for (id, deadline, says) in cases {
        let record = halt_record(id, &name, &identity.kid, now, deadline);
        let reply = env.send(
            "deadline",
            &json!({ "op": "order", "jws": identity.sign(&record) }),
        );
        assert_refused(&env, &reply, id, says);
        assert_eq!(env.run("deadline").unwrap()["state"], "running");
    }
    // The id of a refused halt is unused.
    let record = halt_record(
        "o-nodeadline",
        &name,
        &identity.kid,
        now_ms(),
        json!(rfc3339(now_ms() + 30_000)),
    );
    let reply = env.send(
        "deadline",
        &json!({ "op": "order", "jws": identity.sign(&record) }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["reports"][0]["result"], "halting", "{reply}");
    env.wait_for_state("deadline", "halting");
}

#[test]
fn h6b_a_halt_received_after_its_deadline_is_a_kill_at_once() {
    let env = Env::new("late");
    env.start("late", &[], "ignore_stop.sh", &[]);
    let name = env.run("late").unwrap()["name"]
        .as_str()
        .unwrap()
        .to_string();
    let identity = env.identity();
    let issued = now_ms() - 2_000;
    let record = halt_record(
        "o-pastdeadline",
        &name,
        &identity.kid,
        issued,
        json!(rfc3339(issued + 1_000)),
    );
    let reply = env.send(
        "late",
        &json!({ "op": "order", "jws": identity.sign(&record) }),
    );
    assert_eq!(reply["ok"], true, "{reply}");
    let reports = reply["reports"].as_array().unwrap();
    assert_eq!(reports.len(), 1, "{reply}");
    assert_eq!(reports[0]["result"], "killed", "{reply}");
    assert!(reports[0]["time_to_halt_ms"].is_u64(), "{reply}");
    env.wait_gone("late");
}

// ---- H7: a halt with other orders ----

#[test]
fn h7a_a_halt_on_a_held_run_is_refused_naming_d178() {
    let env = Env::new("held");
    let name = env.start("held", &[], "ignore_stop.sh", &[]);
    let hold = env.killhook(&["hold", &name, "--reason", "hold first"]);
    assert_eq!(hold.status.code(), Some(0), "{}", text(&hold));
    let halt = env.killhook(&["halt", &name, "--reason", "r", "--deadline", "30s"]);
    assert_eq!(halt.status.code(), Some(3), "{}", text(&halt));
    assert!(text(&halt).contains("D-178"), "{}", text(&halt));
    let identity = env.identity();
    let record = halt_record(
        "o-haltonheld",
        &name,
        &identity.kid,
        now_ms(),
        json!(rfc3339(now_ms() + 30_000)),
    );
    let reply = env.send(
        "held",
        &json!({ "op": "order", "jws": identity.sign(&record) }),
    );
    assert_refused(&env, &reply, "o-haltonheld", "D-178");
    assert_eq!(env.run("held").unwrap()["state"], "held");
}

#[test]
fn h7b_during_a_halt_a_hold_and_a_second_halt_are_refused_and_a_reset_does_not_end_it() {
    let env = Env::new("during");
    let name = env.start("during", &[], "ignore_stop.sh", &[]);
    let halt = env.halt_in_background(&name, "5s");
    env.wait_for_state("during", "halting");
    let order = env.halt_order(&name);

    let hold = env.killhook(&["hold", &name, "--reason", "r"]);
    assert_eq!(hold.status.code(), Some(3), "{}", text(&hold));
    assert!(text(&hold).contains("D-178"), "{}", text(&hold));
    let again = env.killhook(&["halt", &name, "--reason", "r", "--deadline", "2s"]);
    assert_eq!(again.status.code(), Some(3), "{}", text(&again));
    assert!(text(&again).contains("D-179"), "{}", text(&again));

    let identity = env.identity();
    let reply = env.send(
        "during",
        &json!({ "op": "order", "jws": identity.sign(&hold_record("o-holdonhalt", &name, &identity.kid)) }),
    );
    assert_refused(&env, &reply, "o-holdonhalt", "D-178");
    let second = halt_record(
        "o-secondhalt",
        &name,
        &identity.kid,
        now_ms(),
        json!(rfc3339(now_ms() + 1_000)),
    );
    let reply = env.send(
        "during",
        &json!({ "op": "order", "jws": identity.sign(&second) }),
    );
    assert_refused(&env, &reply, "o-secondhalt", "D-179");

    // A reset leaves the halt in force (Section 9: halting is not latched).
    let reset = env.killhook(&["reset", &name, "--reason", "r"]);
    assert_eq!(reset.status.code(), Some(0), "{}", text(&reset));
    assert_eq!(env.run("during").unwrap()["state"], "halting");
    let latched = latch::blocking(&env.paths(), &name).unwrap().unwrap();
    assert_eq!(latched.state, NameState::Halting);

    // It still escalates at its deadline.
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(env
        .entries("halt_escalated")
        .iter()
        .any(|e| e["order"] == order["id"]));
    assert_final_report(&env, &order, "killed");
    env.wait_gone("during");

    // A halt after the kill is refused: it cannot loosen it (D-96).
    let after = env.killhook(&["halt", &name, "--reason", "r", "--deadline", "30s"]);
    assert_eq!(after.status.code(), Some(3), "{}", text(&after));
    assert!(text(&after).contains("already killed"), "{}", text(&after));
}

// ---- H8: a child alone ----

#[test]
fn h8_a_halt_of_a_child_alone_is_refused_and_latches_nothing() {
    let env = Env::new("child");
    let name = env.start("child", &[], "ignore_stop.sh", &[]);
    let child = format!("{name}/c-1");
    let halt = env.killhook(&["halt", &child, "--reason", "r", "--deadline", "30s"]);
    assert_eq!(halt.status.code(), Some(7), "{}", text(&halt));
    assert!(text(&halt).contains("child"), "{}", text(&halt));
    assert!(latch::list(&env.paths()).unwrap().is_empty());
    assert!(env.entries("order").is_empty(), "an order was issued");
    let identity = env.identity();
    let record = halt_record(
        "o-childhalt",
        &child,
        &identity.kid,
        now_ms(),
        json!(rfc3339(now_ms() + 30_000)),
    );
    let reply = env.send(
        "child",
        &json!({ "op": "order", "jws": identity.sign(&record) }),
    );
    assert_refused(&env, &reply, "o-childhalt", "child");
    assert_eq!(env.run("child").unwrap()["state"], "running");
}

// ---- H9: usage ----

#[test]
fn h9_halt_needs_a_deadline_and_a_reason() {
    let env = Env::new("usage");
    for args in [
        vec!["halt", "anl://tester/x", "--reason", "r"],
        vec![
            "halt",
            "anl://tester/x",
            "--reason",
            "r",
            "--deadline",
            "soon",
        ],
        vec![
            "halt",
            "anl://tester/x",
            "--reason",
            "r",
            "--deadline",
            "-5s",
        ],
        vec!["halt", "anl://tester/x", "--deadline", "5s"],
    ] {
        let output = env.killhook(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", text(&output));
    }
    assert!(latch::list(&env.paths()).unwrap().is_empty());
}

// ---- H10 to H14: a halt's ending, latch first (D-267) ----

/// The switch for tests that stops a halt's ending between its latch and
/// its final report. A contained run is given it with `--env`.
const HALT_PAUSE: &str = "KILLHOOK_TEST_PAUSE_BEFORE_HALT_REPORT";

/// Starts a fake agent as `Env::start` does, with the switch for tests that
/// stops a halt's ending between its latch and its final report (D-267).
fn start_paused(env: &Env, label: &str, pause: &Path, script: &str, args: &[&str]) -> String {
    let child = env
        .run_command(label, &["--env", HALT_PAUSE], script, args)
        .env(HALT_PAUSE, pause)
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(child);
    wait_until(&format!("run {label} to start"), || {
        let run = env.run(label)?;
        let started = run["pids"].as_array().is_some_and(|p| !p.is_empty());
        started.then(|| run["name"].as_str().unwrap().to_string())
    })
}

/// The reports for `order` that end it: `killed` or `severed`, not the
/// `halting` one a halt is accepted with.
fn final_reports(env: &Env, order: &Value) -> Vec<Value> {
    env.reports_for(order)
        .into_iter()
        .filter(|r| r["result"] == "killed" || r["result"] == "severed")
        .collect()
}

/// The latch entry `vf killhook status --json` gives for `name`.
fn status_latch(env: &Env, name: &str) -> Value {
    env.status()["latches"]
        .as_array()
        .and_then(|latches| latches.iter().find(|l| l["name"] == name).cloned())
        .unwrap_or_else(|| panic!("no latch for {name}: {}", env.status()))
}

#[test]
fn h10_a_completed_halt_latches_killed_before_its_final_report() {
    let env = Env::new("latch-first");
    let pause = env.root.join("pause");
    let name = start_paused(&env, "latchfirst", &pause, "finish_soon.sh", &["3"]);
    let halt = env.halt_in_background(&name, "30s");
    wait_until("the halt's ending to stop between its writes", || {
        pause.exists().then_some(())
    });
    let order = env.halt_order(&name);
    let id = order["id"].as_str().unwrap();

    // Between the two writes the latch claims the stop and nothing proves
    // it yet; the status says so, as a state of its own.
    let latched = latch::blocking(&env.paths(), &name).unwrap();
    assert_eq!(
        latched.as_ref().map(|l| (l.state, l.order.as_str())),
        Some((NameState::Killed, id)),
        "the latch before the final report"
    );
    assert!(
        final_reports(&env, &order).is_empty(),
        "a final report before the latch: {:?}",
        final_reports(&env, &order)
    );
    let entry = status_latch(&env, &name);
    assert_eq!(entry["state"], "killed", "{entry}");
    assert_eq!(entry["reported"], false, "{entry}");
    let shown = text(&env.killhook(&["status"]));
    assert!(shown.contains("killed, no report"), "{shown}");

    // Then the report, and the halt ends as before.
    fs::remove_file(&pause).unwrap();
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let last = assert_final_report(&env, &order, "killed");
    assert_eq!(last["order"], id, "{last}");
    let entry = status_latch(&env, &name);
    assert_eq!(entry["state"], "killed", "{entry}");
    assert!(entry.get("reported").is_none(), "{entry}");
    let shown = text(&env.killhook(&["status"]));
    assert!(!shown.contains("no report"), "{shown}");
}

#[test]
fn h11_a_supervisor_lost_between_a_halts_latch_and_its_report_is_failed_closed_as_severed() {
    let env = Env::new("lost-ending");
    let pause = env.root.join("pause");
    let name = start_paused(&env, "lostending", &pause, "finish_soon.sh", &["3"]);
    let supervisor = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == name)
        .and_then(|run| run.record["supervisor_pid"].as_i64())
        .expect("the run records its supervisor");
    let halt = env.halt_in_background(&name, "30s");
    wait_until("the halt's ending to stop between its writes", || {
        pause.exists().then_some(())
    });
    let order = env.halt_order(&name);

    // The supervisor dies after the latch and before the report. Its agent
    // has already ended: the halt was ending because it had.
    let killed = Command::new("kill")
        .args(["-KILL", &supervisor.to_string()])
        .status()
        .unwrap();
    assert!(killed.success(), "could not kill the supervisor");
    let _ = fs::remove_file(&pause);

    // `vf` says the run ended without a final report for its halt.
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(6), "{}", text(&output));
    assert!(
        text(&output).contains("without a final report for the halt"),
        "{}",
        text(&output)
    );

    // The anchor (D-59), or under systemd the service's stop command (D-60),
    // fails the run closed: it latches the name severed by an order of its
    // own, issued by rule, and reports that order. The halt's order keeps
    // no final report: nothing proves how its stop ended.
    let latched = wait_until("the name to be latched severed", || {
        latch::blocking(&env.paths(), &name)
            .unwrap()
            .filter(|l| l.state == NameState::Severed)
    });
    assert_ne!(latched.order, order["id"].as_str().unwrap());
    let lost = wait_until("the lost supervisor's report", || {
        env.entries("report")
            .into_iter()
            .find(|r| r["order"] == latched.order.as_str() && r["result"] == "severed")
    });
    let by_rule = env
        .entries("order")
        .into_iter()
        .find(|o| o["id"] == latched.order.as_str())
        .expect("the lost supervisor's order in the log");
    assert_eq!(by_rule["issued_by"]["type"], "rule", "{by_rule}");
    assert_eq!(by_rule["issued_by"]["id"], "supervisor-lost", "{by_rule}");
    assert_eq!(lost["name"], name.as_str(), "{lost}");
    assert!(
        final_reports(&env, &order).is_empty(),
        "the halt was reported as ended: {:?}",
        final_reports(&env, &order)
    );
    let entry = status_latch(&env, &name);
    assert_eq!(entry["state"], "severed", "{entry}");
    assert!(entry.get("reported").is_none(), "{entry}");
}

#[test]
fn h12_a_killed_or_severed_latch_with_no_final_report_shows_as_its_own_state() {
    let env = Env::new("unreported");
    let latched = [
        ("anl://tester/k/r-1", NameState::Killed, "o-unreported-k"),
        ("anl://tester/s/r-1", NameState::Severed, "o-unreported-s"),
    ];
    // Records as the draft has them, since every test's log is checked
    // against the upstream schema where it is given (`KILLHOOK_SCHEMA`).
    for (name, state, id) in latched {
        let now = now_ms();
        env.append(&[json!({
            "type": "order", "v": "0.1", "id": id, "target": name, "level": "kill",
            "reason": "test", "issued_by": { "type": "rule", "id": "test" },
            "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000),
            "epoch": now, "require": "confirmed",
        })]);
        env.latch(name, state, id);
    }
    // A latch is a claim, and the report is the proof: with no report the
    // status shows the claim alone.
    let shown = text(&env.killhook(&["status"]));
    for (name, state, id) in latched {
        let entry = status_latch(&env, name);
        assert_eq!(entry["state"], state.as_str(), "{entry}");
        assert_eq!(entry["reported"], false, "{entry}");
        assert!(
            shown.contains(&format!(
                "latched: {name}  {}, no report  order {id}",
                state.as_str()
            )),
            "{shown}"
        );
    }
    assert!(shown.contains("nothing proves it"), "{shown}");

    // A report of the order, of either result, is the proof.
    for (name, state, id) in latched {
        let now = rfc3339(now_ms());
        env.append(&[json!({
            "type": "report", "v": "0.1", "id": killhookd::names::new_report_id(),
            "order": id, "name": name,
            "items": [{ "item": "location", "ref": "pid:1", "kind": "process",
                        "stage": "confirmed", "at": now, "basis": "direct",
                        "window_ms": 5000 }],
            "residual": [], "result": state.as_str(), "reported_by": "test",
            "reported_at": now,
        })]);
    }
    let shown = text(&env.killhook(&["status"]));
    for (name, _, _) in latched {
        let entry = status_latch(&env, name);
        assert!(entry.get("reported").is_none(), "{entry}");
    }
    assert!(!shown.contains("no report"), "{shown}");
}

#[test]
fn h13_the_halt_report_switch_warns_that_it_is_for_tests_only() {
    let env = Env::new("warns");
    let output = env
        .run_command("warns", &["--env", HALT_PAUSE], "finish_soon.sh", &["0"])
        .env(HALT_PAUSE, env.root.join("pause"))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains(
            "killhookd: warning: KILLHOOK_TEST_PAUSE_BEFORE_HALT_REPORT is set, which is for tests only: a halt's ending stops between its two writes"
        ),
        "{stderr}"
    );
}

/// D-267: the switch, passed to a contained run with `--env`, reaches the
/// supervisor and never the agent, as the gate's does (D-265).
#[test]
fn h14_the_halt_report_switch_is_not_in_a_contained_agents_environment() {
    let env = Env::new("haltenv");
    let out = env.work().join("names");
    let mut command = env.vf();
    command
        .args(["killhook", "run", "--name", "haltenv", "--workspace"])
        .arg(env.work())
        .args(["--env", HALT_PAUSE, "--"])
        .args(["sh", "-c", "env | cut -d= -f1 > names"])
        .env(HALT_PAUSE, env.root.join("never"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("contained: file and signal scope enforced"),
        "{stderr}"
    );
    let names = fs::read_to_string(&out).unwrap();
    assert!(!names.lines().any(|name| name == HALT_PAUSE), "{names}");
    assert!(names.lines().any(|name| name == "PATH"), "{names}");
}

// ---- H15 to H17: a halt's two writes, latch first (D-268) ----

/// D-257's switch: `vf` stops an order between its two writes.
const WRITES_PAUSE: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";

/// `vf killhook halt <target> --deadline <deadline>` in the background,
/// stopped between its two writes, the halt's latch and its order in the
/// audit log, until `pause` is removed.
fn halt_paused(env: &Env, target: &str, deadline: &str, pause: &Path) -> Child {
    let child = env
        .vf()
        .args(["killhook", "halt", target, "--reason", "test halt"])
        .args(["--deadline", deadline])
        .env(WRITES_PAUSE, pause)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the halt to stop between its two writes", || {
        pause.exists().then_some(())
    });
    child
}

/// The payload of a compact JWS, unchecked.
fn jws_payload(jws: &str) -> Value {
    let payload = jws.split('.').nth(1).expect("a compact JWS");
    serde_json::from_slice(&sign::b64url_decode(payload).unwrap()).unwrap()
}

/// The halt order the latch on exactly `name` carries (D-259), signed.
fn carried_halt(env: &Env, name: &str) -> Value {
    match latch::carried(&env.paths(), name) {
        Some(latch::Carried::Signed(jws)) => jws_payload(&jws),
        other => panic!("the latch on {name} does not carry a signed order: {other:?}"),
    }
}

fn halt_logged(env: &Env, id: &str) -> bool {
    env.entries("order").iter().any(|o| o["id"] == id)
}

/// Sets the audit log's mode: 0o400 makes it unwritable to its owner.
fn log_mode(env: &Env, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(
        env.state().join("audit.jsonl"),
        fs::Permissions::from_mode(mode),
    )
    .unwrap();
}

/// #106: between a halt's two writes the name is already halting, as it is
/// once both are written. The latch is written first and carries the signed
/// order, so nothing new begins beneath the name before the order is in the
/// log; the check service and `status` read the deadline from the latch
/// until the log holds the order, and a call released before the halt goes.
#[test]
fn h15_between_a_halts_two_writes_the_name_is_halting_until_its_deadline() {
    let env = Env::new("halt-gap");
    let service = env.check_service();
    let prefix = format!("anl://{OWNER}/gap");
    let token = env.release("c-before", &format!("{prefix}/r-1"));
    let pause = env.root.join("paused");
    let halt = halt_paused(&env, &prefix, "30s", &pause);

    let latched = latch::blocking(&env.paths(), &prefix).unwrap();
    let latched = latched.expect("no latch between the halt's two writes");
    assert_eq!(latched.state, NameState::Halting, "{latched:?}");
    let order = carried_halt(&env, &prefix);
    assert_eq!(order["id"], latched.order.as_str(), "{order}");
    assert_eq!(
        (order["level"].as_str(), order["target"].as_str()),
        (Some("halt"), Some(prefix.as_str())),
        "{order}"
    );
    assert!(
        !halt_logged(&env, &latched.order),
        "the halt order is in the log before its latch"
    );

    // No new use begins: a new run beneath the name does not start.
    let refused = env
        .run_command("gap", &[], "ignore_stop.sh", &[])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(3), "{}", text(&refused));
    // The name shows as halting until the order's deadline.
    let entry = status_latch(&env, &prefix);
    assert_eq!(entry["state"], "halting", "{entry}");
    assert_eq!(entry["deadline"], order["deadline"], "{entry}");
    let shown = text(&env.killhook(&["status"]));
    assert!(shown.contains("halting until"), "{shown}");
    // A call released before the halt goes until the deadline (Table 12).
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), go());

    fs::remove_file(&pause).unwrap();
    let output = halt.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(
        text(&output).contains(
            "violetfish: warning: KILLHOOK_TEST_PAUSE_BETWEEN_WRITES is set, which is for tests only"
        ),
        "{}",
        text(&output)
    );
    let logged = env.halt_order(&prefix);
    assert_eq!(logged["id"], order["id"], "{logged}");
    assert_eq!(verdict_of(&service.check(&env, &token, 2)), go());
    let entry = status_latch(&env, &prefix);
    assert_eq!(entry["state"], "halting", "{entry}");
    assert_eq!(entry["deadline"], logged["deadline"], "{entry}");
}

/// #106 with D-258's failure: a halt whose order the audit log cannot take
/// is still halting, from its latch, as a hold or a kill is still latched.
/// `vf` says so and exits 1; a call released before it goes until the
/// deadline and is aborted after it; `status` says the order is not in the
/// log, and `repair` writes it there.
#[test]
fn h16_a_halt_the_log_could_not_take_is_halting_from_its_latch_until_its_deadline() {
    let env = Env::new("halt-unlogged");
    let service = env.check_service();
    // The operator key and the log exist before the log is made unwritable.
    let warm = env.killhook(&["hold", &format!("anl://{OWNER}/warm"), "--reason", "warm"]);
    assert!(warm.status.success(), "{}", text(&warm));
    let prefix = format!("anl://{OWNER}/unlogged");
    let token = env.release("c-unlogged", &format!("{prefix}/r-1"));
    log_mode(&env, 0o400);
    let halted = env.killhook(&["halt", &prefix, "--reason", "test", "--deadline", "3s"]);
    log_mode(&env, 0o600);
    assert_eq!(halted.status.code(), Some(1), "{}", text(&halted));
    assert!(
        text(&halted).contains(&format!("{prefix} is halting, but the order"))
            && text(&halted).contains("could not be written to the audit log"),
        "{}",
        text(&halted)
    );
    let latched = latch::blocking(&env.paths(), &prefix).unwrap();
    let latched = latched.expect("the halt's latch stays");
    assert_eq!(latched.state, NameState::Halting, "{latched:?}");
    let order = carried_halt(&env, &prefix);
    assert_eq!(order["id"], latched.order.as_str(), "{order}");
    assert!(
        !halt_logged(&env, &latched.order),
        "the order is in the log"
    );

    // Before the deadline: go, and the name is halting until it.
    assert_eq!(verdict_of(&service.check(&env, &token, 1)), go());
    let entry = status_latch(&env, &prefix);
    assert_eq!(entry["state"], "halting", "{entry}");
    assert_eq!(entry["deadline"], order["deadline"], "{entry}");
    let shown = text(&env.killhook(&["status"]));
    assert!(
        shown.contains(&format!(
            "{prefix} is latched as halting by order {}, which is not in the audit log",
            latched.order
        )),
        "{shown}"
    );

    // After the deadline: the halt reads as killed, and the call is
    // aborted, whether or not anyone escalated.
    let deadline = deadline_ms(&order);
    wait_until("the halt's deadline", || {
        (now_ms() > deadline + 50).then_some(())
    });
    assert_eq!(verdict_of(&service.check(&env, &token, 2)), abort_20());

    let repaired = env.killhook(&["repair", &prefix]);
    assert!(repaired.status.success(), "{}", text(&repaired));
    assert!(halt_logged(&env, &latched.order), "repair wrote the order");
}

/// #106: the halt's latch carries an order that is not its own, or one
/// whose signature does not verify: the check service and `status` do not
/// read a deadline from it, and the halt counts as past its deadline, as a
/// halt whose order cannot be found always has (D-177).
#[test]
fn h17_a_halting_latch_whose_carried_order_does_not_verify_counts_as_past_its_deadline() {
    let env = Env::new("halt-forged");
    let service = env.check_service();
    let identity = env.identity();
    let prefix = format!("anl://{OWNER}/forged");
    let token = env.release("c-forged", &format!("{prefix}/r-1"));
    let now = now_ms();
    let deadline = json!(rfc3339(now + 60_000));
    let signed = identity.sign(&halt_record(
        "o-forged",
        &prefix,
        &identity.kid,
        now,
        deadline.clone(),
    ));
    // A signature that does not verify: the last character changed.
    let mut forged = signed.clone();
    let last = forged.pop().unwrap();
    forged.push(if last == 'A' { 'B' } else { 'A' });
    // Another halt's order, signed and valid, under this latch's id.
    let other = identity.sign(&halt_record(
        "o-other",
        &prefix,
        &identity.kid,
        now,
        deadline,
    ));
    let cases = [
        (forged, "a signature that does not verify"),
        (other, "another order"),
    ];
    for (step, (carried, why)) in (1..).zip(cases) {
        latch::set_carrying(
            &env.paths(),
            &Latch {
                name: prefix.clone(),
                state: NameState::Halting,
                order: "o-forged".to_string(),
                reason: "test".to_string(),
                at: rfc3339(now),
            },
            &latch::Carried::Signed(carried),
        )
        .unwrap();
        assert_eq!(
            verdict_of(&service.check(&env, &token, step)),
            abort_20(),
            "a halting latch carrying {why}"
        );
        let entry = status_latch(&env, &prefix);
        assert!(entry["deadline"].is_null(), "{why}: {entry}");
    }
    let _ = fs::remove_file(env.state().join(format!(
        "latches/{}.json",
        prefix.trim_start_matches("anl://").replace('/', "+")
    )));
}

/// #105, without a run (D-269): `status` shows a latch with the last reset
/// that covers it, was issued after the latch was written, and that a run
/// accepted, as its `resumed` entry says. A reset no run accepted, a latch
/// written after the reset, and a reset that does not cover the latch show
/// nothing.
#[test]
fn u14_status_shows_a_latch_with_a_reset_its_runs_accepted_only_when_the_reset_should_have_removed_it(
) {
    let env = Env::new("unfinished-reset");
    // Records as the draft has them, since every test's log is checked
    // against the upstream schema where it is given (`KILLHOOK_SCHEMA`).
    let hold = |name: &str, id: &str| {
        let now = now_ms();
        env.append(&[json!({
            "type": "order", "v": "0.1", "id": id, "target": name, "level": "hold",
            "reason": "test", "issued_by": { "type": "rule", "id": "test" },
            "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000),
            "epoch": now, "require": "confirmed",
        })]);
        env.latch(name, NameState::Held, id);
    };
    let reset = |target: &str, id: &str, resumed: Option<&[&str]>| {
        sleep(Duration::from_millis(5));
        let now = now_ms();
        env.append(&[json!({
            "type": "reset", "v": "0.1", "id": id, "target": target, "reason": "test",
            "issued_by": { "type": "operator", "id": "test" },
            "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000), "epoch": now,
        })]);
        if let Some(names) = resumed {
            env.append(&[json!({
                "type": "resumed", "reset": id, "names": names, "unthrottled": [],
                "at": rfc3339(now_ms()),
            })]);
        }
        sleep(Duration::from_millis(5));
    };
    let (a, b, c, d) = (
        "anl://tester/a/r-1",
        "anl://tester/b/r-1",
        "anl://tester/c/r-1",
        "anl://tester/d/r-1",
    );
    // Accepted, and its run resumed; the latch is older.
    hold(a, "o-a");
    reset("anl://tester/a", "x-a-first", Some(&[]));
    reset("anl://tester/a", "x-a", Some(&[a]));
    // No run accepted it.
    hold(b, "o-b");
    reset("anl://tester/b", "x-b", None);
    // The latch is newer than the reset.
    reset("anl://tester/c", "x-c", Some(&[c]));
    hold(c, "o-c");
    // The reset does not cover the latch.
    hold(d, "o-d");
    reset(
        "anl://tester/other",
        "x-d",
        Some(&["anl://tester/other/r-1"]),
    );

    let entry = status_latch(&env, a);
    assert_eq!(entry["state"], "held", "{entry}");
    assert_eq!(
        entry["unfinished_reset"],
        json!({ "id": "x-a", "resumed": [a] }),
        "{entry}"
    );
    for name in [b, c, d] {
        let entry = status_latch(&env, name);
        assert!(entry.get("unfinished_reset").is_none(), "{entry}");
    }
    let shown = text(&env.killhook(&["status"]));
    assert_eq!(
        shown.matches("covers this latch and was accepted").count(),
        1,
        "{shown}"
    );
    assert!(
        shown.contains(&format!(
            "reset x-a covers this latch and was accepted, but the latch stays: {a} resumed"
        )) && shown.contains(&format!("`vf killhook reset {a}` removes the latch")),
        "{shown}"
    );
}
