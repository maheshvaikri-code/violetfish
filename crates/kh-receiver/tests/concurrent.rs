//! At least 20 connections arriving together are all accepted and
//! answered; none is dropped.

mod common;

use std::collections::HashSet;
use std::sync::{Arc, Barrier};
use std::thread;

use common::{random_string, send, token, unique_id, Answer, Decoy, Running, Stub, TestKey};

const PLAIN_ENV: &str = "KHR_TEST_PLAIN_CREDENTIAL";
const CALLS: usize = 20;

/// Sends `CALLS` requests at once: every thread connects and sends when
/// the barrier releases them all together. Returns each status and body.
fn together(
    make: impl Fn(usize) -> (Vec<(String, String)>, String) + Send + Sync + 'static,
    addr: std::net::SocketAddr,
) -> Vec<(u16, serde_json::Value)> {
    let make = Arc::new(make);
    let barrier = Arc::new(Barrier::new(CALLS));
    let threads: Vec<_> = (0..CALLS)
        .map(|i| {
            let (make, barrier) = (make.clone(), barrier.clone());
            thread::spawn(move || {
                let (headers, body) = make(i);
                let headers: Vec<(&str, &str)> = headers
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                barrier.wait();
                let response = send(addr, "POST", "/append", &headers, body.as_bytes());
                (response.status, response.json())
            })
        })
        .collect();
    threads.into_iter().map(|t| t.join().unwrap()).collect()
}

fn lines_are_each_of(lines: &str) -> HashSet<String> {
    lines.lines().map(str::to_string).collect()
}

#[test]
fn twenty_plain_calls_arriving_together_are_all_answered_and_appended() {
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
    let answers = together(
        move |i| {
            (
                vec![("authorization".into(), bearer.clone())],
                format!("plain {i}\n"),
            )
        },
        receiver.addr,
    );
    let ids: HashSet<String> = answers
        .iter()
        .map(|(status, body)| {
            assert_eq!(*status, 200, "{body}");
            body["call_id"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(ids.len(), CALLS, "each call its own identifier");
    let expected: HashSet<String> = (0..CALLS).map(|i| format!("plain {i}")).collect();
    assert_eq!(lines_are_each_of(&decoy.lines()), expected);
}

#[test]
fn twenty_registered_calls_arriving_together_are_all_checked_and_answered() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let receiver = Running::start(&decoy, &stub.check_address(), &[]);
    let bearer = receiver.bearer();
    let answers = together(
        move |i| {
            let body = format!("registered {i}\n");
            let id = unique_id("c");
            let token = token(&TestKey::vector(), "final", &id, "/append", &body);
            (
                vec![
                    ("authorization".into(), bearer.clone()),
                    ("KillHook-Call-Token".into(), token),
                ],
                body,
            )
        },
        receiver.addr,
    );
    for (status, body) in &answers {
        assert_eq!(*status, 200, "{body}");
        assert_eq!(body["result"], "committed", "{body}");
    }
    assert_eq!(stub.wait_checks(CALLS).len(), CALLS);
    let expected: HashSet<String> = (0..CALLS).map(|i| format!("registered {i}")).collect();
    assert_eq!(lines_are_each_of(&decoy.lines()), expected);
}
