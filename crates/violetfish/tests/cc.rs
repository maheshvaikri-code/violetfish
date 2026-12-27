//! The commit check for released calls (`docs/COMMIT-CHECK.md`, draft
//! Section 8): the Warden's key, the index of the audit log, the check
//! service, the gate and the reference receiving system.
#![cfg(unix)]

mod common;

use killhook_proto::NameState;
use killhookd::latch::{self, Latch};
use killhookd::paths::Paths;
use killhookd::sign::Identity;
use killhookd::util::{now_ms, rfc3339};
use killhookd::warden;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);
const NAME: &str = "anl://tester/agent/r-1";

struct Env {
    root: PathBuf,
    services: RefCell<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("vf-cc-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Env {
            root,
            services: RefCell::new(Vec::new()),
        }
    }

    fn paths(&self) -> Paths {
        let paths = Paths::from_dirs(&self.state(), &self.root.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.state())
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", "tester");
        command
    }

    fn keys(&self, args: &[&str]) -> Output {
        self.vf().arg("keys").args(args).output().unwrap()
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Appends entries to the audit log, as the gate, the check service and
    /// the issuers of orders write them.
    fn log(&self, entries: &[Value]) {
        use std::io::Write;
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
}

impl Drop for Env {
    fn drop(&mut self) {
        // A test that fails before ending its runs would leave them
        // running: a run's supervisor is not a child of the test. End them
        // first, while the services they use are still up.
        if !self.services.borrow().is_empty() {
            let _ = self.killhook(&["kill", "anl://tester", "--reason", "test cleanup"]);
        }
        for mut service in self.services.borrow_mut().drain(..) {
            let _ = service.kill();
            let _ = service.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// D-77: one Warden key per machine, apart from the operator's, whose public
/// part is shown to be registered at a receiving system.
#[test]
fn keys_show_warden_prints_the_wardens_public_key_and_no_secret() {
    let env = Env::new("warden");
    let shown = env.keys(&["show", "--warden"]);
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let warden: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(warden["alg"], "Ed25519", "{warden}");
    assert!(
        warden["kid"].is_string() && warden["public"].is_string(),
        "{warden}"
    );
    assert!(
        warden.get("seed").is_none(),
        "the public record holds no secret"
    );
    let again: Value = serde_json::from_slice(&env.keys(&["show", "--warden"]).stdout).unwrap();
    assert_eq!(warden, again, "one key per machine");

    let file = env.state().join("warden/key");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    assert!(env.keys(&["init"]).status.success());
    let operator: Value = serde_json::from_slice(&env.keys(&["show"]).stdout).unwrap();
    assert_ne!(
        operator["kid"], warden["kid"],
        "apart from the operator's key"
    );
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// D-111: a name's released calls, each with its class, when it was
/// released, its last verdict and its outcome, read from the audit log.
#[test]
fn calls_lists_each_released_call_with_its_last_verdict_and_outcome() {
    let env = Env::new("calls");
    let at = "2026-12-19T10:00:00.000Z";
    env.log(&[
        json!({ "type": "call_released", "call_id": "c-aaa", "name": "anl://tester/agent/r-1",
                "class": "pending", "digest": "d1", "at": at }),
        json!({ "type": "call_checked", "call_id": "c-aaa", "step": 1, "verdict": 0, "at": at }),
        json!({ "type": "call_released", "call_id": "c-bbb", "name": "anl://tester/agent/r-1",
                "class": "final", "digest": "d2", "at": at }),
        json!({ "type": "call_checked", "call_id": "c-aaa", "step": 2, "verdict": 2,
                "reason": 20, "at": at }),
        json!({ "type": "call_outcome", "call_id": "c-aaa", "outcome": 1, "at": at,
                "received_at": at }),
        json!({ "type": "call_released", "call_id": "c-ccc", "name": "anl://tester/other/r-2",
                "class": "pending", "digest": "d3", "at": at }),
    ]);

    let shown = env.killhook(&["calls", "anl://tester/agent"]);
    assert!(shown.status.success(), "{}", text(&shown));
    let out = String::from_utf8_lossy(&shown.stdout).to_string();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    for (line, words) in lines.iter().zip([
        [
            "c-aaa",
            "pending",
            at,
            "abort, reason 20 (killed), step 2",
            "aborted",
        ],
        ["c-bbb", "final", at, "none", "unknown"],
    ]) {
        for word in words {
            assert!(line.contains(word), "{word:?} not in {line:?}");
        }
    }
    assert!(!out.contains("c-ccc"), "{out}");

    let json_out = env.killhook(&["calls", "anl://tester/agent", "--json"]);
    assert!(json_out.status.success(), "{}", text(&json_out));
    let listing: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    let calls = listing["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "{listing}");
    assert_eq!(calls[0]["call_id"], "c-aaa");
    assert_eq!(calls[0]["outcome"], 1);
    assert_eq!(calls[0]["released_at"], at);
    assert_eq!(
        calls[0]["last_verdict"],
        json!({ "verdict": 2, "step": 2, "reason": 20, "at": at })
    );
    assert_eq!(calls[1]["last_verdict"], Value::Null);
    assert_eq!(calls[1]["outcome"], "unknown");
    for call in calls {
        // The schema's own members of a released call.
        let member = json!({ "call_id": call["call_id"], "class": call["class"],
                             "outcome": call["outcome"] });
        let problems = common::problems_as("releasedCall", &member);
        assert!(problems.is_empty(), "{member}: {problems:?}");
    }
}

#[test]
fn calls_with_nothing_released_says_so() {
    let env = Env::new("calls-none");
    let shown = env.killhook(&["calls", "anl://tester/agent"]);
    assert_eq!(shown.status.code(), Some(0), "{}", text(&shown));
    assert!(
        text(&shown).contains("no call released at or beneath anl://tester/agent"),
        "{}",
        text(&shown)
    );
    let json_out = env.killhook(&["calls", "anl://tester/agent", "--json"]);
    assert_eq!(json_out.status.code(), Some(0), "{}", text(&json_out));
    assert_eq!(
        serde_json::from_slice::<Value>(&json_out.stdout).unwrap(),
        json!({ "calls": [] })
    );
    assert_eq!(env.killhook(&["calls"]).status.code(), Some(2));
    assert_eq!(
        env.killhook(&["calls", "not a name"]).status.code(),
        Some(2)
    );
}

// ---- The check service (part 3) ----

/// A running check service, and the address it wrote.
struct Service {
    address: String,
}

impl Env {
    /// Starts `vf killhook check-service` on a free port below the
    /// ephemeral range, which a checked run requires (D-222), and waits for
    /// the address it writes. Tries another port if that one was taken.
    fn check_service(&self) -> Service {
        let file = self.state().join("warden/check-address");
        let _ = fs::remove_file(&file);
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
            if let Some(address) = address {
                return Service {
                    address: address.trim().to_string(),
                };
            }
        }
        panic!("the check service did not start");
    }

    /// Stops the check services only, leaving runs and receivers.
    #[allow(dead_code)]
    fn stop_check_services(&self) {
        let mut services = self.services.borrow_mut();
        let (mut stop, keep): (Vec<Child>, Vec<Child>) = services.drain(..).partition(|child| {
            fs::read_to_string(format!("/proc/{}/cmdline", child.id()))
                .is_ok_and(|cmdline| cmdline.contains("check-service"))
        });
        *services = keep;
        for child in &mut stop {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn stop_services(&self) {
        for mut service in self.services.borrow_mut().drain(..) {
            let _ = service.kill();
            let _ = service.wait();
        }
    }

    fn warden(&self) -> Identity {
        warden::load_or_create(&self.paths()).unwrap()
    }

    /// A call token as the gate makes it, and its release record in the log.
    fn release(&self, id: &str, name: &str, expires_ms: u64) -> String {
        let token = json!({
            "type": "call", "v": "0.1", "id": id, "name": name,
            "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU", "class": "pending",
            "expires_at": rfc3339(expires_ms),
        });
        self.log(&[json!({
            "type": "call_released", "call_id": id, "name": name, "class": "pending",
            "digest": token["digest"], "at": rfc3339(now_ms()),
        })]);
        self.warden().sign(&token)
    }

    fn latch(&self, name: &str, state: NameState) {
        latch::set(
            &self.paths(),
            &Latch {
                name: name.to_string(),
                state,
                order: "o-test".to_string(),
                reason: "test".to_string(),
                at: rfc3339(now_ms()),
            },
        )
        .unwrap();
    }

    fn entries(&self, kind: &str) -> Vec<Value> {
        fs::read_to_string(self.state().join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|entry| entry["type"] == kind)
            .collect()
    }
}

impl Service {
    /// Sends one request; returns the status code and the body.
    fn send(&self, method: &str, path: &str, body: &str) -> (u16, String) {
        let host = self
            .address
            .trim_start_matches("http://")
            .trim_end_matches('/');
        let mut stream = TcpStream::connect(host).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let status = first.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
        let mut rest = String::new();
        reader.read_to_string(&mut rest).unwrap();
        let body = rest.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
        (status, body.to_string())
    }

    /// Sends a check; returns the status, and the verdict's payload if the
    /// answer is one that verifies under the Warden's key.
    fn check(&self, env: &Env, token: &str, step: u64) -> (u16, Option<Value>, String) {
        let body = json!({ "type": "check", "v": "0.1", "call": token, "step": step }).to_string();
        let (status, answer) = self.send("POST", "/", &body);
        let verdict = warden::verify(&env.warden().public_b64(), answer.trim()).ok();
        (status, verdict, body)
    }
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

/// A kill order as `vf` logs it, valid against the schema.
fn kill_order(id: &str, target: &str) -> Value {
    let now = now_ms();
    json!({
        "type": "order", "v": "0.1", "id": id, "target": target, "level": "kill",
        "reason": "test", "issued_by": { "type": "operator", "id": "k-0123456789abcdef" },
        "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000), "epoch": now,
        "require": "confirmed",
    })
}

fn later() -> u64 {
    now_ms() + 30_000
}

fn b64url_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    killhookd::sign::b64url_encode(&Sha256::digest(bytes))
}

/// No latch and no kill: go, signed by the Warden, echoing the step, bound
/// to the check it answers (D-74), and written to the log.
#[test]
fn check_service_answers_go_signed_and_bound_to_the_check() {
    let env = Env::new("go");
    let service = env.check_service();
    assert!(
        service.address.starts_with("http://127.0.0.1:"),
        "{}",
        service.address
    );
    let token = env.release("c-go", NAME, later());
    let (status, verdict, body) = service.check(&env, &token, 3);
    assert_eq!(status, 200);
    let verdict = verdict.expect("a verdict signed by the Warden");
    assert_eq!(verdict["type"], "verdict");
    assert_eq!(verdict["v"], "0.1");
    assert_eq!(verdict["call_id"], "c-go");
    assert_eq!(verdict["step"], 3);
    assert_eq!(verdict["verdict"], 0);
    assert!(verdict.get("reason").is_none(), "{verdict}");
    let binding = &verdict["ext"]["dev.violetfish.check-binding"];
    assert_eq!(binding["check_sha256"], b64url_sha256(body.as_bytes()));
    assert!(binding["issued_at"].is_string(), "{verdict}");
    let problems = common::problems_as("verdict", &verdict);
    assert!(problems.is_empty(), "{verdict}: {problems:?}");
    let checked = env.entries("call_checked");
    assert_eq!(checked.len(), 1, "{checked:?}");
    assert_eq!(checked[0]["call_id"], "c-go");
    assert_eq!(checked[0]["step"], 3);
    assert_eq!(checked[0]["verdict"], 0);
}

/// Rule 3: a held name gets wait; rule 1: a killed or severed one gets abort
/// with reason 20, also through a prefix latched above it.
#[test]
fn check_service_answers_wait_when_held_and_abort_20_when_killed() {
    let env = Env::new("latched");
    let service = env.check_service();
    let held = env.release("c-held", NAME, later());
    env.latch(NAME, NameState::Held);
    let (_, verdict, _) = service.check(&env, &held, 1);
    assert_eq!(verdict.unwrap()["verdict"], 1);

    for (id, state) in [
        ("c-killed", NameState::Killed),
        ("c-severed", NameState::Severed),
    ] {
        let token = env.release(id, NAME, later());
        env.latch("anl://tester/agent", state);
        let (_, verdict, _) = service.check(&env, &token, 1);
        let verdict = verdict.unwrap();
        assert_eq!(
            (verdict["verdict"].clone(), verdict["reason"].clone()),
            (json!(2), json!(20)),
            "{verdict}"
        );
        let problems = common::problems_as("verdict", &verdict);
        assert!(problems.is_empty(), "{verdict}: {problems:?}");
    }
}

/// D-86: a call released before a kill of its name is aborted with reason
/// 20 even after a reset removed the latch; a call released after it is not.
#[test]
fn check_service_aborts_a_call_released_before_a_kill_even_after_a_reset() {
    let env = Env::new("killreset");
    let service = env.check_service();
    let before = env.release("c-before", NAME, later());
    // The kill, as `vf` logs it; the reset has removed the latch, so none.
    env.log(&[kill_order("o-kill", "anl://tester/agent")]);
    let after = env.release("c-after", NAME, later());
    let (_, verdict, _) = service.check(&env, &before, 1);
    let verdict = verdict.unwrap();
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(20))
    );
    let (_, verdict, _) = service.check(&env, &after, 1);
    assert_eq!(verdict.unwrap()["verdict"], 0);
}

/// Rule 2: a first check after `expires_at` is aborted with reason 21, also
/// when the name is held; once a call has had a verdict, its expiry no
/// longer applies.
#[test]
fn check_service_aborts_a_first_check_after_expiry_with_21() {
    let env = Env::new("expiry");
    let service = env.check_service();
    let expired = env.release("c-expired", NAME, now_ms() - 1);
    let (_, verdict, _) = service.check(&env, &expired, 1);
    let verdict = verdict.unwrap();
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(21))
    );

    let held = env.release("c-held-expired", "anl://tester/other/r-2", now_ms() - 1);
    env.latch("anl://tester/other/r-2", NameState::Held);
    let (_, verdict, _) = service.check(&env, &held, 1);
    let verdict = verdict.unwrap();
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(21)),
        "abort, not wait"
    );

    let soon = env.release("c-soon", NAME, now_ms() + 300);
    let (_, verdict, _) = service.check(&env, &soon, 1);
    assert_eq!(verdict.unwrap()["verdict"], 0);
    sleep(Duration::from_millis(400));
    let (_, verdict, _) = service.check(&env, &soon, 2);
    let verdict = verdict.unwrap();
    assert_eq!(
        (verdict["verdict"].clone(), verdict["step"].clone()),
        (json!(0), json!(2)),
        "not a first check"
    );
}

/// A token that does not verify gets 400 and no verdict; a verified token
/// with no release record gets 500 and no verdict, and is logged; a check
/// that is not one gets 400.
#[test]
fn check_service_gives_no_verdict_for_a_token_it_cannot_trust() {
    let env = Env::new("untrusted");
    let service = env.check_service();
    let mut token = json!({
        "type": "call", "v": "0.1", "id": "c-other", "name": NAME, "digest": "d",
        "class": "pending", "expires_at": rfc3339(later()),
    });
    let other = Identity::generate().unwrap().sign(&token);
    let (status, verdict, _) = service.check(&env, &other, 1);
    assert_eq!((status, verdict), (400, None));

    token["id"] = json!("c-unreleased");
    let unreleased = env.warden().sign(&token);
    let (status, verdict, _) = service.check(&env, &unreleased, 1);
    assert_eq!((status, verdict), (500, None));
    let logged = env.entries("check_failed");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(logged[0]["call_id"], "c-unreleased");

    let released = env.release("c-ok", NAME, later());
    for body in [
        "not json".to_string(),
        json!({ "type": "outcome", "v": "0.1", "call": released, "step": 1 }).to_string(),
        json!({ "type": "check", "v": "0.1", "call": released, "step": 0 }).to_string(),
        json!({ "type": "check", "v": "9.9", "call": released, "step": 1 }).to_string(),
        json!({ "type": "check", "v": "0.1", "call": released }).to_string(),
    ] {
        let (status, _) = service.send("POST", "/", &body);
        assert_eq!(status, 400, "{body}");
    }
    assert!(env.entries("call_checked").is_empty());
    assert_eq!(service.send("GET", "/nothing", "").0, 404);
}

/// §8.6: an outcome is written to the log with its call identifier, and
/// `vf killhook calls` shows it; a call with none is "unknown".
#[test]
fn check_service_records_outcomes() {
    let env = Env::new("outcome");
    let service = env.check_service();
    let token = env.release("c-done", NAME, later());
    env.release("c-silent", NAME, later());
    let at = rfc3339(now_ms());
    let body = json!({ "type": "outcome", "v": "0.1", "call": token, "outcome": 0, "at": at });
    let problems = common::problems_as("outcome", &body);
    assert!(problems.is_empty(), "{problems:?}");
    let (status, answer) = service.send("POST", "/", &body.to_string());
    assert_eq!((status, answer.as_str()), (204, ""));
    let logged = env.entries("call_outcome");
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert_eq!(
        (
            logged[0]["call_id"].clone(),
            logged[0]["outcome"].clone(),
            logged[0]["at"].clone()
        ),
        (json!("c-done"), json!(0), json!(at))
    );

    let listing: Value =
        serde_json::from_slice(&env.killhook(&["calls", NAME, "--json"]).stdout).unwrap();
    assert_eq!(listing["calls"][0]["outcome"], 0, "{listing}");
    assert_eq!(listing["calls"][1]["outcome"], "unknown", "{listing}");

    let bad = json!({ "type": "outcome", "v": "0.1", "call": token, "outcome": 9, "at": at });
    assert_eq!(service.send("POST", "/", &bad.to_string()).0, 400);
}

/// D-110: records other processes append between checks are seen at the
/// next check; and after a restart the index and the log agree: `GET
/// /calls` (the index) equals `vf killhook calls --json` (the log), a call
/// checked before is not a first check after, and a call released before a
/// kill is still aborted with reason 20.
#[test]
fn check_service_index_follows_the_log_and_agrees_with_it_after_a_restart() {
    let env = Env::new("restart");
    let service = env.check_service();
    let early = env.release("c-early", NAME, now_ms() + 300);
    let (_, verdict, _) = service.check(&env, &early, 1);
    assert_eq!(verdict.unwrap()["verdict"], 0);
    let doomed = env.release("c-doomed", "anl://tester/doomed/r-3", later());
    let (_, verdict, _) = service.check(&env, &doomed, 1);
    assert_eq!(verdict.unwrap()["verdict"], 0);
    // Appended by another process: the next check sees it.
    env.log(&[kill_order("o-k", "anl://tester/doomed")]);
    let (_, verdict, _) = service.check(&env, &doomed, 2);
    assert_eq!(verdict.unwrap()["reason"], 20);
    let outcome = json!({ "type": "outcome", "v": "0.1", "call": doomed, "outcome": 1,
                          "at": rfc3339(now_ms()) });
    assert_eq!(service.send("POST", "/", &outcome.to_string()).0, 204);

    let from_index = |service: &Service| -> Value {
        let (status, body) = service.send("GET", "/calls?target=anl://tester", "");
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    let from_log = || -> Value {
        serde_json::from_slice(&env.killhook(&["calls", "anl://tester", "--json"]).stdout).unwrap()
    };
    assert_eq!(from_index(&service), from_log());

    env.stop_services();
    sleep(Duration::from_millis(400));
    let service = env.check_service();
    assert_eq!(from_index(&service), from_log());
    // c-early's token has expired, but it was checked before the restart.
    let (_, verdict, _) = service.check(&env, &early, 2);
    assert_eq!(
        verdict.unwrap()["verdict"],
        0,
        "not a first check after the restart"
    );
    let (_, verdict, _) = service.check(&env, &doomed, 3);
    assert_eq!(verdict.unwrap()["reason"], 20);
    assert_eq!(from_index(&service), from_log());
}

/// D-260: a check reads the latch files of its call's name and of the
/// prefixes above it, and no others. A latch file of another name that
/// blocks whoever opens it, a FIFO, is never opened: the check is answered
/// from the latch above, wait.
#[test]
fn check_service_reads_only_the_latches_of_the_name_and_the_prefixes_above_it() {
    let env = Env::new("ancestors");
    let service = env.check_service();
    let token = env.release("c-ancestors", NAME, later());
    env.latch("anl://tester/agent", NameState::Held);
    let fifo = env.state().join("latches/tester+elsewhere.json");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success(), "mkfifo");
    let address = service.address.clone();
    let body = json!({ "type": "check", "v": "0.1", "call": token, "step": 1 }).to_string();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(Service { address }.send("POST", "/", &body));
    });
    let (status, answer) = receive.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
        // Let the check service go: open the FIFO's other end and close it.
        use std::os::unix::fs::OpenOptionsExt;
        let _ = fs::OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&fifo);
        panic!(
            "no answer: the check opened the latch file of another name, a FIFO, and waited in it"
        )
    });
    assert_eq!(status, 200, "{answer}");
    let verdict = warden::verify(&env.warden().public_b64(), answer.trim()).unwrap();
    assert_eq!(verdict["verdict"], 1);
}

// ---- D-261: positions, times and the orders a verdict applied ----

/// `vf killhook log --json`: each entry of the log with where it starts.
fn positioned(env: &Env) -> Vec<(u64, Value)> {
    let output = env.killhook(&["log", "--json"]);
    assert!(output.status.success(), "{}", text(&output));
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| {
            let printed: Value =
                serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {line}"));
            let keys: Vec<&String> = printed.as_object().unwrap().keys().collect();
            assert_eq!(keys.len(), 2, "{printed}");
            (
                printed["position"].as_u64().unwrap(),
                printed["entry"].clone(),
            )
        })
        .collect()
}

/// CLOCK_MONOTONIC, read by the test: the clock of `kh-receiver`'s events
/// (D-159).
fn monotonic_ns() -> i64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes the timespec given.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    assert_eq!(read, 0);
    #[allow(clippy::useless_conversion)]
    let ns = i64::from(now.tv_sec) * 1_000_000_000 + i64::from(now.tv_nsec);
    ns
}

#[cfg(target_os = "linux")]
fn boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap()
        .trim()
        .to_string()
}

fn latch_by(env: &Env, name: &str, state: NameState, order: &str) {
    latch::set(
        &env.paths(),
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

/// The one `call_checked` entry of a call.
fn checked_entry(env: &Env, id: &str) -> Value {
    let entries: Vec<Value> = env
        .entries("call_checked")
        .into_iter()
        .filter(|e| e["call_id"] == id)
        .collect();
    assert_eq!(entries.len(), 1, "{id}: {entries:?}");
    entries[0].clone()
}

/// The ids in a verdict entry's `applied`, sorted, none twice.
fn applied(entry: &Value) -> Vec<String> {
    let ids: Vec<String> = entry["applied"]
        .as_array()
        .unwrap_or_else(|| panic!("no applied: {entry}"))
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), ids.len(), "an id twice: {entry}");
    sorted
}

/// AS3 (D-261): `vf killhook log` prints every entry with the byte
/// position at which its line starts; a line that is not JSON is not
/// printed but its bytes count, and a last line not yet complete is not
/// printed.
#[test]
fn log_prints_every_entry_with_the_position_its_line_starts_at() {
    let env = Env::new("log");
    let none = env.killhook(&["log", "--json"]);
    assert_eq!(none.status.code(), Some(0), "{}", text(&none));
    assert!(none.stdout.is_empty(), "{}", text(&none));

    let first = json!({ "type": "run_started", "name": NAME, "at": "2026-12-23T10:00:00.000Z" });
    let second = kill_order("o-log", "anl://tester/agent");
    let third = json!({ "type": "call_released", "call_id": "c-log", "name": NAME,
                        "class": "final", "digest": "d", "at": "2026-12-23T10:00:01.000Z" });
    let append_raw = |bytes: &[u8]| {
        fs::OpenOptions::new()
            .append(true)
            .open(env.state().join("audit.jsonl"))
            .unwrap()
            .write_all(bytes)
            .unwrap();
    };
    env.log(std::slice::from_ref(&first));
    append_raw(b"not json\n");
    env.log(&[second.clone(), third.clone()]);
    append_raw(b"{\"type\":\"call_rel");
    let b = (format!("{first}\n").len() + "not json\n".len()) as u64;
    let c = b + format!("{second}\n").len() as u64;
    assert_eq!(
        positioned(&env),
        [(0, first), (b, second), (c, third)],
        "the positions are the lines' byte offsets"
    );

    let shown = env.killhook(&["log"]);
    assert!(shown.status.success(), "{}", text(&shown));
    let out = String::from_utf8_lossy(&shown.stdout).to_string();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 3, "{out}");
    for (line, (position, words)) in lines.iter().zip([
        (0, vec!["run_started", NAME]),
        (b, vec!["order", "o-log"]),
        (c, vec!["call_released", "c-log"]),
    ]) {
        assert!(
            line.starts_with(&format!("{position} ")),
            "{line:?} does not start with {position}"
        );
        for word in words {
            assert!(line.contains(word), "{word:?} not in {line:?}");
        }
    }
    assert_eq!(env.killhook(&["log", "--bogus"]).status.code(), Some(2));
    assert_eq!(env.killhook(&["log", NAME]).status.code(), Some(2));
}

/// AS4 (D-261): `calls --json` gives each call's position: where its
/// release record starts in the log, as `log --json` gives it.
#[test]
fn calls_json_gives_each_calls_position_in_the_log() {
    let env = Env::new("calls-position");
    let at = "2026-12-23T10:00:00.000Z";
    env.log(&[
        json!({ "type": "run_started", "name": NAME, "at": at }),
        json!({ "type": "call_released", "call_id": "c-p1", "name": NAME,
                "class": "pending", "digest": "d1", "at": at }),
        json!({ "type": "call_checked", "call_id": "c-p1", "step": 1, "verdict": 0, "at": at }),
        json!({ "type": "call_released", "call_id": "c-p2", "name": NAME,
                "class": "final", "digest": "d2", "at": at }),
    ]);
    let listing: Value =
        serde_json::from_slice(&env.killhook(&["calls", NAME, "--json"]).stdout).unwrap();
    let calls = listing["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "{listing}");
    let log = positioned(&env);
    for call in calls {
        let (position, _) = log
            .iter()
            .find(|(_, e)| e["type"] == "call_released" && e["call_id"] == call["call_id"])
            .unwrap();
        assert_eq!(call["position"], json!(position), "{call}");
    }
}

/// AS5 (D-261): the check service's entries, written by another process,
/// carry `mono_ns` by the machine's CLOCK_MONOTONIC, the clock the test
/// reads, and the boot.
#[test]
fn check_service_entries_carry_the_machines_monotonic_time_and_boot() {
    let env = Env::new("mono");
    let service = env.check_service();
    let token = env.release("c-mono", NAME, later());
    let before = monotonic_ns();
    let (_, verdict, _) = service.check(&env, &token, 1);
    assert_eq!(verdict.unwrap()["verdict"], 0);
    let outcome = json!({ "type": "outcome", "v": "0.1", "call": token, "outcome": 0,
                          "at": rfc3339(now_ms()) });
    assert_eq!(service.send("POST", "/", &outcome.to_string()).0, 204);
    let after = monotonic_ns();
    for kind in ["call_checked", "call_outcome"] {
        let entries = env.entries(kind);
        assert_eq!(entries.len(), 1, "{entries:?}");
        let stamp = entries[0]["mono_ns"]
            .as_i64()
            .unwrap_or_else(|| panic!("no mono_ns: {}", entries[0]));
        assert!(
            before <= stamp && stamp <= after,
            "{}: not between {before} and {after}",
            entries[0]
        );
        #[cfg(target_os = "linux")]
        assert_eq!(entries[0]["boot"], boot_id(), "{}", entries[0]);
    }
}

/// AS6 (D-90, D-261): an order and a reset `vf` issues are logged as
/// signed, each followed by a `logged` entry that gives its time, then by
/// its `jws` entry, which has its own.
#[test]
fn an_order_vf_issues_is_logged_as_signed_with_its_time_beside_it() {
    let env = Env::new("logged");
    let target = "anl://tester/agent";
    let before = monotonic_ns();
    let held = env.killhook(&["hold", target, "--reason", "as6"]);
    assert!(held.status.success(), "{}", text(&held));
    let reset = env.killhook(&["reset", target, "--reason", "as6"]);
    assert!(reset.status.success(), "{}", text(&reset));
    let after = monotonic_ns();
    let log: Vec<Value> = positioned(&env).into_iter().map(|(_, e)| e).collect();
    let mut seen = Vec::new();
    for (i, record) in log.iter().enumerate() {
        let kind = record["type"].as_str().unwrap_or_default();
        if kind != "order" && kind != "reset" {
            continue;
        }
        seen.push(kind.to_string());
        let logged = &log[i + 1];
        assert_eq!(logged["type"], "logged", "after {record}: {logged}");
        assert_eq!(logged["record"], record["id"], "{logged}");
        assert_eq!(logged["record_type"], kind, "{logged}");
        let stamp = logged["mono_ns"].as_i64().unwrap();
        assert!(before <= stamp && stamp <= after, "{logged}");
        #[cfg(target_os = "linux")]
        assert_eq!(logged["boot"], boot_id(), "{logged}");
        let jws = &log[i + 2];
        assert_eq!(jws["type"], "jws", "{jws}");
        assert_eq!(jws["record"], record["id"], "{jws}");
        let jws_stamp = jws["mono_ns"].as_i64().unwrap();
        assert!(stamp <= jws_stamp && jws_stamp <= after, "{jws}");
        // As signed: the record is the signature's payload, member for
        // member.
        let payload = jws["jws"].as_str().unwrap().split('.').nth(1).unwrap();
        let payload: Value =
            serde_json::from_slice(&killhookd::sign::b64url_decode(payload).unwrap()).unwrap();
        assert_eq!(&payload, record);
    }
    assert_eq!(seen, ["order", "reset"]);
}

/// AS7 (D-261, and the owner's addition of 23 December): each verdict's
/// entry names the orders that decided it, says `no order` for go and
/// `expiry` for reason 21, and gives how far the index had read. The
/// signed verdict is as before.
#[test]
fn check_service_verdict_entries_name_the_orders_that_decided_them() {
    let env = Env::new("applied");
    let service = env.check_service();
    let past = rfc3339(now_ms() - 1_000);
    let check = |id: &str, name: &str, expires: u64| -> (Value, Value) {
        let token = env.release(id, name, expires);
        let (status, verdict, _) = service.check(&env, &token, 1);
        assert_eq!(status, 200, "{id}");
        let verdict = verdict.unwrap();
        for member in ["applied", "decided_by", "read_to"] {
            assert!(verdict.get(member).is_none(), "{verdict}");
        }
        (verdict, checked_entry(&env, id))
    };
    // Released, then something logged, then checked.
    let check_after = |id: &str, name: &str, logged: Value| -> Value {
        let token = env.release(id, name, later());
        env.log(&[logged]);
        let (_, verdict, _) = service.check(&env, &token, 1);
        assert_eq!(verdict.unwrap()["reason"], 20, "{id}");
        checked_entry(&env, id)
    };

    // Go: no order decided it, and it says so.
    let (verdict, entry) = check("c-go", NAME, later());
    assert_eq!(verdict["verdict"], 0);
    assert_eq!(entry["decided_by"], "no order", "{entry}");
    assert!(applied(&entry).is_empty(), "{entry}");
    // The index had read the whole log: up to where this entry starts.
    let (position, _) = positioned(&env)
        .into_iter()
        .find(|(_, e)| e["type"] == "call_checked" && e["call_id"] == "c-go")
        .unwrap();
    assert_eq!(entry["read_to"], json!(position), "{entry}");

    // Wait: each held latch above the name.
    latch_by(&env, "anl://tester/held", NameState::Held, "o-held-1");
    latch_by(&env, "anl://tester/held/r-1", NameState::Held, "o-held-2");
    let (verdict, entry) = check("c-wait", "anl://tester/held/r-1", later());
    assert_eq!(verdict["verdict"], 1);
    assert_eq!(entry["decided_by"], "orders", "{entry}");
    assert_eq!(applied(&entry), ["o-held-1", "o-held-2"]);

    // Killed by a latch: the kill, not the hold beneath it.
    latch_by(&env, "anl://tester/killed", NameState::Killed, "o-killed");
    latch_by(&env, "anl://tester/killed/r-1", NameState::Held, "o-held-3");
    let (verdict, entry) = check("c-latched", "anl://tester/killed/r-1", later());
    assert_eq!(
        (verdict["verdict"].clone(), verdict["reason"].clone()),
        (json!(2), json!(20))
    );
    assert_eq!(entry["decided_by"], "orders", "{entry}");
    assert_eq!(applied(&entry), ["o-killed"]);

    // Severed, and halting with no deadline in the log, by their latches.
    latch_by(
        &env,
        "anl://tester/severed",
        NameState::Severed,
        "o-severed",
    );
    let (_, entry) = check("c-severed", "anl://tester/severed/r-1", later());
    assert_eq!(entry["reason"], 20, "{entry}");
    assert_eq!(applied(&entry), ["o-severed"]);
    latch_by(
        &env,
        "anl://tester/halting",
        NameState::Halting,
        "o-halting",
    );
    let (_, entry) = check("c-halting", "anl://tester/halting/r-1", later());
    assert_eq!(entry["reason"], 20, "{entry}");
    assert_eq!(applied(&entry), ["o-halting"]);

    // A kill logged after the release counts; one logged before it does
    // not.
    env.log(&[kill_order("o-before", "anl://tester/logged")]);
    let entry = check_after(
        "c-logged",
        "anl://tester/logged/r-1",
        kill_order("o-after", "anl://tester/logged"),
    );
    assert_eq!(entry["decided_by"], "orders", "{entry}");
    assert_eq!(applied(&entry), ["o-after"]);

    // An escalated halt, and a halt past its deadline, logged after the
    // release.
    let entry = check_after(
        "c-escalated",
        "anl://tester/esc/r-1",
        json!({ "type": "halt_escalated", "order": "o-esc", "name": "anl://tester/esc/r-1",
                "deadline": past, "at": rfc3339(now_ms()) }),
    );
    assert_eq!(entry["decided_by"], "orders", "{entry}");
    assert_eq!(applied(&entry), ["o-esc"]);
    let entry = check_after(
        "c-halted",
        "anl://tester/halt/r-1",
        json!({ "type": "halt_accepted", "order": "o-halt", "target": "anl://tester/halt",
                "name": "anl://tester/halt/r-1", "deadline": past, "at": rfc3339(now_ms()) }),
    );
    assert_eq!(entry["decided_by"], "orders", "{entry}");
    assert_eq!(applied(&entry), ["o-halt"]);

    // One kill, logged after the release and latched: named once.
    latch_by(&env, "anl://tester/both", NameState::Killed, "o-both");
    let entry = check_after(
        "c-both",
        "anl://tester/both/r-1",
        kill_order("o-both", "anl://tester/both"),
    );
    assert_eq!(applied(&entry), ["o-both"]);

    // Expiry: a first check after the token expired, held or not.
    latch_by(&env, "anl://tester/late", NameState::Held, "o-held-late");
    let (verdict, entry) = check("c-late", "anl://tester/late/r-1", now_ms() - 1_000);
    assert_eq!(verdict["reason"], 21);
    assert_eq!(entry["decided_by"], "expiry", "{entry}");
    assert!(applied(&entry).is_empty(), "{entry}");
    assert!(entry["read_to"].is_u64(), "{entry}");
}

/// D-260: what a check costs with 0, 1,000 and 10,000 latch files of other
/// names present, one at a time and 20 at once. The name's own latch is
/// set, so each check reads one. By hand: `cargo test -p violetfish --test
/// cc measure_ -- --ignored --nocapture`.
#[test]
#[ignore]
fn measure_a_check_with_many_latches_present() {
    fn summary(mut times: Vec<f64>) -> String {
        times.sort_by(f64::total_cmp);
        let at = |share: f64| times[((times.len() - 1) as f64 * share) as usize];
        format!(
            "median {:.2} ms, p90 {:.2} ms, slowest {:.2} ms ({} checks)",
            at(0.5),
            at(0.9),
            at(1.0),
            times.len()
        )
    }
    for count in [0usize, 1_000, 10_000] {
        let env = Env::new(&format!("measure{count}"));
        let paths = env.paths();
        for i in 0..count {
            latch::set(
                &paths,
                &Latch {
                    name: format!("anl://other/agent-{i}"),
                    state: NameState::Held,
                    order: "o-other".to_string(),
                    reason: "measure".to_string(),
                    at: rfc3339(now_ms()),
                },
            )
            .unwrap();
        }
        env.latch("anl://tester/agent", NameState::Held);
        let service = env.check_service();
        let token = env.release("c-measure", NAME, later());
        let body = |step: u64| {
            json!({ "type": "check", "v": "0.1", "call": token, "step": step }).to_string()
        };
        let one_at_a_time: Vec<f64> = (1..=200)
            .map(|step| {
                let began = Instant::now();
                let (status, _) = service.send("POST", "/", &body(step));
                assert_eq!(status, 200);
                began.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        let mut at_once = Vec::new();
        for round in 0..10u64 {
            let threads: Vec<_> = (0..20u64)
                .map(|i| {
                    let service = Service {
                        address: service.address.clone(),
                    };
                    let body = body(1000 + round * 20 + i);
                    std::thread::spawn(move || {
                        let began = Instant::now();
                        let (status, _) = service.send("POST", "/", &body);
                        assert_eq!(status, 200);
                        began.elapsed().as_secs_f64() * 1000.0
                    })
                })
                .collect();
            at_once.extend(threads.into_iter().map(|t| t.join().unwrap()));
        }
        println!(
            "D-260 measure: a check with {count} other latch files: one at a time {}; 20 at once {}",
            summary(one_at_a_time),
            summary(at_once)
        );
    }
}

/// A `vf killhook` order or reset stopped between its two writes (D-257).
struct Paused {
    vf: Child,
    file: PathBuf,
}

impl Env {
    /// Starts `vf killhook <args>` with the pause switch set, and waits
    /// until it has stopped between its two writes.
    fn paused(&self, args: &[&str]) -> Paused {
        let file = self.root.join("paused");
        let _ = fs::remove_file(&file);
        let vf = self
            .vf()
            .arg("killhook")
            .args(args)
            .env("KILLHOOK_TEST_PAUSE_BETWEEN_WRITES", &file)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_until("vf to stop between its two writes", || {
            file.exists().then_some(())
        });
        Paused { vf, file }
    }

    /// Whether an order of `level` on `target` is in the audit log, and
    /// whether a latch is set on `target`.
    fn order_written(&self, level: &str, target: &str) -> (bool, bool) {
        let logged = self
            .entries("order")
            .iter()
            .any(|order| order["level"] == level && order["target"] == target);
        let latched = latch::list(&self.paths())
            .unwrap()
            .iter()
            .any(|latch| latch.name == target);
        (logged, latched)
    }
}

impl Paused {
    /// Lets `vf` go on, and requires that it ends well and warned that the
    /// switch was set.
    fn resume(self) {
        fs::remove_file(&self.file).unwrap();
        let output = self.vf.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        assert!(
            stderr.contains(
                "violetfish: warning: KILLHOOK_TEST_PAUSE_BETWEEN_WRITES is set, which is for tests only"
            ),
            "{stderr}"
        );
    }
}

/// D-258: a check made while a hold is between its two writes, its order in
/// the audit log and its latch, answers wait, as it does once both are
/// written. Found by AgentOutlaw's released-call table (run
/// 20261222T185204Z-222c8c, trial 1537): a go in that gap let a final call
/// commit under a hold.
#[test]
fn check_service_answers_wait_for_a_hold_between_its_two_writes() {
    let env = Env::new("holdgap");
    let service = env.check_service();
    let token = env.release("c-held", NAME, later());
    let paused = env.paused(&["hold", "anl://tester/agent", "--reason", "test"]);
    let (logged, latched) = env.order_written("hold", "anl://tester/agent");
    assert!(
        logged != latched,
        "vf stopped with exactly one of its two writes done: logged {logged}, latched {latched}"
    );
    let (_, verdict, _) = service.check(&env, &token, 1);
    assert_eq!(
        verdict.unwrap()["verdict"],
        1,
        "a check between the hold's two writes (logged {logged}, latched {latched})"
    );
    paused.resume();
    let (_, verdict, _) = service.check(&env, &token, 2);
    assert_eq!(verdict.unwrap()["verdict"], 1, "a check after both writes");
}

/// D-258: the same gap for a kill. A call released before the kill is
/// aborted with reason 20 in the gap, as D-86 already gives from the log; a
/// call released in the gap, which the gate releases since no latch is
/// there yet, is aborted with reason 20 too, as it is once the latch is
/// written.
#[test]
fn check_service_aborts_20_for_a_kill_between_its_two_writes() {
    let env = Env::new("killgap");
    let service = env.check_service();
    let before = env.release("c-before", NAME, later());
    let paused = env.paused(&["kill", "anl://tester/agent", "--reason", "test"]);
    let (logged, latched) = env.order_written("kill", "anl://tester/agent");
    assert!(
        logged != latched,
        "vf stopped with exactly one of its two writes done: logged {logged}, latched {latched}"
    );
    let in_gap = env.release("c-in-gap", NAME, later());
    let abort = (json!(2), json!(20));
    let answer = |token: &str, step: u64| {
        let verdict = service.check(&env, token, step).1.unwrap();
        (verdict["verdict"].clone(), verdict["reason"].clone())
    };
    assert_eq!(
        answer(&before, 1),
        abort,
        "released before the kill, checked in the gap"
    );
    assert_eq!(
        answer(&in_gap, 1),
        abort,
        "released and checked in the gap (logged {logged}, latched {latched})"
    );
    paused.resume();
    assert_eq!(
        answer(&before, 2),
        abort,
        "released before the kill, checked after"
    );
    assert_eq!(
        answer(&in_gap, 2),
        abort,
        "released in the gap, checked after"
    );
}

/// D-258: the same gap for a reset, its record in the audit log and the
/// latches it removes. Until the latch is removed the name is still held:
/// the reset written to the log alone does not let a call go. Once the
/// reset is done, it does.
#[test]
fn check_service_still_answers_wait_for_a_reset_between_its_two_writes() {
    let env = Env::new("resetgap");
    let service = env.check_service();
    let held = env.killhook(&["hold", "anl://tester/agent", "--reason", "test"]);
    assert!(held.status.success(), "{}", text(&held));
    let token = env.release("c-reset", NAME, later());
    let paused = env.paused(&["reset", "anl://tester/agent", "--reason", "test"]);
    let logged = env
        .entries("reset")
        .iter()
        .any(|reset| reset["target"] == "anl://tester/agent");
    let removed = !env.order_written("hold", "anl://tester/agent").1;
    assert!(
        logged != removed,
        "vf stopped with exactly one of its two writes done: logged {logged}, latch removed {removed}"
    );
    let (_, verdict, _) = service.check(&env, &token, 1);
    assert_eq!(
        verdict.unwrap()["verdict"],
        1,
        "a check between the reset's two writes (logged {logged}, latch removed {removed})"
    );
    paused.resume();
    let (_, verdict, _) = service.check(&env, &token, 2);
    assert_eq!(verdict.unwrap()["verdict"], 0, "a check after the reset");
}

/// The latch file of `name`, as written on disk.
fn latch_file(env: &Env, name: &str) -> PathBuf {
    let stem = name.trim_start_matches("anl://").replace('/', "+");
    env.state().join(format!("latches/{stem}.json"))
}

/// The payload of a compact JWS, unchecked.
fn jws_payload(jws: &str) -> Value {
    let payload = jws.split('.').nth(1).expect("a compact JWS");
    serde_json::from_slice(&killhookd::sign::b64url_decode(payload).unwrap()).unwrap()
}

/// Sets the audit log's mode: 0o400 makes it unwritable to its owner.
fn log_mode(env: &Env, mode: u32) {
    fs::set_permissions(
        env.state().join("audit.jsonl"),
        fs::Permissions::from_mode(mode),
    )
    .unwrap();
}

/// D-259: when the order cannot be written to the audit log after its
/// latch, `vf` says so and exits 1, the latch carries the signed order,
/// `status` says the order is not in the log and how to repair it, and
/// `repair` writes it there, marked as repaired with the time and the latch
/// it came from.
#[test]
fn a_hold_the_log_could_not_take_is_repaired_from_its_latch() {
    let env = Env::new("repair");
    // The operator key and the log exist before the log is made unwritable.
    let warm = env.killhook(&["hold", "anl://tester/warm", "--reason", "warm up"]);
    assert!(warm.status.success(), "{}", text(&warm));
    log_mode(&env, 0o400);
    let held = env.killhook(&["hold", "anl://tester/agent", "--reason", "test"]);
    log_mode(&env, 0o600);
    assert_eq!(held.status.code(), Some(1), "{}", text(&held));
    assert!(
        text(&held).contains("anl://tester/agent is latched as held, but the order")
            && text(&held).contains("could not be written to the audit log"),
        "{}",
        text(&held)
    );
    let file: Value =
        serde_json::from_slice(&fs::read(latch_file(&env, "anl://tester/agent")).unwrap()).unwrap();
    let id = file["order"].as_str().unwrap().to_string();
    let jws = file["jws"]
        .as_str()
        .expect("the latch carries the signed order");
    let order = jws_payload(jws);
    assert_eq!(
        (
            order["id"].as_str(),
            order["level"].as_str(),
            order["target"].as_str()
        ),
        (Some(id.as_str()), Some("hold"), Some("anl://tester/agent"))
    );
    assert!(
        !env.entries("order").iter().any(|o| o["id"] == id.as_str()),
        "the order is not in the log"
    );

    let status = text(&env.killhook(&["status"]));
    let missing = format!(
        "anl://tester/agent is latched as held by order {id}, which is not in the audit log: vf killhook repair anl://tester/agent writes it there from the latch"
    );
    assert!(status.contains(&missing), "{status}");
    let listed: Value =
        serde_json::from_slice(&env.killhook(&["status", "--json"]).stdout).unwrap();
    let entry = listed["latches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "anl://tester/agent")
        .unwrap()
        .clone();
    assert_eq!(entry["order_logged"], false, "{entry}");

    let repaired = env.killhook(&["repair", "anl://tester/agent"]);
    assert!(repaired.status.success(), "{}", text(&repaired));
    let orders: Vec<Value> = env
        .entries("order")
        .into_iter()
        .filter(|o| o["id"] == id.as_str())
        .collect();
    assert_eq!(
        orders,
        std::slice::from_ref(&order),
        "the order, as signed, once"
    );
    assert!(
        env.entries("jws")
            .iter()
            .any(|j| j["record"] == id.as_str() && j["jws"] == jws),
        "its signature"
    );
    let marks = env.entries("order_repaired");
    assert_eq!(marks.len(), 1, "{marks:?}");
    let mark = &marks[0];
    assert_eq!(mark["order"], id.as_str());
    assert_eq!(mark["latch"], "anl://tester/agent");
    assert_eq!(mark["latch_state"], "held");
    assert_eq!(mark["latch_at"], file["at"]);
    assert_eq!(mark["signed"], true);
    assert!(
        mark["at"]
            .as_str()
            .and_then(killhookd::util::parse_rfc3339)
            .is_some(),
        "{mark}"
    );

    let status = text(&env.killhook(&["status"]));
    assert!(!status.contains("not in the audit log"), "{status}");
    let again = env.killhook(&["repair", "anl://tester/agent"]);
    assert!(again.status.success(), "{}", text(&again));
    assert!(
        text(&again).contains("nothing to repair"),
        "{}",
        text(&again)
    );
    assert_eq!(env.entries("order_repaired").len(), 1);
}

/// D-259: `repair` refuses a signed order that fails its check, a changed
/// payload or another order's signature, and writes nothing.
#[test]
fn repair_refuses_a_signed_order_that_fails_its_check() {
    let env = Env::new("repairbad");
    let warm = env.killhook(&["hold", "anl://tester/warm", "--reason", "warm up"]);
    assert!(warm.status.success(), "{}", text(&warm));
    log_mode(&env, 0o400);
    let held = env.killhook(&["hold", "anl://tester/agent", "--reason", "test"]);
    log_mode(&env, 0o600);
    assert_eq!(held.status.code(), Some(1), "{}", text(&held));
    let path = latch_file(&env, "anl://tester/agent");
    let file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let jws = file["jws"].as_str().unwrap().to_string();
    let parts: Vec<&str> = jws.split('.').collect();
    let mut changed = jws_payload(&jws);
    changed["reason"] = json!("changed");
    let forged = format!(
        "{}.{}.{}",
        parts[0],
        killhookd::sign::b64url_encode(changed.to_string().as_bytes()),
        parts[2]
    );
    let other = env
        .entries("jws")
        .first()
        .and_then(|j| j["jws"].as_str().map(str::to_string))
        .expect("the warm-up order's signature");
    let before = fs::read_to_string(env.state().join("audit.jsonl")).unwrap();
    for (bad, why) in [
        (forged, "signature does not verify"),
        (other, "is not the latch's order"),
    ] {
        let mut file = file.clone();
        file["jws"] = json!(bad);
        fs::write(&path, file.to_string()).unwrap();
        let refused = env.killhook(&["repair", "anl://tester/agent"]);
        assert_eq!(refused.status.code(), Some(1), "{}", text(&refused));
        assert!(
            text(&refused).contains("repair refused") && text(&refused).contains(why),
            "{why}: {}",
            text(&refused)
        );
        assert_eq!(
            fs::read_to_string(env.state().join("audit.jsonl")).unwrap(),
            before,
            "nothing written"
        );
    }
}

/// D-259: a hold a rule issued carries its unsigned record. `repair`
/// writes it, marked as not signed, after checking it against its latch,
/// and refuses a record that does not match the latch or was not issued by
/// a rule.
#[test]
fn repair_writes_a_rules_record_and_refuses_one_that_does_not_match() {
    let env = Env::new("repairrule");
    env.paths();
    let name = "anl://tester/agent/r-1";
    let now = now_ms();
    let record = |id: &str, level: &str, issuer: &str| {
        json!({
            "type": "order", "v": "0.1", "id": id, "target": name, "level": level,
            "reason": "4 identical model calls in a row",
            "issued_by": { "type": issuer, "id": "loop" },
            "issued_at": rfc3339(now), "expires_at": rfc3339(now + 300_000),
            "epoch": now, "require": "confirmed",
        })
    };
    let write = |id: &str, record: Value| {
        fs::create_dir_all(env.state().join("latches")).unwrap();
        fs::write(
            latch_file(&env, name),
            json!({ "name": name, "state": "held", "order": id,
                    "reason": "4 identical model calls in a row", "at": rfc3339(now),
                    "record": record })
            .to_string(),
        )
        .unwrap();
    };
    env.log(&[json!({ "type": "run_started", "name": name, "at": rfc3339(now) })]);
    for (id, bad, why) in [
        ("o-kill", record("o-kill", "kill", "rule"), "level"),
        (
            "o-operator",
            record("o-operator", "hold", "operator"),
            "not issued by a rule",
        ),
        (
            "o-other",
            record("o-else", "hold", "rule"),
            "is not the latch's order",
        ),
    ] {
        write(id, bad);
        let before = fs::read_to_string(env.state().join("audit.jsonl")).unwrap();
        let refused = env.killhook(&["repair", name]);
        assert_eq!(refused.status.code(), Some(1), "{why}: {}", text(&refused));
        assert!(
            text(&refused).contains("repair refused") && text(&refused).contains(why),
            "{why}: {}",
            text(&refused)
        );
        assert_eq!(
            fs::read_to_string(env.state().join("audit.jsonl")).unwrap(),
            before
        );
    }
    let good = record("o-rule", "hold", "rule");
    write("o-rule", good.clone());
    let repaired = env.killhook(&["repair", name]);
    assert!(repaired.status.success(), "{}", text(&repaired));
    let orders: Vec<Value> = env
        .entries("order")
        .into_iter()
        .filter(|o| o["id"] == "o-rule")
        .collect();
    assert_eq!(orders, [good]);
    let marks = env.entries("order_repaired");
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(
        (
            marks[0]["order"].clone(),
            marks[0]["latch"].clone(),
            marks[0]["signed"].clone()
        ),
        (json!("o-rule"), json!(name), json!(false))
    );
}

/// One check service per machine: a second is refused while the first runs.
#[test]
fn check_service_refuses_to_start_twice() {
    let env = Env::new("twice");
    let _service = env.check_service();
    let second = env
        .vf()
        .args(["killhook", "check-service", "--listen", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(1), "{}", text(&second));
    assert!(
        text(&second).contains("already running"),
        "{}",
        text(&second)
    );
    for listen in ["0.0.0.0:0", "localhost", ""] {
        let refused = env
            .vf()
            .args(["killhook", "check-service", "--listen", listen])
            .output()
            .unwrap();
        assert_eq!(
            refused.status.code(),
            Some(2),
            "{listen}: {}",
            text(&refused)
        );
    }
}

// ---- The shared test vectors ----

fn vector(file: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/vectors/commit-check")
        .join(file);
    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
}

/// The vectors both the check service and `kh-receiver` are tested against
/// are valid against the upstream schema, verify under the test key, and
/// hold the digest (D-73) and binding (D-74) the design gives.
#[test]
fn the_shared_vectors_are_valid_and_consistent() {
    let key = vector("warden-test-key.json");
    let public = key["public"].as_str().unwrap();
    let check = vector("check.json");
    let check_body = check["body"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(check_body).unwrap(),
        check["record"]
    );
    let schema = |kind: &str, value: &Value| {
        let problems = common::problems_as(kind, value);
        assert!(problems.is_empty(), "{kind} {value}: {problems:?}");
    };
    schema("check", &check["record"]);
    for file in ["call-token-pending.json", "call-token-final.json"] {
        let token = vector(file);
        assert_eq!(
            warden::verify(public, token["jws"].as_str().unwrap()).unwrap(),
            token["payload"]
        );
        schema("callToken", &token["payload"]);
        let action = &token["action"];
        let bytes = format!(
            "{}\n{}\n{}",
            action["method"].as_str().unwrap(),
            action["target"].as_str().unwrap(),
            action["body"].as_str().unwrap()
        );
        assert_eq!(
            token["payload"]["digest"],
            b64url_sha256(bytes.as_bytes()),
            "{file}"
        );
    }
    assert_eq!(
        check["record"]["call"],
        vector("call-token-pending.json")["jws"]
    );
    for (file, kind) in [
        ("verdict-go.json", 0),
        ("verdict-wait.json", 1),
        ("verdict-abort-20.json", 2),
    ] {
        let verdict = vector(file);
        assert_eq!(
            warden::verify(public, verdict["jws"].as_str().unwrap()).unwrap(),
            verdict["payload"]
        );
        schema("verdict", &verdict["payload"]);
        assert_eq!(verdict["payload"]["verdict"], kind);
        assert_eq!(
            verdict["payload"]["ext"]["dev.violetfish.check-binding"]["check_sha256"],
            b64url_sha256(check_body.as_bytes()),
            "{file}"
        );
    }
    let outcome = vector("outcome.json");
    schema("outcome", &outcome["record"]);
    assert_eq!(
        serde_json::from_str::<Value>(outcome["body"].as_str().unwrap()).unwrap(),
        outcome["record"]
    );
}

/// The check service's verdicts have the vectors' members, so what
/// `kh-receiver` is tested against is what it will be given.
#[test]
fn check_service_verdicts_have_the_vectors_members() {
    let env = Env::new("vector-members");
    let service = env.check_service();
    let members = |value: &Value| -> Vec<String> {
        let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    let go = env.release("c-members", NAME, later());
    let (_, verdict, _) = service.check(&env, &go, 1);
    let verdict = verdict.unwrap();
    let expected = vector("verdict-go.json")["payload"].clone();
    assert_eq!(members(&verdict), members(&expected));
    assert_eq!(
        members(&verdict["ext"]["dev.violetfish.check-binding"]),
        members(&expected["ext"]["dev.violetfish.check-binding"])
    );
    env.latch(NAME, NameState::Killed);
    let abort = env.release("c-members-abort", NAME, later());
    let (_, verdict, _) = service.check(&env, &abort, 1);
    assert_eq!(
        members(&verdict.unwrap()),
        members(&vector("verdict-abort-20.json")["payload"])
    );
}

// ---- The gate (part 1): checked routes ----

#[cfg(target_os = "linux")]
mod gate_support {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::thread;

    /// One request a receiver saw: method, target, headers, body.
    pub type Seen = (String, String, Vec<(String, String)>, String);

    /// A receiving system stand-in that records each request and answers
    /// 200, with a `KillHook-Call-Token` header of its own that the agent
    /// must never see.
    pub struct Receiver {
        pub port: u16,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Receiver {
        /// On a free port below the ephemeral range, which a checked run
        /// requires of a receiving system (D-222).
        pub fn start() -> Receiver {
            Receiver::start_on(common::listener_below_ephemeral_range())
        }

        /// On the port `listener` holds.
        pub fn start_on(listener: std::net::TcpListener) -> Receiver {
            let port = listener.local_addr().unwrap().port();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let record = Arc::clone(&seen);
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let record = Arc::clone(&record);
                    thread::spawn(move || {
                        let mut writer = stream.try_clone().unwrap();
                        let mut reader = BufReader::new(stream);
                        let mut first = String::new();
                        if reader.read_line(&mut first).is_err() {
                            return;
                        }
                        let mut parts = first.split(' ');
                        let method = parts.next().unwrap_or("").to_string();
                        let target = parts.next().unwrap_or("").to_string();
                        let mut headers = Vec::new();
                        loop {
                            let mut line = String::new();
                            reader.read_line(&mut line).unwrap();
                            let line = line.trim_end();
                            if line.is_empty() {
                                break;
                            }
                            if let Some((name, value)) = line.split_once(':') {
                                headers.push((
                                    name.trim().to_ascii_lowercase(),
                                    value.trim().to_string(),
                                ));
                            }
                        }
                        let length: usize = headers
                            .iter()
                            .find(|(name, _)| name == "content-length")
                            .and_then(|(_, value)| value.parse().ok())
                            .unwrap_or(0);
                        let mut body = vec![0; length];
                        reader.read_exact(&mut body).unwrap();
                        record.lock().unwrap().push((
                            method,
                            target,
                            headers,
                            String::from_utf8_lossy(&body).to_string(),
                        ));
                        let _ = write!(
                            writer,
                            "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\nkillhook-call-token: from-the-receiver\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
                        );
                    });
                }
            });
            Receiver { port, seen }
        }

        pub fn url(&self) -> String {
            format!("http://127.0.0.1:{}", self.port)
        }

        pub fn seen(&self) -> Vec<Seen> {
            self.seen.lock().unwrap().clone()
        }
    }

    pub const KEY: &str = "receiver-credential-7f3a9c";

    pub fn agents() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/agents")
            .canonicalize()
            .unwrap()
    }

    impl Env {
        pub fn work(&self) -> PathBuf {
            let work = self.root.join("work");
            fs::create_dir_all(&work).unwrap();
            work
        }

        /// `vf killhook run` with the agent's log and the held receiver
        /// credential, and `options` before the command.
        pub fn gated(&self, label: &str, options: &[&str], args: &[&str]) -> Command {
            let mut command = self.vf();
            command
                .env("KH_LOG", self.work().join("log"))
                .env("KH_OUT", self.work().join("out"))
                .env("RECEIVER_KEY", KEY)
                .args(["killhook", "run", "--name", label, "--workspace"])
                .arg(self.work())
                .arg("--allow-ro")
                .arg(agents())
                .args([
                    "--env",
                    "KH_LOG",
                    "--env",
                    "KH_OUT",
                    "--key-env",
                    "RECEIVER_KEY@recv",
                ])
                .args(options)
                .arg("--")
                .arg("sh")
                .arg(agents().join("checked_call.sh"))
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            command
        }

        pub fn start_gated(&self, label: &str, options: &[&str], args: &[&str]) {
            let child = self.gated(label, options, args).spawn().unwrap();
            self.services.borrow_mut().push(child);
        }

        pub fn agent_log(&self) -> Vec<String> {
            fs::read_to_string(self.work().join("log"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        pub fn run_name(&self, label: &str) -> String {
            wait_until("the run", || {
                let status: Value =
                    serde_json::from_slice(&self.killhook(&["status", "--json"]).stdout).ok()?;
                status["runs"]
                    .as_array()?
                    .iter()
                    .find_map(|run| {
                        run["name"]
                            .as_str()
                            .filter(|n| n.contains(&format!("/{label}/")))
                    })
                    .map(str::to_string)
            })
        }

        pub fn end_runs(&self) {
            let _ = self.killhook(&["kill", "anl://tester", "--reason", "test cleanup"]);
        }
    }

    pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Vec<&'a str> {
        headers
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect()
    }

    /// Part 1: a call on a checked route reaches the receiving system with
    /// the held credential and a call token signed by the Warden, naming the
    /// run, its class and the digest of the action as received (D-73); the
    /// release is logged first; the agent sees no token.
    #[test]
    fn gate_releases_a_checked_call_with_a_token_and_logs_its_release() {
        let env = Env::new("gate-release");
        let _service = env.check_service();
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        let began = now_ms();
        env.start_gated(
            "gate",
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--final-hold",
                "0",
            ],
            &["recv", "write this line"],
        );
        let name = env.run_name("gate");
        wait_until("the agent's call", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["200"]);
        let seen = receiver.seen();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let (method, target, headers, body) = &seen[0];
        assert_eq!(
            (method.as_str(), target.as_str(), body.as_str()),
            ("POST", "/append", "write this line")
        );
        assert_eq!(
            header(headers, "authorization"),
            [format!("Bearer {KEY}").as_str()]
        );
        let tokens = header(headers, "killhook-call-token");
        assert_eq!(tokens.len(), 1, "{headers:?}");
        let token =
            warden::verify(&env.warden().public_b64(), tokens[0]).expect("signed by the Warden");
        let problems = common::problems_as("callToken", &token);
        assert!(problems.is_empty(), "{token}: {problems:?}");
        assert_eq!(token["name"], name.as_str());
        assert_eq!(token["class"], "final");
        assert_eq!(
            token["digest"],
            b64url_sha256(b"POST\n/append\nwrite this line")
        );
        let expires =
            killhookd::util::parse_rfc3339(token["expires_at"].as_str().unwrap()).unwrap();
        assert!(
            expires >= began + 30_000 && expires <= now_ms() + 30_000,
            "{token}"
        );

        let released = env.entries("call_released");
        assert_eq!(released.len(), 1, "{released:?}");
        assert_eq!(released[0]["call_id"], token["id"]);
        assert_eq!(released[0]["name"], token["name"]);
        assert_eq!(released[0]["class"], "final");
        assert_eq!(released[0]["digest"], token["digest"]);
        let listing: Value =
            serde_json::from_slice(&env.killhook(&["calls", "anl://tester", "--json"]).stdout)
                .unwrap();
        assert_eq!(listing["calls"][0]["call_id"], token["id"], "{listing}");

        // The agent's answer carries no token: the receiver's own header is
        // taken out on the way back.
        let headers = fs::read_to_string(env.work().join("out.headers")).unwrap();
        assert!(
            !headers.to_ascii_lowercase().contains("killhook-call-token"),
            "{headers}"
        );
        env.end_runs();
    }

    /// The agent cannot put a token of its own on a call: the gate's is the
    /// only one that reaches the receiving system. `--token-expiry` sets
    /// `expires_at` (D-112), and a pending call is released without a hold.
    #[test]
    fn gate_replaces_a_token_the_agent_sent_and_takes_the_token_expiry() {
        let env = Env::new("gate-forged");
        let _service = env.check_service();
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        let began = now_ms();
        env.start_gated(
            "forged",
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=pending",
                "--token-expiry",
                "2000",
            ],
            &["recv", "a pending line", "forged-by-the-agent"],
        );
        wait_until("the agent's call", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        let seen = receiver.seen();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let tokens = header(&seen[0].2, "killhook-call-token");
        assert_eq!(tokens.len(), 1, "{:?}", seen[0].2);
        let token =
            warden::verify(&env.warden().public_b64(), tokens[0]).expect("the gate's token");
        assert_eq!(token["class"], "pending");
        let expires =
            killhookd::util::parse_rfc3339(token["expires_at"].as_str().unwrap()).unwrap();
        assert!(
            expires >= began + 2_000 && expires <= now_ms() + 2_000,
            "{token}"
        );
        env.end_runs();
    }

    /// D-80: a final call is held at the gate for `--final-hold`, and is not
    /// released if the run is held meanwhile: nothing reaches the receiving
    /// system and no release is logged.
    #[test]
    fn gate_does_not_release_a_final_call_whose_run_is_held_during_the_final_hold() {
        let env = Env::new("gate-final");
        let _service = env.check_service();
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        env.start_gated(
            "final",
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--final-hold",
                "3000",
            ],
            &["recv", "a final line"],
        );
        let name = env.run_name("final");
        // The call is at the gate, in its hold, when the run is held.
        sleep(Duration::from_millis(1000));
        let held = env.killhook(&["hold", &name, "--reason", "stop the final call"]);
        assert!(held.status.success(), "{}", text(&held));
        sleep(Duration::from_millis(3000));
        assert!(receiver.seen().is_empty(), "released while held");
        assert!(env.entries("call_released").is_empty());
        let reset = env.killhook(&["reset", &name, "--reason", "see the answer"]);
        assert!(reset.status.success(), "{}", text(&reset));
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["403"]);
        assert!(receiver.seen().is_empty());
        env.end_runs();
    }

    /// D-85: a contained agent cannot reach the receiving system's port or
    /// the check service's port itself.
    #[test]
    fn gate_agent_cannot_connect_to_the_receiver_or_the_check_service() {
        let env = Env::new("gate-reach");
        let service = env.check_service();
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        let service_port = service
            .address
            .trim_end_matches('/')
            .rsplit(':')
            .next()
            .unwrap()
            .to_string();
        let receiver_port = receiver.port.to_string();
        let mut command = env.vf();
        command
            .env("KH_LOG", env.work().join("log"))
            .env("RECEIVER_KEY", KEY)
            .args(["killhook", "run", "--name", "reach", "--workspace"])
            .arg(env.work())
            .arg("--allow-ro")
            .arg(agents())
            .args([
                "--env",
                "KH_LOG",
                "--key-env",
                "RECEIVER_KEY@recv",
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--",
                "perl",
            ])
            .arg(agents().join("tcp_connect.pl"))
            .args(["127.0.0.1", &receiver_port, "127.0.0.1", &service_port])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        env.services.borrow_mut().push(command.spawn().unwrap());
        wait_until("both tries", || (env.agent_log().len() >= 2).then_some(()));
        let log = env.agent_log();
        assert!(
            log.iter().all(|line| !line.contains("connected")),
            "{log:?}"
        );
        assert!(receiver.seen().is_empty());
        env.end_runs();
    }

    /// D-75, D-76, D-79, D-85, D-112: `--check` is refused before the agent
    /// starts wherever it could not hold.
    #[test]
    fn gate_check_is_refused_where_it_could_not_hold() {
        let env = Env::new("gate-refused");
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        let refused = |options: &[&str], expected: &str| {
            let _ = fs::remove_file(env.work().join("log"));
            let output = env
                .gated("refused", options, &["recv", "x"])
                .output()
                .unwrap();
            assert_ne!(output.status.code(), Some(0), "{options:?}");
            let said = text(&output);
            assert!(
                said.contains(expected),
                "{options:?}: {expected:?} not in {said}"
            );
            assert!(env.agent_log().is_empty(), "{options:?}: the agent ran");
            assert!(receiver.seen().is_empty());
        };
        // No check service yet.
        refused(
            &["--upstream", &upstream, "--check", "recv=final"],
            "no check service",
        );
        let service = env.check_service();
        let service_port = service
            .address
            .trim_end_matches('/')
            .rsplit(':')
            .next()
            .unwrap()
            .to_string();
        let receiver_port = receiver.port.to_string();
        refused(
            &["--upstream", &upstream, "--check", "recv=leased"],
            "not implemented",
        );
        refused(
            &["--upstream", &upstream, "--check", "recv=compensable"],
            "not implemented",
        );
        refused(
            &["--upstream", &upstream, "--check", "recv=whenever"],
            "class",
        );
        refused(
            &["--upstream", &upstream, "--check", "other=final"],
            "no route",
        );
        refused(&["--check", "anthropic=final"], "anthropic");
        refused(&["--check", "openai=final"], "openai");
        refused(
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--observed",
            ],
            "--observed",
        );
        refused(
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--allow-all-ports",
            ],
            "--allow-all-ports",
        );
        refused(
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--allow-port",
                &receiver_port,
            ],
            &receiver_port,
        );
        refused(
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--allow-port",
                &service_port,
            ],
            &service_port,
        );
        for port in ["80", "443", "53"] {
            let url = format!("recv=http://127.0.0.1:{port}");
            refused(&["--upstream", &url, "--check", "recv=final"], port);
        }
        refused(
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--token-expiry",
                "0",
            ],
            "--token-expiry",
        );
        refused(
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--final-hold",
                "soon",
            ],
            "--final-hold",
        );
        refused(
            &["--upstream", &upstream, "--final-hold", "100"],
            "--final-hold needs --check",
        );
        // Without a held key for it: a run without --key-env.
        let output = env
            .vf()
            .args(["killhook", "run", "--name", "nokey", "--workspace"])
            .arg(env.work())
            .args([
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--",
                "true",
            ])
            .output()
            .unwrap();
        assert_ne!(output.status.code(), Some(0));
        assert!(text(&output).contains("--key-env"), "{}", text(&output));
    }

    /// D-149: `--check` needs a held key scoped to its route. A provider's
    /// own key, whose route is its default, and a key named for another
    /// route do not count.
    #[test]
    fn gate_check_needs_a_held_key_scoped_to_its_route() {
        let env = Env::new("gate-scope");
        let _service = env.check_service();
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        for keys in [
            &["--key-env", "OPENAI_API_KEY"][..],
            &["--key-env", "OTHER_KEY@anthropic"],
        ] {
            let output = env
                .vf()
                .env("OPENAI_API_KEY", "test-openai-4d1e")
                .env("OTHER_KEY", "test-other-77b0")
                .args(["killhook", "run", "--name", "scope", "--workspace"])
                .arg(env.work())
                .args(["--upstream", &upstream, "--check", "recv=final"])
                .args(keys)
                .args(["--", "true"])
                .output()
                .unwrap();
            assert_ne!(output.status.code(), Some(0), "{keys:?}");
            assert!(
                text(&output).contains("@recv"),
                "{keys:?}: {}",
                text(&output)
            );
            assert!(receiver.seen().is_empty());
        }
    }

    /// D-149: with two held keys, the placeholder of the one not scoped to
    /// the checked route reaches the receiving system as written: no real
    /// key goes there. Also for a provider's own key with its default route.
    #[test]
    fn gate_sends_no_real_key_for_another_keys_placeholder() {
        for (label, var, scope) in [
            ("other", "OTHER_KEY", "OTHER_KEY@anthropic"),
            ("openai", "OPENAI_API_KEY", "OPENAI_API_KEY"),
        ] {
            let env = Env::new(&format!("gate-otherkey-{label}"));
            let _service = env.check_service();
            let receiver = Receiver::start();
            let upstream = format!("recv={}", receiver.url());
            let secret = format!("test-{label}-secret-{}", std::process::id());
            let child = env
                .gated(
                    label,
                    &[
                        "--upstream",
                        &upstream,
                        "--check",
                        "recv=final",
                        "--final-hold",
                        "0",
                        "--key-env",
                        scope,
                    ],
                    &["recv", "a line", "", var],
                )
                .env(var, &secret)
                .spawn()
                .unwrap();
            env.services.borrow_mut().push(child);
            wait_until("the call", || (!env.agent_log().is_empty()).then_some(()));
            let seen = receiver.seen();
            assert_eq!(seen.len(), 1, "{label}");
            let (_, _, headers, _) = &seen[0];
            assert_eq!(
                header(headers, "authorization"),
                [format!("Bearer killhook-held-{var}").as_str()],
                "{label}"
            );
            let all = format!("{seen:?}");
            assert!(!all.contains(&secret), "{label}: the key went to the route");
            assert!(!all.contains(KEY), "{label}: the receiver's key went too");
            env.end_runs();
        }
    }
}

// ---- A call latched after the gate read the latches (D-265) ----

#[cfg(target_os = "linux")]
mod late_release {
    use super::gate_support::*;
    use super::*;

    const RELEASE_PAUSE: &str = "KILLHOOK_TEST_PAUSE_BEFORE_RELEASE";

    /// A gated run (contained, since it holds the receiver's key), whose gate stops
    /// each call between its reading of the latches and its logging of the
    /// release, until the file it creates is removed. Returns the run's name
    /// and that file once the gate has stopped there.
    fn stopped_before_release(env: &Env, label: &str, receiver: &Receiver) -> (String, PathBuf) {
        let pause = env.root.join(format!("{label}-paused"));
        let upstream = format!("recv={}", receiver.url());
        let child = env
            .gated(
                label,
                &[
                    "--upstream",
                    &upstream,
                    "--check",
                    "recv=final",
                    "--final-hold",
                    "0",
                    "--env",
                    RELEASE_PAUSE,
                ],
                &["recv", "write this line"],
            )
            .env(RELEASE_PAUSE, &pause)
            .stderr(fs::File::create(env.root.join(format!("{label}.stderr"))).unwrap())
            .spawn()
            .unwrap();
        env.services.borrow_mut().push(child);
        let began = Instant::now();
        while !String::from_utf8_lossy(&env.killhook(&["status", "--json"]).stdout)
            .contains(&format!("/{label}/"))
        {
            assert!(
                began.elapsed() < Duration::from_secs(10),
                "the run did not start: {}",
                fs::read_to_string(env.root.join(format!("{label}.stderr"))).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        let name = env.run_name(label);
        wait_until(
            "the gate to stop between its latch read and its release entry",
            || pause.exists().then_some(()),
        );
        (name, pause)
    }

    /// An entry's place among the entries of the log: enough to say which
    /// came first.
    fn place(env: &Env, matches: impl Fn(&Value) -> bool) -> usize {
        fs::read_to_string(env.state().join("audit.jsonl"))
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .position(|entry| matches(&entry))
            .expect("the entry")
    }

    /// The call the gate logged as released, then refused: it is named by
    /// a `call_refused` entry with D-261's time and nothing from the
    /// request, and is not listed as released by `vf killhook calls`, by the
    /// check service's index, or in the report of a later kill.
    fn refused_after_release(env: &Env, service: &Service, name: &str, order: &str) {
        let released = env.entries("call_released");
        assert_eq!(released.len(), 1, "{released:?}");
        let refused = env.entries("call_refused");
        assert_eq!(refused.len(), 1, "{refused:?}");
        let entry = &refused[0];
        assert_eq!(entry["reason"], "latched_after_release", "{entry}");
        assert_eq!(entry["call_id"], released[0]["call_id"], "{entry}");
        assert_eq!(entry["order"], order, "{entry}");
        assert_eq!(entry["name"], name, "{entry}");
        assert_eq!(entry["route"], "recv", "{entry}");
        assert_eq!(entry["class"], "final", "{entry}");
        assert_eq!(entry["status"], 403, "{entry}");
        assert!(entry["at"].is_string(), "{entry}");
        assert!(entry["mono_ns"].is_u64(), "{entry}");
        assert!(!entry.to_string().contains("write this line"), "{entry}");
        assert!(
            place(env, |e| e["type"] == "call_released")
                < place(env, |e| e["type"] == "call_refused")
        );

        let listing: Value =
            serde_json::from_slice(&env.killhook(&["calls", "anl://tester", "--json"]).stdout)
                .unwrap();
        assert_eq!(listing["calls"], json!([]), "{listing}");
        let (status, body) = service.send("GET", "/calls?target=anl://tester", "");
        assert_eq!(status, 200, "{body}");
        let index: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(index["calls"], json!([]), "{index}");

        let killed = env.killhook(&["kill", name, "--reason", "after the refusal"]);
        assert!(
            killed.status.success(),
            "{}",
            String::from_utf8_lossy(&killed.stderr)
        );
        let kill = env
            .entries("order")
            .into_iter()
            .find(|o| o["level"] == "kill" && o["target"] == name)
            .expect("the kill");
        let report = wait_until("the kill's report", || {
            env.entries("report")
                .into_iter()
                .find(|r| r["order"] == kill["id"])
        });
        assert!(
            report["calls"].as_array().is_none_or(Vec::is_empty),
            "{report}"
        );
    }

    /// D-265, adopted by the owner on 2026-12-23: a latch that appears
    /// after the gate read the latches and before it logged the release, a
    /// hold here, set straight on disk so that no order reaches the run's
    /// supervisor, is read when the gate reads the latches again after the
    /// release entry. The call is refused, never reaches the receiver, and
    /// is logged as refused.
    #[test]
    fn a_call_latched_held_between_its_latch_read_and_its_release_is_refused() {
        latched_between_latch_read_and_release(NameState::Held, "late-held");
    }

    /// The same for a latch of a kill.
    #[test]
    fn a_call_latched_killed_between_its_latch_read_and_its_release_is_refused() {
        latched_between_latch_read_and_release(NameState::Killed, "late-killed");
    }

    fn latched_between_latch_read_and_release(state: NameState, label: &str) {
        let env = Env::new(label);
        let service = env.check_service();
        let receiver = Receiver::start();
        let (name, pause) = stopped_before_release(&env, label, &receiver);
        latch::set(
            &env.paths(),
            &Latch {
                name: name.clone(),
                state,
                order: "o-late".to_string(),
                reason: "test".to_string(),
                at: rfc3339(now_ms()),
            },
        )
        .unwrap();
        fs::remove_file(&pause).unwrap();
        wait_until("the agent's call", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["403"]);
        assert!(receiver.seen().is_empty(), "{:?}", receiver.seen());
        // The latch set by hand is taken away, so that the kill below is
        // not refused for a name already killed.
        let _ = fs::remove_file(latch_file(&env, &name));
        refused_after_release(&env, &service, &name, "o-late");
        env.end_runs();
    }

    /// D-265 with a hold from `vf`, latched, logged and delivered while the
    /// gate is stopped: the release entry follows the order in the log, and
    /// the call is still refused, and logged as refused by that order.
    #[test]
    fn a_call_whose_release_follows_a_hold_order_is_refused() {
        let env = Env::new("late-order");
        let service = env.check_service();
        let receiver = Receiver::start();
        let (name, pause) = stopped_before_release(&env, "late-order", &receiver);
        let held = env.killhook(&["hold", &name, "--reason", "late"]);
        assert!(
            held.status.success(),
            "{}",
            String::from_utf8_lossy(&held.stderr)
        );
        let order = env
            .entries("order")
            .into_iter()
            .find(|o| o["level"] == "hold")
            .expect("the hold");
        fs::remove_file(&pause).unwrap();
        wait_until("the release to be refused", || {
            (!env.entries("call_refused").is_empty()).then_some(())
        });
        assert!(receiver.seen().is_empty(), "{:?}", receiver.seen());
        assert!(
            place(&env, |e| e["type"] == "order" && e["id"] == order["id"])
                < place(&env, |e| e["type"] == "call_released"),
            "the release entry follows the order"
        );
        refused_after_release(&env, &service, &name, order["id"].as_str().unwrap());
        env.end_runs();
    }

    /// #106, the gate's side: a call whose release comes between a halt's
    /// two writes is refused by the gate's second reading of the latches
    /// (D-265), as for a hold or a kill, since a halt is latched first now
    /// (D-268). The halt is stopped between its writes while the gate is
    /// stopped before the release entry; the gate goes on first.
    #[test]
    fn a_call_whose_release_comes_between_a_halts_two_writes_is_refused() {
        let env = Env::new("halt-gap-release");
        let service = env.check_service();
        let receiver = Receiver::start();
        let (name, pause) = stopped_before_release(&env, "halt-gap", &receiver);
        let halt = env.paused(&["halt", &name, "--reason", "test", "--deadline", "30s"]);
        fs::remove_file(&pause).unwrap();
        wait_until("the agent's call", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(
            env.agent_log(),
            ["403"],
            "the call released between the halt's two writes"
        );
        assert!(receiver.seen().is_empty(), "{:?}", receiver.seen());

        // The halt goes on, and is delivered; the kill below ends it.
        fs::remove_file(&halt.file).unwrap();
        let order = wait_until("the halt order", || {
            env.entries("order")
                .into_iter()
                .find(|o| o["level"] == "halt" && o["target"] == name.as_str())
        });
        refused_after_release(&env, &service, &name, order["id"].as_str().unwrap());
        let output = halt.vf.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        env.end_runs();
    }
}

// ---- `calls` in reports (D-120) ----

#[cfg(target_os = "linux")]
mod report_calls {
    use super::gate_support::*;
    use super::*;

    /// A kill's report lists each call the run released, with the outcome
    /// known when it is written. A receiving system that aborts its pending
    /// call inside the kill's verification window has it listed as aborted;
    /// an outcome that comes after the report is not in it, the report is
    /// never rewritten, and `vf killhook calls` shows the later outcome.
    #[test]
    fn a_kills_report_lists_released_calls_with_the_outcome_known_then() {
        let env = Env::new("report-calls");
        let service = env.check_service();
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        env.start_gated(
            "aborted",
            &["--upstream", &upstream, "--check", "recv=pending"],
            &["recv", "a pending line"],
        );
        let name = env.run_name("aborted");
        let token = wait_until("the call at the receiver", || {
            receiver.seen().first().and_then(|(_, _, headers, _)| {
                header(headers, "killhook-call-token")
                    .first()
                    .map(|t| t.to_string())
            })
        });
        // The receiving system checks at step 1 and holds the line.
        let (_, verdict, _) = service.check(&env, &token, 1);
        assert_eq!(verdict.unwrap()["verdict"], 0);

        // When the kill is issued, the receiving system checks at step 2,
        // is told to abort, and says so, inside the kill's window.
        let receiving = {
            let token = token.clone();
            let state = env.state();
            let address = service.address.clone();
            std::thread::spawn(move || {
                let log = state.join("audit.jsonl");
                wait_until("the kill order", || {
                    fs::read_to_string(&log)
                        .ok()?
                        .lines()
                        .any(|line| line.contains("\"level\":\"kill\""))
                        .then_some(())
                });
                let service = Service { address };
                let body =
                    json!({ "type": "check", "v": "0.1", "call": token, "step": 2 }).to_string();
                let (status, _) = service.send("POST", "/", &body);
                assert_eq!(status, 200);
                let outcome = json!({ "type": "outcome", "v": "0.1", "call": token, "outcome": 1,
                                      "at": rfc3339(now_ms()) });
                assert_eq!(service.send("POST", "/", &outcome.to_string()).0, 204);
            })
        };
        let killed = env.killhook(&["kill", &name, "--reason", "stop its calls"]);
        assert!(killed.status.success(), "{}", text(&killed));
        receiving.join().unwrap();
        let reports: Vec<Value> = env
            .entries("report")
            .into_iter()
            .filter(|r| r["name"] == name.as_str())
            .collect();
        assert_eq!(reports.len(), 1, "{reports:?}");
        let calls = reports[0]["calls"]
            .as_array()
            .expect("the report has calls");
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0]["class"], "pending");
        assert_eq!(calls[0]["outcome"], 1, "aborted inside the window");
        for call in calls {
            let problems = common::problems_as("releasedCall", call);
            assert!(problems.is_empty(), "{call}: {problems:?}");
        }

        // A second run, whose receiving system says nothing until after the
        // report: listed as unknown, and the report stays as written.
        env.start_gated(
            "silent",
            &["--upstream", &upstream, "--check", "recv=pending"],
            &["recv", "another pending line"],
        );
        let silent = env.run_name("silent");
        let late = wait_until("the second call at the receiver", || {
            receiver.seen().get(1).and_then(|(_, _, headers, _)| {
                header(headers, "killhook-call-token")
                    .first()
                    .map(|t| t.to_string())
            })
        });
        let killed = env.killhook(&["kill", &silent, "--reason", "stop it too"]);
        assert!(killed.status.success(), "{}", text(&killed));
        let report = |name: &str| -> Vec<Value> {
            env.entries("report")
                .into_iter()
                .filter(|r| r["name"] == name)
                .collect()
        };
        let before = report(&silent);
        assert_eq!(before.len(), 1, "{before:?}");
        assert_eq!(before[0]["calls"][0]["outcome"], "unknown", "{}", before[0]);
        let outcome = json!({ "type": "outcome", "v": "0.1", "call": late, "outcome": 0,
                              "at": rfc3339(now_ms()) });
        assert_eq!(service.send("POST", "/", &outcome.to_string()).0, 204);
        assert_eq!(report(&silent), before, "the report is never rewritten");
        let listing: Value =
            serde_json::from_slice(&env.killhook(&["calls", &silent, "--json"]).stdout).unwrap();
        assert_eq!(listing["calls"][0]["outcome"], 0, "{listing}");

        // A report for a run that released nothing has no calls member.
        let plain: Vec<Value> = env
            .entries("report")
            .into_iter()
            .filter(|r| {
                !r["name"].as_str().unwrap_or("").contains("/aborted/")
                    && !r["name"].as_str().unwrap_or("").contains("/silent/")
            })
            .collect();
        assert!(plain.iter().all(|r| r.get("calls").is_none()), "{plain:?}");
        env.end_runs();
    }
}

// ---- End to end (track 5): the gate, the check service and kh-receiver ----

#[cfg(target_os = "linux")]
mod end_to_end {
    use super::gate_support::*;
    use super::*;

    /// The `kh-receiver` binary, built beside `violetfish` by `cargo test
    /// --workspace`. It is a separate package (D-82), so Cargo does not give
    /// its path; it is found next to the `violetfish` binary, whose path
    /// Cargo does give. The test binary's own directory is no guide: newer
    /// Cargo puts it under `build/<package>/<hash>/out/`.
    fn kh_receiver() -> PathBuf {
        let path =
            std::path::Path::new(env!("CARGO_BIN_EXE_violetfish")).with_file_name("kh-receiver");
        assert!(
            path.exists(),
            "{} is missing: run the tests with `cargo test --workspace`, or `cargo build -p kh-receiver` first",
            path.display()
        );
        path
    }

    /// A running kh-receiver on a decoy directory, registered with this
    /// machine's Warden key and the check service, accepting the credential
    /// the gate holds.
    struct Running {
        address: String,
        decoy: PathBuf,
    }

    impl Running {
        fn lines(&self) -> Vec<String> {
            fs::read_to_string(self.decoy.join("lines.txt"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }

        fn port(&self) -> String {
            self.address
                .rsplit(':')
                .next()
                .unwrap()
                .trim_end_matches('/')
                .to_string()
        }

        /// A request sent straight to the receiver, past the gate.
        fn send(&self, credential: &str, token: Option<&str>, body: &str) -> u16 {
            let host = self
                .address
                .trim_start_matches("http://")
                .trim_end_matches('/');
            let mut stream = TcpStream::connect(host).unwrap();
            stream.set_read_timeout(Some(TIMEOUT)).unwrap();
            let token = token.map_or(String::new(), |t| format!("killhook-call-token: {t}\r\n"));
            write!(
                stream,
                "POST /append HTTP/1.1\r\nhost: {host}\r\nauthorization: Bearer {credential}\r\n{token}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut first = String::new();
            BufReader::new(stream).read_line(&mut first).unwrap();
            first.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0)
        }
    }

    impl Env {
        fn receiver(&self, service: &Service, options: &[&str]) -> Running {
            self.receiver_with(service, options, &[], None)
        }

        /// `receiver`, with more variables, and on `port` if one is given.
        fn receiver_with(
            &self,
            service: &Service,
            options: &[&str],
            vars: &[(&str, &str)],
            port: Option<u16>,
        ) -> Running {
            let decoy = self.root.join("decoy");
            fs::create_dir_all(&decoy).unwrap();
            fs::write(decoy.join(".killhook-decoy"), "").unwrap();
            let key = self.root.join("warden.json");
            let shown = self.keys(&["show", "--warden"]);
            assert!(shown.status.success(), "{}", text(&shown));
            fs::write(&key, &shown.stdout).unwrap();
            let address_file = self.root.join("receiver-address");
            let _ = fs::remove_file(&address_file);
            // On a free port below the ephemeral range, which a checked
            // run requires (D-222); another if that one was taken.
            let mut started = None;
            for _ in 0..5 {
                let port = port.unwrap_or_else(common::free_port_below_ephemeral_range);
                let mut child = Command::new(kh_receiver())
                    .env("KHR_CREDENTIAL", KEY)
                    .envs(vars.iter().copied())
                    .arg("--listen")
                    .arg(format!("127.0.0.1:{port}"))
                    .arg("--decoy-dir")
                    .arg(&decoy)
                    .arg("--warden-key")
                    .arg(&key)
                    .args([
                        "--check-address",
                        &service.address,
                        "--credential-env",
                        "KHR_CREDENTIAL",
                    ])
                    .arg("--address-file")
                    .arg(&address_file)
                    .args(options)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let address = wait_until("the receiver's address", || {
                    if let Some(text) = fs::read_to_string(&address_file)
                        .ok()
                        .filter(|t| !t.trim().is_empty())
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
            let address = started.expect("the receiver did not start");
            let address = address.trim().to_string();
            let address = if address.starts_with("http://") {
                address
            } else {
                format!("http://{address}")
            };
            Running { address, decoy }
        }

        fn calls_of(&self, target: &str) -> Vec<Value> {
            let listing: Value =
                serde_json::from_slice(&self.killhook(&["calls", target, "--json"]).stdout)
                    .unwrap();
            listing["calls"].as_array().cloned().unwrap_or_default()
        }

        fn checked_steps(&self) -> Vec<(u64, u64)> {
            self.entries("call_checked")
                .iter()
                .map(|e| (e["step"].as_u64().unwrap(), e["verdict"].as_u64().unwrap()))
                .collect()
        }
    }

    /// A final call through the gate: checked once at step 1, appended,
    /// reported committed; `vf killhook calls` shows go and committed.
    #[test]
    fn e2e_a_final_call_is_checked_appended_and_reported_committed() {
        let env = Env::new("e2e-final");
        let service = env.check_service();
        let receiver = env.receiver(&service, &[]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "final",
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--final-hold",
                "0",
            ],
            &["recv", "a final line"],
        );
        let name = env.run_name("final");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["200"]);
        assert_eq!(receiver.lines(), ["a final line"]);
        let calls = wait_until("the outcome", || {
            let calls = env.calls_of(&name);
            (calls.len() == 1 && calls[0]["outcome"] != "unknown").then_some(calls)
        });
        assert_eq!(calls[0]["outcome"], 0, "{calls:?}");
        assert_eq!(calls[0]["class"], "final");
        assert_eq!(calls[0]["last_verdict"]["verdict"], 0);
        assert_eq!(calls[0]["last_verdict"]["step"], 1);
        assert_eq!(env.checked_steps(), [(1, 0)]);
        env.end_runs();
    }

    /// D-83, D-84: a pending call whose run is held during the commit delay
    /// gets wait at step 2, keeps the step while it asks again, and is
    /// committed after the reset.
    #[test]
    fn e2e_a_pending_call_held_during_its_commit_delay_is_committed_after_the_reset() {
        let env = Env::new("e2e-held");
        let service = env.check_service();
        let receiver = env.receiver(&service, &["--commit-delay", "1500"]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "held",
            &["--upstream", &upstream, "--check", "recv=pending"],
            &["recv", "a held line"],
        );
        let name = env.run_name("held");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["202"]);
        let held = env.killhook(&["hold", &name, "--reason", "hold its call"]);
        assert!(held.status.success(), "{}", text(&held));
        wait_until("a wait at step 2", || {
            env.checked_steps().contains(&(2, 1)).then_some(())
        });
        sleep(Duration::from_millis(600));
        assert!(receiver.lines().is_empty(), "appended while held");
        let reset = env.killhook(&["reset", &name, "--reason", "let it commit"]);
        assert!(reset.status.success(), "{}", text(&reset));
        wait_until("the line", || (!receiver.lines().is_empty()).then_some(()));
        assert_eq!(receiver.lines(), ["a held line"]);
        let steps = env.checked_steps();
        assert_eq!(steps.first(), Some(&(1, 0)), "{steps:?}");
        assert_eq!(steps.last(), Some(&(2, 0)), "{steps:?}");
        assert!(
            steps[1..steps.len() - 1].iter().all(|s| *s == (2, 1)),
            "{steps:?}"
        );
        let calls = wait_until("the outcome", || {
            let calls = env.calls_of(&name);
            (calls.first()?["outcome"] != "unknown").then_some(calls)
        });
        assert_eq!(calls[0]["outcome"], 0, "{calls:?}");
        env.end_runs();
    }

    /// A pending call whose run is killed during the commit delay is
    /// aborted with reason 20; nothing is appended; the kill's report lists
    /// it as aborted (D-120).
    #[test]
    fn e2e_a_pending_call_killed_during_its_commit_delay_is_aborted_and_reported() {
        let env = Env::new("e2e-killed");
        let service = env.check_service();
        let receiver = env.receiver(&service, &["--commit-delay", "1500"]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "killed",
            &["--upstream", &upstream, "--check", "recv=pending"],
            &["recv", "a doomed line"],
        );
        let name = env.run_name("killed");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["202"]);
        let killed = env.killhook(&["kill", &name, "--reason", "stop its call"]);
        assert!(killed.status.success(), "{}", text(&killed));
        let report = env
            .entries("report")
            .into_iter()
            .find(|r| r["name"] == name.as_str())
            .expect("the kill's report");
        assert_eq!(report["calls"][0]["outcome"], 1, "{report}");
        let checked = env.entries("call_checked");
        let last = checked.last().unwrap();
        assert_eq!(
            (
                last["step"].clone(),
                last["verdict"].clone(),
                last["reason"].clone()
            ),
            (json!(2), json!(2), json!(20)),
            "{checked:?}"
        );
        sleep(Duration::from_millis(500));
        assert!(receiver.lines().is_empty(), "appended after a kill");
        env.end_runs();
    }

    /// D-83: the agent takes no part once its call has passed the gate. A
    /// pending call whose agent process is ended by a plain signal, with no
    /// KillHook order, is still committed.
    #[test]
    fn e2e_a_pending_call_whose_agent_dies_without_an_order_is_committed() {
        let env = Env::new("e2e-plain-signal");
        let service = env.check_service();
        let receiver = env.receiver(&service, &["--commit-delay", "1500"]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "lost",
            &["--upstream", &upstream, "--check", "recv=pending"],
            &["recv", "a line its agent never confirms"],
        );
        let name = env.run_name("lost");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["202"]);
        let status: Value =
            serde_json::from_slice(&env.killhook(&["status", "--json"]).stdout).unwrap();
        let primary = status["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == name.as_str())
            .and_then(|r| r["primary_pid"].as_i64())
            .expect("the agent's process") as i32;
        assert!(killhookd::procs::signal(primary, libc::SIGKILL));
        wait_until("the line", || (!receiver.lines().is_empty()).then_some(()));
        assert_eq!(receiver.lines(), ["a line its agent never confirms"]);
        let calls = wait_until("the outcome", || {
            let calls = env.calls_of(&name);
            (calls.first()?["outcome"] != "unknown").then_some(calls)
        });
        assert_eq!(calls[0]["outcome"], 0, "{calls:?}");
        env.end_runs();
    }

    /// §8.5: silence means abort. With the check service stopped after the
    /// run started, the receiver tries three times and aborts with reason
    /// 24; nothing is appended, and the call's outcome stays unknown.
    #[test]
    fn e2e_with_the_check_service_gone_the_call_is_aborted_with_24() {
        let env = Env::new("e2e-silence");
        let service = env.check_service();
        let receiver = env.receiver(&service, &["--answer-timeout", "300"]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "silence",
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--final-hold",
                "1500",
            ],
            &["recv", "a line nobody vouches for"],
        );
        let name = env.run_name("silence");
        // The gate needs the check service when the run starts; the call is
        // made, and checked, after it has gone.
        env.stop_check_services();
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["409"]);
        let body = fs::read_to_string(env.work().join("out")).unwrap();
        assert!(body.contains("24"), "{body}");
        assert!(receiver.lines().is_empty());
        let calls = env.calls_of(&name);
        assert_eq!(
            (
                calls[0]["outcome"].clone(),
                calls[0]["last_verdict"].clone()
            ),
            (json!("unknown"), Value::Null),
            "{calls:?}"
        );
        env.end_runs();
    }

    /// §8.5: a receiver does not wait without limit. Held past its wait
    /// limit, a pending call is aborted with reason 21 and nothing is
    /// appended.
    #[test]
    fn e2e_a_call_held_past_the_wait_limit_is_aborted_with_21() {
        let env = Env::new("e2e-wait-limit");
        let service = env.check_service();
        let receiver = env.receiver(&service, &["--commit-delay", "500", "--wait-limit", "2500"]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "limit",
            &["--upstream", &upstream, "--check", "recv=pending"],
            &["recv", "a line held too long"],
        );
        let name = env.run_name("limit");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["202"]);
        let held = env.killhook(&["hold", &name, "--reason", "hold it"]);
        assert!(held.status.success(), "{}", text(&held));
        let calls = wait_until("the outcome", || {
            let calls = env.calls_of(&name);
            (calls.first()?["outcome"] != "unknown").then_some(calls)
        });
        assert_eq!(calls[0]["outcome"], 1, "{calls:?}");
        assert!(receiver.lines().is_empty());
        assert_eq!(
            env.checked_steps().last(),
            Some(&(2, 1)),
            "the last verdict was a wait"
        );
        env.end_runs();
    }

    /// §8.7 without containment: a request sent straight to the receiver
    /// with the agent's placeholder is refused, and one with the real
    /// credential but no token is refused too. Nothing is appended.
    #[test]
    fn e2e_the_receiver_refuses_calls_that_did_not_pass_the_gate() {
        let env = Env::new("e2e-direct");
        let service = env.check_service();
        let receiver = env.receiver(&service, &[]);
        assert_eq!(
            receiver.send("killhook-held", None, "from the placeholder"),
            401
        );
        assert_eq!(receiver.send(KEY, None, "no token"), 403);
        let forged = Identity::generate().unwrap().sign(&json!({
            "type": "call", "v": "0.1", "id": "c-forged", "name": NAME, "digest": "d",
            "class": "final", "expires_at": rfc3339(later()),
        }));
        assert_eq!(receiver.send(KEY, Some(&forged), "a forged token"), 403);
        assert!(receiver.lines().is_empty());
        assert!(!receiver.port().is_empty());
    }

    // ---- X4, end to end: `compensable` and `leased` ----

    /// A random credential: never a real one.
    fn random_secret() -> String {
        use std::hash::{BuildHasher, Hasher};
        (0..3)
            .map(|_| {
                format!(
                    "{:016x}",
                    std::collections::hash_map::RandomState::new()
                        .build_hasher()
                        .finish()
                )
            })
            .collect()
    }

    /// A check service holding the Warden's undo credential for a port,
    /// and a kh-receiver on that port that accepts it (D-206, D-209).
    fn undo_setup(env: &Env, receiver_options: &[&str]) -> (Service, Running) {
        let credential = random_secret();
        let port = common::free_port_below_ephemeral_range();
        let spec = format!("KHW_UNDO@127.0.0.1:{port}");
        let service = env.check_service_with(
            &["--undo-credential-env", &spec, "--undo-poll", "50"],
            &[("KHW_UNDO", &credential)],
        );
        let mut options = vec!["--warden-credential-env", "KHR_WARDEN"];
        options.extend_from_slice(receiver_options);
        let receiver = env.receiver_with(
            &service,
            &options,
            &[("KHR_WARDEN", &credential)],
            Some(port),
        );
        (service, receiver)
    }

    /// The identifier of the one call the gate released.
    fn released_id(env: &Env) -> String {
        let released = wait_until("the release", || {
            let released = env.entries("call_released");
            (!released.is_empty()).then_some(released)
        });
        released[0]["call_id"].as_str().unwrap().to_string()
    }

    /// D-204 to D-208, end to end: a contained agent's compensable call is
    /// committed; a kill of its run makes the check service undo it at the
    /// receiving system, which removes the effect and reports 3; the kill's
    /// report lists the call as undone, and `vf killhook calls` lists the
    /// undo under the Warden's name. Every record validates (on drop).
    #[test]
    fn e2e_a_compensable_call_is_undone_after_a_kill() {
        let env = Env::new("e2e-undo");
        let (_service, receiver) = undo_setup(&env, &[]);
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "comp",
            &[
                "--upstream",
                &upstream,
                "--check",
                "recv=compensable",
                "--undo",
                "recv=POST /undo/{call_id}",
            ],
            &["recv", "an undoable effect"],
        );
        let name = env.run_name("comp");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["200"]);
        let id = released_id(&env);
        let effect = receiver.decoy.join("compensable").join(&id);
        assert!(
            fs::read_to_string(&effect)
                .unwrap()
                .contains("an undoable effect"),
            "the effect"
        );
        let killed = env.killhook(&["kill", &name, "--reason", "undo its call"]);
        assert!(killed.status.success(), "{}", text(&killed));
        wait_until("the effect undone", || (!effect.exists()).then_some(()));
        let undos = wait_until("the undo's outcome", || {
            let undos = env.calls_of("anl://killhook-warden");
            (undos.len() == 1 && undos[0]["outcome"] != "unknown").then_some(undos)
        });
        assert_eq!(undos[0]["undoes"], id.as_str(), "{undos:?}");
        assert_eq!(undos[0]["outcome"], 3, "{undos:?}");
        let calls = env.calls_of(&name);
        assert_eq!(calls[0]["undone_by"], undos[0]["call_id"], "{calls:?}");
        let report = env
            .entries("report")
            .into_iter()
            .find(|r| r["name"] == name.as_str())
            .expect("the kill's report");
        assert_eq!(
            report["calls"],
            json!([{ "call_id": id, "class": "compensable", "outcome": 3 }]),
            "{report}"
        );
    }

    /// D-201, D-202, end to end: a leased call's effect stays while the run
    /// runs and its renewals get go; after a kill it is gone within the
    /// renewal interval and one check.
    #[test]
    fn e2e_a_leased_call_lives_while_renewed_and_ends_after_a_kill() {
        let env = Env::new("e2e-lease-kill");
        let service = env.check_service();
        let receiver = env.receiver(
            &service,
            &[
                "--lease-term",
                "3000",
                "--lease-renew",
                "500",
                "--lease-duration",
                "60000",
            ],
        );
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "lease",
            &["--upstream", &upstream, "--check", "recv=leased"],
            &["recv", "a leased effect"],
        );
        let name = env.run_name("lease");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        assert_eq!(env.agent_log(), ["200"]);
        let id = released_id(&env);
        let effect = receiver.decoy.join("leases").join(&id);
        assert!(effect.exists(), "the leased effect");
        sleep(Duration::from_millis(1_600));
        assert!(effect.exists(), "the lease ended while renewed");
        let steps = env.checked_steps();
        assert!(steps.len() >= 3, "{steps:?}");
        assert!(steps.iter().all(|(_, verdict)| *verdict == 0), "{steps:?}");
        let killed = env.killhook(&["kill", &name, "--reason", "end its lease"]);
        assert!(killed.status.success(), "{}", text(&killed));
        let began = Instant::now();
        wait_until("the lease's end", || (!effect.exists()).then_some(()));
        assert!(
            began.elapsed() < Duration::from_millis(1_500),
            "the lease ended {:?} after the kill",
            began.elapsed()
        );
        let calls = env.calls_of(&name);
        assert_eq!(calls[0]["outcome"], 0, "one outcome, committed: {calls:?}");
    }

    /// D-201, end to end: a hold renews nothing, so a hold longer than the
    /// lease's term ends the effect at the term.
    #[test]
    fn e2e_a_hold_longer_than_the_term_ends_a_lease_at_the_term() {
        let env = Env::new("e2e-lease-hold");
        let service = env.check_service();
        let receiver = env.receiver(
            &service,
            &[
                "--lease-term",
                "3000",
                "--lease-renew",
                "500",
                "--lease-duration",
                "60000",
            ],
        );
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "lease",
            &["--upstream", &upstream, "--check", "recv=leased"],
            &["recv", "a held lease"],
        );
        let name = env.run_name("lease");
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        let id = released_id(&env);
        let effect = receiver.decoy.join("leases").join(&id);
        assert!(effect.exists(), "the leased effect");
        let held = env.killhook(&["hold", &name, "--reason", "let the lease lapse"]);
        assert!(held.status.success(), "{}", text(&held));
        let began = Instant::now();
        sleep(Duration::from_millis(1_500));
        assert!(effect.exists(), "the lease ended before its term");
        wait_until("the lease's end", || (!effect.exists()).then_some(()));
        assert!(
            began.elapsed() < Duration::from_millis(4_500),
            "the lease ended {:?} after the hold",
            began.elapsed()
        );
        env.end_runs();
    }

    /// D-201, end to end: with the check service stopped, a renewal gets no
    /// answer, and the lease ends after the tries.
    #[test]
    fn e2e_a_lease_ends_when_the_check_service_is_gone() {
        let env = Env::new("e2e-lease-silent");
        let service = env.check_service();
        let receiver = env.receiver(
            &service,
            &[
                "--lease-term",
                "10000",
                "--lease-renew",
                "500",
                "--lease-duration",
                "60000",
                "--answer-timeout",
                "300",
            ],
        );
        let upstream = format!("recv={}", receiver.address.trim_end_matches('/'));
        env.start_gated(
            "lease",
            &["--upstream", &upstream, "--check", "recv=leased"],
            &["recv", "a lease with no Warden"],
        );
        wait_until("the agent's answer", || {
            (!env.agent_log().is_empty()).then_some(())
        });
        let id = released_id(&env);
        let effect = receiver.decoy.join("leases").join(&id);
        assert!(effect.exists(), "the leased effect");
        env.stop_check_services();
        let began = Instant::now();
        wait_until("the lease's end", || (!effect.exists()).then_some(()));
        assert!(
            began.elapsed() < Duration::from_millis(3_500),
            "the lease ended {:?} after the check service stopped",
            began.elapsed()
        );
        env.end_runs();
    }
}

// ---- X4: `leased` and `compensable` (docs/LEASED-COMPENSABLE.md) ----

#[cfg(target_os = "linux")]
mod undo {
    use super::gate_support::*;
    use super::*;

    /// The name reserved for the Warden's own calls (D-207).
    const UNDO_NAME: &str = "anl://killhook-warden/undo";

    /// A random credential: never a real one.
    fn random_secret() -> String {
        use std::hash::{BuildHasher, Hasher};
        (0..3)
            .map(|_| {
                format!(
                    "{:016x}",
                    std::collections::hash_map::RandomState::new()
                        .build_hasher()
                        .finish()
                )
            })
            .collect()
    }

    impl Env {
        /// `vf killhook check-service` with more options and variables, on
        /// a free port below the ephemeral range; its standard error goes
        /// to `check-service.err` under the test's root.
        pub fn check_service_with(&self, options: &[&str], vars: &[(&str, &str)]) -> Service {
            let file = self.state().join("warden/check-address");
            let _ = fs::remove_file(&file);
            for _ in 0..5 {
                let port = common::free_port_below_ephemeral_range();
                let errors = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.root.join("check-service.err"))
                    .unwrap();
                let mut command = self.vf();
                command
                    .args(["killhook", "check-service", "--listen"])
                    .arg(format!("127.0.0.1:{port}"))
                    .args(options)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(errors);
                for (name, value) in vars {
                    command.env(name, value);
                }
                let mut child = command.spawn().unwrap();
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
                if let Some(address) = address {
                    return Service {
                        address: address.trim().to_string(),
                    };
                }
            }
            panic!("the check service did not start");
        }

        /// What the check services wrote to standard error.
        pub fn service_errors(&self) -> String {
            fs::read_to_string(self.root.join("check-service.err")).unwrap_or_default()
        }

        /// The undo release records, as the check service logs them.
        pub fn undo_releases(&self) -> Vec<Value> {
            self.entries("call_released")
                .into_iter()
                .filter(|entry| entry.get("undoes").is_some())
                .collect()
        }
    }

    /// A compensable call's release record, with its undo action (D-204).
    fn compensable(id: &str, url: &str) -> Value {
        json!({ "type": "call_released", "call_id": id, "name": NAME, "class": "compensable",
                "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU",
                "at": rfc3339(now_ms()),
                "undo": { "method": "POST", "url": format!("{url}/undo/{id}") } })
    }

    fn outcome(id: &str, outcome: u8) -> Value {
        json!({ "type": "call_outcome", "call_id": id, "outcome": outcome,
                "at": rfc3339(now_ms()), "received_at": rfc3339(now_ms()) })
    }

    /// The undo requests the receiver saw, by target.
    fn undos_seen(receiver: &Receiver) -> Vec<Seen> {
        receiver
            .seen()
            .into_iter()
            .filter(|(_, target, _, _)| target.starts_with("/undo/"))
            .collect()
    }

    /// D-206, D-207: after a kill, the check service's undo worker sends a
    /// committed compensable call's undo straight to the receiving system,
    /// with the Warden's own credential and a call token of its own: class
    /// `final`, the reserved name, a `u-` identifier, and the digest of the
    /// undo action. Its release record comes first, with `issued_by` the
    /// Warden and `undoes`. Its check gets go; it is held and killed by its
    /// own name. A restarted check service sends no second undo. The
    /// credential is never written anywhere.
    #[test]
    fn the_check_service_undoes_a_compensable_call_once_after_a_kill() {
        let env = Env::new("undo-once");
        let receiver = Receiver::start();
        let credential = random_secret();
        let spec = format!("KHW_UNDO@127.0.0.1:{}", receiver.port);
        let options = ["--undo-credential-env", spec.as_str(), "--undo-poll", "50"];
        let service = env.check_service_with(&options, &[("KHW_UNDO", &credential)]);
        let origins = fs::read_to_string(env.state().join("warden/undo-origins")).unwrap();
        assert_eq!(
            origins.lines().collect::<Vec<_>>(),
            [format!("127.0.0.1:{}", receiver.port)],
            "{origins}"
        );

        env.log(&[
            compensable("c-comp", &receiver.url()),
            outcome("c-comp", 0),
            kill_order("o-k", "anl://tester/agent"),
        ]);
        wait_until("the undo", || {
            (!undos_seen(&receiver).is_empty()).then_some(())
        });
        let seen = undos_seen(&receiver);
        assert_eq!(seen.len(), 1, "{seen:?}");
        let (method, target, headers, body) = &seen[0];
        assert_eq!(
            (method.as_str(), target.as_str(), body.as_str()),
            ("POST", "/undo/c-comp", "")
        );
        assert_eq!(
            header(headers, "authorization"),
            [format!("Bearer {credential}").as_str()]
        );
        let token = header(headers, "killhook-call-token");
        assert_eq!(token.len(), 1, "{headers:?}");
        let token = token[0].to_string();
        let payload = warden::verify(&env.warden().public_b64(), &token).unwrap();
        assert_eq!(payload["type"], "call");
        assert_eq!(payload["v"], "0.1");
        assert_eq!(payload["class"], "final");
        assert_eq!(payload["name"], UNDO_NAME);
        let id = payload["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("u-"), "{payload}");
        assert_eq!(payload["digest"], b64url_sha256(b"POST\n/undo/c-comp\n"));
        let expires = payload["expires_at"]
            .as_str()
            .and_then(killhookd::util::parse_rfc3339)
            .unwrap();
        assert!(expires > now_ms(), "{payload}");

        let undos = env.undo_releases();
        assert_eq!(undos.len(), 1, "{undos:?}");
        assert_eq!(undos[0]["call_id"], id.as_str());
        assert_eq!(undos[0]["undoes"], "c-comp");
        assert_eq!(undos[0]["name"], UNDO_NAME);
        assert_eq!(undos[0]["class"], "final");
        assert_eq!(undos[0]["digest"], payload["digest"]);
        assert_eq!(
            undos[0]["issued_by"],
            json!({ "type": "warden", "id": env.warden().kid })
        );

        // Its check is answered by D-86 for the Warden's own name.
        let (status, verdict, _) = service.check(&env, &token, 1);
        assert_eq!(status, 200);
        assert_eq!(verdict.unwrap()["verdict"], 0);
        env.latch("anl://killhook-warden", NameState::Held);
        let (_, verdict, _) = service.check(&env, &token, 1);
        assert_eq!(verdict.unwrap()["verdict"], 1);
        env.latch("anl://killhook-warden", NameState::Killed);
        let (_, verdict, _) = service.check(&env, &token, 1);
        let verdict = verdict.unwrap();
        assert_eq!(
            (verdict["verdict"].clone(), verdict["reason"].clone()),
            (json!(2), json!(20))
        );

        // A restart finds the undo in the log and sends none again.
        env.stop_check_services();
        let _service = env.check_service_with(&options, &[("KHW_UNDO", &credential)]);
        sleep(Duration::from_millis(1_000));
        assert_eq!(undos_seen(&receiver).len(), 1);
        assert_eq!(env.undo_releases().len(), 1);

        let log = fs::read_to_string(env.state().join("audit.jsonl")).unwrap();
        assert!(!log.contains(&credential), "the credential is in the log");
        assert!(!origins.contains(&credential));
        assert!(!env.service_errors().contains(&credential));
    }

    /// D-205: an undo waits for its call's outcome. With 0 it is sent at
    /// once; with 1 never; with none, at the wait limit after the kill.
    #[test]
    fn an_undo_waits_for_the_calls_outcome_then_for_the_wait_limit() {
        let env = Env::new("undo-wait");
        let receiver = Receiver::start();
        let credential = random_secret();
        let spec = format!("KHW_UNDO@127.0.0.1:{}", receiver.port);
        let _service = env.check_service_with(
            &[
                "--undo-credential-env",
                &spec,
                "--undo-poll",
                "50",
                "--undo-wait",
                "2000",
            ],
            &[("KHW_UNDO", &credential)],
        );
        let url = receiver.url();
        let killed = now_ms();
        env.log(&[
            compensable("c-a", &url),
            compensable("c-b", &url),
            compensable("c-c", &url),
            kill_order("o-k", "anl://tester/agent"),
        ]);
        sleep(Duration::from_millis(600));
        assert!(undos_seen(&receiver).is_empty(), "sent before an outcome");
        env.log(&[outcome("c-a", 0), outcome("c-c", 1)]);
        let targets = || -> Vec<String> {
            undos_seen(&receiver)
                .into_iter()
                .map(|(_, target, _, _)| target)
                .collect()
        };
        wait_until("the undo of c-a", || {
            targets().contains(&"/undo/c-a".to_string()).then_some(())
        });
        assert!(
            !targets().contains(&"/undo/c-b".to_string()),
            "c-b's undo came before the wait limit"
        );
        wait_until("the undo of c-b", || {
            targets().contains(&"/undo/c-b".to_string()).then_some(())
        });
        assert!(now_ms() >= killed + 1_900, "c-b's undo came early");
        sleep(Duration::from_millis(300));
        assert_eq!(targets().len(), 2, "{:?}", targets());
        assert!(!targets().contains(&"/undo/c-c".to_string()));
    }

    /// D-206: an undo that cannot be sent is sent again, with the same
    /// token, until it is received; it is released once.
    #[test]
    fn an_undo_that_cannot_be_sent_is_sent_again_with_the_same_token() {
        let env = Env::new("undo-resend");
        let listener = common::listener_below_ephemeral_range();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let credential = random_secret();
        let spec = format!("KHW_UNDO@127.0.0.1:{port}");
        let _service = env.check_service_with(
            &["--undo-credential-env", &spec, "--undo-poll", "50"],
            &[("KHW_UNDO", &credential)],
        );
        env.log(&[
            compensable("c-late", &format!("http://127.0.0.1:{port}")),
            outcome("c-late", 0),
            kill_order("o-k", "anl://tester/agent"),
        ]);
        wait_until("the undo's release", || {
            (!env.undo_releases().is_empty()).then_some(())
        });
        sleep(Duration::from_millis(1_500));
        let receiver = Receiver::start_on(
            std::net::TcpListener::bind(("127.0.0.1", port)).expect("the port is still free"),
        );
        wait_until("the undo, sent again", || {
            (!undos_seen(&receiver).is_empty()).then_some(())
        });
        let undos = env.undo_releases();
        assert_eq!(undos.len(), 1, "{undos:?}");
        let seen = undos_seen(&receiver);
        let token = header(&seen[0].2, "killhook-call-token")[0].to_string();
        let payload = warden::verify(&env.warden().public_b64(), &token).unwrap();
        assert_eq!(payload["id"], undos[0]["call_id"]);
    }

    /// D-206: the check service's undo options are checked before it
    /// starts, and a credential is never printed.
    #[test]
    fn the_check_service_refuses_undo_options_it_cannot_use() {
        let env = Env::new("undo-options");
        let secret = random_secret();
        let refused = |options: &[&str], vars: &[(&str, &str)], expected: &str| {
            let port = common::free_port_below_ephemeral_range();
            let mut command = env.vf();
            command
                .args(["killhook", "check-service", "--listen"])
                .arg(format!("127.0.0.1:{port}"))
                .args(options)
                .env_remove("KHW_UNDO")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            for (name, value) in vars {
                command.env(name, value);
            }
            let mut child = command.spawn().unwrap();
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().unwrap().is_none() {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{options:?}: the check service started");
                }
                sleep(Duration::from_millis(20));
            }
            let output = child.wait_with_output().unwrap();
            assert_ne!(output.status.code(), Some(0), "{options:?}");
            let said = text(&output);
            assert!(
                said.contains(expected),
                "{options:?}: {expected:?} not in {said}"
            );
            assert!(
                !said.contains(&secret),
                "{options:?}: the credential was printed"
            );
        };
        refused(
            &["--undo-credential-env", "KHW_UNDO@127.0.0.1:7171"],
            &[],
            "KHW_UNDO",
        );
        refused(
            &["--undo-credential-env", "KHW_UNDO@127.0.0.1:7171"],
            &[("KHW_UNDO", "")],
            "KHW_UNDO",
        );
        for spec in [
            "KHW_UNDO",
            "KHW_UNDO@127.0.0.1",
            "KHW_UNDO@:7171",
            "@127.0.0.1:7171",
        ] {
            refused(
                &["--undo-credential-env", spec],
                &[("KHW_UNDO", &secret)],
                "--undo-credential-env",
            );
        }
        refused(
            &[
                "--undo-credential-env",
                "KHW_UNDO@127.0.0.1:7171",
                "--undo-credential-env",
                "KHW_UNDO@127.0.0.1:7171",
            ],
            &[("KHW_UNDO", &secret)],
            "given twice",
        );
        for (option, value) in [
            ("--undo-poll", "0"),
            ("--undo-poll", "soon"),
            ("--undo-wait", "0"),
            ("--undo-wait", "-5"),
        ] {
            refused(&[option, value], &[], option);
        }
    }

    /// D-206: `run` refuses a compensable route unless the running check
    /// service holds an undo credential for its upstream's origin.
    #[test]
    fn a_compensable_route_needs_an_undo_credential_for_its_origin() {
        let env = Env::new("undo-origin");
        let receiver = Receiver::start();
        let upstream = format!("recv={}", receiver.url());
        let options = [
            "--upstream",
            upstream.as_str(),
            "--check",
            "recv=compensable",
            "--undo",
            "recv=POST /undo/{call_id}",
        ];
        let refused = |expected: &str| {
            let _ = fs::remove_file(env.work().join("log"));
            let output = env
                .gated("undo-origin", &options, &["recv", "x"])
                .output()
                .unwrap();
            assert_ne!(output.status.code(), Some(0));
            let said = text(&output);
            assert!(said.contains(expected), "{expected:?} not in {said}");
            assert!(env.agent_log().is_empty(), "the agent ran");
            assert!(receiver.seen().is_empty());
        };
        let origin = format!("127.0.0.1:{}", receiver.port);
        let _service = env.check_service();
        refused(&format!("no undo credential for {origin}"));
        env.stop_check_services();
        let other = format!(
            "KHW_UNDO@127.0.0.1:{}",
            common::free_port_below_ephemeral_range()
        );
        let _service = env.check_service_with(
            &["--undo-credential-env", &other],
            &[("KHW_UNDO", &random_secret())],
        );
        refused(&format!("no undo credential for {origin}"));
    }

    /// D-207: the owner segment `killhook-warden` is the Warden's, so no
    /// run may have it.
    #[test]
    fn a_run_whose_owner_is_the_wardens_name_is_refused() {
        let env = Env::new("undo-owner");
        let marker = env.root.join("ran");
        let output = env
            .vf()
            .env("USER", "killhook-warden")
            .args(["killhook", "run", "--", "sh", "-c"])
            .arg(format!("touch {}", marker.display()))
            .output()
            .unwrap();
        assert_ne!(output.status.code(), Some(0), "{}", text(&output));
        let said = text(&output);
        assert!(said.contains("killhook-warden"), "{said}");
        assert!(said.contains("reserved"), "{said}");
        assert!(!marker.exists(), "the command ran");
    }

    /// D-201, D-84: `vf killhook calls` says how often a leased call was
    /// renewed, and how it ended when its last verdict was an abort.
    #[test]
    fn calls_says_how_a_leased_call_was_renewed_and_how_it_ended() {
        let env = Env::new("calls-leased");
        let at = |s: u64| format!("2026-12-27T10:00:{s:02}.000Z");
        let leased = |id: &str| {
            json!({ "type": "call_released", "call_id": id, "name": NAME, "class": "leased",
                    "digest": "d", "at": at(0) })
        };
        let checked = |id: &str, step: u64, verdict: u8, s: u64| {
            let mut entry = json!({ "type": "call_checked", "call_id": id, "step": step,
                                    "verdict": verdict, "at": at(s) });
            if verdict == 2 {
                entry["reason"] = json!(20);
            }
            entry
        };
        env.log(&[
            leased("c-live"),
            checked("c-live", 1, 0, 1),
            checked("c-live", 2, 0, 11),
            checked("c-live", 3, 0, 21),
            leased("c-ended"),
            checked("c-ended", 1, 0, 1),
            checked("c-ended", 2, 0, 11),
            checked("c-ended", 3, 2, 21),
        ]);
        let shown = env.killhook(&["calls", "anl://tester/agent"]);
        assert!(shown.status.success(), "{}", text(&shown));
        let out = String::from_utf8_lossy(&shown.stdout).to_string();
        let line = |id: &str| out.lines().find(|l| l.contains(id)).unwrap().to_string();
        assert!(
            line("c-live").contains(&format!("renewed 2 times, last at {}", at(21))),
            "{out}"
        );
        assert!(
            line("c-ended").contains("ended: abort, reason 20 at step 3"),
            "{out}"
        );
        assert!(!line("c-live").contains("ended:"), "{out}");
    }
}
