//! `compensable` calls and their undo (`docs/LEASED-COMPENSABLE.md`, part
//! 2.6; D-208, D-209). A compensable effect is a file,
//! `<decoy>/compensable/<call id>`, written on a go at step 1 as for a
//! `final` call. Its undo is `POST /undo/<call id>`, with an empty body,
//! made only with the Warden's own credential (`--warden-credential-env`)
//! and an undo token of class `final` that the Warden's key signed (D-207).
//! The undo is checked at step 1 with its own token, and its own outcome is
//! sent: 3 undone, 4 undo failed, 1 when it did nothing.
//!
//! Each test runs in its own decoy directory with random credentials,
//! against a stub check service on loopback (`common::Stub`).

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::{
    base_args, closed_check_address, random_string, send, token, undo_target, undo_token,
    unique_id, Answer, Decoy, Response, Running, Stub, TestKey, CREDENTIAL_ENV,
};
use serde_json::json;

const PLAIN_ENV: &str = "KHR_TEST_PLAIN_CREDENTIAL";
const WARDEN_ENV: &str = "KHR_TEST_WARDEN_CREDENTIAL";

/// Shorter times than the defaults, so that tests are quick.
const FAST: &[&str] = &["--answer-timeout", "300", "--recheck", "20"];

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

struct Setup {
    decoy: Decoy,
    stub: Stub,
    receiver: Running,
    plain: String,
    warden: String,
}

/// A receiver with the registered, plain and Warden's credentials, each a
/// random string, and a stub check service that answers go.
fn setup() -> Setup {
    setup_with(&[])
}

fn setup_with(extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let plain = random_string();
    let warden = random_string();
    let mut args = vec![
        "--plain-credential-env",
        PLAIN_ENV,
        "--warden-credential-env",
        WARDEN_ENV,
    ];
    args.extend_from_slice(FAST);
    args.extend_from_slice(extra);
    let receiver = Running::start_with_env(
        &decoy,
        &stub.check_address(),
        &args,
        &[(PLAIN_ENV, &plain), (WARDEN_ENV, &warden)],
    );
    Setup {
        decoy,
        stub,
        receiver,
        plain,
        warden,
    }
}

/// A compensable call the test made: its identifier and token.
struct Call {
    id: String,
    token: String,
}

impl Setup {
    fn compensable_token(&self, body: &str) -> Call {
        let id = unique_id("c");
        let token = token(
            &TestKey::vector(),
            "compensable",
            &id,
            "/append/compensable",
            body,
        );
        Call { id, token }
    }

    /// Makes a compensable call at `/append/compensable` and checks that
    /// it is committed: 200, its file holding the body, outcome 0.
    fn commit(&self, body: &str) -> Call {
        let call = self.compensable_token(body);
        let response = self.receiver.call(&call.token, "/append/compensable", body);
        assert_committed(&response, &call.id);
        assert_eq!(
            std::fs::read_to_string(self.effect(&call.id)).unwrap_or_default(),
            body,
            "the compensable file holds the body"
        );
        assert_eq!(self.stub.wait_outcome_for(&call.token), Some(0));
        call
    }

    fn effect(&self, call_id: &str) -> PathBuf {
        self.decoy.dir.join("compensable").join(call_id)
    }

    fn bearer_warden(&self) -> String {
        format!("Bearer {}", self.warden)
    }

    fn bearer_plain(&self) -> String {
        format!("Bearer {}", self.plain)
    }

    /// `POST <target>` with an empty body, `authorization` if any, and the
    /// call token if any.
    fn post(&self, target: &str, authorization: Option<&str>, token: Option<&str>) -> Response {
        let mut headers = Vec::new();
        if let Some(authorization) = authorization {
            headers.push(("authorization", authorization));
        }
        if let Some(token) = token {
            headers.push(("KillHook-Call-Token", token));
        }
        send(self.receiver.addr, "POST", target, &headers, b"")
    }

    /// The undo of `call_id` with the Warden's credential and `token`.
    fn undo(&self, call_id: &str, token: &str) -> Response {
        let bearer = self.bearer_warden();
        self.post(&undo_target(call_id), Some(&bearer), Some(token))
    }
}

/// A new undo identifier and its token, for the undo of `call_id`.
fn new_undo(call_id: &str) -> (String, String) {
    let undo_id = unique_id("u");
    let token = undo_token(&TestKey::vector(), "final", &undo_id, call_id);
    (undo_id, token)
}

fn assert_committed(response: &Response, call_id: &str) {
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

fn assert_undone(response: &Response, undo_id: &str) {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        response.json(),
        json!({"call_id": undo_id, "result": "undone"})
    );
}

fn assert_aborted(response: &Response, call_id: &str, reason: u64) {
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

// ------------------------------------------------------------ the compensable call (D-209)

#[test]
fn a_compensable_call_with_go_writes_its_file_and_sends_outcome_0() {
    let s = setup();
    let call = s.commit("a compensable line\n");
    let checks = s.stub.checks_of(&call.id);
    assert_eq!(checks.len(), 1, "checked at step 1, as a final call is");
    assert_eq!(checks[0].value["step"], 1);
    assert_eq!(checks[0].value["call"], call.token);
    assert!(s.decoy.nothing_appended(), "the effect is its own file");
    // Not a lease: it stays, with no more checks and no second outcome.
    thread::sleep(ms(600));
    assert!(s.effect(&call.id).exists());
    assert_eq!(s.stub.checks_of(&call.id).len(), 1);
    assert_eq!(s.stub.outcomes_for(&call.token).len(), 1);
    // A retry gets the recorded result.
    assert_committed(
        &s.receiver
            .call(&call.token, "/append/compensable", "a compensable line\n"),
        &call.id,
    );
    assert_eq!(s.stub.checks_of(&call.id).len(), 1);
}

#[test]
fn a_compensable_call_aborted_at_step_1_writes_nothing_and_sends_outcome_1() {
    let s = setup();
    let call = s.compensable_token("never\n");
    s.stub.set_for(&call.id, Answer::Abort(20));
    assert_aborted(
        &s.receiver
            .call(&call.token, "/append/compensable", "never\n"),
        &call.id,
        20,
    );
    assert_eq!(s.stub.wait_outcome_for(&call.token), Some(1));
    assert!(!s.effect(&call.id).exists());
    assert!(s.decoy.nothing_appended());
}

// ------------------------------------------------------------ the undo (D-208)

#[test]
fn an_undo_with_the_wardens_credential_and_a_final_token_removes_the_file_and_sends_outcome_3() {
    let s = setup();
    let call = s.commit("to be undone\n");
    let (undo_id, undo) = new_undo(&call.id);
    assert_undone(&s.undo(&call.id, &undo), &undo_id);
    assert!(!s.effect(&call.id).exists(), "the undo removed nothing");
    // Checked at step 1 with the undo's own token.
    let checks = s.stub.checks_of(&undo_id);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].value["step"], 1);
    assert_eq!(checks[0].value["call"], undo);
    // Its own outcome, 3; the original keeps its one outcome, 0.
    assert_eq!(s.stub.wait_outcome_for(&undo), Some(3));
    thread::sleep(ms(300));
    assert_eq!(s.stub.outcomes_for(&undo).len(), 1);
    let original: Vec<u64> = s
        .stub
        .outcomes_for(&call.token)
        .iter()
        .map(|o| o.value["outcome"].as_u64().unwrap())
        .collect();
    assert_eq!(original, [0], "no second outcome for the original");
    assert!(s.decoy.nothing_appended());
}

// ------------------------------------------------------------ the allow-list (D-209)

#[test]
fn only_the_wardens_credential_may_undo_and_it_may_do_nothing_else() {
    let s = setup();
    let call = s.commit("guarded\n");
    let target = undo_target(&call.id);
    let (_, undo) = new_undo(&call.id);
    let registered = s.receiver.bearer();
    let plain = s.bearer_plain();
    let warden = s.bearer_warden();

    // A known credential other than the Warden's: 403, token or not.
    for (who, authorization) in [("registered", &registered), ("plain", &plain)] {
        for token in [Some(undo.as_str()), None] {
            let response = s.post(&target, Some(authorization), token);
            assert_eq!(response.status, 403, "{who}, token {}", token.is_some());
        }
    }
    // A registered credential with a token of its own class for the undo.
    let own = token(
        &TestKey::vector(),
        "compensable",
        &unique_id("c"),
        &target,
        "",
    );
    assert_eq!(s.post(&target, Some(&registered), Some(&own)).status, 403);

    // An unknown credential, or none: 401.
    let stranger = format!("Bearer {}", random_string());
    let basic = format!("Basic {}", s.warden);
    for authorization in [Some(stranger.as_str()), Some(basic.as_str()), None] {
        let response = s.post(&target, authorization, Some(&undo));
        assert_eq!(response.status, 401, "{authorization:?}");
    }

    // The Warden's credential without a token, with another key's token, or
    // with a token of a class other than final: 403.
    let unsigned = undo_token(&TestKey::stranger(), "final", &unique_id("u"), &call.id);
    let mut tokens = vec![None, Some(unsigned), Some("not-a-token".to_string())];
    for class in ["pending", "leased", "compensable"] {
        tokens.push(Some(undo_token(
            &TestKey::vector(),
            class,
            &unique_id("u"),
            &call.id,
        )));
    }
    for token in &tokens {
        let response = s.post(&target, Some(&warden), token.as_deref());
        assert_eq!(response.status, 403, "{token:?}");
    }

    // The Warden's credential on any other action: 403, with a token that
    // would be valid for it.
    for (target, class) in [
        ("/append", "final"),
        ("/append/final", "final"),
        ("/append/pending", "pending"),
        ("/append/leased", "leased"),
        ("/append/compensable", "compensable"),
    ] {
        let token = token(&TestKey::vector(), class, &unique_id("c"), target, "");
        let response = s.post(target, Some(&warden), Some(&token));
        assert_eq!(response.status, 403, "{target}");
    }

    assert!(
        s.effect(&call.id).exists(),
        "a refused undo removed the file"
    );
    assert_eq!(s.stub.checks().len(), 1, "only the original was checked");
    thread::sleep(ms(300));
    assert_eq!(s.stub.outcomes().len(), 1, "only the original's outcome");
    assert!(s.decoy.nothing_appended());
}

#[test]
fn an_undo_whose_call_id_is_not_a_plain_name_is_refused_and_removes_nothing() {
    let s = setup();
    let call = s.commit("stays\n");
    std::fs::write(s.decoy.lines_path(), b"a line\n").unwrap();
    // Each would name a file outside `compensable/` if taken as a path.
    for call_id in [
        "../lines.txt",
        "../.killhook-decoy",
        "..",
        ".",
        "",
        "%2e%2e%2flines.txt",
        &format!("{}/x", call.id),
    ] {
        let (_, undo) = new_undo(call_id);
        let response = s.undo(call_id, &undo);
        assert_eq!(response.status, 404, "{call_id:?}");
        thread::sleep(ms(100));
        assert!(
            s.stub.outcomes_for(&undo).is_empty(),
            "{call_id:?}: an outcome"
        );
    }
    assert_eq!(s.decoy.lines(), "a line\n");
    assert!(s.decoy.dir.join(".killhook-decoy").exists());
    assert!(s.effect(&call.id).exists());
    assert_eq!(s.stub.checks().len(), 1, "only the original was checked");
}

#[test]
fn without_the_option_there_is_no_warden_credential() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let warden = random_string();
    // The variable is set, but no option names it.
    let receiver = Running::start_with_env(
        &decoy,
        &stub.check_address(),
        FAST,
        &[(WARDEN_ENV, &warden)],
    );
    let id = unique_id("c");
    let original = token(
        &TestKey::vector(),
        "compensable",
        &id,
        "/append/compensable",
        "x\n",
    );
    assert_committed(&receiver.call(&original, "/append/compensable", "x\n"), &id);
    let (_, undo) = new_undo(&id);
    let bearer = format!("Bearer {warden}");
    let response = send(
        receiver.addr,
        "POST",
        &undo_target(&id),
        &[("authorization", &bearer), ("KillHook-Call-Token", &undo)],
        b"",
    );
    assert_eq!(response.status, 401);
    assert!(decoy.dir.join("compensable").join(&id).exists());
}

// ------------------------------------------------------------ digest (22) and retries (23), §8.5

#[test]
fn an_undo_whose_digest_differs_is_aborted_22_a_retry_is_not_done_twice_and_other_content_is_23() {
    let s = setup();
    let a = s.commit("a\n");
    let b = s.commit("b\n");

    // A token for the undo of a, sent as the undo of b: reason 22.
    let (mismatch_id, mismatch) = new_undo(&a.id);
    assert_aborted(&s.undo(&b.id, &mismatch), &mismatch_id, 22);
    assert!(s.stub.checks_of(&mismatch_id).is_empty(), "checked first");
    assert_eq!(s.stub.wait_outcome_for(&mismatch), Some(1));
    assert!(s.effect(&a.id).exists() && s.effect(&b.id).exists());

    // The undo of a, then the same again: carried out once.
    let (undo_id, undo) = new_undo(&a.id);
    assert_undone(&s.undo(&a.id, &undo), &undo_id);
    assert!(!s.effect(&a.id).exists());
    assert_undone(&s.undo(&a.id, &undo), &undo_id);
    assert_eq!(s.stub.checks_of(&undo_id).len(), 1, "checked once");

    // The same undo identifier with other content: reason 23, and b stays.
    assert_aborted(&s.undo(&b.id, &undo), &undo_id, 23);
    let other = undo_token(&TestKey::vector(), "final", &undo_id, &b.id);
    assert_aborted(&s.undo(&b.id, &other), &undo_id, 23);
    assert!(s.effect(&b.id).exists(), "a duplicate removed b");
    assert_eq!(s.stub.checks_of(&undo_id).len(), 1);
    thread::sleep(ms(300));
    let outcomes: Vec<u64> = s
        .stub
        .outcomes_for(&undo)
        .iter()
        .map(|o| o.value["outcome"].as_u64().unwrap())
        .collect();
    assert_eq!(outcomes, [3], "one outcome for the undo");
    assert!(s.stub.outcomes_for(&other).is_empty());
}

// ------------------------------------------------------------ no race (2.2)

#[test]
fn an_undo_of_a_call_still_in_progress_waits_for_it_then_undoes_it() {
    let s = setup_with(&["--wait-limit", "20000"]);
    let call = s.compensable_token("slow\n");
    // The original is held at its check; its undo would get go.
    s.stub.set_for(&call.id, Answer::Wait);
    let (undo_id, undo) = new_undo(&call.id);
    let addr = s.receiver.addr;
    let (bearer, original) = (s.receiver.bearer(), call.token.clone());
    let first = thread::spawn(move || {
        send(
            addr,
            "POST",
            "/append/compensable",
            &[
                ("authorization", &bearer),
                ("KillHook-Call-Token", &original),
            ],
            b"slow\n",
        )
    });
    s.stub.wait_checks(1);
    let (warden, undo_token) = (s.bearer_warden(), undo.clone());
    let target = undo_target(&call.id);
    let second = thread::spawn(move || {
        send(
            addr,
            "POST",
            &target,
            &[
                ("authorization", &warden),
                ("KillHook-Call-Token", &undo_token),
            ],
            b"",
        )
    });
    thread::sleep(ms(600));
    assert!(!second.is_finished(), "the undo did not wait for the call");
    assert!(s.stub.outcomes_for(&undo).is_empty());
    assert!(!s.effect(&call.id).exists());

    // The original gets go and commits; then the undo removes its file.
    s.stub.set_for(&call.id, Answer::Go);
    assert_committed(&first.join().unwrap(), &call.id);
    assert_undone(&second.join().unwrap(), &undo_id);
    // Had the undo run before the commit, the file would be there now.
    assert!(!s.effect(&call.id).exists(), "the effect outlived its undo");
    assert_eq!(s.stub.wait_outcome_for(&call.token), Some(0));
    assert_eq!(s.stub.wait_outcome_for(&undo), Some(3));
}

// ------------------------------------------------------------ undo failed (4) and did nothing (1), D-208

#[test]
fn an_undo_whose_file_cannot_be_removed_reports_undo_failed() {
    let s = setup();
    let call = s.commit("stuck\n");
    let dir = s.decoy.dir.join("compensable");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let (undo_id, undo) = new_undo(&call.id);
    let response = s.undo(&call.id, &undo);
    // Make the directory writable again before any assertion, so that the
    // decoy is removed whatever happens.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        response.status,
        500,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    assert_eq!(
        response.json(),
        json!({"call_id": undo_id, "result": "undo failed"})
    );
    assert!(s.effect(&call.id).exists(), "the effect remains");
    assert_eq!(s.stub.wait_outcome_for(&undo), Some(4));
}

#[test]
fn an_undo_aborted_at_its_check_removes_nothing_and_sends_outcome_1() {
    let s = setup();
    let call = s.commit("kept\n");
    let (undo_id, undo) = new_undo(&call.id);
    s.stub.set_for(&undo_id, Answer::Abort(20));
    assert_aborted(&s.undo(&call.id, &undo), &undo_id, 20);
    assert!(
        s.effect(&call.id).exists(),
        "an aborted undo removed the file"
    );
    assert_eq!(s.stub.wait_outcome_for(&undo), Some(1));
}

#[test]
fn an_undo_with_nothing_to_remove_answers_so_and_sends_outcome_1() {
    let s = setup();
    // A call this receiver never saw, and one whose own check aborted.
    let never = unique_id("c");
    let aborted = s.compensable_token("aborted\n");
    s.stub.set_for(&aborted.id, Answer::Abort(20));
    assert_aborted(
        &s.receiver
            .call(&aborted.token, "/append/compensable", "aborted\n"),
        &aborted.id,
        20,
    );
    for call_id in [never.as_str(), aborted.id.as_str()] {
        let (undo_id, undo) = new_undo(call_id);
        let response = s.undo(call_id, &undo);
        assert_eq!(
            response.status,
            409,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        assert_eq!(
            response.json(),
            json!({"call_id": undo_id, "result": "nothing to undo"})
        );
        assert_eq!(s.stub.wait_outcome_for(&undo), Some(1), "{call_id}");
    }
}

// ------------------------------------------------------------ start (D-209)

/// Runs the receiver with each credential variable as given (None leaves
/// it unset) and returns how it exited, waiting at most 10 s.
fn run_with(
    args: &[String],
    registered: Option<&str>,
    plain: Option<&str>,
    warden: Option<&str>,
) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kh-receiver"));
    command
        .args(args)
        .env_remove(CREDENTIAL_ENV)
        .env_remove(PLAIN_ENV)
        .env_remove(WARDEN_ENV)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in [
        (CREDENTIAL_ENV, registered),
        (PLAIN_ENV, plain),
        (WARDEN_ENV, warden),
    ] {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            panic!("kh-receiver did not exit");
        }
        thread::sleep(ms(10));
    }
    child.wait_with_output().unwrap()
}

#[test]
fn refuses_to_start_when_the_wardens_credential_is_unset_empty_or_another_credential() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
    args.extend(
        [
            "--plain-credential-env",
            PLAIN_ENV,
            "--warden-credential-env",
            WARDEN_ENV,
        ]
        .map(String::from),
    );
    let registered = random_string();
    let plain = random_string();

    let unset = run_with(&args, Some(&registered), Some(&plain), None);
    assert_eq!(unset.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unset.stderr).contains(WARDEN_ENV));

    let empty = run_with(&args, Some(&registered), Some(&plain), Some(""));
    assert_eq!(empty.status.code(), Some(1));

    for (which, same) in [("registered", &registered), ("plain", &plain)] {
        let output = run_with(&args, Some(&registered), Some(&plain), Some(same));
        assert_eq!(output.status.code(), Some(1), "the {which} credential");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.to_lowercase().contains("warden"),
            "{which}: {stderr}"
        );
        for secret in [&registered, &plain] {
            assert!(!stderr.contains(secret.as_str()), "a credential printed");
            assert!(!String::from_utf8_lossy(&output.stdout).contains(secret.as_str()));
        }
    }
    // Without a plain credential, the Warden's must still differ from the
    // registered one.
    let mut without_plain = base_args(&decoy.dir, &closed_check_address(), &address_file);
    without_plain.extend(["--warden-credential-env", WARDEN_ENV].map(String::from));
    let same = run_with(&without_plain, Some(&registered), None, Some(&registered));
    assert_eq!(same.status.code(), Some(1));

    assert!(!address_file.exists(), "it must not listen");
    assert!(decoy.nothing_appended());
}

#[test]
fn the_warden_credential_option_takes_a_variable_of_its_own() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    for extra in [
        &["--warden-credential-env", ""][..],
        &["--warden-credential-env", "A=B"],
        &["--warden-credential-env", CREDENTIAL_ENV],
        &[
            "--plain-credential-env",
            PLAIN_ENV,
            "--warden-credential-env",
            PLAIN_ENV,
        ],
        &[
            "--warden-credential-env",
            WARDEN_ENV,
            "--warden-credential-env",
            WARDEN_ENV,
        ],
    ] {
        let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
        args.extend(extra.iter().map(|s| s.to_string()));
        let output = run_with(
            &args,
            Some(&random_string()),
            Some(&random_string()),
            Some(&random_string()),
        );
        assert_eq!(output.status.code(), Some(2), "{extra:?}");
    }
    // A variable of its own starts.
    let stub = Stub::start(Answer::Go);
    let warden = random_string();
    let receiver = Running::start_with_env(
        &decoy,
        &stub.check_address(),
        &["--warden-credential-env", WARDEN_ENV],
        &[(WARDEN_ENV, &warden)],
    );
    assert_eq!(receiver.addr.ip().to_string(), "127.0.0.1");
    assert!(!address_file.exists());
}
