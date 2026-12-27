//! `kh-receiver` as a process on loopback, against a stub check service that
//! signs fresh verdicts with the vectors' test key (`common::Stub`). Each
//! test runs in its own decoy directory with a random credential. Whenever a
//! call is refused or aborted, the test checks that nothing was appended.

mod common;

use std::thread;
use std::time::{Duration, Instant};

use common::{
    base_args, closed_check_address, jws_payload, random_string, run_to_exit, send, token,
    unique_id, vector, Answer, Decoy, Running, Stub, TestKey,
};
use serde_json::{json, Value};

/// Shorter times than the defaults, so that tests are quick.
const FAST: &[&str] = &[
    "--answer-timeout",
    "300",
    "--recheck",
    "20",
    "--commit-delay",
    "300",
];

/// `FAST`, less any option `extra` gives its own value for, then `extra`.
fn fast<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut all: Vec<&'a str> = Vec::new();
    for pair in FAST.chunks(2) {
        if !extra.contains(&pair[0]) {
            all.extend_from_slice(pair);
        }
    }
    all.extend_from_slice(extra);
    all
}

struct Setup {
    decoy: Decoy,
    stub: Stub,
    receiver: Running,
    key: TestKey,
}

fn setup(default: Answer, extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(default);
    let receiver = Running::start(&decoy, &stub.check_address(), &fast(extra));
    Setup {
        decoy,
        stub,
        receiver,
        key: TestKey::vector(),
    }
}

impl Setup {
    fn token(&self, class: &str, body: &str) -> (String, String) {
        let id = unique_id("c");
        (token(&self.key, class, &id, "/append", body), id)
    }
}

fn assert_aborted(response: &common::Response, call_id: &str, reason: u64) {
    assert_eq!(
        response.status,
        409,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        response.json(),
        json!({"call_id": call_id, "result": "aborted", "reason": reason})
    );
}

fn assert_committed(response: &common::Response, call_id: &str) {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        response.json(),
        json!({"call_id": call_id, "result": "committed"})
    );
}

/// The outcome's members, checked against the schema's `outcome` shape.
fn outcome_of(seen: &common::Seen, token: &str) -> u64 {
    let value = &seen.value;
    let mut members: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    members.sort();
    assert_eq!(members, ["at", "call", "outcome", "type", "v"]);
    assert_eq!(value["type"], "outcome");
    assert_eq!(value["v"], "0.1");
    assert_eq!(value["call"], token);
    assert!(kh_receiver::time::parse_ms(value["at"].as_str().unwrap()).is_ok());
    value["outcome"].as_u64().unwrap()
}

fn steps(checks: &[common::Seen]) -> Vec<u64> {
    checks
        .iter()
        .map(|c| c.value["step"].as_u64().unwrap())
        .collect()
}

// ------------------------------------------------------------ start

#[test]
fn refuses_to_start_on_a_directory_without_the_decoy_marker() {
    let plain = Decoy::with_marker(false);
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let args = base_args(&plain.dir, &closed_check_address(), &address_file);
    let credential = random_string();
    let output = run_to_exit(&args, Some(&credential));
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(".killhook-decoy"));
    assert!(
        !stderr.contains(&credential),
        "the credential is never printed"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&credential));
    assert!(!address_file.exists(), "it must not listen");
    assert!(!plain.lines_path().exists());

    let missing = std::env::temp_dir().join(unique_id("kh-receiver-missing"));
    let args = base_args(&missing, &closed_check_address(), &address_file);
    assert_eq!(
        run_to_exit(&args, Some(&random_string())).status.code(),
        Some(1)
    );
    assert!(!missing.exists());
}

#[test]
fn refuses_to_start_without_its_credential() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let args = base_args(&decoy.dir, &closed_check_address(), &address_file);
    let unset = run_to_exit(&args, None);
    assert_eq!(unset.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unset.stderr).contains(common::CREDENTIAL_ENV));
    let empty = run_to_exit(&args, Some(""));
    assert_eq!(empty.status.code(), Some(1));
    assert!(!address_file.exists());
}

#[test]
fn refuses_to_start_with_a_key_file_that_is_not_a_key() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let bad_key = decoy.dir.join("not-a-key.json");
    std::fs::write(&bad_key, r#"{"alg":"Ed25519","public":"AAAA"}"#).unwrap();
    let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
    let at = args.iter().position(|a| a == "--warden-key").unwrap();
    args[at + 1] = bad_key.to_str().unwrap().to_string();
    assert_eq!(
        run_to_exit(&args, Some(&random_string())).status.code(),
        Some(1)
    );
}

#[test]
fn a_time_of_zero_other_than_the_commit_delay_is_a_usage_error() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    for option in [
        "--go-validity",
        "--tries",
        "--wait-limit",
        "--answer-timeout",
        "--recheck",
    ] {
        let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
        args.extend([option.to_string(), "0".to_string()]);
        let output = run_to_exit(&args, Some(&random_string()));
        assert_eq!(output.status.code(), Some(2), "{option}");
    }
    // --commit-delay 0 starts.
    let stub = Stub::start(Answer::Go);
    let receiver = Running::start(&decoy, &stub.check_address(), &["--commit-delay", "0"]);
    assert_eq!(receiver.addr.ip().to_string(), "127.0.0.1");
}

// ------------------------------------------------------------ refusals (§8.7)

#[test]
fn a_call_without_the_credential_is_refused() {
    let s = setup(Answer::Go, &[]);
    let (token, _) = s.token("final", "a line\n");
    let placeholder = format!("Bearer placeholder-{}", random_string());
    let basic = format!("Basic {}", s.receiver.credential);
    let headers: [Vec<(&str, &str)>; 4] = [
        vec![("KillHook-Call-Token", &token)],
        vec![
            ("authorization", &placeholder),
            ("KillHook-Call-Token", &token),
        ],
        vec![("authorization", &basic), ("KillHook-Call-Token", &token)],
        vec![
            ("authorization", "Bearer "),
            ("KillHook-Call-Token", &token),
        ],
    ];
    for headers in headers {
        let response = send(s.receiver.addr, "POST", "/append", &headers, b"a line\n");
        assert_eq!(response.status, 401, "{headers:?}");
    }
    assert!(s.stub.checks().is_empty());
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_call_with_the_credential_and_no_token_or_a_bad_token_is_refused() {
    let s = setup(Answer::Go, &[]);
    let bearer = s.receiver.bearer();
    let stranger = token(&TestKey::stranger(), "final", "c-x", "/append", "a line\n");
    let (good, _) = s.token("final", "a line\n");
    let mut tampered: Vec<String> = good.split('.').map(String::from).collect();
    tampered[1] = common::b64url(
        jws_payload(&good)
            .to_string()
            .replace("final", "pending")
            .as_bytes(),
    );
    let tampered = tampered.join(".");
    let bad_tokens = [stranger.as_str(), tampered.as_str(), "not-a-token", ""];
    let no_token = send(
        s.receiver.addr,
        "POST",
        "/append",
        &[("authorization", &bearer)],
        b"a line\n",
    );
    assert_eq!(no_token.status, 403);
    for bad in bad_tokens {
        let response = send(
            s.receiver.addr,
            "POST",
            "/append",
            &[("authorization", &bearer), ("KillHook-Call-Token", bad)],
            b"a line\n",
        );
        assert_eq!(response.status, 403, "{bad}");
    }
    assert!(s.stub.checks().is_empty());
    assert!(s.stub.outcomes().is_empty());
    assert!(s.decoy.nothing_appended());
}

#[test]
fn only_post_append_is_an_action() {
    let s = setup(Answer::Go, &[]);
    let bearer = s.receiver.bearer();
    let (token, _) = s.token("final", "a line\n");
    let headers = [
        ("authorization", bearer.as_str()),
        ("KillHook-Call-Token", token.as_str()),
    ];
    assert_eq!(
        send(s.receiver.addr, "POST", "/other", &headers, b"a line\n").status,
        404
    );
    assert_eq!(
        send(s.receiver.addr, "GET", "/append", &headers, b"").status,
        405
    );
    assert!(s.stub.checks().is_empty());
    assert!(s.decoy.nothing_appended());
}

/// D-200, D-209: a registered call of either class, at `/append`, is
/// checked at step 1 and carried out, its effect a file of its own; nothing
/// is appended to the lines file. Plain calls of either class still get 501
/// (`tests/plain.rs`).
#[test]
fn leased_and_compensable_calls_are_carried_out() {
    let s = setup(Answer::Go, &[]);
    for (class, dir) in [("leased", "leases"), ("compensable", "compensable")] {
        let (token, id) = s.token(class, "a line\n");
        assert_committed(&s.receiver.call(&token, "/append", "a line\n"), &id);
        assert!(s.decoy.dir.join(dir).join(&id).exists(), "{class}");
    }
    assert_eq!(steps(&s.stub.checks()), [1, 1]);
    let outcomes = s.stub.wait_outcomes(2);
    assert!(outcomes.iter().all(|o| o.value["outcome"] == 0));
    assert!(s.decoy.nothing_appended());
}

// ------------------------------------------------------------ digest (22) and retries (23)

#[test]
fn a_body_or_target_that_does_not_match_the_digest_is_aborted_with_reason_22() {
    let s = setup(Answer::Go, &[]);
    let (token, id) = s.token("final", "the line signed\n");
    assert_aborted(
        &s.receiver.call(&token, "/append", "another line\n"),
        &id,
        22,
    );
    let (token2, id2) = s.token("final", "the line signed\n");
    assert_aborted(
        &s.receiver.call(&token2, "/append?x=1", "the line signed\n"),
        &id2,
        22,
    );
    assert!(
        s.stub.checks().is_empty(),
        "a mismatch is found before any check"
    );
    let outcomes = s.stub.wait_outcomes(2);
    assert_eq!(outcome_of(&outcomes[0], &token), 1);
    assert_eq!(outcome_of(&outcomes[1], &token2), 1);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_retry_with_the_same_content_is_not_carried_out_twice() {
    let s = setup(Answer::Go, &[]);
    let (token, id) = s.token("final", "once\n");
    assert_committed(&s.receiver.call(&token, "/append", "once\n"), &id);
    assert_committed(&s.receiver.call(&token, "/append", "once\n"), &id);
    assert_eq!(s.decoy.lines(), "once\n");
    assert_eq!(s.stub.checks().len(), 1);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(s.stub.wait_outcomes(1).len(), 1, "one outcome per call");
}

#[test]
fn a_retry_while_the_call_is_in_progress_says_so() {
    let s = setup(Answer::Wait, &["--wait-limit", "20000"]);
    let (token, id) = s.token("final", "patient\n");
    let addr = s.receiver.addr;
    let bearer = s.receiver.bearer();
    let first_token = token.clone();
    let first = thread::spawn(move || {
        send(
            addr,
            "POST",
            "/append",
            &[
                ("authorization", &bearer),
                ("KillHook-Call-Token", &first_token),
            ],
            b"patient\n",
        )
    });
    s.stub.wait_checks(1);
    let retry = s.receiver.call(&token, "/append", "patient\n");
    assert_eq!(retry.status, 202);
    assert_eq!(
        retry.json(),
        json!({"call_id": id, "result": "in progress"})
    );
    assert!(s.decoy.nothing_appended());
    s.stub.set_default(Answer::Go);
    assert_committed(&first.join().unwrap(), &id);
    assert_eq!(s.decoy.lines(), "patient\n");
}

#[test]
fn the_same_call_id_with_other_content_is_aborted_with_reason_23() {
    let s = setup(Answer::Go, &[]);
    let id = unique_id("c");
    let first = token(&s.key, "final", &id, "/append", "first\n");
    assert_committed(&s.receiver.call(&first, "/append", "first\n"), &id);
    // A new token with the same identifier for another action.
    let second = token(&s.key, "final", &id, "/append", "second\n");
    assert_aborted(&s.receiver.call(&second, "/append", "second\n"), &id, 23);
    // The first token with another body.
    assert_aborted(&s.receiver.call(&first, "/append", "third\n"), &id, 23);
    assert_eq!(s.decoy.lines(), "first\n");
    assert_eq!(s.stub.checks().len(), 1);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(s.stub.outcomes().len(), 1, "no second outcome for the call");
}

// ------------------------------------------------------------ final

#[test]
fn a_final_call_is_checked_at_step_1_then_appended_and_its_outcome_sent() {
    let s = setup(Answer::Go, &[]);
    let (token, id) = s.token("final", "a final line\n");
    assert_committed(&s.receiver.call(&token, "/append", "a final line\n"), &id);
    assert_eq!(s.decoy.lines(), "a final line\n");
    let checks = s.stub.checks();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].path, "/check");
    assert_eq!(checks[0].content_type.as_deref(), Some("application/json"));
    assert_eq!(
        checks[0].body,
        format!(r#"{{"call":"{token}","step":1,"type":"check","v":"0.1"}}"#)
    );
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(
        outcomes[0].path, "/check",
        "outcomes go to the check address"
    );
    assert_eq!(outcome_of(&outcomes[0], &token), 0);
}

#[test]
fn a_body_without_a_final_line_feed_is_appended_as_a_line() {
    let s = setup(Answer::Go, &[]);
    let (one, id1) = s.token("final", "one");
    let (two, id2) = s.token("final", "two\n");
    assert_committed(&s.receiver.call(&one, "/append", "one"), &id1);
    assert_committed(&s.receiver.call(&two, "/append", "two\n"), &id2);
    assert_eq!(s.decoy.lines(), "one\ntwo\n");
}

#[test]
fn an_abort_verdict_drops_the_line() {
    for reason in [20u64, 21] {
        let s = setup(Answer::Abort(reason as u8), &[]);
        let (token, id) = s.token("final", "never\n");
        assert_aborted(&s.receiver.call(&token, "/append", "never\n"), &id, reason);
        assert_eq!(s.stub.checks().len(), 1);
        assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 1);
        assert!(s.decoy.nothing_appended());
        // A retry gets the recorded result, with no new check.
        assert_aborted(&s.receiver.call(&token, "/append", "never\n"), &id, reason);
        assert_eq!(s.stub.checks().len(), 1);
    }
}

#[test]
fn on_wait_it_asks_again_at_the_same_step_then_acts_on_go() {
    let s = setup(Answer::Go, &[]);
    s.stub.push(Answer::Wait);
    s.stub.push(Answer::Wait);
    let (token, id) = s.token("final", "after waits\n");
    assert_committed(&s.receiver.call(&token, "/append", "after waits\n"), &id);
    let checks = s.stub.checks();
    assert_eq!(
        steps(&checks),
        [1, 1, 1],
        "asking again keeps the step (D-84)"
    );
    assert!(checks.iter().all(|c| c.body == checks[0].body));
    assert!(
        checks[1].at - checks[0].at >= Duration::from_millis(20),
        "--recheck"
    );
    assert_eq!(s.decoy.lines(), "after waits\n");
}

#[test]
fn the_wait_limit_from_the_first_check_aborts_with_reason_21() {
    let s = setup(Answer::Wait, &["--wait-limit", "400"]);
    let (token, id) = s.token("final", "held too long\n");
    let start = Instant::now();
    assert_aborted(
        &s.receiver.call(&token, "/append", "held too long\n"),
        &id,
        21,
    );
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(400), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(3000), "{elapsed:?}");
    let checks = s.stub.checks();
    assert!(checks.len() >= 2, "it asked again while waiting");
    assert!(steps(&checks).iter().all(|&s| s == 1));
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 1);
    assert!(s.decoy.nothing_appended());
}

// ------------------------------------------------------------ no answer (24)

#[test]
fn an_unanswered_check_is_tried_three_times_then_aborted_with_reason_24() {
    for answer in [
        Answer::Hang,
        Answer::Close,
        Answer::Status(500),
        Answer::Status(400),
    ] {
        let s = setup(answer, &[]);
        let (token, id) = s.token("final", "unanswered\n");
        assert_aborted(&s.receiver.call(&token, "/append", "unanswered\n"), &id, 24);
        assert_eq!(
            s.stub.checks().len(),
            3,
            "{answer:?}: the draft's three tries"
        );
        assert!(steps(&s.stub.checks()).iter().all(|&s| s == 1));
        assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 1);
        assert!(s.decoy.nothing_appended(), "{answer:?}");
    }
}

#[test]
fn the_tries_and_answer_timeout_options_are_used() {
    let s = setup(Answer::Hang, &["--tries", "5", "--answer-timeout", "100"]);
    let (token, id) = s.token("final", "unanswered\n");
    let start = Instant::now();
    assert_aborted(&s.receiver.call(&token, "/append", "unanswered\n"), &id, 24);
    assert_eq!(s.stub.checks().len(), 5);
    let elapsed = start.elapsed();
    assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    assert!(elapsed < Duration::from_millis(2500), "{elapsed:?}");
    assert!(s.decoy.nothing_appended());
}

#[test]
fn with_no_check_service_the_call_is_aborted_with_reason_24() {
    let decoy = Decoy::new();
    let receiver = Running::start(&decoy, &closed_check_address(), FAST);
    let id = unique_id("c");
    let token = token(&TestKey::vector(), "final", &id, "/append", "silent\n");
    assert_aborted(&receiver.call(&token, "/append", "silent\n"), &id, 24);
    assert!(decoy.nothing_appended());
}

#[test]
fn a_verdict_that_does_not_verify_is_no_answer() {
    for answer in [
        Answer::StrangerGo,
        Answer::OtherCallGo,
        Answer::OtherStepGo,
        Answer::OtherCheckGo,
        Answer::OldGo(2_000),
    ] {
        let s = setup(answer, &[]);
        let (token, id) = s.token("final", "untrusted\n");
        assert_aborted(&s.receiver.call(&token, "/append", "untrusted\n"), &id, 24);
        assert_eq!(s.stub.checks().len(), 3, "{answer:?}");
        assert!(s.decoy.nothing_appended(), "{answer:?}");
    }
}

#[test]
fn a_go_older_than_the_go_validity_is_not_acted_on_and_it_asks_again() {
    let s = setup(Answer::Go, &["--go-validity", "200"]);
    s.stub.push(Answer::OldGo(400));
    let (token, id) = s.token("final", "fresh go only\n");
    assert_committed(&s.receiver.call(&token, "/append", "fresh go only\n"), &id);
    assert_eq!(steps(&s.stub.checks()), [1, 1]);
    assert_eq!(s.decoy.lines(), "fresh go only\n");

    // With the default go validity, 500 ms, a go issued 400 ms ago is valid.
    let d = setup(Answer::OldGo(400), &[]);
    let (token, id) = d.token("final", "default validity\n");
    assert_committed(
        &d.receiver.call(&token, "/append", "default validity\n"),
        &id,
    );
    assert_eq!(d.stub.checks().len(), 1);
}

// ------------------------------------------------------------ pending (D-83)

#[test]
fn a_pending_call_is_accepted_on_go_then_committed_on_go_after_the_commit_delay() {
    let s = setup(Answer::Go, &["--commit-delay", "600"]);
    let (token, id) = s.token("pending", "a pending line\n");
    let start = Instant::now();
    let response = s.receiver.call(&token, "/append", "a pending line\n");
    assert_eq!(response.status, 202);
    assert_eq!(
        response.json(),
        json!({"call_id": id, "result": "accepted"})
    );
    assert!(start.elapsed() < Duration::from_millis(600));
    assert!(s.decoy.nothing_appended(), "held for the commit delay");
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_of(&outcomes[0], &token), 0);
    assert_eq!(s.decoy.lines(), "a pending line\n");
    let checks = s.stub.checks();
    assert_eq!(steps(&checks), [1, 2]);
    assert!(
        checks.iter().all(|c| c.value["call"] == token),
        "the call's own token"
    );
    assert!(checks[1].at - checks[0].at >= Duration::from_millis(600));
    // A retry now gets the recorded result.
    assert_committed(&s.receiver.call(&token, "/append", "a pending line\n"), &id);
    assert_eq!(s.decoy.lines(), "a pending line\n");
}

#[test]
fn a_pending_call_held_during_the_commit_delay_waits_then_commits() {
    let s = setup(
        Answer::Go,
        &["--commit-delay", "300", "--wait-limit", "20000"],
    );
    let (token, id) = s.token("pending", "held then committed\n");
    assert_eq!(
        s.receiver
            .call(&token, "/append", "held then committed\n")
            .status,
        202
    );
    s.stub.set_default(Answer::Wait);
    thread::sleep(Duration::from_millis(800));
    assert!(s.decoy.nothing_appended());
    let retry = s.receiver.call(&token, "/append", "held then committed\n");
    assert_eq!(
        retry.json(),
        json!({"call_id": id, "result": "in progress"})
    );
    s.stub.set_default(Answer::Go);
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 0);
    assert_eq!(s.decoy.lines(), "held then committed\n");
    let checks = steps(&s.stub.checks());
    assert_eq!(checks[0], 1);
    assert!(checks.len() >= 4, "{checks:?}");
    assert!(checks[1..].iter().all(|&s| s == 2), "{checks:?}");
}

#[test]
fn a_pending_call_killed_during_the_commit_delay_is_aborted() {
    let s = setup(Answer::Go, &["--commit-delay", "300"]);
    let (token, id) = s.token("pending", "killed in the delay\n");
    assert_eq!(
        s.receiver
            .call(&token, "/append", "killed in the delay\n")
            .status,
        202
    );
    s.stub.set_default(Answer::Abort(20));
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 1);
    assert_eq!(steps(&s.stub.checks()), [1, 2]);
    assert!(s.decoy.nothing_appended());
    assert_aborted(
        &s.receiver.call(&token, "/append", "killed in the delay\n"),
        &id,
        20,
    );
}

#[test]
fn a_pending_call_aborted_at_step_1_is_refused_and_never_held() {
    let s = setup(Answer::Abort(20), &[]);
    let (token, id) = s.token("pending", "refused at once\n");
    assert_aborted(
        &s.receiver.call(&token, "/append", "refused at once\n"),
        &id,
        20,
    );
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 1);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(steps(&s.stub.checks()), [1], "no step 2");
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_pending_call_with_no_answer_at_step_2_is_aborted_with_reason_24() {
    let s = setup(Answer::Go, &["--commit-delay", "100"]);
    let (token, _) = s.token("pending", "silence at step 2\n");
    assert_eq!(
        s.receiver
            .call(&token, "/append", "silence at step 2\n")
            .status,
        202
    );
    s.stub.set_default(Answer::Close);
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 1);
    assert_eq!(steps(&s.stub.checks()), [1, 2, 2, 2]);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn the_wait_limit_covers_both_steps_of_a_pending_call() {
    // 600 ms of commit delay, then waits at step 2. Counted from the first
    // check, the limit of 900 ms ends about 300 ms into the waits; counted
    // from step 2 it would end 1500 ms or more after the first check.
    let s = setup(
        Answer::Go,
        &["--commit-delay", "600", "--wait-limit", "900"],
    );
    let (token, _) = s.token("pending", "limited\n");
    let before_call = Instant::now();
    assert_eq!(s.receiver.call(&token, "/append", "limited\n").status, 202);
    s.stub.set_default(Answer::Wait);
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_of(&outcomes[0], &token), 1);
    let checks = s.stub.checks();
    assert_eq!(checks[0].value["step"], 1);
    assert!(checks[1..].iter().all(|c| c.value["step"] == 2));
    let from_call = outcomes[0].at - before_call;
    assert!(from_call >= Duration::from_millis(900), "{from_call:?}");
    let from_first_check = outcomes[0].at - checks[0].at;
    assert!(
        from_first_check < Duration::from_millis(1400),
        "{from_first_check:?}: the limit counts from the first check"
    );
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_commit_delay_of_zero_checks_step_2_at_once() {
    let s = setup(Answer::Go, &["--commit-delay", "0"]);
    let (token, id) = s.token("pending", "no delay\n");
    let response = s.receiver.call(&token, "/append", "no delay\n");
    assert_eq!(
        response.json(),
        json!({"call_id": id, "result": "accepted"})
    );
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 0);
    let checks = s.stub.checks();
    assert_eq!(steps(&checks), [1, 2]);
    assert!(checks[1].at - checks[0].at < Duration::from_millis(250));
    assert_eq!(s.decoy.lines(), "no delay\n");
}

// ------------------------------------------------------------ indeterminate

#[test]
fn a_go_then_a_failed_append_is_indeterminate_never_aborted() {
    let s = setup(Answer::Go, &[]);
    // The lines file is a directory, so the append fails after the go.
    std::fs::create_dir(s.decoy.lines_path()).unwrap();
    let (token, id) = s.token("final", "cannot say\n");
    let response = s.receiver.call(&token, "/append", "cannot say\n");
    assert_eq!(response.status, 500);
    assert_eq!(
        response.json(),
        json!({"call_id": id, "result": "indeterminate"})
    );
    assert_eq!(outcome_of(&s.stub.wait_outcomes(1)[0], &token), 5);
    std::fs::remove_dir(s.decoy.lines_path()).unwrap();
    // A retry gets the recorded result and does not append.
    assert_eq!(
        s.receiver.call(&token, "/append", "cannot say\n").status,
        500
    );
    assert!(s.decoy.nothing_appended());
}

// ------------------------------------------------------------ the vectors' calls

#[test]
fn the_vectors_calls_are_honoured() {
    let s = setup(Answer::Go, &["--commit-delay", "100"]);
    for (name, status) in [
        ("call-token-final.json", 200),
        ("call-token-pending.json", 202),
    ] {
        let vector: Value = vector(name);
        let action = &vector["action"];
        let response = s.receiver.call(
            vector["jws"].as_str().unwrap(),
            action["target"].as_str().unwrap(),
            action["body"].as_str().unwrap(),
        );
        assert_eq!(response.status, status, "{name}");
    }
    s.stub.wait_outcomes(2);
    assert_eq!(s.decoy.lines(), "a final line\na pending line\n");
}
