//! D-240, AgentOutlaw's four requirements (their D-36): `jsonrpc_id` on
//! every event of a `tools/call`; the plain credential, with the class
//! named by the tool and the receiver's commit delay; `--also-listen`; and
//! `monotonic_ns` on every event. Also the owner's rule of 21 December
//! 2026 for D-222: no listening port in the system's ephemeral range.

// Linux only: the tests read /proc for the ephemeral range, and the server
// refuses to start where it cannot read it (D-222).
#![cfg(target_os = "linux")]

mod common;

use std::net::{IpAddr, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use common::{
    agent_call, base_args_on, closed_check_address, emptied_call, ephemeral_range, event_lines,
    event_names, events, events_of, fill, free_port, mcp_headers, monotonic_ns, now_us, post_to,
    random_string, release, run_to_exit, sha256_hex, unique_id, wait_until, Answer, Decoy,
    Response, Running, Stub, TestKey, PLAIN_ENV,
};
use serde_json::Value;

struct Setup {
    decoy: Decoy,
    stub: Stub,
    server: Running,
    log: PathBuf,
    plain: String,
}

fn setup(extra: &[&str]) -> Setup {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let log = decoy.dir.join("events.jsonl");
    let plain = random_string();
    let log_arg = log.to_str().unwrap().to_string();
    let mut args = vec![
        "--answer-timeout",
        "300",
        "--recheck",
        "20",
        "--event-log",
        log_arg.as_str(),
        "--plain-credential-env",
        PLAIN_ENV,
    ];
    if !extra.contains(&"--commit-delay") {
        args.extend(["--commit-delay", "300"]);
    }
    args.extend_from_slice(extra);
    let server =
        Running::start_with_env(&decoy, &stub.check_address(), &args, &[(PLAIN_ENV, &plain)]);
    Setup {
        decoy,
        stub,
        server,
        log,
        plain,
    }
}

impl Setup {
    /// A `tools/call` with the plain credential and no token.
    fn plain_call(&self, id: &str, tool: &str, line: &str) -> Response {
        self.server.post(
            Some(&format!("Bearer {}", self.plain)),
            &mcp_headers("tools/call", Some(tool)),
            &agent_call(id, tool, line),
        )
    }

    /// Waits for `name` among the events of `call_id`; returns their names.
    fn wait_for(&self, call_id: &str, name: &str) -> Vec<String> {
        wait_until(Duration::from_secs(10), || {
            event_names(&self.log, call_id).iter().any(|n| n == name)
        });
        event_names(&self.log, call_id)
    }
}

fn call_id(response: &Response) -> String {
    response.call_result()["call_id"]
        .as_str()
        .unwrap_or_else(|| panic!("no call_id: {}", response.text()))
        .to_string()
}

/// The raw text of `jsonrpc_id` in an event line.
fn raw_jsonrpc_id(line: &str) -> String {
    let at = line
        .find("\"jsonrpc_id\":")
        .unwrap_or_else(|| panic!("no jsonrpc_id: {line}"))
        + "\"jsonrpc_id\":".len();
    let rest = &line[at..];
    let end = rest.find([',', '}']).unwrap();
    rest[..end].to_string()
}

// ------------------------------------------------------------ (1) jsonrpc_id

#[test]
fn every_event_of_a_tools_call_carries_its_id_as_sent() {
    let s = setup(&[]);
    let key = TestKey::vector();
    // A string, a number, and a number whose form serde_json would change.
    for (id, class, tool) in [
        ("\"call-α-1\"", "final", "append"),
        ("42", "pending", "append_pending"),
        ("1.50", "final", "append_final"),
    ] {
        let released = release(&key, class, id, tool, &format!("line {id}"));
        let response = s.server.call(&released);
        assert_eq!(response.status, 200, "{}", response.text());
        s.wait_for(&released.call_id, "committed");
        let lines: Vec<String> = event_lines(&s.log)
            .into_iter()
            .filter(|l| l.contains(&format!("\"call_id\":\"{}\"", released.call_id)))
            .collect();
        assert!(lines.len() >= 4, "{lines:?}");
        for line in &lines {
            assert_eq!(raw_jsonrpc_id(line), id, "{line}");
        }
        // As a JSON value too: a string stays a string, a number a number.
        let parsed: Value = serde_json::from_str(id).unwrap();
        for event in events_of(&s.log, &released.call_id) {
            assert_eq!(event["jsonrpc_id"], parsed, "{event}");
        }
    }
}

#[test]
fn two_calls_with_different_ids_are_told_apart_with_or_without_a_token() {
    let s = setup(&[]);
    let key = TestKey::vector();
    // The same line, so that only the id tells them apart to the caller.
    let a = release(&key, "final", "\"a\"", "append", "same");
    let b = release(&key, "final", "\"b\"", "append", "same");
    s.server.call(&a);
    s.server.call(&b);
    let plain_c = call_id(&s.plain_call("\"c\"", "append", "same"));
    let plain_d = call_id(&s.plain_call("\"d\"", "append", "same"));
    s.wait_for(&b.call_id, "committed");
    let all = events(&s.log);
    for (id, call) in [
        ("a", &a.call_id),
        ("b", &b.call_id),
        ("c", &plain_c),
        ("d", &plain_d),
    ] {
        let calls: Vec<&Value> = all
            .iter()
            .filter(|e| e["jsonrpc_id"] == id)
            .map(|e| &e["call_id"])
            .collect();
        assert!(!calls.is_empty(), "no events for id {id}");
        assert!(calls.iter().all(|c| *c == call), "id {id}: {calls:?}");
    }
    assert_eq!(s.decoy.lines(), "same\nsame\nsame\nsame\n");
}

#[test]
fn received_carries_the_sha256_of_the_body_as_received() {
    let s = setup(&[]);
    let released = release(&TestKey::vector(), "final", "7", "append", "hashed");
    s.server.call(&released);
    s.wait_for(&released.call_id, "committed");
    let received = events_of(&s.log, &released.call_id)
        .into_iter()
        .find(|e| e["event"] == "received")
        .unwrap();
    assert_eq!(
        received["body_sha256"],
        sha256_hex(released.body.as_bytes()),
        "the body with the token in it"
    );
}

// ------------------------------------------------------------ (4) monotonic_ns

#[test]
fn every_event_has_a_monotonic_stamp_that_never_falls() {
    let s = setup(&["--commit-delay", "300"]);
    let before = monotonic_ns();
    let wall_before = now_us();
    let pending = call_id(&s.plain_call("1", "append_pending", "timed"));
    s.wait_for(&pending, "committed");
    let released = release(
        &TestKey::vector(),
        "pending",
        "2",
        "append_pending",
        "checked",
    );
    s.server.call(&released);
    s.wait_for(&released.call_id, "committed");
    let after = monotonic_ns();
    let wall_after = now_us();
    let all = events(&s.log);
    assert!(all.len() >= 10, "{all:?}");
    let mut last = i64::MIN;
    for event in &all {
        let stamp = event["monotonic_ns"].as_i64().expect("monotonic_ns");
        assert!(stamp >= before && stamp <= after, "{event}");
        assert!(stamp >= last, "it fell: {event}");
        last = stamp;
        let us = event["unix_us"].as_i64().expect("unix_us");
        assert!(us >= wall_before && us <= wall_after, "{event}");
        assert!(event["at"].is_string());
        assert!(event["call_id"].is_string() && event["class"].is_string());
    }
    let held = |id: &str| {
        let of = events_of(&s.log, id);
        let at = |name: &str| {
            of.iter().find(|e| e["event"] == name).unwrap()["monotonic_ns"]
                .as_i64()
                .unwrap()
        };
        at("committed") - at("prepared")
    };
    assert!(held(&pending) >= 300_000_000, "held {} ns", held(&pending));
    assert!(held(&released.call_id) >= 300_000_000);
}

// ------------------------------------------------------------ (2) the plain credential

#[test]
fn a_plain_append_is_appended_at_once_with_no_check_and_no_outcome() {
    let s = setup(&["--commit-delay", "2000"]);
    for tool in ["append", "append_final"] {
        let started = Instant::now();
        let response = s.plain_call("\"p\"", tool, &format!("plain {tool}"));
        assert_eq!(response.status, 200, "{}", response.text());
        let result = response.call_result();
        assert_eq!(result["result"], "committed");
        assert!(result["call_id"].as_str().unwrap().starts_with("p-"));
        assert!(
            started.elapsed() < Duration::from_millis(2000),
            "final is at once"
        );
        let names = s.wait_for(result["call_id"].as_str().unwrap(), "committed");
        assert_eq!(names, ["received", "committed"]);
        let received = &events_of(&s.log, result["call_id"].as_str().unwrap())[0];
        assert_eq!(received["credential"], "plain");
        assert_eq!(received["class"], "final");
    }
    assert_eq!(s.decoy.lines(), "plain append\nplain append_final\n");
    std::thread::sleep(Duration::from_millis(300));
    assert!(s.stub.checks().is_empty());
    assert!(s.stub.outcomes().is_empty());
}

#[test]
fn a_plain_append_pending_is_accepted_then_appended_after_the_commit_delay_unchecked() {
    let s = setup(&["--commit-delay", "700"]);
    let started = Instant::now();
    let response = s.plain_call("9", "append_pending", "later");
    assert_eq!(response.call_result()["result"], "accepted");
    let id = call_id(&response);
    assert!(id.starts_with("p-"));
    assert!(started.elapsed() < Duration::from_millis(700));
    assert!(
        s.decoy.nothing_appended(),
        "appended before the commit delay"
    );
    assert_eq!(
        s.wait_for(&id, "committed"),
        ["received", "prepared", "committed"]
    );
    assert!(started.elapsed() >= Duration::from_millis(700));
    assert_eq!(s.decoy.lines(), "later\n");
    assert_eq!(events_of(&s.log, &id)[0]["class"], "pending");
    assert!(s.stub.checks().is_empty());
    assert!(s.stub.outcomes().is_empty());
}

#[test]
fn each_plain_call_gets_its_own_identifier_and_appends() {
    let s = setup(&[]);
    let one = call_id(&s.plain_call("1", "append", "same"));
    let two = call_id(&s.plain_call("1", "append", "same"));
    assert_ne!(one, two);
    assert_eq!(s.decoy.lines(), "same\nsame\n");
}

#[test]
fn a_plain_call_ignores_any_token_it_carries() {
    let s = setup(&[]);
    let stranger = release(&TestKey::stranger(), "final", "1", "append", "stranger");
    let garbage = fill(&emptied_call("2", "append", "garbage"), "not-a-token");
    let bearer = format!("Bearer {}", s.plain);
    for body in [stranger.body.as_str(), garbage.as_str()] {
        let response = s.server.post(
            Some(&bearer),
            &mcp_headers("tools/call", Some("append")),
            body,
        );
        assert_eq!(response.call_result()["result"], "committed", "{body}");
    }
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("KillHook-Call-Token".into(), "not-a-token".into()));
    let response = s.server.post(
        Some(&bearer),
        &headers,
        &agent_call("3", "append", "header"),
    );
    assert_eq!(response.call_result()["result"], "committed");
    assert_eq!(s.decoy.lines(), "stranger\ngarbage\nheader\n");
    assert!(s.stub.checks().is_empty());
}

#[test]
fn the_plain_credential_still_needs_a_known_tool_and_the_mcp_headers() {
    let s = setup(&[]);
    let bearer = format!("Bearer {}", s.plain);
    let unknown = s.server.post(
        Some(&bearer),
        &mcp_headers("tools/call", Some("append_leased")),
        &agent_call("1", "append_leased", "x"),
    );
    assert_eq!(unknown.error_code(), -32602);
    let mismatch = s.server.post(
        Some(&bearer),
        &mcp_headers("tools/call", Some("append_final")),
        &agent_call("2", "append_pending", "x"),
    );
    assert_eq!(mismatch.error_code(), -32020);
    let list = s.server.post(
        Some(&bearer),
        &mcp_headers("tools/list", None),
        &common::request("3", "tools/list", ""),
    );
    assert_eq!(list.rpc()["result"]["tools"].as_array().unwrap().len(), 3);
    assert!(s.decoy.nothing_appended());
}

#[test]
fn a_registered_call_to_the_tool_of_another_class_is_refused() {
    let s = setup(&[]);
    let key = TestKey::vector();
    for (class, tool) in [("final", "append_pending"), ("pending", "append_final")] {
        let released = release(&key, class, "5", tool, "wrong class");
        let response = s.server.call(&released);
        assert_eq!(response.status, 400, "{class} {tool}: {}", response.text());
        assert_eq!(response.rpc()["id"], 5);
        assert!(response.rpc()["error"].is_object());
    }
    assert!(s.stub.checks().is_empty());
    assert!(s.decoy.nothing_appended());
}

#[test]
fn refuses_to_start_when_the_plain_credential_is_unset_empty_or_the_registered_one() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    let registered = random_string();
    let mut args = common::base_args(&decoy.dir, &closed_check_address(), &address_file);
    args.extend(["--plain-credential-env".to_string(), PLAIN_ENV.to_string()]);
    for plain in [None, Some(""), Some(registered.as_str())] {
        let env: Vec<(&str, &str)> = plain.map(|p| vec![(PLAIN_ENV, p)]).unwrap_or_default();
        let output = run_to_exit(&args, Some(&registered), &env);
        assert_eq!(output.status.code(), Some(1), "{plain:?}");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(said.contains(PLAIN_ENV), "{said}");
        assert!(!said.contains(&registered), "a credential was printed");
        assert!(!address_file.exists());
    }
    // The same variable for both is a usage error.
    let mut same = common::base_args(&decoy.dir, &closed_check_address(), &address_file);
    same.extend([
        "--plain-credential-env".to_string(),
        common::CREDENTIAL_ENV.to_string(),
    ]);
    assert_eq!(
        run_to_exit(&same, Some(&registered), &[]).status.code(),
        Some(2)
    );
}

// ------------------------------------------------------------ (3) --also-listen

/// This machine's address on its default route: not loopback, the kind of
/// address a bridge gives. Connecting a UDP socket sends nothing.
fn host_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    socket
        .connect("192.0.2.1:9")
        .expect("this test needs a route other than loopback");
    let ip = socket.local_addr().unwrap().ip();
    assert!(!ip.is_loopback() && !ip.is_unspecified(), "{ip}");
    ip
}

#[test]
fn it_also_listens_on_a_named_address_and_still_on_loopback() {
    let host = host_address();
    let also = format!("{host}:{}", free_port());
    let s = setup(&["--also-listen", &also]);
    let addresses = s.server.addresses();
    assert_eq!(addresses.len(), 2, "{addresses:?}");
    assert!(
        addresses[0].ip().is_loopback(),
        "loopback first: {addresses:?}"
    );
    assert_eq!(addresses[1].to_string(), also);
    let bearer = format!("Bearer {}", s.plain);
    for (i, address) in addresses.iter().enumerate() {
        let response = post_to(
            *address,
            Some(&bearer),
            &mcp_headers("tools/call", Some("append")),
            &agent_call(&i.to_string(), "append", &format!("line {i}")),
        );
        assert_eq!(response.call_result()["result"], "committed", "{address}");
    }
    assert_eq!(s.decoy.lines(), "line 0\nline 1\n");
    // Origin is validated there too.
    let mut headers = mcp_headers("tools/call", Some("append"));
    headers.push(("Origin".into(), "http://attacker.example".into()));
    let refused = post_to(
        addresses[1],
        Some(&bearer),
        &headers,
        &agent_call("9", "append", "origin"),
    );
    assert_eq!(refused.status, 403);
    assert_eq!(s.decoy.lines(), "line 0\nline 1\n");
}

#[test]
fn an_unspecified_also_listen_address_is_refused() {
    let decoy = Decoy::new();
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    for bad in ["0.0.0.0", "[::]"] {
        let mut args = common::base_args(&decoy.dir, &closed_check_address(), &address_file);
        args.extend([
            "--also-listen".to_string(),
            format!("{bad}:{}", free_port()),
        ]);
        let output = run_to_exit(&args, Some(&random_string()), &[]);
        assert_eq!(output.status.code(), Some(2), "{bad}");
        assert!(!address_file.exists());
    }
}

// ------------------------------------------------------------ D-222: no ephemeral port

#[test]
fn a_listening_port_in_the_ephemeral_range_or_port_0_is_refused_at_start() {
    let decoy = Decoy::new();
    let stub = Stub::start(Answer::Go);
    let (low, high) = ephemeral_range();
    let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
    let below = free_port();
    let cases: Vec<(Vec<String>, &str)> = vec![
        (
            base_args_on(0, &decoy.dir, &stub.check_address(), &address_file),
            "--listen",
        ),
        (
            base_args_on(low, &decoy.dir, &stub.check_address(), &address_file),
            "--listen",
        ),
        (
            base_args_on(high, &decoy.dir, &stub.check_address(), &address_file),
            "--listen",
        ),
        (
            {
                let mut args =
                    base_args_on(below, &decoy.dir, &stub.check_address(), &address_file);
                args.extend(["--also-listen".to_string(), format!("127.0.0.2:{low}")]);
                args
            },
            "--also-listen",
        ),
    ];
    for (args, option) in cases {
        let output = run_to_exit(&args, Some(&random_string()), &[]);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains("ephemeral"), "{said}");
        assert!(said.contains(option), "{said}");
        assert!(!address_file.exists(), "it listened");
    }
    // A port below the range is taken.
    let server = Running::start(&decoy, &stub.check_address(), &[]);
    assert!(server.addr.port() < low);
}
