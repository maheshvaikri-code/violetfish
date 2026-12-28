//! Integration tests for signed orders (IN-34) and named child agents
//! (IN-33), using the fake agents in tests/agents.
//!
//! Process state is read from /proc on Linux and from `ps` elsewhere.
#![cfg(unix)]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use killhookd::sign::{self, Identity, Role};
use killhookd::util::{now_ms, rfc3339};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);

/// An isolated state directory and workspace for one test.
struct Env {
    root: PathBuf,
    /// Runs started in the background, collected when the test ends.
    started: RefCell<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m2-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: RefCell::new(Vec::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn paths(&self) -> Paths {
        let state = self.root.join("state");
        Paths::from_dirs(&state, &state.join("sock"))
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(vf_bin());
        command
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env("VF", vf_bin())
            .env("KH_LOG", self.work().join("log"))
            // The supervisor built into this binary, never a `killhookd`
            // left beside it by an earlier build.
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts a fake agent, contained, in the background. The agent may read
    /// the test agents and the violetfish binary, which it needs to register
    /// children.
    fn start(&self, label: &str, interpreter: &str, script: &str) {
        self.start_with(label, &[], interpreter, script);
    }

    /// The same, with extra options for `run`.
    fn start_with(&self, label: &str, options: &[&str], interpreter: &str, script: &str) {
        let child = self
            .vf()
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .args(options)
            .arg("--allow-ro")
            .arg(agents_dir())
            .arg("--allow-ro")
            .arg(Path::new(vf_bin()).parent().unwrap())
            .args(["--env", "VF", "--env", "KH_LOG", "--", interpreter])
            .arg(agents_dir().join(script))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.started.borrow_mut().push(child);
    }

    /// Waits for every run started in the background to exit. A run that
    /// is still there after ten seconds fails the test instead of hanging it.
    /// `after` says what was meant to end the runs; the failure repeats it,
    /// with the run's status and processes at the deadline (#31).
    fn wait_exit(&self, after: &str) {
        for mut child in self.started.borrow_mut().drain(..) {
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    if std::thread::panicking() {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    let state = self.state_at_deadline(child.id());
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("a run did not exit within {TIMEOUT:?} of {after}. At the deadline: {state}");
                }
                sleep(Duration::from_millis(20));
            }
        }
    }

    /// A run that did not exit, as it stood: what `status` said, and every
    /// process below the `vf` the test started, or named in that status,
    /// with its state letter, so that a zombie shows as one.
    fn state_at_deadline(&self, vf: u32) -> String {
        let status = self.killhook(&["status", "--json"]);
        let mut wanted = vec![vf as i32];
        if let Ok(value) = serde_json::from_slice::<Value>(&status.stdout) {
            for run in value["runs"].as_array().into_iter().flatten() {
                wanted.extend(pids_of(run));
            }
        }
        let table = Command::new("ps")
            .args(["-A", "-o", "pid=,ppid=,stat=,command="])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default();
        let rows: Vec<(i32, i32, &str)> = table
            .lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let pid = fields.next()?.parse().ok()?;
                let ppid = fields.next()?.parse().ok()?;
                Some((pid, ppid, line.trim()))
            })
            .collect();
        // Every descendant of the `vf`, by following parents.
        let mut i = 0;
        while i < wanted.len() {
            let parent = wanted[i];
            for (pid, ppid, _) in &rows {
                if *ppid == parent && !wanted.contains(pid) {
                    wanted.push(*pid);
                }
            }
            i += 1;
        }
        let processes: Vec<&str> = rows
            .iter()
            .filter(|(pid, _, _)| wanted.contains(pid))
            .map(|(_, _, line)| *line)
            .collect();
        format!(
            "status exited with {:?} and said {}; processes (pid, ppid, state, command): {}",
            status.status.code(),
            String::from_utf8_lossy(&status.stdout).trim(),
            processes.join(" | ")
        )
    }

    /// The live status of the only run.
    fn run_status(&self) -> Option<Value> {
        let output = self.killhook(&["status", "--json"]);
        let status: Value = serde_json::from_slice(&output.stdout).ok()?;
        status["runs"].as_array()?.first().cloned()
    }

    /// Waits until the run has started and returns its name.
    fn wait_for_run(&self) -> String {
        wait_until("run to start", || {
            let run = self.run_status()?;
            let started = run["pids"].as_array().is_some_and(|p| !p.is_empty());
            started.then(|| run["name"].as_str().unwrap().to_string())
        })
    }

    /// Waits until the child whose name ends in `suffix` has at least `min`
    /// live processes. Returns its name and process IDs.
    fn wait_for_child(&self, suffix: &str, min: usize) -> (String, Vec<i32>) {
        wait_until(&format!("child {suffix}"), || {
            let run = self.run_status()?;
            let child = run["children"]
                .as_array()?
                .iter()
                .find(|c| c["name"].as_str().is_some_and(|n| n.ends_with(suffix)))?;
            let pids = pids_of(child);
            (pids.len() >= min && child["state"] == "running")
                .then(|| (child["name"].as_str().unwrap().to_string(), pids))
        })
    }

    fn child_state(&self, name: &str) -> Option<String> {
        let run = self.run_status()?;
        let child = run["children"]
            .as_array()?
            .iter()
            .find(|c| c["name"] == name)?;
        Some(child["state"].as_str()?.to_string())
    }

    /// Sends a raw request to the only run's supervisor.
    fn send(&self, request: &Value) -> Value {
        let runs = client::list_runs(&self.paths()).unwrap();
        client::request(&runs[0], request, TIMEOUT).unwrap()
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("state/audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn reports(&self) -> Vec<Value> {
        self.audit()
            .into_iter()
            .filter(|r| r["type"] == "report")
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // End anything a failed test left running, then remove the files.
        // The kill's result is not checked here, but a run that outlives it
        // fails the test, and the failure shows what the kill said.
        let kill = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "test cleanup",
        ]);
        self.wait_exit(&format!(
            "the cleanup kill, which exited with {:?} and said {:?} {:?}",
            kill.status.code(),
            String::from_utf8_lossy(&kill.stdout).trim(),
            String::from_utf8_lossy(&kill.stderr).trim()
        ));
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn vf_bin() -> &'static str {
    env!("CARGO_BIN_EXE_violetfish")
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

fn pids_of(record: &Value) -> Vec<i32> {
    record["pids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_i64().map(|p| p as i32))
        .collect()
}

/// One field of a process's `stat` line on Linux (0 is the state letter,
/// 1 the parent), or the same thing from `ps` elsewhere. None if the process
/// does not exist.
fn proc_field(pid: i32, index: usize) -> Option<String> {
    if cfg!(target_os = "linux") {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        return stat[stat.rfind(')')? + 1..]
            .split_whitespace()
            .nth(index)
            .map(str::to_string);
    }
    let output = Command::new("ps")
        .args(["-o", "stat=,ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .nth(index)
        .map(str::to_string)
}

/// State letter of a process, or None if it does not exist.
fn proc_state(pid: i32) -> Option<char> {
    proc_field(pid, 0)?.chars().next()
}

/// True if the process is gone or is a zombie, which can run nothing.
fn is_dead(pid: i32) -> bool {
    matches!(proc_state(pid), None | Some('Z'))
}

fn wait_dead(pids: &[i32]) {
    wait_until("processes to end", || {
        pids.iter().all(|p| is_dead(*p)).then_some(())
    });
}

/// An order record as the tool would build it.
fn order(target: &str, level: &str, kid: &str, issued_ms: u64, epoch: u64) -> Value {
    json!({
        "type": "order",
        "v": "0.1",
        "id": format!("o-test{epoch}"),
        "target": target,
        "level": level,
        "reason": "test",
        "issued_by": { "type": "operator", "id": kid },
        "issued_at": rfc3339(issued_ms),
        "expires_at": rfc3339(issued_ms + 300_000),
        "epoch": epoch,
        "require": "confirmed",
    })
}

fn error_of(reply: &Value) -> String {
    assert_eq!(reply["ok"], false, "{reply}");
    reply["error"].as_str().unwrap().to_string()
}

/// Starts an agent that only waits, and returns its name and the operator's key.
fn waiting_run(env: &Env, label: &str) -> (String, Identity) {
    env.start(label, "sh", "ignore_stop.sh");
    let name = env.wait_for_run();
    let (identity, _) = sign::load_or_create_identity(&env.paths()).unwrap();
    (name, identity)
}

fn assert_running(env: &Env) {
    let run = env.run_status().expect("the run is gone");
    assert_eq!(run["state"], "running");
    assert!(pids_of(&run).iter().all(|p| proc_state(*p) != Some('T')));
}

// ---- IN-34: signed orders and resets ----

#[test]
fn in34a_unsigned_order_is_refused() {
    let env = Env::new("unsigned");
    let (name, identity) = waiting_run(&env, "unsigned");
    let record = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    // The form accepted before signing existed.
    let reply = env.send(&json!({ "op": "order", "order": record }));
    assert!(error_of(&reply).contains("unsigned"));
    // An unsecured JWS.
    let b64 = |v: &Value| sign::b64url_encode(v.to_string().as_bytes());
    let none = format!(
        "{}.{}.",
        b64(&json!({ "alg": "none", "kid": identity.kid })),
        b64(&record)
    );
    let reply = env.send(&json!({ "op": "order", "jws": none }));
    assert_eq!(reply["ok"], false);
    assert_running(&env);
    assert!(env.reports().is_empty());
}

#[test]
fn in34b_order_from_a_key_that_is_not_enrolled_is_refused() {
    let env = Env::new("stranger");
    let (name, _) = waiting_run(&env, "stranger");
    let stranger = Identity::generate().unwrap();
    let jws = stranger.sign(&order(&name, "kill", &stranger.kid, now_ms(), now_ms()));
    let reply = env.send(&json!({ "op": "order", "jws": jws }));
    assert!(error_of(&reply).contains("not enrolled"));
    assert_running(&env);
}

#[test]
fn in34c_altered_order_is_refused() {
    let env = Env::new("altered");
    let (name, identity) = waiting_run(&env, "altered");
    // A hold, signed. Then the payload is swapped for a kill.
    let jws = identity.sign(&order(&name, "hold", &identity.kid, now_ms(), now_ms()));
    let parts: Vec<&str> = jws.split('.').collect();
    let kill = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    let altered = format!(
        "{}.{}.{}",
        parts[0],
        sign::b64url_encode(kill.to_string().as_bytes()),
        parts[2]
    );
    let reply = env.send(&json!({ "op": "order", "jws": altered }));
    assert!(error_of(&reply).contains("does not verify"));
    assert_running(&env);
}

#[test]
fn in34d_expired_order_is_refused() {
    let env = Env::new("expired");
    let (name, identity) = waiting_run(&env, "expired");
    let issued = now_ms() - 600_000;
    let jws = identity.sign(&order(&name, "kill", &identity.kid, issued, now_ms()));
    let reply = env.send(&json!({ "op": "order", "jws": jws }));
    assert!(error_of(&reply).contains("expired"));
    assert_running(&env);
}

#[test]
fn in34e_replayed_order_is_refused() {
    let env = Env::new("replay");
    let (name, _) = waiting_run(&env, "replay");
    assert!(env
        .killhook(&["hold", &name, "--reason", "first"])
        .status
        .success());
    assert_eq!(env.run_status().unwrap()["state"], "held");
    assert!(env
        .killhook(&["reset", &name, "--reason", "carry on"])
        .status
        .success());
    assert_running(&env);

    // Someone who captured the signed hold sends it again.
    let audit = env.audit();
    let captured = audit
        .iter()
        .find(|r| r["type"] == "jws")
        .and_then(|r| r["jws"].as_str())
        .unwrap();
    let reply = env.send(&json!({ "op": "order", "jws": captured }));
    assert!(error_of(&reply).contains("replayed"));
    assert_running(&env);
}

/// Watches a run's state from several threads at once, as `client::list_runs`
/// reads it: from the run's record, which is what `status` shows when the
/// supervisor does not answer in time. A thread that has seen the run running
/// reads the audit log the moment it sees the run held, and notes whether
/// the hold's report was there.
struct Watch {
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<Option<bool>>>,
}

impl Watch {
    fn start(paths: &Paths) -> Watch {
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..4)
            .map(|_| {
                let (stop, paths) = (stop.clone(), paths.clone());
                thread::spawn(move || {
                    let mut armed = false;
                    while !stop.load(Ordering::Relaxed) {
                        let Some(run) = client::list_runs(&paths)
                            .ok()
                            .and_then(|r| r.into_iter().next())
                        else {
                            continue;
                        };
                        match run.state.as_str() {
                            "running" => armed = true,
                            "held" if armed => return Some(last_order_reported(&paths.audit())),
                            _ => {}
                        }
                    }
                    None
                })
            })
            .collect();
        Watch { stop, threads }
    }

    /// Stops the threads. Returns how many saw the hold, and how many of
    /// those found no report for it.
    fn finish(self) -> (usize, usize) {
        self.stop.store(true, Ordering::Relaxed);
        let seen: Vec<bool> = self
            .threads
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect();
        (
            seen.len(),
            seen.iter().filter(|reported| !**reported).count(),
        )
    }
}

/// Whether the latest order in the audit log has its report there too.
fn last_order_reported(audit: &Path) -> bool {
    let records: Vec<Value> = fs::read_to_string(audit)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let Some(order) = records.iter().rev().find(|r| r["type"] == "order") else {
        return false;
    };
    records
        .iter()
        .any(|r| r["type"] == "report" && r["order"] == order["id"])
}

#[test]
fn an_operator_hold_is_on_record_before_the_run_shows_it() {
    let env = Env::new("seen");
    let (name, _) = waiting_run(&env, "seen");

    let (mut seen, mut missing) = (0, 0);
    for _ in 0..20 {
        let watch = Watch::start(&env.paths());
        assert!(env
            .killhook(&["hold", &name, "--reason", "look"])
            .status
            .success());
        // Long enough for every thread to see the hold.
        sleep(Duration::from_millis(50));
        let (round_seen, round_missing) = watch.finish();
        seen += round_seen;
        missing += round_missing;
        assert!(env
            .killhook(&["reset", &name, "--reason", "carry on"])
            .status
            .success());
    }
    assert!(seen > 0, "no thread saw a hold as it happened");
    assert_eq!(
        missing, 0,
        "{missing} of {seen} times the run showed held before the hold's report was on record"
    );
}

#[test]
fn in34f_key_without_the_reset_role_cannot_reset() {
    let env = Env::new("roles");
    let (name, _) = waiting_run(&env, "roles");
    // A second operator who may stop agents but not let them continue.
    let responder = Identity::generate().unwrap();
    sign::enrol(&env.paths(), &responder.public_record(), &[Role::Stop]).unwrap();

    let hold = responder.sign(&order(&name, "hold", &responder.kid, now_ms(), now_ms()));
    let reply = env.send(&json!({ "op": "order", "jws": hold }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["reports"][0]["result"], "held");

    let reset = responder.sign(&json!({
        "type": "reset",
        "v": "0.1",
        "id": "x-test",
        "target": name,
        "reason": "let it go",
        "issued_by": { "type": "operator", "id": responder.kid },
        "issued_at": rfc3339(now_ms()),
        "epoch": now_ms() + 1,
    }));
    let reply = env.send(&json!({ "op": "reset", "jws": reset }));
    assert!(error_of(&reply).contains("reset role"));
    assert_eq!(env.run_status().unwrap()["state"], "held");
    // The old unsigned way to resume is gone too.
    let reply = env.send(&json!({ "op": "thaw" }));
    assert_eq!(reply["ok"], false);
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

#[test]
fn in34g_every_issued_record_is_logged_with_a_signature_that_verifies() {
    let env = Env::new("logged");
    let (name, identity) = waiting_run(&env, "logged");
    assert!(env
        .killhook(&["hold", &name, "--reason", "a"])
        .status
        .success());
    assert!(env
        .killhook(&["reset", &name, "--reason", "b"])
        .status
        .success());
    assert!(env
        .killhook(&["kill", &name, "--reason", "c"])
        .status
        .success());
    env.wait_exit("the kill");

    let audit = env.audit();
    let issued: Vec<&Value> = audit
        .iter()
        .filter(|r| r["type"] == "order" || r["type"] == "reset")
        .collect();
    assert_eq!(issued.len(), 3);
    let mut last_epoch = 0;
    for record in issued {
        assert_eq!(record["issued_by"]["id"], identity.kid.as_str());
        let epoch = record["epoch"].as_u64().unwrap();
        assert!(epoch > last_epoch, "epochs must increase");
        last_epoch = epoch;
        let jws = audit
            .iter()
            .find(|r| r["type"] == "jws" && r["record"] == record["id"])
            .and_then(|r| r["jws"].as_str())
            .expect("no signature logged");
        let role = if record["type"] == "reset" {
            Role::Reset
        } else {
            Role::Stop
        };
        let verified = sign::verify(&env.paths(), jws, role).unwrap();
        assert_eq!(&verified.payload, record);
    }
}

/// S1: every report carries an `id` of its own, as the draft's report record
/// requires, unique among the records the Warden wrote.
#[test]
fn s1_every_report_carries_an_id_of_its_own() {
    let env = Env::new("reportid");
    let (name, _) = waiting_run(&env, "reportid");
    for (verb, reason) in [("hold", "a"), ("reset", "b"), ("kill", "c")] {
        let output = env.killhook(&[verb, &name, "--reason", reason]);
        assert!(output.status.success(), "{output:?}");
    }
    env.wait_exit("the kill");

    let audit = env.audit();
    let reports = env.reports();
    assert_eq!(
        reports.len(),
        2,
        "a report for the hold and one for the kill"
    );
    let mut seen: Vec<&str> = Vec::new();
    for report in &reports {
        let id = report["id"]
            .as_str()
            .unwrap_or_else(|| panic!("a report without an id: {report}"));
        assert!(!id.is_empty() && id.len() <= 128, "{id}");
        assert!(!seen.contains(&id), "two reports share the id {id}");
        assert_eq!(
            audit.iter().filter(|r| r["id"] == id).count(),
            1,
            "the id {id} is also another record's"
        );
        seen.push(id);
    }
    // `report --json` gives the record as it was written, its id included.
    let order = reports[1]["order"].as_str().unwrap();
    let output = env.killhook(&["report", order, "--json"]);
    assert!(output.status.success(), "{output:?}");
    let printed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(printed["id"], reports[1]["id"]);
}

/// S2: every report item says how it was observed and the verification
/// window that applied (draft Section 7.2): "direct", since the supervisor
/// itself finds the run's processes, and the hold's or the kill's window.
#[test]
fn s2_report_items_carry_their_basis_and_window() {
    let env = Env::new("basis");
    let (name, _) = waiting_run(&env, "basis");
    for (verb, reason) in [("hold", "a"), ("reset", "b"), ("kill", "c")] {
        let output = env.killhook(&[verb, &name, "--reason", reason]);
        assert!(output.status.success(), "{output:?}");
    }
    env.wait_exit("the kill");

    let reports = env.reports();
    assert_eq!(
        reports.len(),
        2,
        "a report for the hold and one for the kill"
    );
    for (report, window_ms) in reports.iter().zip([2000, 5000]) {
        let items = report["items"].as_array().unwrap();
        assert!(!items.is_empty(), "{report}");
        for item in items {
            assert_eq!(item["basis"], "direct", "{report}");
            assert_eq!(item["window_ms"], window_ms, "{report}");
        }
    }
}

#[test]
fn keys_commands_enrol_and_revoke() {
    let env = Env::new("keys");
    let run = |args: &[&str]| env.vf().arg("keys").args(args).output().unwrap();
    let text = |output: &Output| String::from_utf8_lossy(&output.stdout).to_string();

    assert!(text(&run(&["init"])).contains("created"));
    assert!(text(&run(&["init"])).contains("already exists"));
    let shown: Value = serde_json::from_slice(&run(&["show"]).stdout).unwrap();
    assert!(
        shown.get("seed").is_none(),
        "the public record holds no secret"
    );

    let other = Identity::generate().unwrap();
    let file = env.work().join("other.json");
    fs::write(&file, other.public_record().to_string()).unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(
        run(&["enrol", file]).status.code(),
        Some(2),
        "a role is required"
    );
    assert!(run(&["enrol", file, "--role", "stop"]).status.success());
    let listed = text(&run(&["list"]));
    assert!(
        listed.contains(&format!("{}  roles: stop ", other.kid)),
        "{listed}"
    );
    assert!(listed.contains("(this operator)"));
    assert!(run(&["revoke", &other.kid]).status.success());
    assert!(!text(&run(&["list"])).contains(&other.kid));
    assert_eq!(run(&["revoke", &other.kid]).status.code(), Some(1));
}

// ---- IN-33: names for child agents ----

#[test]
fn in33a_order_on_the_run_stops_its_children() {
    let env = Env::new("family");
    env.start("family", "sh", "children.sh");
    let run_name = env.wait_for_run();
    let (alpha, alpha_pids) = env.wait_for_child("/alpha", 3);
    let (beta, beta_pids) = env.wait_for_child("/beta", 2);
    assert_eq!(alpha, format!("{run_name}/alpha"));
    assert_eq!(beta, format!("{run_name}/beta"));

    let output = env.killhook(&["kill", &run_name, "--reason", "all of it"]);
    assert!(output.status.success(), "{output:?}");
    env.wait_exit("the kill");
    wait_dead(&alpha_pids);
    wait_dead(&beta_pids);
    let reports = env.reports();
    assert_eq!(
        reports.len(),
        1,
        "one report, for the name that was ordered"
    );
    assert_eq!(reports[0]["name"], run_name.as_str());
    assert_eq!(reports[0]["result"], "killed");
}

#[test]
fn in33b_order_on_a_child_stops_only_that_child() {
    let env = Env::new("onechild");
    env.start("onechild", "sh", "children.sh");
    let run_name = env.wait_for_run();
    let (alpha, alpha_pids) = env.wait_for_child("/alpha", 3);
    let (beta, beta_pids) = env.wait_for_child("/beta", 2);

    let output = env.killhook(&["kill", &alpha, "--reason", "alpha misbehaved"]);
    assert!(output.status.success(), "{output:?}");
    wait_dead(&alpha_pids);
    assert!(beta_pids.iter().all(|p| !is_dead(*p)), "beta was touched");
    assert_eq!(env.child_state(&alpha).as_deref(), Some("killed"));
    assert_eq!(env.child_state(&beta).as_deref(), Some("running"));
    assert_eq!(env.run_status().unwrap()["state"], "running");
    assert_eq!(env.run_status().unwrap()["name"], run_name.as_str());

    let reports = env.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["name"], alpha.as_str());
    assert_eq!(reports[0]["result"], "killed");
    assert!(reports[0]["residual"].as_array().unwrap().is_empty());
    assert!(reports[0]["time_to_halt_ms"].is_u64());
}

#[test]
fn in33c_hold_and_reset_address_one_child() {
    let env = Env::new("holdchild");
    env.start("holdchild", "sh", "children.sh");
    env.wait_for_run();
    let (alpha, alpha_pids) = env.wait_for_child("/alpha", 3);
    let (_, beta_pids) = env.wait_for_child("/beta", 2);

    assert!(env
        .killhook(&["hold", &alpha, "--reason", "look at it"])
        .status
        .success());
    for pid in &alpha_pids {
        assert_eq!(
            proc_state(*pid),
            Some('T'),
            "alpha process {pid} still runs"
        );
    }
    for pid in &beta_pids {
        assert_ne!(
            proc_state(*pid),
            Some('T'),
            "beta process {pid} was stopped"
        );
    }
    assert_eq!(env.child_state(&alpha).as_deref(), Some("held"));

    let output = env.killhook(&["reset", &alpha, "--reason", "fine"]);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("resumed"),
        "{output:?}"
    );
    for pid in &alpha_pids {
        assert_ne!(
            proc_state(*pid),
            Some('T'),
            "alpha process {pid} did not resume"
        );
    }
    assert_eq!(env.child_state(&alpha).as_deref(), Some("running"));
}

#[test]
fn in33d_children_of_children_get_names_beneath_them() {
    let env = Env::new("nested");
    env.start("nested", "sh", "nested.sh");
    let run_name = env.wait_for_run();
    let (inner, inner_pids) = env.wait_for_child("/alpha/inner", 1);
    let (alpha, alpha_pids) = env.wait_for_child("/alpha", 3);
    assert_eq!(inner, format!("{run_name}/alpha/inner"));
    assert!(inner_pids.iter().all(|p| alpha_pids.contains(p)));
    let outer_only: Vec<i32> = alpha_pids
        .iter()
        .copied()
        .filter(|p| !inner_pids.contains(p))
        .collect();

    // The inner name alone.
    assert!(env
        .killhook(&["kill", &inner, "--reason", "inner"])
        .status
        .success());
    wait_dead(&inner_pids);
    assert!(outer_only.iter().all(|p| !is_dead(*p)), "alpha was touched");
    assert_eq!(env.child_state(&alpha).as_deref(), Some("running"));

    // The outer name takes everything beneath it.
    assert!(env
        .killhook(&["kill", &alpha, "--reason", "outer"])
        .status
        .success());
    wait_dead(&outer_only);
    assert_eq!(env.run_status().unwrap()["state"], "running");
}

#[test]
fn in33e_killed_child_name_cannot_register_again() {
    let env = Env::new("respawn");
    env.start("respawn", "sh", "respawn.sh");
    env.wait_for_run();
    let (worker, pids) = env.wait_for_child("/worker", 1);
    assert!(env
        .killhook(&["kill", &worker, "--reason", "no more"])
        .status
        .success());
    wait_dead(&pids);

    // The agent tries again under the same name and is refused each time.
    let log = wait_until("refused attempts", || {
        let log = fs::read_to_string(env.work().join("log")).ok()?;
        (log.lines().count() >= 3).then_some(log)
    });
    let codes: Vec<&str> = log.lines().collect();
    assert_eq!(codes[0], "137", "the first worker was killed");
    assert!(codes[1..].iter().all(|c| *c == "3"), "{codes:?}");
    assert_eq!(env.child_state(&worker).as_deref(), Some("killed"));

    // After a reset the name may be used again.
    assert!(env
        .killhook(&["reset", &worker, "--reason", "allowed again"])
        .status
        .success());
    env.wait_for_child("/worker", 1);
}

#[test]
fn in33f_worker_left_behind_stays_with_its_child() {
    let env = Env::new("drift");
    env.start("drift", "sh", "detach.sh");
    env.wait_for_run();
    let (drifter, first) = env.wait_for_child("/drifter", 2);
    // The child's first process exits; the worker it started carries on.
    let worker = wait_until("first process to exit", || {
        let run = env.run_status()?;
        let child = run["children"]
            .as_array()?
            .iter()
            .find(|c| c["name"] == drifter.as_str())?;
        let pids = pids_of(child);
        (pids.len() == 1 && child["state"] == "running").then_some(pids[0])
    });
    assert!(first.contains(&worker));
    assert!(!is_dead(worker));

    assert!(env
        .killhook(&["kill", &drifter, "--reason", "find the worker"])
        .status
        .success());
    wait_dead(&[worker]);
    assert_eq!(env.run_status().unwrap()["state"], "running");
}

#[test]
fn in33g_only_a_process_of_the_run_can_register_and_only_itself() {
    let env = Env::new("outsider");
    let _ = waiting_run(&env, "outsider");
    // This test process is outside the run.
    let reply = env.send(&json!({ "op": "register_child", "label": "intruder" }));
    assert_eq!(reply["ok"], false);
    assert!(env.run_status().unwrap()["children"]
        .as_array()
        .unwrap()
        .is_empty());
    // Outside a run the command has nothing to talk to.
    let output = env
        .vf()
        .env_remove("KILLHOOK_SOCK")
        .args(["killhook", "child", "--label", "x", "--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn silent_connections_from_the_agent_do_not_delay_a_kill() {
    let env = Env::new("hog");
    // By default a contained agent cannot open the socket at all. This test
    // is about the supervisor's own defence, so the agent is let through.
    env.start_with("hog", &["--allow-unix-sockets"], "perl", "hog.pl");
    let name = env.wait_for_run();
    // Give the agent time to open its connections.
    sleep(Duration::from_millis(500));
    let started = Instant::now();
    let output = env.killhook(&["kill", &name, "--reason", "busy agent"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "kill took {:?}",
        started.elapsed()
    );
    env.wait_exit("the kill");
}

/// Item S3: the schema check rejects what the draft does not allow, so a
/// suite that passes it has been checked. Without `KILLHOOK_SCHEMA` it is
/// skipped, and the test binary prints a notice saying so.
#[test]
fn s3_the_schema_check_rejects_a_record_the_draft_does_not_allow() {
    if !common::schema_given() {
        return;
    }
    // The draft's own examples (Appendix A.1 to A.3) pass.
    let order = json!({
        "type": "order", "v": "0.1", "id": "o-1", "target": "anl://alex/coder",
        "level": "kill", "reason": "same tool call repeated 12 times",
        "issued_by": { "type": "rule", "id": "loop-1" },
        "issued_at": "2026-11-30T18:00:00Z", "expires_at": "2026-11-30T18:05:00Z",
        "epoch": 7, "require": "confirmed"
    });
    let report = json!({
        "type": "report", "v": "0.1", "id": "rep-1", "order": "o-1",
        "name": "anl://alex/coder/r-7f3a",
        "items": [
            { "item": "location", "ref": "pgid:4412", "kind": "process",
              "stage": "confirmed", "at": "2026-11-30T18:00:01Z",
              "basis": "direct", "window_ms": 10000 },
            { "item": "grant", "ref": "g-9", "kind": "remote",
              "stage": "delivered", "at": "2026-11-30T18:00:01Z",
              "basis": "direct", "window_ms": 10000 }
        ],
        "residual": [
            { "item": "grant", "ref": "g-9", "kind": "remote",
              "last_state": "running", "why": "no-cancel" }
        ],
        "result": "severed", "reported_by": "killhookd@laptop",
        "reported_at": "2026-11-30T18:01:01Z"
    });
    let reset = json!({
        "type": "reset", "v": "0.1", "id": "x-1", "target": "anl://alex/coder",
        "reason": "root cause fixed", "issued_by": { "type": "operator", "id": "key-1" },
        "issued_at": "2026-11-30T19:30:00Z", "expires_at": "2026-11-30T19:35:00Z",
        "epoch": 8
    });
    for record in [&order, &report, &reset] {
        assert_eq!(common::problems(record), Vec::<String>::new(), "{record}");
    }

    // Each of these is refused.
    let mut refused = Vec::new();
    let mut with_issuer = report.clone();
    with_issuer["issued_by"] = json!({ "type": "rule", "id": "supervisor-lost" });
    refused.push(("a report naming who issued it", with_issuer));
    let mut without_id = report.clone();
    without_id.as_object_mut().unwrap().remove("id");
    refused.push(("a report without an id", without_id));
    let mut unknown_stage = report.clone();
    unknown_stage["items"][0]["stage"] = json!("terminated");
    refused.push(("an item at a stage the draft does not have", unknown_stage));
    let mut without_basis = report.clone();
    without_basis["items"][0]
        .as_object_mut()
        .unwrap()
        .remove("basis");
    refused.push(("an item without its basis", without_basis));
    let mut without_why = report.clone();
    without_why["residual"][0]
        .as_object_mut()
        .unwrap()
        .remove("why");
    refused.push(("a residual entry without its reason", without_why));
    let mut bad_time = order.clone();
    bad_time["issued_at"] = json!("yesterday");
    refused.push(("an order whose time is not a date-time", bad_time));
    let mut bad_target = reset.clone();
    bad_target["target"] = json!("coder");
    refused.push(("a reset whose target is not a name", bad_target));
    for (what, record) in &refused {
        assert!(!common::problems(record).is_empty(), "{what} was allowed");
    }
}

// ---- S4: the members a record may have (draft Section 5, D-90) ----

fn reset_record(target: &str, id: &str, kid: &str, epoch: u64) -> Value {
    json!({
        "type": "reset",
        "v": "0.1",
        "id": id,
        "target": target,
        "reason": "test",
        "issued_by": { "type": "operator", "id": kid },
        "issued_at": rfc3339(now_ms()),
        "expires_at": rfc3339(now_ms() + 300_000),
        "epoch": epoch,
    })
}

/// The refusals the supervisor wrote to the audit log.
fn refusals(env: &Env) -> Vec<Value> {
    env.audit()
        .into_iter()
        .filter(|r| r["type"] == "refused")
        .collect()
}

/// Asserts that the supervisor refused `record`, signed by `kid`, with a
/// reason that says `says`, both to the sender and in the audit log.
fn assert_refused(env: &Env, reply: &Value, record: &Value, kid: &str, says: &str) {
    let error = error_of(reply);
    assert!(error.contains(says), "{error}");
    let logged = refusals(env);
    let entry = logged
        .iter()
        .find(|r| r["record"] == record["id"])
        .unwrap_or_else(|| {
            panic!(
                "no refusal of {} in the audit log: {logged:?}",
                record["id"]
            )
        });
    assert_eq!(entry["kind"], record["type"], "{entry}");
    assert_eq!(entry["signer"], kid, "{entry}");
    assert_eq!(entry["reason"], error.as_str(), "{entry}");
}

/// Holds the run with the operator's key and returns when it shows held.
fn hold_run(env: &Env, name: &str, identity: &Identity) {
    let hold = identity.sign(&order(name, "hold", &identity.kid, now_ms(), now_ms()));
    let reply = env.send(&json!({ "op": "order", "jws": hold }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

#[test]
fn s4a_an_order_carrying_ext_is_applied_and_ext_changes_nothing() {
    let env = Env::new("s4-order-ext");
    let (name, identity) = waiting_run(&env, "s4-order-ext");
    let mut record = order(&name, "hold", &identity.kid, now_ms(), now_ms());
    // Members that would mean something if ext were read: it is not.
    record["ext"] = json!({
        "dev.killhook.example": { "level": "kill", "target": "anl://someone/else" },
        "org.example-2.note": "kept, not read",
    });
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["reports"][0]["result"], "held", "{reply}");
    assert_eq!(reply["reports"][0]["name"], name.as_str(), "{reply}");
    let run = env.run_status().unwrap();
    assert_eq!(run["state"], "held");
    assert!(pids_of(&run).iter().all(|p| !is_dead(*p)), "{run}");
    assert!(refusals(&env).is_empty());
}

#[test]
fn s4b_an_order_with_a_member_the_draft_does_not_define_is_refused() {
    let env = Env::new("s4-order-member");
    let (name, identity) = waiting_run(&env, "s4-order-member");
    let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    record["colour"] = json!("red");
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "\"colour\"");
    assert_running(&env);

    // A member the issuer object does not define is refused too.
    let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms() + 1);
    record["issued_by"]["role"] = json!("admin");
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "\"role\"");
    assert_running(&env);
    assert!(env.reports().is_empty());
}

#[test]
fn s4c_an_order_whose_ext_is_malformed_is_refused() {
    let env = Env::new("s4-order-badext");
    let (name, identity) = waiting_run(&env, "s4-order-badext");
    let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    record["ext"] = json!("dev.killhook.example");
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "ext");
    assert_running(&env);

    for (bad, epoch) in [("Not_A_Domain", 1), ("example", 2), ("example..com", 3)] {
        let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms() + epoch);
        record["ext"] = json!({ bad: true });
        let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
        assert_refused(&env, &reply, &record, &identity.kid, &format!("\"{bad}\""));
        assert_running(&env);
    }
    assert!(env.reports().is_empty());
}

#[test]
fn s4d_a_reset_carrying_ext_is_applied_and_ext_changes_nothing() {
    let env = Env::new("s4-reset-ext");
    let (name, identity) = waiting_run(&env, "s4-reset-ext");
    hold_run(&env, &name, &identity);
    let mut record = reset_record(&name, "x-s4ext", &identity.kid, now_ms());
    record["ext"] = json!({ "dev.killhook.example": { "target": "anl://someone/else" } });
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["resumed"], json!([name]), "{reply}");
    assert_running(&env);
    assert!(refusals(&env).is_empty());
}

#[test]
fn s4e_a_reset_with_a_member_the_draft_does_not_define_is_refused() {
    let env = Env::new("s4-reset-member");
    let (name, identity) = waiting_run(&env, "s4-reset-member");
    hold_run(&env, &name, &identity);
    let mut record = reset_record(&name, "x-s4colour", &identity.kid, now_ms());
    record["colour"] = json!("green");
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "\"colour\"");
    // A reset has no level, so a level on one is a member it does not define.
    let mut record = reset_record(&name, "x-s4level", &identity.kid, now_ms());
    record["level"] = json!("run");
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "\"level\"");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

#[test]
fn s4f_a_reset_whose_ext_is_malformed_is_refused() {
    let env = Env::new("s4-reset-badext");
    let (name, identity) = waiting_run(&env, "s4-reset-badext");
    hold_run(&env, &name, &identity);
    let mut record = reset_record(&name, "x-s4extlist", &identity.kid, now_ms());
    record["ext"] = json!(["dev.killhook.example"]);
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "ext");
    let mut record = reset_record(&name, "x-s4extname", &identity.kid, now_ms());
    record["ext"] = json!({ "DEV.example": 1 });
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "\"DEV.example\"");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

#[test]
fn s4g_a_record_of_a_version_not_supported_is_refused() {
    let env = Env::new("s4-version");
    let (name, identity) = waiting_run(&env, "s4-version");
    let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    record["v"] = json!("0.2");
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "supported version");
    assert_running(&env);

    hold_run(&env, &name, &identity);
    let mut record = reset_record(&name, "x-s4v", &identity.kid, now_ms());
    record["v"] = json!("1.0");
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "supported version");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

/// The members are checked only after the signature, so a record that is
/// not signed by an enrolled key learns nothing about which are allowed,
/// and is not written to the audit log as if its id and issuer were known.
#[test]
fn s4h_members_are_checked_only_after_the_signature() {
    let env = Env::new("s4-order-first");
    let (name, identity) = waiting_run(&env, "s4-order-first");
    let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    record["colour"] = json!("red");

    let stranger = Identity::generate().unwrap();
    let mut from_stranger = record.clone();
    from_stranger["issued_by"]["id"] = json!(stranger.kid);
    let reply = env.send(&json!({ "op": "order", "jws": stranger.sign(&from_stranger) }));
    let error = error_of(&reply);
    assert!(
        error.contains("not enrolled") && !error.contains("colour"),
        "{error}"
    );

    // Signed by the operator, then given a member it did not sign.
    let signed = identity.sign(&order(&name, "kill", &identity.kid, now_ms(), now_ms()));
    let parts: Vec<&str> = signed.split('.').collect();
    let altered = format!(
        "{}.{}.{}",
        parts[0],
        sign::b64url_encode(record.to_string().as_bytes()),
        parts[2]
    );
    let reply = env.send(&json!({ "op": "order", "jws": altered }));
    let error = error_of(&reply);
    assert!(
        error.contains("does not verify") && !error.contains("colour"),
        "{error}"
    );

    let unsigned = env.send(&json!({ "op": "order", "order": record }));
    assert!(error_of(&unsigned).contains("unsigned"));
    assert!(refusals(&env).is_empty(), "{:?}", refusals(&env));
    assert_running(&env);
}

/// A refusal reaches the operator: `hold`, `kill` and `reset` exit non-zero
/// and print the supervisor's reason, and the refusal is in the audit log.
#[test]
fn s4i_a_command_whose_record_is_refused_exits_non_zero_and_says_why() {
    let env = Env::new("s4-cli");
    let (name, identity) = waiting_run(&env, "s4-cli");

    // A second operator holds the run with an epoch later than any the
    // first will use, so the supervisor refuses the first one's reset.
    let responder = Identity::generate().unwrap();
    sign::enrol(&env.paths(), &responder.public_record(), &[Role::Stop]).unwrap();
    let later = now_ms() + 600_000;
    let hold = responder.sign(&order(&name, "hold", &responder.kid, now_ms(), later));
    let reply = env.send(&json!({ "op": "order", "jws": hold }));
    assert_eq!(reply["ok"], true, "{reply}");

    let output = env.killhook(&["reset", &name, "--reason", "let it go"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(7), "{stderr}");
    assert!(stderr.contains("superseded"), "{stderr}");
    assert_eq!(env.run_status().unwrap()["state"], "held");
    let reset = env
        .audit()
        .into_iter()
        .rev()
        .find(|r| r["type"] == "reset")
        .expect("the reset was not logged");
    let logged = refusals(&env);
    let entry = logged
        .iter()
        .find(|r| r["record"] == reset["id"])
        .unwrap_or_else(|| panic!("the refusal was not logged: {logged:?}"));
    assert_eq!(entry["signer"], identity.kid.as_str());
    assert!(
        stderr.contains(entry["reason"].as_str().unwrap()),
        "{stderr}"
    );

    // The operator's key may no longer stop: the supervisor refuses its kill.
    assert!(sign::revoke(&env.paths(), &identity.kid).unwrap());
    sign::enrol(&env.paths(), &identity.public_record(), &[Role::Reset]).unwrap();
    let output = env.killhook(&["kill", &name, "--reason", "stop it"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_ne!(output.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("not enrolled for the stop role"),
        "{stderr}"
    );
    assert!(pids_of(&env.run_status().unwrap())
        .iter()
        .all(|p| !is_dead(*p)));
    // The cleanup kill is signed with this key, so it gets its roles back.
    assert!(sign::revoke(&env.paths(), &identity.kid).unwrap());
    sign::enrol(
        &env.paths(),
        &identity.public_record(),
        &[Role::Stop, Role::Reset],
    )
    .unwrap();
}

// ---- T: the values a record's members may take (D-91) ----

#[test]
fn t1_a_record_whose_issuer_type_is_not_allowed_is_refused() {
    let env = Env::new("t-issuer");
    let (name, identity) = waiting_run(&env, "t-issuer");
    // An issuer type the draft does not have.
    let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    record["issued_by"]["type"] = json!("robot");
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "issuer type");
    assert_running(&env);

    // A reset must be issued by an operator (draft Section 9).
    hold_run(&env, &name, &identity);
    let mut record = reset_record(&name, "x-trule", &identity.kid, now_ms());
    record["issued_by"]["type"] = json!("rule");
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&record) }));
    assert_refused(&env, &reply, &record, &identity.kid, "operator");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

/// An order whose level is not applied is refused before it is accepted:
/// its id stays unused and the run's epoch does not rise, so a later reset
/// is not superseded by it.
#[test]
fn t2_an_order_whose_level_is_not_applied_leaves_no_trace() {
    let env = Env::new("t-level");
    let (name, identity) = waiting_run(&env, "t-level");
    hold_run(&env, &name, &identity);
    let later = now_ms() + 600_000;
    // A throttle is built (item X2), but this run was started without
    // `--throttle-rate`, so it cannot apply one (D-180).
    for (level, says) in [("throttle", "--throttle-rate"), ("pause", "unknown level")] {
        let mut record = order(&name, level, &identity.kid, now_ms(), later);
        record["id"] = json!(format!("o-t{level}"));
        let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
        assert_refused(&env, &reply, &record, &identity.kid, says);
    }
    // Its epoch is not the run's: a reset issued before it still applies.
    let reset = reset_record(&name, "x-tlevel", &identity.kid, now_ms());
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&reset) }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_running(&env);
    // Its id is unused: an order with the same id is applied.
    let mut hold = order(&name, "hold", &identity.kid, now_ms(), now_ms());
    hold["id"] = json!("o-tthrottle");
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&hold) }));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

#[test]
fn t3_issued_at_and_require_must_be_well_formed() {
    let env = Env::new("t-fields");
    let (name, identity) = waiting_run(&env, "t-fields");
    let mut cases = Vec::new();
    let mut bad_time = order(&name, "kill", &identity.kid, now_ms(), now_ms());
    bad_time["issued_at"] = json!("yesterday");
    cases.push((bad_time, "issued_at"));
    let mut no_time = order(&name, "kill", &identity.kid, now_ms(), now_ms() + 1);
    no_time.as_object_mut().unwrap().remove("issued_at");
    cases.push((no_time, "issued_at"));
    let mut bad_stage = order(&name, "kill", &identity.kid, now_ms(), now_ms() + 2);
    bad_stage["require"] = json!("terminated");
    cases.push((bad_stage, "require"));
    let mut no_stage = order(&name, "kill", &identity.kid, now_ms(), now_ms() + 3);
    no_stage.as_object_mut().unwrap().remove("require");
    cases.push((no_stage, "require"));
    for (record, says) in &cases {
        let reply = env.send(&json!({ "op": "order", "jws": identity.sign(record) }));
        assert_refused(&env, &reply, record, &identity.kid, says);
        assert_running(&env);
    }

    hold_run(&env, &name, &identity);
    let mut reset = reset_record(&name, "x-ttime", &identity.kid, now_ms());
    reset["issued_at"] = json!("2026-13-01T00:00:00Z");
    let reply = env.send(&json!({ "op": "reset", "jws": identity.sign(&reset) }));
    assert_refused(&env, &reply, &reset, &identity.kid, "issued_at");
    assert_eq!(env.run_status().unwrap()["state"], "held");
}

#[test]
fn t4_an_invalid_target_is_refused_as_invalid() {
    let env = Env::new("t-target");
    let (name, identity) = waiting_run(&env, "t-target");
    for (target, epoch) in [
        ("coder", 0),
        ("anl://Alex/coder", 1),
        ("anl://alex//coder", 2),
    ] {
        let mut record = order(&name, "kill", &identity.kid, now_ms(), now_ms() + epoch);
        record["target"] = json!(target);
        let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
        assert_refused(
            &env,
            &reply,
            &record,
            &identity.kid,
            "not a valid name or prefix",
        );
        assert_running(&env);
    }
    // A valid name that does not cover the run still says so.
    let record = order(
        "anl://someone/else",
        "kill",
        &identity.kid,
        now_ms(),
        now_ms() + 3,
    );
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&record) }));
    assert_refused(
        &env,
        &reply,
        &record,
        &identity.kid,
        "does not cover this run",
    );
    assert_running(&env);
}

// ---- U: a hold arriving after a kill (D-96) ----

#[test]
fn u_a_hold_after_a_kill_is_refused_and_never_reported_held() {
    let env = Env::new("u-hold-after-kill");
    env.start("u-hold-after-kill", "sh", "children.sh");
    env.wait_for_run();
    let (alpha, alpha_pids) = env.wait_for_child("/alpha", 3);
    let output = env.killhook(&["kill", &alpha, "--reason", "alpha misbehaved"]);
    assert!(output.status.success(), "{output:?}");
    wait_dead(&alpha_pids);

    // vf refuses at once, and leaves the latch as it is.
    let output = env.killhook(&["hold", &alpha, "--reason", "look at it"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3), "{stderr}");
    assert!(stderr.contains("already killed"), "{stderr}");
    let status = env.killhook(&["status", "--json"]);
    let status: Value = serde_json::from_slice(&status.stdout).unwrap();
    let latch = status["latches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == alpha.as_str())
        .cloned()
        .expect("the latch is gone");
    assert_eq!(latch["state"], "killed", "{latch}");

    // The supervisor refuses it too, sent straight to its socket.
    let (identity, _) = sign::load_or_create_identity(&env.paths()).unwrap();
    let hold = order(&alpha, "hold", &identity.kid, now_ms(), now_ms());
    let reply = env.send(&json!({ "op": "order", "jws": identity.sign(&hold) }));
    assert_refused(&env, &reply, &hold, &identity.kid, "already killed");
    assert_eq!(reply["latched"], true, "{reply}");
    assert_eq!(env.child_state(&alpha).as_deref(), Some("killed"));
    assert!(
        !env.reports().iter().any(|r| r["result"] == "held"),
        "{:?}",
        env.reports()
    );
}

// ---- #105: a reset every run accepted, whose latch was not removed ----

/// The latches directory's mode, set and given back: one its owner cannot
/// write keeps a reset from removing a latch. `vf` makes it 0700 again at
/// start (`Paths::ensure`), so a test sets it while the reset is stopped.
fn latches_mode(env: &Env, mode: u32) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    let dir = env.paths().latches();
    let was = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    fs::set_permissions(&dir, fs::Permissions::from_mode(mode)).unwrap();
    was
}

fn status_latches(env: &Env) -> Vec<Value> {
    let output = env.killhook(&["status", "--json"]);
    let status: Value = serde_json::from_slice(&output.stdout).unwrap();
    status["latches"].as_array().unwrap().clone()
}

/// A held run, and a reset of it started in the background and stopped by
/// `KILLHOOK_TEST_PAUSE_BEFORE_UNLATCH` once its supervisor has accepted
/// it, before the latch is removed (D-269). Returns the run's name, the
/// reset's `vf`, the pause file and the reset's id.
fn reset_stopped_before_unlatch(env: &Env, label: &str) -> (String, Child, PathBuf, String) {
    let (name, _) = waiting_run(env, label);
    let held = env.killhook(&["hold", &name, "--reason", "look"]);
    assert!(held.status.success(), "{held:?}");
    assert_eq!(env.run_status().unwrap()["state"], "held");
    let pause = env.root.join("unlatch-pause");
    let reset = env
        .vf()
        .env("KILLHOOK_TEST_PAUSE_BEFORE_UNLATCH", &pause)
        .args(["killhook", "reset", &name, "--reason", "carry on"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the reset to stop before it removes the latch", || {
        pause.exists().then_some(())
    });
    let id = env
        .audit()
        .into_iter()
        .rfind(|r| r["type"] == "reset")
        .expect("the reset is in the log")["id"]
        .as_str()
        .unwrap()
        .to_string();
    (name, reset, pause, id)
}

/// The latch on `name` keeps its state, `held`, and `status` shows it with
/// reset `id`, which resumed `name`.
fn assert_shown_with_reset(env: &Env, name: &str, id: &str) {
    let latches = status_latches(env);
    let entry = latches
        .iter()
        .find(|l| l["name"] == name)
        .expect("the latch stays");
    assert_eq!(entry["state"], "held", "{entry}");
    assert_eq!(
        entry["unfinished_reset"],
        json!({ "id": id, "resumed": [name] }),
        "{entry}"
    );
    let shown = String::from_utf8_lossy(&env.killhook(&["status"]).stdout).into_owned();
    assert!(
        shown.contains(&format!(
            "reset {id} covers this latch and was accepted, but the latch stays: {name} resumed"
        )) && shown.contains(&format!("`vf killhook reset {name}` removes the latch")),
        "{shown}"
    );
}

/// Another reset removes the latch, and a hold set after it shows no reset.
fn assert_another_reset_finishes(env: &Env, name: &str) {
    let again = env.killhook(&["reset", name, "--reason", "finish it"]);
    assert!(again.status.success(), "{again:?}");
    assert!(
        String::from_utf8_lossy(&again.stdout).contains(&format!("{name} unlatched")),
        "{again:?}"
    );
    assert!(
        !status_latches(env).iter().any(|l| l["name"] == name),
        "the latch stays"
    );
    assert_running(env);

    let held = env.killhook(&["hold", name, "--reason", "look again"]);
    assert!(held.status.success(), "{held:?}");
    let latches = status_latches(env);
    let entry = latches
        .iter()
        .find(|l| l["name"] == name)
        .expect("the new hold's latch");
    assert!(entry.get("unfinished_reset").is_none(), "{entry}");
    let shown = String::from_utf8_lossy(&env.killhook(&["status"]).stdout).into_owned();
    assert!(
        !shown.contains("covers this latch and was accepted"),
        "{shown}"
    );
}

/// #105: every supervisor accepted the reset and resumed its run, and `vf`
/// is lost before it removes the latch. The run is running and its latch
/// stays, so the gate refuses its calls on checked routes and nothing new
/// starts beneath it. `status` shows the latch with the reset its run
/// accepted, while the reset waits and after `vf` is lost, until another
/// reset removes the latch. A latch set after that is not shown with it
/// (D-269).
#[test]
fn a_reset_its_runs_accepted_whose_latch_stays_is_shown_until_another_reset() {
    let env = Env::new("reset-unfinished");
    let (name, mut reset, pause, id) = reset_stopped_before_unlatch(&env, "unfinished");
    assert_running(&env);
    assert_shown_with_reset(&env, &name, &id);

    // `vf` is lost there.
    reset.kill().unwrap();
    reset.wait().unwrap();
    let _ = fs::remove_file(&pause);
    assert_running(&env);
    assert_shown_with_reset(&env, &name, &id);

    assert_another_reset_finishes(&env, &name);
}

/// #105: every supervisor accepted the reset, and the latch cannot be
/// removed after. The reset says so, that the same reset again removes it,
/// and exits 1; `status` shows the latch with the reset (D-269).
#[test]
fn a_reset_whose_latch_cannot_be_removed_after_its_runs_accepted_says_so() {
    let env = Env::new("reset-unremoved");
    let (name, reset, pause, id) = reset_stopped_before_unlatch(&env, "unremoved");
    let was = latches_mode(&env, 0o500);
    fs::remove_file(&pause).unwrap();
    let output = reset.wait_with_output().unwrap();
    latches_mode(&env, was);
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{stdout} {stderr}");
    assert!(stdout.contains(&format!("{name} resumed")), "{stdout}");
    assert!(
        stderr.contains(&format!("every running agent accepted the reset {id}"))
            && stderr.contains(&format!("the latch on {name} could not be removed"))
            && stderr.contains(&format!("`vf killhook reset {name}` again removes it")),
        "{stderr}"
    );
    assert_running(&env);
    assert_shown_with_reset(&env, &name, &id);

    assert_another_reset_finishes(&env, &name);
}
