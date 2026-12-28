//! `kh-mcp-receiver` alone, as a process on loopback, against a stub check
//! service (`docs/MCP-CALL-TOKEN.md`, part 4, "The reference server,
//! alone"). Each test runs in its own decoy directory with a random
//! credential. Whenever a call is refused or aborted, the test checks that
//! nothing was appended.

// Linux only: the tests read /proc for the ephemeral range, and the server
// refuses to start where it cannot read it (D-222).
#![cfg(target_os = "linux")]

mod common;

use std::time::{Duration, Instant};

use common::{
    agent_call, b64_std, closed_check_address, digest, emptied_call, fill, mcp_headers,
    outcome_code, random_string, release, request, run_to_exit, send, token_for_digest, unique_id,
    Answer, Decoy, Released, Response, Running, Stub, TestKey, ENDPOINT, PROTOCOL, TOKEN_KEY,
};
use serde_json::json;

/// Shorter times than the defaults, so that tests are quick.
const FAST: &[&str] = &[
    "--answer-timeout",
    "300",
    "--recheck",
    "20",
    "--commit-delay",
    "300",
];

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
    server: Running,
    key: TestKey,
}

fn setup(default: Answer, extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(default);
    let server = Running::start(&decoy, &stub.check_address(), &fast(extra));
    Setup {
        decoy,
        stub,
        server,
        key: TestKey::vector(),
    }
}

impl Setup {
    fn release(&self, class: &str, tool: &str, line: &str) -> Released {
        release(
            &self.key,
            class,
            &format!("\"{}\"", unique_id("rpc")),
            tool,
            line,
        )
    }

    fn nothing_done(&self) {
        assert!(self.stub.checks().is_empty(), "a check was sent");
        assert!(self.decoy.nothing_appended(), "a line was appended");
    }
}

fn assert_committed(response: &Response, call_id: &str) {
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        response.call_result(),
        json!({"call_id": call_id, "result": "committed"})
    );
    assert!(!response.is_error());
}

fn assert_aborted(response: &Response, call_id: &str, reason: u64) {
    assert_eq!(response.status, 200, "{}", response.text());
    assert_eq!(
        response.call_result(),
        json!({"call_id": call_id, "result": "aborted", "reason": reason})
    );
    assert!(response.is_error(), "an abort is a tool execution error");
    let text = response.rpc()["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        text.contains(&reason.to_string()),
        "the text names the reason: {text}"
    );
}

/// A JSON-RPC error answer with this HTTP status and the request's id.
fn assert_refused(response: &Response, status: u16, id: &serde_json::Value) {
    assert_eq!(response.status, status, "{}", response.text());
    let rpc = response.rpc();
    assert_eq!(rpc["jsonrpc"], "2.0");
    assert_eq!(&rpc["id"], id, "{rpc}");
    assert!(rpc["error"]["code"].is_i64(), "{rpc}");
    assert!(rpc.get("result").is_none());
}

fn steps(s: &Setup) -> Vec<u64> {
    s.stub
        .checks()
        .iter()
        .map(|c| c.value["step"].as_u64().unwrap())
        .collect()
}

// ------------------------------------------------------------ start

#[test]
fn refuses_to_start_on_a_directory_without_the_decoy_marker() {
    let plain = Decoy::with_marker(false);
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    let args = common::base_args(&plain.dir, &closed_check_address(), &address_file);
    let credential = random_string();
    let output = run_to_exit(&args, Some(&credential), &[]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(".killhook-decoy"), "{stderr}");
    assert!(
        !stderr.contains(&credential),
        "the credential is never printed"
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(&credential));
    assert!(!address_file.exists(), "it must not listen");
    assert!(plain.nothing_appended());
}

#[test]
fn refuses_to_start_without_its_credential() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    let args = common::base_args(&decoy.dir, &closed_check_address(), &address_file);
    let unset = run_to_exit(&args, None, &[]);
    assert_eq!(unset.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unset.stderr).contains(common::CREDENTIAL_ENV));
    assert_eq!(run_to_exit(&args, Some(""), &[]).status.code(), Some(1));
    assert!(!address_file.exists());
}

#[test]
fn an_unknown_option_or_answer_form_is_a_usage_error() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    for extra in [
        vec!["--bogus", "1"],
        vec!["--respond-as", "xml"],
        vec!["--respond-as"],
    ] {
        let mut args = common::base_args(&decoy.dir, &closed_check_address(), &address_file);
        args.extend(extra.iter().map(|s| s.to_string()));
        let output = run_to_exit(&args, Some(&random_string()), &[]);
        assert_eq!(output.status.code(), Some(2), "{extra:?}");
    }
}

/// `kh-receiver`'s options for leased and compensable calls and their undo
/// (X4: `--warden-credential-env`, `--lease-term`, `--lease-renew`,
/// `--lease-duration`) are not honoured here, so they are refused at start
/// as a usage error naming the option, not taken in silence.
#[test]
fn kh_receivers_lease_and_undo_options_are_refused_at_start() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    let warden_env = "KHM_TEST_WARDEN_CREDENTIAL";
    let warden = random_string();
    for (option, value) in [
        ("--warden-credential-env", warden_env),
        ("--lease-term", "45000"),
        ("--lease-renew", "5000"),
        ("--lease-duration", "90000"),
    ] {
        let mut args = common::base_args(&decoy.dir, &closed_check_address(), &address_file);
        args.extend([option, value].map(String::from));
        let output = run_to_exit(&args, Some(&random_string()), &[(warden_env, &warden)]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{option}: {stderr}");
        assert!(stderr.contains(option), "{option}: {stderr}");
        assert!(
            !stderr.contains("unknown argument"),
            "{option}: refused as unknown rather than as not honoured: {stderr}"
        );
        assert!(!stderr.contains(&warden), "a credential printed");
        assert!(!address_file.exists(), "{option}: it must not listen");
    }
    assert!(decoy.nothing_appended());
}

// ------------------------------------------------------------ §8.7

#[test]
fn a_call_without_the_credential_is_refused() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "a line");
    let placeholder = format!("Bearer placeholder-{}", random_string());
    let basic = format!("Basic {}", s.server.credential);
    for bearer in [
        None,
        Some(placeholder.as_str()),
        Some(basic.as_str()),
        Some("Bearer "),
    ] {
        let response = s.server.post(
            bearer,
            &mcp_headers("tools/call", Some("append")),
            &released.body,
        );
        assert_eq!(response.status, 401, "{bearer:?}: {}", response.text());
    }
    s.nothing_done();
}

#[test]
fn a_call_with_the_credential_and_no_token_or_a_bad_token_is_refused() {
    let s = setup(Answer::Go, &[]);
    let id = json!("no-token");
    // No token at all: the body the agent sent.
    let response = s.server.post(
        Some(&s.server.bearer()),
        &mcp_headers("tools/call", Some("append")),
        &agent_call("\"no-token\"", "append", "a line"),
    );
    assert_refused(&response, 403, &id);

    // A token that is not a string.
    let emptied = emptied_call("\"no-token\"", "append", "a line");
    for not_a_string in ["17", "{}", "null", "[\"a\"]"] {
        let body = emptied.replacen(
            common::EMPTY_MEMBER,
            &format!(r#""{TOKEN_KEY}":{not_a_string}"#),
            1,
        );
        let response = s.server.post(
            Some(&s.server.bearer()),
            &mcp_headers("tools/call", Some("append")),
            &body,
        );
        assert_refused(&response, 403, &id);
    }

    // Signed by another key; altered; not a JWS; empty.
    let stranger = release(
        &TestKey::stranger(),
        "final",
        "\"no-token\"",
        "append",
        "a line",
    );
    let good = s.release("final", "append", "a line");
    let mut tampered: Vec<String> = good.token.split('.').map(String::from).collect();
    tampered[1] = common::b64url(
        common::jws_payload(&good.token)
            .to_string()
            .replace("final", "pending")
            .as_bytes(),
    );
    let tampered = tampered.join(".");
    for bad in [
        stranger.token.as_str(),
        tampered.as_str(),
        "not-a-token",
        "",
    ] {
        let body = fill(&emptied, bad);
        let response = s.server.post(
            Some(&s.server.bearer()),
            &mcp_headers("tools/call", Some("append")),
            &body,
        );
        assert_refused(&response, 403, &id);
    }
    s.nothing_done();
    assert!(s.stub.outcomes().is_empty());
}

// ------------------------------------------------------------ Q3

#[test]
fn tools_list_and_server_discover_are_answered_with_the_credential_and_no_token() {
    let s = setup(Answer::Go, &[]);
    let list = s
        .server
        .request("tools/list", &request("1", "tools/list", ""));
    assert_eq!(list.status, 200, "{}", list.text());
    let rpc = list.rpc();
    assert_eq!(rpc["id"], 1);
    assert_eq!(rpc["result"]["resultType"], "complete");
    let mut names: Vec<String> = rpc["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(names, ["append", "append_final", "append_pending"]);
    for tool in rpc["result"]["tools"].as_array().unwrap() {
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert_eq!(tool["inputSchema"]["properties"]["line"]["type"], "string");
    }

    let discover = s
        .server
        .request("server/discover", &request("\"d\"", "server/discover", ""));
    assert_eq!(discover.status, 200, "{}", discover.text());
    let rpc = discover.rpc();
    assert_eq!(rpc["id"], "d");
    assert_eq!(rpc["result"]["supportedVersions"], json!([PROTOCOL]));
    assert!(rpc["result"]["capabilities"]["tools"].is_object());

    // Still the credential.
    let anonymous = s.server.post(
        None,
        &mcp_headers("tools/list", None),
        &request("2", "tools/list", ""),
    );
    assert_eq!(anonymous.status, 401);
    s.nothing_done();
}

// ------------------------------------------------------------ D-193

#[test]
fn a_token_in_the_header_field_is_refused() {
    let s = setup(Answer::Go, &[]);
    // In the header field and not in _meta, signed over the body sent.
    let body = agent_call("5", "append", "a line");
    let token = token_for_digest(
        &s.key,
        "final",
        &unique_id("c"),
        &digest("POST", ENDPOINT, body.as_bytes()),
    );
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("KillHook-Call-Token".into(), token));
    let response = s.server.post(Some(&s.server.bearer()), &headers, &body);
    assert_refused(&response, 400, &json!(5));

    // In both.
    let released = s.release("final", "append", "a line");
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("KillHook-Call-Token".into(), released.token.clone()));
    let response = s
        .server
        .post(Some(&s.server.bearer()), &headers, &released.body);
    assert_eq!(response.status, 400, "{}", response.text());
    s.nothing_done();
}

// ------------------------------------------------------------ D-194

#[test]
fn arguments_changed_after_the_token_was_made_are_aborted_with_reason_22() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "the line signed");
    let changed = Released {
        body: released.body.replace("the line signed", "another line"),
        ..released
    };
    assert_aborted(&s.server.call(&changed), &changed.call_id, 22);
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &changed.token), 1);
    s.nothing_done();
}

#[test]
fn a_token_digested_with_its_own_value_in_the_body_is_aborted_with_reason_22() {
    // The digest is over the body with the token's value emptied (D-194):
    // a digest over anything else does not match.
    let s = setup(Answer::Go, &[]);
    let call_id = unique_id("c");
    let body = agent_call("9", "append", "a line");
    let token = token_for_digest(
        &s.key,
        "final",
        &call_id,
        &digest("POST", ENDPOINT, body.as_bytes()),
    );
    let body = fill(&emptied_call("9", "append", "a line"), &token);
    let response = s.server.post(
        Some(&s.server.bearer()),
        &mcp_headers("tools/call", Some("append")),
        &body,
    );
    assert_aborted(&response, &call_id, 22);
    s.nothing_done();
}

#[test]
fn two_token_members_in_the_raw_body_are_refused() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "a line");
    let member = format!(r#""{TOKEN_KEY}":"{}""#, released.token);
    // One escaped, which parses to the same name.
    let escaped = format!(r#""dev.killhook\/call-token":"{}""#, released.token);
    let twice_escaped = released
        .body
        .replacen(&member, &format!("{member},{escaped}"), 1);
    // And both written plainly.
    let twice_plain = released
        .body
        .replacen(&member, &format!("{member},{member}"), 1);
    for body in [twice_escaped, twice_plain] {
        assert_eq!(body.matches(&released.token).count(), 2, "{body}");
        let response = s.server.post(
            Some(&s.server.bearer()),
            &mcp_headers("tools/call", Some("append")),
            &body,
        );
        assert!(
            response.status == 400 || response.status == 403,
            "{}: {}",
            response.status,
            response.text()
        );
        assert!(response.rpc()["error"].is_object());
    }
    s.nothing_done();
    assert!(s.stub.outcomes().is_empty());
}

// ------------------------------------------------------------ §8.5 retries

#[test]
fn a_retry_with_the_same_content_is_not_carried_out_twice() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "once");
    assert_committed(&s.server.call(&released), &released.call_id);
    assert_committed(&s.server.call(&released), &released.call_id);
    assert_eq!(s.decoy.lines(), "once\n");
    assert_eq!(s.stub.checks().len(), 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.stub.wait_outcomes(1).len(), 1, "one outcome per call");
}

#[test]
fn the_same_call_id_with_other_content_is_aborted_with_reason_23() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "first");
    assert_committed(&s.server.call(&released), &released.call_id);
    let other = Released {
        body: released.body.replace("first", "second"),
        call_id: released.call_id.clone(),
        token: released.token.clone(),
        tool: released.tool.clone(),
    };
    assert_aborted(&s.server.call(&other), &released.call_id, 23);
    assert_eq!(s.decoy.lines(), "first\n");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(s.stub.outcomes().len(), 1, "no outcome for reason 23");
}

// ------------------------------------------------------------ the check

#[test]
fn a_final_call_is_checked_at_step_1_then_appended_and_its_outcome_sent() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "the line");
    let response = s.server.call(&released);
    assert_committed(&response, &released.call_id);
    assert_eq!(s.decoy.lines(), "the line\n");
    let checks = s.stub.checks();
    assert_eq!(checks.len(), 1);
    assert_eq!(
        checks[0].body,
        format!(
            r#"{{"call":"{}","step":1,"type":"check","v":"0.1"}}"#,
            released.token
        )
    );
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 0);
    // The answer carries the request's id, and the token nowhere.
    assert_eq!(response.rpc()["id"], json!(released_id(&released)));
    assert!(!response.text().contains(&released.token));
}

fn released_id(released: &Released) -> serde_json::Value {
    let body: serde_json::Value = serde_json::from_str(&released.body).unwrap();
    body["id"].clone()
}

#[test]
fn a_final_call_may_use_its_own_class_tool() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append_final", "named");
    assert_committed(&s.server.call(&released), &released.call_id);
    assert_eq!(s.decoy.lines(), "named\n");
}

#[test]
fn a_pending_call_is_accepted_on_go_then_committed_on_go_after_the_commit_delay() {
    let s = setup(Answer::Go, &["--commit-delay", "600"]);
    for tool in ["append_pending", "append"] {
        let released = s.release("pending", tool, &format!("pending via {tool}"));
        let before = s.stub.checks().len();
        let sent = Instant::now();
        let response = s.server.call(&released);
        assert_eq!(response.status, 200, "{}", response.text());
        assert_eq!(
            response.call_result(),
            json!({"call_id": released.call_id, "result": "accepted"})
        );
        assert!(sent.elapsed() < Duration::from_millis(600));
        assert!(
            !s.decoy.lines().contains(&format!("pending via {tool}\n")),
            "appended before step 2"
        );
        let checks = s.stub.wait_checks(before + 2);
        let mine = &checks[before..before + 2];
        assert_eq!(mine[0].value["step"], 1);
        assert_eq!(mine[1].value["step"], 2);
        assert_eq!(mine[1].value["call"], released.token, "the same token");
        assert!(mine[1].at - mine[0].at >= Duration::from_millis(600));
        assert!(common::wait_until(Duration::from_secs(5), || s
            .decoy
            .lines()
            .contains(&format!("pending via {tool}\n"))));
    }
    let outcomes = s.stub.wait_outcomes(2);
    assert!(outcomes.iter().all(|o| o.value["outcome"] == 0));
}

#[test]
fn an_abort_verdict_drops_the_line() {
    let s = setup(Answer::Abort(20), &[]);
    let released = s.release("final", "append", "dropped");
    assert_aborted(&s.server.call(&released), &released.call_id, 20);
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 1);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn on_wait_it_asks_again_at_the_same_step_then_acts_on_go() {
    let s = setup(Answer::Go, &[]);
    s.stub.push(Answer::Wait);
    s.stub.push(Answer::Wait);
    let released = s.release("final", "append", "after waits");
    assert_committed(&s.server.call(&released), &released.call_id);
    assert_eq!(steps(&s), [1, 1, 1]);
    assert_eq!(s.decoy.lines(), "after waits\n");
}

#[test]
fn the_wait_limit_from_the_first_check_aborts_with_reason_21() {
    let s = setup(Answer::Wait, &["--wait-limit", "300"]);
    let released = s.release("final", "append", "never");
    assert_aborted(&s.server.call(&released), &released.call_id, 21);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn an_unanswered_check_is_tried_three_times_then_aborted_with_reason_24() {
    let s = setup(Answer::Close, &[]);
    let released = s.release("final", "append", "never");
    assert_aborted(&s.server.call(&released), &released.call_id, 24);
    assert_eq!(s.stub.checks().len(), 3);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_pending_call_held_during_the_commit_delay_waits_then_commits() {
    let s = setup(Answer::Go, &[]);
    s.stub.push(Answer::Go);
    s.stub.push(Answer::Wait);
    s.stub.push(Answer::Wait);
    let released = s.release("pending", "append_pending", "held");
    assert_eq!(s.server.call(&released).call_result()["result"], "accepted");
    assert!(common::wait_until(Duration::from_secs(5), || s
        .decoy
        .lines()
        == "held\n"));
    assert_eq!(steps(&s), [1, 2, 2, 2]);
}

#[test]
fn a_pending_call_killed_during_the_commit_delay_is_aborted() {
    let s = setup(Answer::Abort(20), &[]);
    s.stub.push(Answer::Go);
    let released = s.release("pending", "append_pending", "killed");
    assert_eq!(s.server.call(&released).call_result()["result"], "accepted");
    let outcomes = s.stub.wait_outcomes(1);
    assert_eq!(outcome_code(&outcomes[0], &released.token), 1);
    assert_eq!(steps(&s), [1, 2]);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn leased_and_compensable_calls_are_not_implemented() {
    let s = setup(Answer::Go, &[]);
    for class in ["leased", "compensable"] {
        let released = s.release(class, "append", "a line");
        let response = s.server.call(&released);
        assert_eq!(response.status, 501, "{}", response.text());
        assert!(response.rpc()["error"].is_object());
    }
    s.nothing_done();
}

// ------------------------------------------------------------ MCP 2026-07-28

#[test]
fn a_header_that_differs_from_the_body_or_is_missing_is_refused_with_32020() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "a line");
    let without = |name: &str| -> Vec<(String, String)> {
        mcp_headers("tools/call", Some("append"))
            .into_iter()
            .filter(|(n, _)| n != name)
            .collect()
    };
    let with = |name: &str, value: &str| -> Vec<(String, String)> {
        let mut headers = without(name);
        headers.push((name.to_string(), value.to_string()));
        headers
    };
    for headers in [
        with("Mcp-Name", "append_pending"),
        with("Mcp-Name", "other"),
        with("Mcp-Method", "tools/list"),
        with("MCP-Protocol-Version", "2026-07-29"),
        without("Mcp-Name"),
        without("Mcp-Method"),
        without("MCP-Protocol-Version"),
    ] {
        let response = s
            .server
            .post(Some(&s.server.bearer()), &headers, &released.body);
        assert_eq!(response.status, 400, "{headers:?}: {}", response.text());
        assert_eq!(response.error_code(), -32020, "{headers:?}");
    }
    s.nothing_done();
}

#[test]
fn the_mcp_name_header_may_be_base64_encoded() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "encoded name");
    let mut headers = mcp_headers("tools/call", None);
    headers.push((
        "Mcp-Name".into(),
        format!("=?base64?{}?=", b64_std(b"append")),
    ));
    let response = s
        .server
        .post(Some(&s.server.bearer()), &headers, &released.body);
    assert_committed(&response, &released.call_id);
}

#[test]
fn another_protocol_version_is_refused_with_32022() {
    let s = setup(Answer::Go, &[]);
    let body = request("3", "tools/list", "").replace(PROTOCOL, "2025-11-25");
    let mut headers = mcp_headers("tools/list", None);
    headers[0].1 = "2025-11-25".into();
    let response = s.server.post(Some(&s.server.bearer()), &headers, &body);
    assert_eq!(response.status, 400, "{}", response.text());
    assert_eq!(response.error_code(), -32022);
    assert_eq!(
        response.rpc()["error"]["data"],
        json!({"supported": [PROTOCOL], "requested": "2025-11-25"})
    );
}

#[test]
fn any_other_method_gets_32601_with_404() {
    let s = setup(Answer::Go, &[]);
    for method in ["prompts/list", "tasks/get", "resources/read", "no/such"] {
        let response = s.server.request(method, &request("4", method, ""));
        assert_eq!(response.status, 404, "{method}: {}", response.text());
        assert_eq!(response.error_code(), -32601, "{method}");
        assert_eq!(response.rpc()["id"], 4);
    }
    s.nothing_done();
}

#[test]
fn only_post_to_the_mcp_endpoint_is_taken() {
    let s = setup(Answer::Go, &[]);
    let mut headers = mcp_headers("tools/list", None);
    headers.push(("authorization".into(), s.server.bearer()));
    let body = request("1", "tools/list", "");
    assert_eq!(
        send(s.server.addr, "GET", ENDPOINT, &headers, b"").status,
        405
    );
    assert_eq!(
        send(s.server.addr, "DELETE", ENDPOINT, &headers, b"").status,
        405
    );
    assert_eq!(
        send(s.server.addr, "POST", "/append", &headers, body.as_bytes()).status,
        404
    );
    s.nothing_done();
}

#[test]
fn a_notification_a_response_a_batch_or_not_json_is_refused() {
    let s = setup(Answer::Go, &[]);
    let released = s.release("final", "append", "a line");
    let notification =
        released
            .body
            .replacen(&format!("\"id\":{},", released_id(&released)), "", 1);
    assert!(!notification.contains("\"id\""));
    for body in [
        notification,
        r#"{"jsonrpc":"2.0","id":1,"result":{}}"#.to_string(),
        format!("[{}]", released.body),
        "not json".to_string(),
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","method":"tools/call","params":{}}"#
            .to_string(),
        r#"{"jsonrpc":"1.0","id":1,"method":"tools/list"}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":{},"method":"tools/list"}"#.to_string(),
    ] {
        let response = s.server.post(
            Some(&s.server.bearer()),
            &mcp_headers("tools/call", Some("append")),
            &body,
        );
        assert_eq!(response.status, 400, "{body}: {}", response.text());
        assert!(response.rpc()["error"].is_object(), "{body}");
    }
    s.nothing_done();
}

#[test]
fn an_origin_other_than_loopback_is_refused_with_403() {
    let s = setup(Answer::Go, &[]);
    let body = request("1", "tools/list", "");
    for (origin, status) in [
        ("http://attacker.example", 403),
        ("null", 403),
        ("http://localhost:3000", 200),
        ("http://127.0.0.1", 200),
        ("http://[::1]:8080", 200),
    ] {
        let mut headers = mcp_headers("tools/list", None);
        headers.push(("Origin".into(), origin.into()));
        let response = s.server.post(Some(&s.server.bearer()), &headers, &body);
        assert_eq!(response.status, status, "{origin}: {}", response.text());
    }
    // A released call from a foreign origin is not carried out.
    let released = s.release("final", "append", "a line");
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("Origin".into(), "http://attacker.example".into()));
    let response = s
        .server
        .post(Some(&s.server.bearer()), &headers, &released.body);
    assert_eq!(response.status, 403);
    s.nothing_done();
}

#[test]
fn an_unknown_tool_or_a_line_that_is_not_a_string_is_refused() {
    let s = setup(Answer::Go, &[]);
    for (tool, body) in [
        ("delete", s.release("final", "delete", "x").body),
        (
            "append",
            s.release("final", "append", "x")
                .body
                .replace(r#""line":"x""#, r#""line":7"#),
        ),
    ] {
        let response = s.server.post(
            Some(&s.server.bearer()),
            &mcp_headers("tools/call", Some(tool)),
            &body,
        );
        assert_eq!(response.error_code(), -32602, "{body}");
    }
    s.nothing_done();
}
