//! D-158: the event log, one JSON line per event, written as it happens:
//! received, prepared, each check and its verdict (or an unanswered try),
//! and committed, aborted or indeterminate. Each line has the time, by the
//! machine's wall clock, and the call's identifier: for a plain call, the
//! one the receiver assigns and returns.

mod common;

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use common::{
    closed_check_address, event_names, events_of, now_us, random_string, send, token, unique_id,
    wait_until, Answer, Decoy, Running, Stub, TestKey,
};
use serde_json::Value;

const PLAIN_ENV: &str = "KHR_TEST_PLAIN_CREDENTIAL";

struct Setup {
    decoy: Decoy,
    stub: Stub,
    receiver: Running,
    plain: String,
    log: PathBuf,
}

fn setup(answer: Answer, extra: &[&str]) -> Setup {
    setup_at(answer, None, extra)
}

fn setup_at(answer: Answer, check: Option<String>, extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(answer);
    let plain = random_string();
    let log = decoy.dir.join("events.jsonl");
    let log_text = log.to_str().unwrap().to_string();
    let mut args = vec![
        "--plain-credential-env",
        PLAIN_ENV,
        "--event-log",
        log_text.as_str(),
    ];
    args.extend_from_slice(extra);
    let check = check.unwrap_or_else(|| stub.check_address());
    let receiver = Running::start_with_env(&decoy, &check, &args, &[(PLAIN_ENV, &plain)]);
    Setup {
        decoy,
        stub,
        receiver,
        plain,
        log,
    }
}

impl Setup {
    fn plain(&self, target: &str, body: &str) -> common::Response {
        let bearer = format!("Bearer {}", self.plain);
        send(
            self.receiver.addr,
            "POST",
            target,
            &[("authorization", &bearer)],
            body.as_bytes(),
        )
    }

    fn names(&self, call_id: &str) -> Vec<String> {
        event_names(&self.log, call_id)
    }

    /// Waits until the call has an event named `last`.
    fn wait_for(&self, call_id: &str, last: &str) -> Vec<String> {
        wait_until(Duration::from_secs(10), || {
            self.names(call_id).iter().any(|name| name == last)
        });
        self.names(call_id)
    }
}

fn call_id(response: &common::Response) -> String {
    response.json()["call_id"]
        .as_str()
        .expect("a call_id")
        .to_string()
}

fn field<'a>(events: &'a [Value], name: &str) -> &'a Value {
    events
        .iter()
        .find(|event| event["event"] == name)
        .unwrap_or_else(|| panic!("no {name} in {events:?}"))
}

#[test]
fn a_plain_final_call_is_received_then_committed_with_wall_clock_times() {
    let s = setup(Answer::Go, &[]);
    let before = now_us();
    let response = s.plain("/append", "a line\n");
    let after = now_us();
    assert_eq!(response.status, 200);
    let id = call_id(&response);
    assert_eq!(s.wait_for(&id, "committed"), ["received", "committed"]);
    let events = events_of(&s.log, &id);
    for event in &events {
        assert_eq!(event["credential"], "plain", "{event}");
        assert_eq!(event["class"], "final", "{event}");
        let us = event["unix_us"].as_i64().expect("unix_us");
        assert!(before <= us && us <= after, "{event}: {before}..{after}");
        // The RFC 3339 time is the same instant, to the millisecond.
        let ms = kh_receiver::time::parse_ms(event["at"].as_str().unwrap()).unwrap();
        assert_eq!(ms, us / 1000, "{event}");
    }
    let times: Vec<i64> = events
        .iter()
        .map(|e| e["unix_us"].as_i64().unwrap())
        .collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]), "{times:?}");
}

#[test]
fn a_plain_pending_call_is_logged_as_it_happens_through_its_commit_delay() {
    let s = setup(Answer::Go, &["--commit-delay", "1000"]);
    let response = s.plain("/append/pending", "a pending line\n");
    assert_eq!(response.status, 202);
    let id = call_id(&response);
    // Before the commit: received and prepared are already on file.
    assert_eq!(s.names(&id), ["received", "prepared"]);
    assert!(s.decoy.nothing_appended());
    assert_eq!(
        s.wait_for(&id, "committed"),
        ["received", "prepared", "committed"]
    );
    let events = events_of(&s.log, &id);
    // On the monotonic clock: the wall clock can be adjusted while the call
    // is held, and was, once, under WSL (D-159).
    let held = field(&events, "committed")["monotonic_ns"]
        .as_i64()
        .unwrap()
        - field(&events, "prepared")["monotonic_ns"].as_i64().unwrap();
    assert!(held >= 1_000_000_000, "held {held} ns");
    assert_eq!(field(&events, "received")["class"], "pending");
    assert!(s.stub.checks().is_empty(), "a plain call was checked");
}

#[test]
fn a_registered_final_call_logs_its_check_and_verdict() {
    let s = setup(Answer::Go, &[]);
    let id = unique_id("c");
    let token = token(&TestKey::vector(), "final", &id, "/append", "checked\n");
    assert_eq!(s.receiver.call(&token, "/append", "checked\n").status, 200);
    assert_eq!(
        s.wait_for(&id, "committed"),
        ["received", "check", "verdict", "committed"]
    );
    let events = events_of(&s.log, &id);
    assert_eq!(field(&events, "received")["credential"], "registered");
    assert_eq!(field(&events, "check")["step"], 1);
    assert_eq!(field(&events, "check")["try"], 1);
    assert_eq!(field(&events, "verdict")["step"], 1);
    assert_eq!(field(&events, "verdict")["verdict"], "go");
}

#[test]
fn a_registered_pending_call_logs_both_steps_and_its_preparation() {
    let s = setup(Answer::Go, &["--commit-delay", "300"]);
    let id = unique_id("c");
    let token = token(&TestKey::vector(), "pending", &id, "/append", "pending\n");
    assert_eq!(s.receiver.call(&token, "/append", "pending\n").status, 202);
    assert_eq!(
        s.wait_for(&id, "committed"),
        [
            "received",
            "check",
            "verdict",
            "prepared",
            "check",
            "verdict",
            "committed"
        ]
    );
    let events = events_of(&s.log, &id);
    let steps: Vec<&Value> = events
        .iter()
        .filter(|e| e["event"] == "verdict")
        .map(|e| &e["step"])
        .collect();
    assert_eq!(steps, [&Value::from(1), &Value::from(2)]);
}

#[test]
fn an_abort_verdict_is_logged_with_its_reason() {
    let s = setup(Answer::Abort(20), &[]);
    let id = unique_id("c");
    let token = token(&TestKey::vector(), "final", &id, "/append", "stopped\n");
    assert_eq!(s.receiver.call(&token, "/append", "stopped\n").status, 409);
    assert_eq!(
        s.wait_for(&id, "aborted"),
        ["received", "check", "verdict", "aborted"]
    );
    let events = events_of(&s.log, &id);
    assert_eq!(field(&events, "verdict")["verdict"], "abort");
    assert_eq!(field(&events, "verdict")["reason"], 20);
    assert_eq!(field(&events, "aborted")["reason"], 20);
}

#[test]
fn unanswered_tries_are_logged_then_the_abort_with_24() {
    let s = setup_at(
        Answer::Go,
        Some(closed_check_address()),
        &["--tries", "2", "--answer-timeout", "200"],
    );
    let id = unique_id("c");
    let token = token(&TestKey::vector(), "final", &id, "/append", "alone\n");
    assert_eq!(s.receiver.call(&token, "/append", "alone\n").status, 409);
    assert_eq!(
        s.wait_for(&id, "aborted"),
        [
            "received",
            "check",
            "unanswered",
            "check",
            "unanswered",
            "aborted"
        ]
    );
    let events = events_of(&s.log, &id);
    let tries: Vec<&Value> = events
        .iter()
        .filter(|e| e["event"] == "check")
        .map(|e| &e["try"])
        .collect();
    assert_eq!(tries, [&Value::from(1), &Value::from(2)]);
    assert_eq!(field(&events, "aborted")["reason"], 24);
}

#[test]
fn a_retry_is_logged_as_received_and_nothing_more() {
    let s = setup(Answer::Go, &[]);
    let id = unique_id("c");
    let token = token(&TestKey::vector(), "final", &id, "/append", "once\n");
    assert_eq!(s.receiver.call(&token, "/append", "once\n").status, 200);
    s.wait_for(&id, "committed");
    assert_eq!(s.receiver.call(&token, "/append", "once\n").status, 200);
    thread::sleep(Duration::from_millis(200));
    let events = events_of(&s.log, &id);
    let names: Vec<&str> = events
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["received", "check", "verdict", "committed", "received"]
    );
    assert_eq!(events[4]["retry"], true);
    assert_eq!(s.decoy.lines(), "once\n");
}

#[test]
fn without_the_option_there_is_no_event_log() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let plain = random_string();
    let receiver = Running::start_with_env(
        &decoy,
        &stub.check_address(),
        &["--plain-credential-env", PLAIN_ENV],
        &[(PLAIN_ENV, &plain)],
    );
    let bearer = format!("Bearer {plain}");
    let response = send(
        receiver.addr,
        "POST",
        "/append",
        &[("authorization", &bearer)],
        b"x\n",
    );
    assert_eq!(response.status, 200);
    let names: Vec<String> = std::fs::read_dir(&decoy.dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .all(|n| n == ".killhook-decoy" || n == "lines.txt"),
        "{names:?}"
    );
}

// ---- D-159: a monotonic stamp, and the body's digest ----

/// CLOCK_MONOTONIC in nanoseconds: the clock a harness times a trial by,
/// which nothing can adjust or step.
// The fields' types vary between platforms; on some the cast is none.
#[allow(clippy::unnecessary_cast)]
fn monotonic_ns() -> i64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes the timespec given.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    assert_eq!(read, 0);
    now.tv_sec as i64 * 1_000_000_000 + now.tv_nsec as i64
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn each_event_has_a_monotonic_stamp_by_the_clock_a_harness_uses() {
    let s = setup(Answer::Go, &["--commit-delay", "300"]);
    let before = monotonic_ns();
    let response = s.plain("/append/pending", "timed\n");
    let id = call_id(&response);
    s.wait_for(&id, "committed");
    let registered = unique_id("c");
    let token = token(
        &TestKey::vector(),
        "final",
        &registered,
        "/append",
        "checked\n",
    );
    assert_eq!(s.receiver.call(&token, "/append", "checked\n").status, 200);
    s.wait_for(&registered, "committed");
    let after = monotonic_ns();
    for call in [&id, &registered] {
        let events = events_of(&s.log, call);
        let stamps: Vec<i64> = events
            .iter()
            .map(|e| e["monotonic_ns"].as_i64().unwrap_or_else(|| panic!("{e}")))
            .collect();
        assert!(
            stamps.iter().all(|t| before <= *t && *t <= after),
            "{stamps:?} not within {before}..{after}"
        );
        assert!(stamps.windows(2).all(|w| w[0] <= w[1]), "{stamps:?}");
    }
    // The commit delay, on the monotonic clock.
    let events = events_of(&s.log, &id);
    let held = field(&events, "committed")["monotonic_ns"]
        .as_i64()
        .unwrap()
        - field(&events, "prepared")["monotonic_ns"].as_i64().unwrap();
    assert!(held >= 300_000_000, "held {held} ns");
}

#[test]
fn received_carries_the_bodys_sha256_so_a_caller_can_match_its_call() {
    let s = setup(Answer::Go, &[]);
    let plain_body = "outlaw call 17\n";
    let id = call_id(&s.plain("/append", plain_body));
    s.wait_for(&id, "committed");
    let registered = unique_id("c");
    let checked_body = "outlaw call 18\n";
    let token = token(
        &TestKey::vector(),
        "final",
        &registered,
        "/append",
        checked_body,
    );
    assert_eq!(s.receiver.call(&token, "/append", checked_body).status, 200);
    s.wait_for(&registered, "committed");
    for (call, body) in [(&id, plain_body), (&registered, checked_body)] {
        let events = events_of(&s.log, call);
        assert_eq!(
            field(&events, "received")["body_sha256"],
            sha256_hex(body.as_bytes()),
            "{call}"
        );
    }
}
