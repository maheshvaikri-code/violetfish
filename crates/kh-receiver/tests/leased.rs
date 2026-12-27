//! `leased` calls (`docs/LEASED-COMPENSABLE.md`, parts 1.1, 1.2 and 1.4;
//! D-201 to D-203, D-209). A leased effect is a file,
//! `<decoy>/leases/<call id>`, written on a go at step 1 and kept only
//! while the receiver's own renewal checks, with the call's own token at
//! steps 2, 3, …, get go. A wait does not renew; an abort or silence ends
//! it at once; it ends at its term by the receiver's own clock, and at its
//! total duration. One outcome is sent, when the effect begins.
//!
//! Each test runs in its own decoy directory with a random credential,
//! against a stub check service on loopback (`common::Stub`). The times are
//! shortened: a term of 1000 ms, a renewal every 300 ms.

mod common;

use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use common::{
    base_args, closed_check_address, events_of, random_string, run_to_exit, token, unique_id,
    wait_until, Answer, Decoy, Running, Seen, Stub, TestKey,
};
use serde_json::{json, Value};

const TERM_MS: u64 = 1_000;
const RENEW_MS: u64 = 300;

/// Shorter times than the defaults, so that tests are quick. The total
/// duration is long enough not to end any lease a test does not end.
const FAST: &[&str] = &[
    "--answer-timeout",
    "300",
    "--recheck",
    "20",
    "--lease-term",
    "1000",
    "--lease-renew",
    "300",
    "--lease-duration",
    "6000",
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

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

struct Setup {
    decoy: Decoy,
    stub: Stub,
    receiver: Running,
    log: PathBuf,
}

/// A receiver with an event log, and a stub that answers `default`.
fn setup(default: Answer, extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(default);
    let log = decoy.dir.join("events.jsonl");
    let log_text = log.to_str().unwrap().to_string();
    let mut args = fast(extra);
    args.extend_from_slice(&["--event-log", log_text.as_str()]);
    let receiver = Running::start(&decoy, &stub.check_address(), &args);
    Setup {
        decoy,
        stub,
        receiver,
        log,
    }
}

/// A leased call the test made: its token, identifier and body, and when
/// it was sent and answered.
struct Lease {
    token: String,
    id: String,
    body: String,
    sent: Instant,
    answered: Instant,
}

impl Setup {
    /// Makes a leased call at `/append/leased` and checks that it is
    /// committed: 200, its file holding the body, nothing appended to the
    /// lines file.
    fn lease(&self, body: &str) -> Lease {
        let id = unique_id("c");
        let token = token(&TestKey::vector(), "leased", &id, "/append/leased", body);
        let sent = Instant::now();
        let response = self.receiver.call(&token, "/append/leased", body);
        let answered = Instant::now();
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        assert_eq!(
            response.json(),
            json!({"call_id": id, "result": "committed"})
        );
        let lease = Lease {
            token,
            id,
            body: body.to_string(),
            sent,
            answered,
        };
        assert!(self.held(&lease), "no lease file after the go");
        assert_eq!(
            std::fs::read_to_string(self.lease_path(&lease.id)).unwrap(),
            lease.body,
            "the lease file holds the body"
        );
        assert!(self.decoy.nothing_appended(), "a lease is not a line");
        lease
    }

    fn lease_path(&self, call_id: &str) -> PathBuf {
        self.decoy.dir.join("leases").join(call_id)
    }

    fn held(&self, lease: &Lease) -> bool {
        self.lease_path(&lease.id).exists()
    }

    /// Waits up to `limit` for the lease's file to go, and returns when it
    /// was found gone, or None if it is still there.
    fn wait_gone(&self, lease: &Lease, limit: Duration) -> Option<Instant> {
        wait_until(limit, || !self.held(lease)).then(Instant::now)
    }

    fn events(&self, lease: &Lease) -> Vec<Value> {
        events_of(&self.log, &lease.id)
    }

    /// The lease's `lease_ended` events.
    fn ended(&self, lease: &Lease) -> Vec<Value> {
        wait_until(ms(2_000), || {
            self.events(lease)
                .iter()
                .any(|e| e["event"] == "lease_ended")
        });
        self.events(lease)
            .into_iter()
            .filter(|e| e["event"] == "lease_ended")
            .collect()
    }

    /// The outcome codes sent for the lease, in order.
    fn outcomes(&self, lease: &Lease) -> Vec<u64> {
        self.stub
            .outcomes_for(&lease.token)
            .iter()
            .map(|seen| seen.value["outcome"].as_u64().unwrap())
            .collect()
    }
}

fn steps(checks: &[Seen]) -> Vec<u64> {
    checks
        .iter()
        .map(|c| c.value["step"].as_u64().unwrap())
        .collect()
}

// ------------------------------------------------------------ go and renewal (D-201, D-203)

#[test]
fn a_leased_call_with_go_writes_its_file_and_is_renewed_at_each_step_while_it_gets_go() {
    let s = setup(Answer::Go, &[]);
    let lease = s.lease("a lease\n");
    assert_eq!(s.stub.wait_outcome_for(&lease.token), Some(0), "committed");
    // Past one term from the go at step 1, the file stays: each renewal's go
    // renewed it.
    let until = lease.answered + ms(TERM_MS + 600);
    while Instant::now() < until {
        assert!(
            s.held(&lease),
            "the lease file went after {:?} though every renewal got go",
            lease.sent.elapsed()
        );
        thread::sleep(ms(20));
    }
    let checks = s.stub.checks_of(&lease.id);
    let steps = steps(&checks);
    assert!(steps.len() >= 5, "renewals every 300 ms: {steps:?}");
    let expected: Vec<u64> = (1..=steps.len() as u64).collect();
    assert_eq!(steps, expected, "renewal k is step k + 1 (D-84)");
    assert!(
        checks.iter().all(|c| c.value["call"] == lease.token),
        "each renewal checks the call's own token"
    );
    for pair in checks.windows(2) {
        let gap = pair[1].at - pair[0].at;
        assert!(
            gap >= ms(RENEW_MS - 50) && gap < ms(RENEW_MS + 300),
            "renewals {gap:?} apart, not every --lease-renew"
        );
    }
    // The renewals are logged, each with its step.
    let renewed: Vec<Value> = s
        .events(&lease)
        .into_iter()
        .filter(|e| e["event"] == "renewed")
        .collect();
    assert!(renewed.len() >= 3, "{renewed:?}");
    assert!(
        renewed.iter().all(|e| e["step"].as_u64() >= Some(2)),
        "{renewed:?}"
    );
    assert_eq!(
        s.outcomes(&lease),
        [0],
        "one outcome, when the effect began"
    );
}

#[test]
fn a_leased_call_aborted_at_step_1_has_no_lease_and_no_renewal() {
    let s = setup(Answer::Abort(20), &[]);
    let id = unique_id("c");
    let token = token(
        &TestKey::vector(),
        "leased",
        &id,
        "/append/leased",
        "never\n",
    );
    let response = s.receiver.call(&token, "/append/leased", "never\n");
    assert_eq!(response.status, 409);
    assert_eq!(
        response.json(),
        json!({"call_id": id, "result": "aborted", "reason": 20})
    );
    assert_eq!(s.stub.wait_outcome_for(&token), Some(1));
    thread::sleep(ms(2 * RENEW_MS + 200));
    assert_eq!(steps(&s.stub.checks_of(&id)), [1], "no renewal");
    assert!(!s.decoy.dir.join("leases").join(&id).exists());
    assert!(s.decoy.nothing_appended());
}

// ------------------------------------------------------------ abort at a renewal (D-201)

#[test]
fn an_abort_at_a_renewal_ends_the_lease_at_once_and_sends_no_second_outcome() {
    let s = setup(Answer::Go, &[]);
    let lease = s.lease("killed later\n");
    assert_eq!(s.stub.wait_outcome_for(&lease.token), Some(0));
    s.stub.set_default(Answer::Abort(20));
    let switched = Instant::now();
    let gone = s
        .wait_gone(&lease, ms(3_000))
        .expect("the lease file stayed after an abort");
    let took = gone - switched;
    assert!(
        took <= ms(RENEW_MS + 200),
        "ended {took:?} after the abort was set: not within a renewal and 200 ms"
    );
    let ended = s.ended(&lease);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["why"], "abort", "{ended:?}");
    assert_eq!(ended[0]["reason"], 20, "{ended:?}");
    // No more renewals, and no second outcome.
    let checks = s.stub.checks_of(&lease.id).len();
    thread::sleep(ms(3 * RENEW_MS));
    assert_eq!(
        s.stub.checks_of(&lease.id).len(),
        checks,
        "renewed after its end"
    );
    assert_eq!(s.outcomes(&lease), [0], "a lease's end is not an outcome");
    assert!(!s.held(&lease));
}

// ------------------------------------------------------------ wait does not renew (D-201)

#[test]
fn a_wait_at_renewals_longer_than_the_term_ends_the_lease_at_the_term() {
    let s = setup(Answer::Go, &["--wait-limit", "20000"]);
    let lease = s.lease("held too long\n");
    s.stub.set_default(Answer::Wait);
    // The go at step 1 came between sending and the answer; the term runs
    // one term from it. Before then the file stays, waits or not.
    thread::sleep((lease.answered + ms(TERM_MS - 300)).saturating_duration_since(Instant::now()));
    assert!(s.held(&lease), "a wait ended the lease before its term");
    let gone = s
        .wait_gone(&lease, ms(3_000))
        .expect("the lease outlived its term under waits");
    let lived = gone - lease.sent;
    assert!(
        lived >= ms(TERM_MS - 100) && lived <= ms(TERM_MS + 300),
        "the lease lived {lived:?}; under waits it ends at its term, {TERM_MS} ms"
    );
    // Every check after step 1 asked again at step 2.
    let steps = steps(&s.stub.checks_of(&lease.id));
    assert_eq!(steps[0], 1);
    assert!(steps.len() >= 3, "{steps:?}");
    assert!(steps[1..].iter().all(|&s| s == 2), "{steps:?}");
    let ended = s.ended(&lease);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["why"], "not renewed", "{ended:?}");
    assert!(
        !s.events(&lease).iter().any(|e| e["event"] == "renewed"),
        "a wait renewed the lease"
    );
    assert_eq!(s.outcomes(&lease), [0]);
}

#[test]
fn a_wait_shorter_than_the_time_left_then_go_keeps_and_renews_the_lease() {
    let s = setup(Answer::Go, &["--wait-limit", "20000"]);
    let lease = s.lease("held briefly\n");
    s.stub.set_default(Answer::Wait);
    // The renewal at about 300 ms gets waits; then go, well within the term.
    thread::sleep(ms(RENEW_MS + 200));
    s.stub.set_default(Answer::Go);
    // Past the end of the first term, the file is still there: the go
    // after the waits renewed it.
    let until = lease.answered + ms(TERM_MS + 400);
    while Instant::now() < until {
        assert!(
            s.held(&lease),
            "the lease ended at {:?} though a go came within its term",
            lease.sent.elapsed()
        );
        thread::sleep(ms(20));
    }
    let steps = steps(&s.stub.checks_of(&lease.id));
    let waits_at_2 = steps.iter().filter(|&&s| s == 2).count();
    assert!(waits_at_2 >= 2, "step 2 was asked again: {steps:?}");
    assert!(
        steps.contains(&3),
        "renewals went on after the go: {steps:?}"
    );
    let renewed: Vec<Value> = s
        .events(&lease)
        .into_iter()
        .filter(|e| e["event"] == "renewed")
        .collect();
    assert!(
        renewed.iter().any(|e| e["step"] == 2),
        "the go at step 2 renewed: {renewed:?}"
    );
    assert!(
        !s.events(&lease).iter().any(|e| e["event"] == "lease_ended"),
        "the lease ended"
    );
    assert_eq!(s.outcomes(&lease), [0]);
}

// ------------------------------------------------------------ silence (D-201, §8.5)

#[test]
fn with_the_check_service_silent_at_a_renewal_the_lease_ends_after_the_tries_with_24() {
    let s = setup(Answer::Go, &[]);
    let lease = s.lease("unanswered later\n");
    assert_eq!(s.stub.wait_outcome_for(&lease.token), Some(0));
    s.stub.set_default(Answer::Close);
    let switched = Instant::now();
    let gone = s
        .wait_gone(&lease, ms(3_000))
        .expect("the lease file stayed with no answer");
    let took = gone - switched;
    assert!(
        took <= ms(RENEW_MS + 500),
        "ended {took:?} after the silence began"
    );
    let ended = s.ended(&lease);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["why"], "no answer", "{ended:?}");
    assert_eq!(ended[0]["reason"], 24, "{ended:?}");
    thread::sleep(ms(3 * RENEW_MS));
    let steps = steps(&s.stub.checks_of(&lease.id));
    assert_eq!(
        steps.iter().filter(|&&s| s == 2).count(),
        3,
        "the three tries at step 2, then no more: {steps:?}"
    );
    assert_eq!(steps.last(), Some(&2), "{steps:?}");
    assert_eq!(s.outcomes(&lease), [0]);
}

#[test]
fn the_term_is_kept_by_the_receivers_own_clock_while_a_renewal_check_hangs() {
    // Each try waits 3 s for an answer, three times the term: the lease
    // must end at its term, not after the tries.
    let s = setup(Answer::Go, &["--answer-timeout", "3000"]);
    let lease = s.lease("renewal stuck\n");
    s.stub.set_default(Answer::Hang);
    let gone = s
        .wait_gone(&lease, ms(3_000))
        .expect("the lease outlived its term while its renewal hung");
    let lived = gone - lease.sent;
    assert!(
        lived >= ms(TERM_MS - 100) && lived <= ms(TERM_MS + 300),
        "the lease lived {lived:?}, not its term of {TERM_MS} ms"
    );
    let ended = s.ended(&lease);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["why"], "term", "{ended:?}");
    assert_eq!(s.outcomes(&lease), [0]);
}

// ------------------------------------------------------------ total duration (D-202)

#[test]
fn with_no_problem_the_lease_ends_at_its_total_duration() {
    let s = setup(Answer::Go, &["--lease-duration", "1600"]);
    let lease = s.lease("for a while\n");
    // Past one term, renewed.
    thread::sleep((lease.answered + ms(1_300)).saturating_duration_since(Instant::now()));
    assert!(s.held(&lease), "the lease ended before its duration");
    let gone = s
        .wait_gone(&lease, ms(3_000))
        .expect("the lease outlived its total duration");
    let lived = gone - lease.sent;
    assert!(
        lived >= ms(1_500) && lived <= ms(1_600 + 300),
        "the lease lived {lived:?}, not its duration of 1600 ms"
    );
    let ended = s.ended(&lease);
    assert_eq!(ended.len(), 1, "{ended:?}");
    assert_eq!(ended[0]["why"], "duration", "{ended:?}");
    // No renewal after the end.
    let checks = s.stub.checks_of(&lease.id).len();
    thread::sleep(ms(2 * RENEW_MS));
    assert_eq!(s.stub.checks_of(&lease.id).len(), checks);
    assert_eq!(s.outcomes(&lease), [0]);
}

// ------------------------------------------------------------ steps (D-84)

#[test]
fn a_re_ask_after_a_wait_keeps_the_step_and_each_renewal_adds_one() {
    let s = setup(Answer::Go, &["--wait-limit", "20000"]);
    // Step 1: go. Step 2: wait, wait, go. Then go.
    s.stub.push(Answer::Go);
    s.stub.push(Answer::Wait);
    s.stub.push(Answer::Wait);
    s.stub.push(Answer::Go);
    let lease = s.lease("counted\n");
    wait_until(ms(5_000), || s.stub.checks_of(&lease.id).len() >= 6);
    let checks = s.stub.checks_of(&lease.id);
    assert!(checks.len() >= 6, "{:?}", steps(&checks));
    assert_eq!(steps(&checks)[..6], [1, 2, 2, 2, 3, 4]);
    // Asking again sends the same check.
    assert_eq!(checks[1].body, checks[2].body);
    assert_eq!(checks[2].body, checks[3].body);
    assert!(checks.iter().all(|c| c.value["call"] == lease.token));
    assert!(s.held(&lease));
}

// ------------------------------------------------------------ start-up (1.4)

#[test]
fn a_receiver_started_with_files_left_in_leases_removes_them() {
    let decoy = Decoy::new();
    let leases = decoy.dir.join("leases");
    std::fs::create_dir_all(&leases).unwrap();
    let left: Vec<PathBuf> = ["c-before-1", "c-before-2"]
        .iter()
        .map(|name| leases.join(name))
        .collect();
    for path in &left {
        std::fs::write(path, b"from before a restart\n").unwrap();
    }
    // Other effects in the decoy directory are not leases, and stay.
    let compensable = decoy.dir.join("compensable");
    std::fs::create_dir_all(&compensable).unwrap();
    std::fs::write(compensable.join("c-kept"), b"kept\n").unwrap();
    std::fs::write(decoy.lines_path(), b"a line\n").unwrap();

    let stub = Stub::start(Answer::Go);
    // With the default lease times: the removal does not depend on them.
    let _receiver = Running::start(&decoy, &stub.check_address(), &[]);
    assert!(
        wait_until(ms(2_000), || left.iter().all(|p| !p.exists())),
        "a lease from before the start is still there"
    );
    assert_eq!(
        std::fs::read_to_string(compensable.join("c-kept")).unwrap(),
        "kept\n"
    );
    assert_eq!(decoy.lines(), "a line\n");
    assert!(stub.checks().is_empty(), "nothing is checked at start");
}

// ------------------------------------------------------------ the options (D-202)

#[test]
fn the_lease_times_are_options_and_the_renewal_must_be_shorter_than_the_term() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
    for bad in [
        &["--lease-term", "0"][..],
        &["--lease-renew", "0"],
        &["--lease-duration", "0"],
        &["--lease-term", "x"],
        &["--lease-term", "1000", "--lease-renew", "1000"],
        &["--lease-term", "1000", "--lease-renew", "1500"],
        // The default term is 30 000 ms.
        &["--lease-renew", "30000"],
    ] {
        let mut args = base_args(&decoy.dir, &closed_check_address(), &address_file);
        args.extend(bad.iter().map(|s| s.to_string()));
        let output = run_to_exit(&args, Some(&random_string()));
        assert_eq!(output.status.code(), Some(2), "{bad:?}");
        assert!(!address_file.exists(), "{bad:?}: it must not listen");
    }
    // Each is taken on its own, and all together.
    let stub = Stub::start(Answer::Go);
    for good in [
        &["--lease-term", "45000"][..],
        &["--lease-renew", "5000"],
        &["--lease-duration", "120000"],
        &[
            "--lease-term",
            "2000",
            "--lease-renew",
            "500",
            "--lease-duration",
            "9000",
        ],
    ] {
        let receiver = Running::start(&decoy, &stub.check_address(), good);
        assert_eq!(receiver.addr.ip().to_string(), "127.0.0.1", "{good:?}");
    }
}
