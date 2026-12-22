//! Answers as an SSE stream, MCP cancellation by a client that hangs up,
//! and multi round-trip requests (`docs/MCP-CALL-TOKEN.md`, D-196's
//! server side, D-197, D-198).

// Linux only: the tests read /proc for the ephemeral range, and the server
// refuses to start where it cannot read it (D-222).
#![cfg(target_os = "linux")]

mod common;

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use common::{
    digest, emptied_call, event_names, events_of, fill, mcp_headers, outcome_code, quoted,
    send_then_hang_up, token_for_digest, unique_id, wait_until, Answer, Decoy, Released, Running,
    Stub, TestKey, EMPTY_MEMBER, ENDPOINT,
};
use serde_json::json;

const FAST: &[&str] = &[
    "--answer-timeout",
    "300",
    "--recheck",
    "20",
    "--commit-delay",
    "300",
];

struct Setup {
    decoy: Decoy,
    stub: Stub,
    server: Running,
    log: PathBuf,
}

fn setup(default: Answer, extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(default);
    let log = decoy.dir.join("events.jsonl");
    // FAST, less any option `extra` gives its own value for.
    let mut args: Vec<&str> = FAST
        .chunks(2)
        .filter(|pair| !extra.contains(&pair[0]))
        .flatten()
        .copied()
        .collect();
    let log_arg = log.to_str().unwrap().to_string();
    args.extend(["--event-log", log_arg.as_str()]);
    args.extend_from_slice(extra);
    let server = Running::start(&decoy, &stub.check_address(), &args);
    Setup {
        decoy,
        stub,
        server,
        log,
    }
}

/// Releases a call whose emptied body has been changed by `edit` first,
/// so that the digest covers the change.
fn release_edited(
    class: &str,
    id: &str,
    tool: &str,
    line: &str,
    edit: impl Fn(&str) -> String,
) -> Released {
    let call_id = unique_id("c");
    let emptied = edit(&emptied_call(id, tool, line));
    let token = token_for_digest(
        &TestKey::vector(),
        class,
        &call_id,
        &digest("POST", ENDPOINT, emptied.as_bytes()),
    );
    Released {
        body: fill(&emptied, &token),
        call_id,
        token,
        tool: tool.to_string(),
    }
}

/// Adds `progressToken` to `_meta`, after the token member.
fn with_progress_token(body: &str) -> String {
    body.replacen(
        EMPTY_MEMBER,
        &format!(r#"{EMPTY_MEMBER},"progressToken":"pt-1""#),
        1,
    )
}

// ------------------------------------------------------------ SSE

#[test]
fn an_sse_answer_carries_a_progress_notification_then_the_result() {
    let s = setup(Answer::Go, &["--respond-as", "sse"]);
    let released = release_edited("final", "11", "append", "streamed", with_progress_token);
    let response = s.server.call(&released);
    assert_eq!(response.status, 200, "{}", response.text());
    assert!(
        response
            .header("content-type")
            .is_some_and(|t| t.starts_with("text/event-stream")),
        "{:?}",
        response.headers
    );
    let messages = response.sse_messages();
    assert!(messages.len() >= 2, "{messages:?}");
    assert_eq!(messages[0]["method"], "notifications/progress");
    assert_eq!(messages[0]["params"]["progressToken"], "pt-1");
    assert!(messages[0].get("id").is_none(), "a notification");
    let last = messages.last().unwrap();
    assert_eq!(last["id"], 11);
    assert_eq!(
        last["result"]["structuredContent"],
        json!({"call_id": released.call_id, "result": "committed"})
    );
    assert_eq!(s.decoy.lines(), "streamed\n");
    assert!(!response.text().contains(&released.token));
}

#[test]
fn a_pending_call_answered_on_sse_is_accepted_then_committed() {
    let s = setup(Answer::Go, &["--respond-as", "sse"]);
    let released = release_edited(
        "pending",
        "12",
        "append_pending",
        "later",
        with_progress_token,
    );
    let response = s.server.call(&released);
    assert_eq!(response.call_result()["result"], "accepted");
    assert!(wait_until(Duration::from_secs(5), || s.decoy.lines() == "later\n"));
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 0);
}

// ------------------------------------------------------------ cancellation

#[test]
fn a_client_that_disconnects_from_an_sse_answer_before_the_effect_cancels_the_call() {
    let s = setup(Answer::Wait, &["--respond-as", "sse"]);
    let released = release_edited("final", "13", "append", "cancelled", with_progress_token);
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("authorization".into(), s.server.bearer()));
    // Hang up once the stream has begun and the call is being checked.
    let seen = send_then_hang_up(s.server.addr, &headers, released.body.as_bytes(), |text| {
        text.contains("notifications/progress")
    });
    assert!(seen.contains("text/event-stream"), "{seen}");
    s.stub.wait_checks(1);
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 1, "aborted");
    // A go after the cancellation changes nothing.
    s.stub.set_default(Answer::Go);
    let checks = s.stub.checks().len();
    thread::sleep(Duration::from_millis(500));
    assert_eq!(s.stub.checks().len(), checks, "it kept checking");
    assert!(s.decoy.nothing_appended());
    let names = event_names(&s.log, &released.call_id);
    assert_eq!(
        names.last().map(String::as_str),
        Some("aborted"),
        "{names:?}"
    );
    let aborted = events_of(&s.log, &released.call_id).pop().unwrap();
    assert_eq!(aborted["cancelled"], true, "{aborted}");
    assert_eq!(s.stub.outcomes().len(), 1, "one outcome");
}

#[test]
fn a_client_that_disconnects_from_a_json_answer_also_cancels_the_call() {
    let s = setup(Answer::Wait, &[]);
    let released = release_edited("final", "14", "append", "cancelled", |b| b.to_string());
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("authorization".into(), s.server.bearer()));
    // Hang up as soon as the request is sent.
    send_then_hang_up(s.server.addr, &headers, released.body.as_bytes(), |_| true);
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 1);
    s.stub.set_default(Answer::Go);
    thread::sleep(Duration::from_millis(500));
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_pending_call_is_not_cancelled_once_it_has_been_accepted() {
    let s = setup(
        Answer::Go,
        &["--respond-as", "sse", "--commit-delay", "500"],
    );
    let released = release_edited(
        "pending",
        "15",
        "append_pending",
        "kept",
        with_progress_token,
    );
    let mut headers = mcp_headers("tools/call", Some("append_pending"));
    headers.push(("authorization".into(), s.server.bearer()));
    send_then_hang_up(s.server.addr, &headers, released.body.as_bytes(), |text| {
        text.contains("\"accepted\"")
    });
    assert!(wait_until(Duration::from_secs(5), || s.decoy.lines() == "kept\n"));
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 0);
}

// ------------------------------------------------------------ D-197

#[test]
fn with_input_required_the_first_call_gets_outcome_1_and_the_retry_is_appended() {
    let s = setup(Answer::Go, &["--input-required"]);
    let first = release_edited("final", "21", "append", "asked", |b| b.to_string());
    let response = s.server.call(&first);
    assert_eq!(response.status, 200, "{}", response.text());
    let rpc = response.rpc();
    assert_eq!(rpc["id"], 21);
    assert_eq!(rpc["result"]["resultType"], "input_required", "{rpc}");
    let state = rpc["result"]["requestState"]
        .as_str()
        .expect("a requestState")
        .to_string();
    assert!(rpc["result"]["inputRequests"].is_object(), "{rpc}");
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &first.token), 1, "aborted");
    assert!(s.stub.checks().is_empty(), "outcome 1 without a check");
    assert!(s.decoy.nothing_appended());
    let aborted = events_of(&s.log, &first.call_id).pop().unwrap();
    assert_eq!(aborted["event"], "aborted");
    assert_eq!(aborted["input_required"], true, "{aborted}");

    // The retry: a new id, a new token, and the input.
    let retry = release_edited("final", "22", "append", "asked", |b| {
        b.replacen(
            r#","name":"#,
            &format!(
                r#","inputResponses":{{"confirm":{{"action":"accept","content":{{"confirm":true}}}}}},"requestState":{},"name":"#,
                quoted(&state)
            ),
            1,
        )
    });
    assert_ne!(retry.call_id, first.call_id);
    let response = s.server.call(&retry);
    assert_eq!(response.rpc()["id"], 22);
    assert_eq!(
        response.call_result(),
        json!({"call_id": retry.call_id, "result": "committed"})
    );
    assert_eq!(s.decoy.lines(), "asked\n");
    let outcomes = s.stub.wait_outcomes(2);
    assert_eq!(outcome_code(&outcomes[1], &retry.token), 0);
    assert_eq!(s.stub.checks().len(), 1);
}

#[test]
fn without_the_option_no_input_is_asked_for() {
    let s = setup(Answer::Go, &[]);
    let call = release_edited("final", "23", "append", "direct", |b| b.to_string());
    assert_eq!(s.server.call(&call).call_result()["result"], "committed");
    assert_eq!(s.decoy.lines(), "direct\n");
}
