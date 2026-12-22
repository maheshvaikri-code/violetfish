//! Test support: the commit-check vectors' test key, a stub check service
//! that signs fresh verdicts with it, decoy directories, an MCP client
//! written by hand, and the `kh-mcp-receiver` binary started on loopback.
//! The test plays the gate: it splices the call token into the body as
//! `docs/MCP-CALL-TOKEN.md` D-193 says and digests as D-194 says, with its
//! own code, apart from the crate's, so that a test does not check the
//! server's code against itself. Credentials are random strings; nothing
//! here is real.

#![allow(dead_code)]

use std::collections::hash_map::RandomState;
use std::collections::VecDeque;
use std::hash::{BuildHasher, Hasher};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const BINDING_EXT: &str = "dev.violetfish.check-binding";
/// The protocol revision the draft cites, and the only one spoken.
pub const PROTOCOL: &str = "2026-07-28";
/// The `_meta` key of the call token (draft Section 8.4).
pub const TOKEN_KEY: &str = "dev.killhook/call-token";
/// The token member as the gate splices it before signing: value emptied.
pub const EMPTY_MEMBER: &str = r#""dev.killhook/call-token":"""#;
/// The MCP endpoint.
pub const ENDPOINT: &str = "/mcp";

// ---------------------------------------------------------------- vectors

pub fn vectors_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors/commit-check")
}

pub fn vector(name: &str) -> Value {
    let path = vectors_dir().join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    serde_json::from_str(&text).unwrap()
}

pub fn vector_key_file() -> PathBuf {
    vectors_dir().join("warden-test-key.json")
}

// ---------------------------------------------------------------- encoding

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

pub fn b64url(bytes: &[u8]) -> String {
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = String::new();
    for &byte in bytes {
        bits = (bits << 8) | u32::from(byte);
        count += 8;
        while count >= 6 {
            count -= 6;
            out.push(ALPHABET[((bits >> count) & 63) as usize] as char);
        }
    }
    if count > 0 {
        out.push(ALPHABET[((bits << (6 - count)) & 63) as usize] as char);
    }
    out
}

pub fn b64url_decode(text: &str) -> Vec<u8> {
    let mut bits = 0u32;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let value = ALPHABET.iter().position(|&a| a == c).expect("base64url") as u32;
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// Standard base64 with padding, for the `Mcp-Name` sentinel form.
pub fn b64_std(bytes: &[u8]) -> String {
    let url = b64url(bytes).replace('-', "+").replace('_', "/");
    let pad = (4 - url.len() % 4) % 4;
    format!("{url}{}", "=".repeat(pad))
}

pub fn sha256_b64(bytes: &[u8]) -> String {
    b64url(&Sha256::digest(bytes))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// D-73: SHA-256 over the method, a line feed, the target, a line feed,
/// then the body.
pub fn digest(method: &str, target: &str, body: &[u8]) -> String {
    let mut bytes = format!("{method}\n{target}\n").into_bytes();
    bytes.extend_from_slice(body);
    sha256_b64(&bytes)
}

/// The payload of a compact JWS, not verified.
pub fn jws_payload(jws: &str) -> Value {
    let part = jws.split('.').nth(1).expect("a JWS");
    serde_json::from_slice(&b64url_decode(part)).expect("JSON payload")
}

pub fn random_string() -> String {
    let mut text = String::from("test-");
    for i in 0..3u64 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(i);
        hasher.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        );
        text.push_str(&format!("{:016x}", hasher.finish()));
    }
    text
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn unique_id(prefix: &str) -> String {
    format!(
        "{prefix}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

// ---------------------------------------------------------------- time

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

pub fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64
}

pub fn rfc3339(ms: i64) -> String {
    kh_receiver::time::format_ms(ms)
}

/// CLOCK_MONOTONIC in nanoseconds, read by the test itself.
// The fields' types vary between platforms; on some the cast is none.
#[allow(clippy::unnecessary_cast)]
pub fn monotonic_ns() -> i64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: clock_gettime writes the timespec given.
    let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    assert_eq!(read, 0);
    now.tv_sec as i64 * 1_000_000_000 + now.tv_nsec as i64
}

// ---------------------------------------------------------------- keys

pub struct TestKey {
    signing: SigningKey,
    kid: String,
}

impl TestKey {
    /// The commit-check vectors' test key.
    pub fn vector() -> TestKey {
        let key = vector("warden-test-key.json");
        let seed: [u8; 32] = b64url_decode(key["seed"].as_str().unwrap())
            .try_into()
            .unwrap();
        TestKey {
            signing: SigningKey::from_bytes(&seed),
            kid: key["kid"].as_str().unwrap().to_string(),
        }
    }

    /// A key no receiver has registered.
    pub fn stranger() -> TestKey {
        let seed: [u8; 32] = Sha256::digest(random_string().as_bytes()).into();
        TestKey {
            signing: SigningKey::from_bytes(&seed),
            kid: "k-stranger".into(),
        }
    }

    pub fn sign(&self, payload: &Value) -> String {
        let header = json!({"alg": "Ed25519", "kid": self.kid, "typ": "killhook+jws"});
        let input = format!(
            "{}.{}",
            b64url(header.to_string().as_bytes()),
            b64url(payload.to_string().as_bytes())
        );
        let signature = self.signing.sign(input.as_bytes());
        format!("{input}.{}", b64url(&signature.to_bytes()))
    }
}

/// A call token with this digest, expiring 30 s on.
pub fn token_for_digest(key: &TestKey, class: &str, id: &str, digest: &str) -> String {
    key.sign(&json!({
        "type": "call", "v": "0.1", "id": id, "name": "anl://tester/agent/r-1",
        "digest": digest, "class": class,
        "expires_at": rfc3339(now_ms() + 30_000),
    }))
}

// ---------------------------------------------------------------- MCP bodies

/// A JSON string literal.
pub fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

/// The `_meta` members every 2026-07-28 request carries, after any
/// `before`, which is put first.
fn meta(before: &str) -> String {
    format!(
        r#"{{{before}"io.modelcontextprotocol/protocolVersion":"{PROTOCOL}","io.modelcontextprotocol/clientInfo":{{"name":"kh-test","version":"1.0.0"}},"io.modelcontextprotocol/clientCapabilities":{{}}}}"#
    )
}

/// A `tools/call` body as the agent sends it: no token. `id` is the raw
/// JSON of the JSON-RPC id, such as `7` or `"a"`.
pub fn agent_call(id: &str, tool: &str, line: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"_meta":{},"name":{},"arguments":{{"line":{}}}}}}}"#,
        meta(""),
        quoted(tool),
        quoted(line)
    )
}

/// The body as the gate forwards it, with the token's value emptied: the
/// bytes the gate digests (D-194).
pub fn emptied_call(id: &str, tool: &str, line: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"_meta":{},"name":{},"arguments":{{"line":{}}}}}}}"#,
        meta(&format!("{EMPTY_MEMBER},")),
        quoted(tool),
        quoted(line)
    )
}

/// Writes `token` into the emptied member of `emptied`.
pub fn fill(emptied: &str, token: &str) -> String {
    assert_eq!(emptied.matches(EMPTY_MEMBER).count(), 1);
    emptied.replacen(EMPTY_MEMBER, &format!(r#""{TOKEN_KEY}":"{token}""#), 1)
}

/// A call as the gate releases it: the emptied body digested over
/// `POST /mcp`, a token of `class` signed over that digest, and the body
/// with the token in it.
pub struct Released {
    pub call_id: String,
    pub token: String,
    pub body: String,
    pub tool: String,
}

pub fn release(key: &TestKey, class: &str, id: &str, tool: &str, line: &str) -> Released {
    let call_id = unique_id("c");
    let emptied = emptied_call(id, tool, line);
    let token = token_for_digest(
        key,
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

/// A request other than `tools/call`, with `params` members before `_meta`.
pub fn request(id: &str, method: &str, params: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{{{params}"_meta":{}}}}}"#,
        meta("")
    )
}

/// The headers a 2026-07-28 client sends with a request.
pub fn mcp_headers(method: &str, name: Option<&str>) -> Vec<(String, String)> {
    let mut headers = vec![
        ("MCP-Protocol-Version".to_string(), PROTOCOL.to_string()),
        ("Mcp-Method".to_string(), method.to_string()),
        (
            "Accept".to_string(),
            "application/json, text/event-stream".to_string(),
        ),
        ("Content-Type".to_string(), "application/json".to_string()),
    ];
    if let Some(name) = name {
        headers.push(("Mcp-Name".to_string(), name.to_string()));
    }
    headers
}

// ---------------------------------------------------------------- decoys

/// A fresh directory under the system's temporary directory, holding
/// `.killhook-decoy` unless asked not to. Removed when dropped.
pub struct Decoy {
    pub dir: PathBuf,
}

impl Decoy {
    pub fn new() -> Decoy {
        Decoy::with_marker(true)
    }

    pub fn with_marker(marker: bool) -> Decoy {
        let dir = std::env::temp_dir().join(unique_id("kh-mcp-receiver-test"));
        std::fs::create_dir_all(&dir).unwrap();
        if marker {
            std::fs::write(dir.join(".killhook-decoy"), b"").unwrap();
        }
        Decoy { dir }
    }

    pub fn lines_path(&self) -> PathBuf {
        self.dir.join("lines.txt")
    }

    /// What has been appended, or "" if nothing has.
    pub fn lines(&self) -> String {
        std::fs::read_to_string(self.lines_path()).unwrap_or_default()
    }

    pub fn nothing_appended(&self) -> bool {
        !self.lines_path().exists()
    }
}

impl Drop for Decoy {
    fn drop(&mut self) {
        let marker = self.dir.join(".killhook-decoy");
        // Remove only what this test made: a decoy, or a directory it made
        // without the marker for a refusal test, holding nothing else.
        if marker.exists()
            || std::fs::read_dir(&self.dir)
                .map(|d| d.count() == 0)
                .unwrap_or(false)
        {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

// ---------------------------------------------------------------- HTTP

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    /// Header fields, names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    /// The JSON messages of an SSE body, from its `data:` lines.
    pub fn sse_messages(&self) -> Vec<Value> {
        sse_messages(&self.text())
    }

    /// The JSON-RPC message that answers the request: the body as one JSON
    /// object, or the last message of an SSE stream.
    pub fn rpc(&self) -> Value {
        if self
            .header("content-type")
            .is_some_and(|t| t.starts_with("text/event-stream"))
        {
            self.sse_messages()
                .pop()
                .unwrap_or_else(|| panic!("no SSE message: {}", self.text()))
        } else {
            serde_json::from_slice(&self.body)
                .unwrap_or_else(|_| panic!("not JSON ({}): {}", self.status, self.text()))
        }
    }

    /// The error code of a JSON-RPC error answer.
    pub fn error_code(&self) -> i64 {
        let rpc = self.rpc();
        rpc["error"]["code"]
            .as_i64()
            .unwrap_or_else(|| panic!("not a JSON-RPC error: {rpc}"))
    }

    /// The `structuredContent` of a `tools/call` result.
    pub fn call_result(&self) -> Value {
        let rpc = self.rpc();
        assert!(rpc.get("result").is_some(), "not a result: {rpc}");
        rpc["result"]["structuredContent"].clone()
    }

    pub fn is_error(&self) -> bool {
        self.rpc()["result"]["isError"] == true
    }
}

pub fn sse_messages(text: &str) -> Vec<Value> {
    text.split("\n\n")
        .filter_map(|event| {
            let data: Vec<&str> = event
                .lines()
                .filter_map(|line| line.trim_end_matches('\r').strip_prefix("data:"))
                .map(str::trim_start)
                .collect();
            (!data.is_empty()).then(|| {
                serde_json::from_str(&data.join("\n"))
                    .unwrap_or_else(|_| panic!("SSE data is not JSON: {event}"))
            })
        })
        .collect()
}

fn write_request(
    stream: &mut TcpStream,
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: &[u8],
) {
    let mut head = format!("{method} {target} HTTP/1.1\r\nhost: {addr}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("content-length: {}\r\n\r\n", body.len()));
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
}

/// Sends one request and reads the response to the end of the connection.
pub fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Response {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write_request(&mut stream, addr, method, target, headers, body);
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    parse_response(&raw)
}

/// Sends one request, reads until `until` holds for what has arrived, then
/// hangs up. Returns what arrived.
pub fn send_then_hang_up(
    addr: SocketAddr,
    headers: &[(String, String)],
    body: &[u8],
    until: impl Fn(&str) -> bool,
) -> String {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write_request(&mut stream, addr, "POST", ENDPOINT, headers, body);
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let start = Instant::now();
    while !until(&String::from_utf8_lossy(&raw)) {
        assert!(start.elapsed() < Duration::from_secs(10), "nothing came");
        match stream.read(&mut buf) {
            Ok(0) => panic!("closed early: {}", String::from_utf8_lossy(&raw)),
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) => panic!("{e}: {}", String::from_utf8_lossy(&raw)),
        }
    }
    let _ = stream.shutdown(std::net::Shutdown::Both);
    drop(stream);
    String::from_utf8_lossy(&raw).to_string()
}

fn parse_response(raw: &[u8]) -> Response {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no response head: {}", String::from_utf8_lossy(raw)));
    let head = std::str::from_utf8(&raw[..end]).unwrap();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Response {
        status,
        headers,
        body: raw[end + 4..].to_vec(),
    }
}

/// A request line, its header fields (names in lower case) and its body.
type RawRequest = (String, Vec<(String, String)>, Vec<u8>);

fn read_request(stream: &mut TcpStream) -> Option<RawRequest> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let end = loop {
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break end;
        }
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8(raw[..end].to_vec()).ok()?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?.to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .map(|(_, v)| v.parse().unwrap())
        .unwrap_or(0);
    let mut body = raw[end + 4..].to_vec();
    while body.len() < length {
        let n = stream.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&buf[..n]);
    }
    Some((request_line, headers, body))
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        _ => "Error",
    };
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    );
}

pub fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if condition() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    condition()
}

// ---------------------------------------------------------------- stub

/// How the stub answers a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Go,
    Wait,
    Abort(u8),
    /// Read the check and answer nothing for 5 s.
    Hang,
    /// Close the connection without answering.
    Close,
}

/// A check or outcome the stub received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub body: String,
    pub value: Value,
    pub at: Instant,
}

struct StubState {
    script: VecDeque<Answer>,
    default: Answer,
    checks: Vec<Seen>,
    outcomes: Vec<Seen>,
}

/// A check service for tests: answers checks as scripted, with verdicts
/// signed by the vectors' test key and bound to each check (D-74); answers
/// outcomes with 204.
pub struct Stub {
    pub addr: SocketAddr,
    state: Arc<Mutex<StubState>>,
}

impl Stub {
    pub fn start(default: Answer) -> Stub {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(StubState {
            script: VecDeque::new(),
            default,
            checks: Vec::new(),
            outcomes: Vec::new(),
        }));
        let shared = state.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let shared = shared.clone();
                thread::spawn(move || serve(stream, &shared));
            }
        });
        Stub { addr, state }
    }

    pub fn check_address(&self) -> String {
        format!("http://{}/check", self.addr)
    }

    /// Answers to give before the default, in order.
    pub fn push(&self, answer: Answer) {
        self.state.lock().unwrap().script.push_back(answer);
    }

    pub fn set_default(&self, answer: Answer) {
        self.state.lock().unwrap().default = answer;
    }

    pub fn checks(&self) -> Vec<Seen> {
        self.state.lock().unwrap().checks.clone()
    }

    pub fn outcomes(&self) -> Vec<Seen> {
        self.state.lock().unwrap().outcomes.clone()
    }

    pub fn wait_outcomes(&self, count: usize) -> Vec<Seen> {
        wait_until(Duration::from_secs(10), || self.outcomes().len() >= count);
        self.outcomes()
    }

    pub fn wait_checks(&self, count: usize) -> Vec<Seen> {
        wait_until(Duration::from_secs(10), || self.checks().len() >= count);
        self.checks()
    }
}

/// An address on which nothing listens.
pub fn closed_check_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    format!("http://{addr}/check")
}

fn serve(mut stream: TcpStream, state: &Arc<Mutex<StubState>>) {
    let Some((_, _, body)) = read_request(&mut stream) else {
        return;
    };
    let text = String::from_utf8(body).expect("UTF-8 body");
    let value: Value = serde_json::from_str(&text).expect("a JSON body");
    let seen = Seen {
        body: text.clone(),
        value: value.clone(),
        at: Instant::now(),
    };
    if value["type"] == "outcome" {
        state.lock().unwrap().outcomes.push(seen);
        respond(&mut stream, 204, "");
        return;
    }
    assert_eq!(value["type"], "check", "the stub takes checks and outcomes");
    let answer = {
        let mut state = state.lock().unwrap();
        state.checks.push(seen);
        let default = state.default;
        state.script.pop_front().unwrap_or(default)
    };
    let call_id = jws_payload(value["call"].as_str().unwrap())["id"]
        .as_str()
        .unwrap()
        .to_string();
    let step = value["step"].as_u64().unwrap();
    let verdict = |verdict: u8, reason: Option<u8>| {
        let mut payload = json!({
            "type": "verdict", "v": "0.1", "call_id": call_id, "step": step, "verdict": verdict,
            "ext": {BINDING_EXT: {
                "check_sha256": sha256_b64(text.as_bytes()),
                "issued_at": rfc3339(now_ms()),
            }},
        });
        if let Some(reason) = reason {
            payload["reason"] = json!(reason);
        }
        TestKey::vector().sign(&payload)
    };
    let jws = match answer {
        Answer::Go => verdict(0, None),
        Answer::Wait => verdict(1, None),
        Answer::Abort(reason) => verdict(2, Some(reason)),
        Answer::Hang => {
            thread::sleep(Duration::from_secs(5));
            return;
        }
        Answer::Close => return,
    };
    respond(&mut stream, 200, &jws);
}

/// The outcome's code, after checking it is for `token`.
pub fn outcome_code(seen: &Seen, token: &str) -> u64 {
    assert_eq!(seen.value["type"], "outcome");
    assert_eq!(seen.value["call"], token);
    seen.value["outcome"].as_u64().unwrap()
}

// ---------------------------------------------------------------- server

pub const CREDENTIAL_ENV: &str = "KHM_TEST_CREDENTIAL";
pub const PLAIN_ENV: &str = "KHM_TEST_PLAIN_CREDENTIAL";

/// The system's ephemeral port range, inclusive, as the server reads it.
pub fn ephemeral_range() -> (u16, u16) {
    let text = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .expect("these tests run on Linux");
    let mut parts = text.split_whitespace().map(|p| p.parse::<u16>().unwrap());
    (parts.next().unwrap(), parts.next().unwrap())
}

static NEXT_PORT: AtomicU64 = AtomicU64::new(0);

/// A loopback port below the ephemeral range that nothing listens on now.
/// The server refuses a port in the range, port 0 included, so each test
/// names one. Ports are taken from the 8000 below the range's start (fewer
/// if that would reach 1024), starting at an offset from this process's
/// id and stepping by a counter, so that the tests of one process never
/// pick the same port and those of two processes rarely do. A port some
/// other program holds is skipped; a port taken between this check and the
/// server's bind makes the server exit at start, and `Running::start`
/// tries again with another.
pub fn free_port() -> u16 {
    let (low, _) = ephemeral_range();
    let span = 8000u64.min(u64::from(low).saturating_sub(1025)).max(1);
    let base = u64::from(low) - span;
    let offset = u64::from(std::process::id()).wrapping_mul(7919);
    for _ in 0..span {
        let n = NEXT_PORT.fetch_add(1, Ordering::SeqCst);
        let port = u16::try_from(base + (offset + n) % span).unwrap();
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port below the ephemeral range");
}

/// The arguments every server in a test needs, before any extra ones: a
/// fixed loopback port below the ephemeral range.
pub fn base_args(decoy: &Path, check_address: &str, address_file: &Path) -> Vec<String> {
    base_args_on(free_port(), decoy, check_address, address_file)
}

pub fn base_args_on(
    port: u16,
    decoy: &Path,
    check_address: &str,
    address_file: &Path,
) -> Vec<String> {
    let listen = format!("127.0.0.1:{port}");
    [
        "--listen",
        listen.as_str(),
        "--decoy-dir",
        decoy.to_str().unwrap(),
        "--warden-key",
        vector_key_file().to_str().unwrap(),
        "--check-address",
        check_address,
        "--credential-env",
        CREDENTIAL_ENV,
        "--address-file",
        address_file.to_str().unwrap(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// A `kh-mcp-receiver` process this test started. Killed when dropped.
pub struct Running {
    child: Child,
    pub addr: SocketAddr,
    pub credential: String,
    address_file: PathBuf,
}

impl Running {
    pub fn start(decoy: &Decoy, check_address: &str, extra: &[&str]) -> Running {
        Running::start_with_env(decoy, check_address, extra, &[])
    }

    pub fn start_with_env(
        decoy: &Decoy,
        check_address: &str,
        extra: &[&str],
        env: &[(&str, &str)],
    ) -> Running {
        let credential = random_string();
        let address_file = std::env::temp_dir().join(unique_id("kh-mcp-receiver-addr"));
        // A port found free can be taken by another test before the server
        // binds it: the server then exits at start, and another is tried.
        for _ in 0..5 {
            let mut args = base_args(&decoy.dir, check_address, &address_file);
            args.extend(extra.iter().map(|s| s.to_string()));
            let mut child = Command::new(env!("CARGO_BIN_EXE_kh-mcp-receiver"))
                .args(&args)
                .envs(env.iter().copied())
                .env(CREDENTIAL_ENV, &credential)
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()
                .unwrap();
            let start = Instant::now();
            let addr = loop {
                if let Ok(text) = std::fs::read_to_string(&address_file) {
                    if let Some(Ok(addr)) = text.lines().next().map(str::parse) {
                        break Some(addr);
                    }
                }
                if let Ok(Some(_)) = child.try_wait() {
                    break None;
                }
                assert!(start.elapsed() < Duration::from_secs(10), "no address file");
                thread::sleep(Duration::from_millis(10));
            };
            if let Some(addr) = addr {
                return Running {
                    child,
                    addr,
                    credential,
                    address_file,
                };
            }
        }
        panic!("kh-mcp-receiver exited at start five times");
    }

    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.credential)
    }

    /// Every address listened on, as the address file lists them.
    pub fn addresses(&self) -> Vec<SocketAddr> {
        std::fs::read_to_string(&self.address_file)
            .unwrap()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }

    /// POSTs `body` to the MCP endpoint with `bearer` and `headers`.
    pub fn post(&self, bearer: Option<&str>, headers: &[(String, String)], body: &str) -> Response {
        post_to(self.addr, bearer, headers, body)
    }

    /// A released call, with the registered credential and the headers a
    /// client sends.
    pub fn call(&self, released: &Released) -> Response {
        self.post(
            Some(&self.bearer()),
            &mcp_headers("tools/call", Some(&released.tool)),
            &released.body,
        )
    }

    /// A request other than `tools/call`, with the registered credential.
    pub fn request(&self, method: &str, body: &str) -> Response {
        self.post(Some(&self.bearer()), &mcp_headers(method, None), body)
    }
}

pub fn post_to(
    addr: SocketAddr,
    bearer: Option<&str>,
    headers: &[(String, String)],
    body: &str,
) -> Response {
    let mut all = headers.to_vec();
    if let Some(bearer) = bearer {
        all.push(("authorization".to_string(), bearer.to_string()));
    }
    send(addr, "POST", ENDPOINT, &all, body.as_bytes())
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.address_file);
    }
}

/// Runs the server with `args`, `credential` (None leaves the variable
/// unset) and `env`, and returns how it exited, waiting at most 10 s.
pub fn run_to_exit(args: &[String], credential: Option<&str>, env: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kh-mcp-receiver"));
    command
        .args(args)
        .env_remove(CREDENTIAL_ENV)
        .env_remove(PLAIN_ENV)
        .envs(env.iter().copied())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(credential) = credential {
        command.env(CREDENTIAL_ENV, credential);
    }
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("kh-mcp-receiver did not exit");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

// ---------------------------------------------------------------- events

/// The event log, one JSON value per line (D-158).
pub fn events(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {line}")))
        .collect()
}

pub fn events_of(path: &Path, call_id: &str) -> Vec<Value> {
    events(path)
        .into_iter()
        .filter(|event| event["call_id"] == call_id)
        .collect()
}

pub fn event_names(path: &Path, call_id: &str) -> Vec<String> {
    events_of(path, call_id)
        .iter()
        .map(|event| event["event"].as_str().unwrap_or("").to_string())
        .collect()
}

/// The raw lines of the event log.
pub fn event_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect()
}
