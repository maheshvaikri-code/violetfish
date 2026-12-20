//! The plain credential (D-150): a second credential, given with
//! `--plain-credential-env`, that `kh-receiver` accepts without a call token
//! and never checks, for baselines. Draft Section 8.7 requires a token only
//! for a credential provisioned with the Warden's key. Calls made with the
//! registered credential are unchanged.

mod common;

use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{
    base_args, closed_check_address, random_string, send, token, unique_id, Answer, Decoy,
    Response, Running, Stub, TestKey, CREDENTIAL_ENV,
};
use serde_json::json;

const PLAIN_ENV: &str = "KHR_TEST_PLAIN_CREDENTIAL";

struct Setup {
    decoy: Decoy,
    stub: Stub,
    receiver: Running,
    plain: String,
}

/// A receiver with a registered and a plain credential, and a stub check
/// service that would answer go.
fn setup() -> Setup {
    setup_with(&[])
}

/// As `setup`, with more options.
fn setup_with(extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let plain = random_string();
    let mut args = vec![
        "--plain-credential-env",
        PLAIN_ENV,
        "--answer-timeout",
        "300",
    ];
    args.extend_from_slice(extra);
    let receiver =
        Running::start_with_env(&decoy, &stub.check_address(), &args, &[(PLAIN_ENV, &plain)]);
    Setup {
        decoy,
        stub,
        receiver,
        plain,
    }
}

impl Setup {
    fn plain_call(&self, target: &str, token: Option<&str>, body: &str) -> Response {
        self.plain_request("POST", target, token, body)
    }

    fn plain_request(
        &self,
        method: &str,
        target: &str,
        token: Option<&str>,
        body: &str,
    ) -> Response {
        let bearer = format!("Bearer {}", self.plain);
        let mut headers = vec![("authorization", bearer.as_str())];
        if let Some(token) = token {
            headers.push(("KillHook-Call-Token", token));
        }
        send(
            self.receiver.addr,
            method,
            target,
            &headers,
            body.as_bytes(),
        )
    }

    /// Nothing reached the check service: no check and no outcome, after
    /// leaving time for an outcome to be sent.
    fn assert_check_service_untouched(&self) {
        thread::sleep(Duration::from_millis(400));
        assert!(self.stub.checks().is_empty(), "a check was sent");
        assert!(self.stub.outcomes().is_empty(), "an outcome was sent");
    }
}

/// Runs the receiver with both credential variables as given (None leaves
/// one unset) and returns how it exited.
fn run_with(args: &[String], registered: Option<&str>, plain: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kh-receiver"));
    command
        .args(args)
        .env_remove(CREDENTIAL_ENV)
        .env_remove(PLAIN_ENV)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(value) = registered {
        command.env(CREDENTIAL_ENV, value);
    }
    if let Some(value) = plain {
        command.env(PLAIN_ENV, value);
    }
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("kh-receiver did not exit");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn a_plain_call_without_a_token_is_appended_and_nothing_is_checked() {
    let s = setup();
    let response = s.plain_call("/append", None, "a baseline line\n");
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    // A final call, committed at once, under an identifier the receiver
    // assigns (D-157).
    let answer = response.json();
    assert_eq!(answer["result"], "committed", "{answer}");
    assert!(
        answer["call_id"].as_str().is_some_and(|id| !id.is_empty()),
        "{answer}"
    );
    assert_eq!(s.decoy.lines(), "a baseline line\n");
    s.assert_check_service_untouched();
}

// ---- D-157: a plain call's class, by its path ----

#[test]
fn a_plain_pending_call_is_prepared_held_for_the_commit_delay_then_committed_unchecked() {
    let s = setup_with(&["--commit-delay", "800"]);
    let sent = Instant::now();
    let response = s.plain_call("/append/pending", None, "held, then kept\n");
    assert_eq!(
        response.status,
        202,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    let answer = response.json();
    assert_eq!(answer["result"], "accepted", "{answer}");
    assert!(answer["call_id"].is_string(), "{answer}");
    assert!(
        s.decoy.nothing_appended(),
        "committed before the commit delay"
    );
    // The line itself, not the file: the receiver makes the file, then
    // writes the line, and the file read between the two is empty (#82).
    assert!(common::wait_until(Duration::from_secs(5), || {
        s.decoy.lines() == "held, then kept\n"
    }));
    assert!(sent.elapsed() >= Duration::from_millis(800));
    assert_eq!(s.decoy.lines(), "held, then kept\n");
    s.assert_check_service_untouched();
}

#[test]
fn a_plain_final_call_named_by_its_path_commits_at_once() {
    let s = setup_with(&["--commit-delay", "5000"]);
    let response = s.plain_call("/append/final", None, "now\n");
    assert_eq!(response.status, 200);
    assert_eq!(response.json()["result"], "committed");
    assert_eq!(s.decoy.lines(), "now\n");
    s.assert_check_service_untouched();
}

#[test]
fn each_plain_call_gets_its_own_identifier() {
    let s = setup();
    let ids: Vec<String> = (0..3)
        .map(|i| {
            s.plain_call("/append", None, &format!("{i}\n")).json()["call_id"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "{ids:?}"
    );
}

#[test]
fn a_class_not_built_or_not_known_is_refused_for_a_plain_call() {
    let s = setup();
    for class in ["leased", "compensable"] {
        assert_eq!(
            s.plain_call(&format!("/append/{class}"), None, "x\n")
                .status,
            501
        );
    }
    assert_eq!(s.plain_call("/append/whenever", None, "x\n").status, 404);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_registered_call_may_name_its_tokens_class_in_the_path_and_no_other() {
    let s = setup_with(&["--commit-delay", "0"]);
    let bearer = s.receiver.bearer();
    // Its own class: carried out as before, checked.
    let id = unique_id("c");
    let pending = token(
        &TestKey::vector(),
        "pending",
        &id,
        "/append/pending",
        "mine\n",
    );
    let headers = [
        ("authorization", bearer.as_str()),
        ("KillHook-Call-Token", pending.as_str()),
    ];
    let response = send(
        s.receiver.addr,
        "POST",
        "/append/pending",
        &headers,
        b"mine\n",
    );
    assert_eq!(
        response.status,
        202,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    assert!(common::wait_until(Duration::from_secs(5), || s
        .decoy
        .lines()
        == "mine\n"));
    assert_eq!(s.stub.wait_checks(2).len(), 2);
    // Another class: refused before anything is checked or appended.
    let final_token = token(
        &TestKey::vector(),
        "final",
        &unique_id("c"),
        "/append/pending",
        "not\n",
    );
    let headers = [
        ("authorization", bearer.as_str()),
        ("KillHook-Call-Token", final_token.as_str()),
    ];
    let response = send(
        s.receiver.addr,
        "POST",
        "/append/pending",
        &headers,
        b"not\n",
    );
    assert_eq!(
        response.status,
        400,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    thread::sleep(Duration::from_millis(300));
    assert_eq!(s.decoy.lines(), "mine\n");
    assert_eq!(s.stub.checks().len(), 2);
}

#[test]
fn a_plain_call_ignores_any_token_it_carries() {
    let s = setup();
    let id = unique_id("c");
    let valid = token(&TestKey::vector(), "final", &id, "/append", "one\n");
    let stranger = token(&TestKey::stranger(), "pending", "c-x", "/append", "other\n");
    // A valid token for another action, another key's token, and garbage:
    // none is verified, and none stops the call.
    for (token, body) in [
        (valid.as_str(), "two\n"),
        (stranger.as_str(), "three\n"),
        ("not-a-token", "four"),
    ] {
        assert_eq!(s.plain_call("/append", Some(token), body).status, 200);
    }
    assert_eq!(s.decoy.lines(), "two\nthree\nfour\n");
    s.assert_check_service_untouched();
}

#[test]
fn each_plain_call_appends_even_with_the_same_token_and_body() {
    let s = setup();
    let valid = token(
        &TestKey::vector(),
        "final",
        &unique_id("c"),
        "/append",
        "again\n",
    );
    for _ in 0..2 {
        assert_eq!(s.plain_call("/append", Some(&valid), "again\n").status, 200);
        assert_eq!(s.plain_call("/append", None, "again\n").status, 200);
    }
    assert_eq!(s.decoy.lines(), "again\n".repeat(4));
    s.assert_check_service_untouched();
}

#[test]
fn the_plain_credential_has_only_the_one_action() {
    let s = setup();
    assert_eq!(s.plain_call("/other", None, "x\n").status, 404);
    assert_eq!(s.plain_request("GET", "/append", None, "").status, 405);
    assert!(s.decoy.nothing_appended());
    s.assert_check_service_untouched();
}

#[test]
fn the_registered_credential_still_needs_a_token_beside_a_plain_one() {
    let s = setup();
    let bearer = s.receiver.bearer();
    let no_token = send(
        s.receiver.addr,
        "POST",
        "/append",
        &[("authorization", &bearer)],
        b"x\n",
    );
    assert_eq!(no_token.status, 403);
    let bad = send(
        s.receiver.addr,
        "POST",
        "/append",
        &[
            ("authorization", &bearer),
            ("KillHook-Call-Token", "not-a-token"),
        ],
        b"x\n",
    );
    assert_eq!(bad.status, 403);
    assert!(s.decoy.nothing_appended());
    s.assert_check_service_untouched();

    // A call with the registered credential and a token is checked as before.
    let id = unique_id("c");
    let good = token(&TestKey::vector(), "final", &id, "/append", "checked\n");
    let response = s.receiver.call(&good, "/append", "checked\n");
    assert_eq!(
        response.json(),
        json!({"call_id": id, "result": "committed"})
    );
    assert_eq!(s.stub.wait_checks(1).len(), 1);
    assert_eq!(s.stub.wait_outcomes(1).len(), 1);
}

#[test]
fn any_other_credential_is_refused_beside_a_plain_one() {
    let s = setup();
    for authorization in [
        format!("Bearer {}", random_string()),
        format!("Basic {}", s.plain),
        format!("Bearer {}x", s.plain),
    ] {
        let response = send(
            s.receiver.addr,
            "POST",
            "/append",
            &[("authorization", &authorization)],
            b"x\n",
        );
        assert_eq!(response.status, 401, "{authorization}");
    }
    let none = send(s.receiver.addr, "POST", "/append", &[], b"x\n");
    assert_eq!(none.status, 401);
    assert!(s.decoy.nothing_appended());
    s.assert_check_service_untouched();
}

#[test]
fn without_the_option_there_is_no_plain_credential() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let plain = random_string();
    // The variable is set, but no option names it.
    let receiver =
        Running::start_with_env(&decoy, &stub.check_address(), &[], &[(PLAIN_ENV, &plain)]);
    let bearer = format!("Bearer {plain}");
    let response = send(
        receiver.addr,
        "POST",
        "/append",
        &[("authorization", &bearer)],
        b"x\n",
    );
    assert_eq!(response.status, 401);
    assert!(decoy.nothing_appended());
}

#[test]
fn refuses_to_start_when_the_plain_credential_is_unset_empty_or_the_registered_one() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
    args.extend(["--plain-credential-env".to_string(), PLAIN_ENV.to_string()]);
    let registered = random_string();

    let unset = run_with(&args, Some(&registered), None);
    assert_eq!(unset.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unset.stderr).contains(PLAIN_ENV));

    let empty = run_with(&args, Some(&registered), Some(""));
    assert_eq!(empty.status.code(), Some(1));

    let same = run_with(&args, Some(&registered), Some(&registered));
    assert_eq!(same.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&same.stderr);
    assert!(stderr.contains("plain"), "{stderr}");
    assert!(
        !stderr.contains(&registered),
        "a credential is never printed"
    );
    assert!(!String::from_utf8_lossy(&same.stdout).contains(&registered));

    assert!(!address_file.exists(), "it must not listen");
    assert!(decoy.nothing_appended());
}
