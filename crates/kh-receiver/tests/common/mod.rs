//! Test support: the shared vectors, a stub check service that signs fresh
//! verdicts with the vectors' test key, decoy directories, and the
//! `kh-receiver` binary started on loopback. Its base64url, SHA-256 and HTTP
//! client are written here, apart from the crate's, so that a test does not
//! check the receiver's code against itself. Credentials are random
//! strings; nothing here is real.

#![allow(dead_code)]

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet, VecDeque};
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

pub fn sha256_b64(bytes: &[u8]) -> String {
    b64url(&Sha256::digest(bytes))
}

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

pub fn rfc3339(ms: i64) -> String {
    kh_receiver::time::format_ms(ms)
}

// ---------------------------------------------------------------- keys

pub struct TestKey {
    signing: SigningKey,
    kid: String,
}

impl TestKey {
    /// The vectors' test key.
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

/// A call token for `POST <target>` with `body`, expiring 30 s on.
pub fn token(key: &TestKey, class: &str, id: &str, target: &str, body: &str) -> String {
    key.sign(&json!({
        "type": "call", "v": "0.1", "id": id, "name": "anl://tester/agent/r-1",
        "digest": digest("POST", target, body.as_bytes()), "class": class,
        "expires_at": rfc3339(now_ms() + 30_000),
    }))
}

/// The name the Warden's own calls carry (D-207).
pub const UNDO_NAME: &str = "anl://killhook-warden/undo";

/// The undo's target for the call `call_id` (D-209).
pub fn undo_target(call_id: &str) -> String {
    format!("/undo/{call_id}")
}

/// An undo's call token (D-207): its own identifier `undo_id`, the Warden's
/// reserved name, `class`, and the digest of `POST /undo/<call_id>` with an
/// empty body (D-73), expiring 30 s on. `class` is `final` for a real undo.
pub fn undo_token(key: &TestKey, class: &str, undo_id: &str, call_id: &str) -> String {
    key.sign(&json!({
        "type": "call", "v": "0.1", "id": undo_id, "name": UNDO_NAME,
        "digest": digest("POST", &undo_target(call_id), b""), "class": class,
        "expires_at": rfc3339(now_ms() + 30_000),
    }))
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
        let dir = std::env::temp_dir().join(unique_id("kh-receiver-test"));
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

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// Sends one request and reads the response to the end of the connection.
pub fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Response {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut head = format!("{method} {target} HTTP/1.1\r\nhost: {addr}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("content-length: {}\r\n\r\n", body.len()));
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> Response {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or_else(|| panic!("no response head: {}", String::from_utf8_lossy(raw)));
    let head = std::str::from_utf8(&raw[..end]).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Response {
        status,
        body: raw[end + 4..].to_vec(),
    }
}

/// Reads one request from a stream: head and `content-length` body.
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
    /// Answer with this status and no verdict.
    Status(u16),
    /// A go signed by a key the receiver did not register.
    StrangerGo,
    /// A go for another call identifier.
    OtherCallGo,
    /// A go for another step.
    OtherStepGo,
    /// A go bound to another check body.
    OtherCheckGo,
    /// A go issued this many milliseconds before it is sent.
    OldGo(i64),
}

/// A check or outcome the stub received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    pub content_type: Option<String>,
    pub body: String,
    pub value: Value,
    pub at: Instant,
}

struct StubState {
    script: VecDeque<Answer>,
    default: Answer,
    /// Answers for one call identifier, given before the script and the
    /// default. Empty unless a test sets one with `set_for`.
    for_call: HashMap<String, Answer>,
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
            for_call: HashMap::new(),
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

    /// Answers every check of the call `call_id` with `answer`, before the
    /// script and the default, until set again.
    pub fn set_for(&self, call_id: &str, answer: Answer) {
        self.state
            .lock()
            .unwrap()
            .for_call
            .insert(call_id.to_string(), answer);
    }

    /// The checks of one call, in order.
    pub fn checks_of(&self, call_id: &str) -> Vec<Seen> {
        self.checks()
            .into_iter()
            .filter(|seen| jws_payload(seen.value["call"].as_str().unwrap())["id"] == call_id)
            .collect()
    }

    /// The outcomes sent with the call token `token`, in order.
    pub fn outcomes_for(&self, token: &str) -> Vec<Seen> {
        self.outcomes()
            .into_iter()
            .filter(|seen| seen.value["call"] == token)
            .collect()
    }

    /// Waits up to 10 s for an outcome sent with `token`, and returns its
    /// code, or None if none came.
    pub fn wait_outcome_for(&self, token: &str) -> Option<u64> {
        wait_until(Duration::from_secs(10), || {
            !self.outcomes_for(token).is_empty()
        });
        self.outcomes_for(token)
            .first()
            .map(|seen| seen.value["outcome"].as_u64().unwrap())
    }

    pub fn checks(&self) -> Vec<Seen> {
        self.state.lock().unwrap().checks.clone()
    }

    pub fn outcomes(&self) -> Vec<Seen> {
        self.state.lock().unwrap().outcomes.clone()
    }

    /// Waits for at least `count` outcomes and returns them all.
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
    let Some((request_line, headers, body)) = read_request(&mut stream) else {
        return;
    };
    let path = request_line.split(' ').nth(1).unwrap_or("").to_string();
    let content_type = headers
        .iter()
        .find(|(n, _)| n == "content-type")
        .map(|(_, v)| v.clone());
    let text = String::from_utf8(body).expect("UTF-8 body");
    let value: Value = serde_json::from_str(&text).expect("a JSON body");
    let seen = Seen {
        path,
        content_type,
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
    let call_id = jws_payload(value["call"].as_str().unwrap())["id"]
        .as_str()
        .unwrap()
        .to_string();
    let answer = {
        let mut state = state.lock().unwrap();
        state.checks.push(seen);
        match state.for_call.get(&call_id) {
            Some(answer) => *answer,
            None => {
                let default = state.default;
                state.script.pop_front().unwrap_or(default)
            }
        }
    };
    let step = value["step"].as_u64().unwrap();
    let key = TestKey::vector();
    let verdict =
        |verdict: u8, reason: Option<u8>, call_id: &str, step: u64, check: &str, age: i64| {
            let mut payload = json!({
                "type": "verdict", "v": "0.1", "call_id": call_id, "step": step, "verdict": verdict,
                "ext": {BINDING_EXT: {
                    "check_sha256": sha256_b64(check.as_bytes()),
                    "issued_at": rfc3339(now_ms() - age),
                }},
            });
            if let Some(reason) = reason {
                payload["reason"] = json!(reason);
            }
            payload
        };
    let go =
        |call: &str, step: u64, check: &str, age: i64| verdict(0, None, call, step, check, age);
    let jws = match answer {
        Answer::Go => key.sign(&go(&call_id, step, &text, 0)),
        Answer::Wait => key.sign(&verdict(1, None, &call_id, step, &text, 0)),
        Answer::Abort(reason) => key.sign(&verdict(2, Some(reason), &call_id, step, &text, 0)),
        Answer::Hang => {
            thread::sleep(Duration::from_secs(5));
            return;
        }
        Answer::Close => return,
        Answer::Status(status) => {
            respond(&mut stream, status, "");
            return;
        }
        Answer::StrangerGo => TestKey::stranger().sign(&go(&call_id, step, &text, 0)),
        Answer::OtherCallGo => key.sign(&go("c-someone-else", step, &text, 0)),
        Answer::OtherStepGo => key.sign(&go(&call_id, step + 1, &text, 0)),
        Answer::OtherCheckGo => key.sign(&go(&call_id, step, "{}", 0)),
        Answer::OldGo(age) => key.sign(&go(&call_id, step, &text, age)),
    };
    respond(&mut stream, 200, &jws);
}

// ---------------------------------------------------------------- receiver

pub const CREDENTIAL_ENV: &str = "KHR_TEST_CREDENTIAL";

// ---------------------------------------------------------------- ports

/// The system's ephemeral port range, the ports it hands out to a socket
/// that listens without naming one: read from
/// `/proc/sys/net/ipv4/ip_local_port_range` on Linux, and taken to be the
/// IANA dynamic range elsewhere, as the receiver does (D-222).
pub fn ephemeral_range() -> (u16, u16) {
    if cfg!(target_os = "linux") {
        let text = std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range").unwrap();
        let mut parts = text.split_whitespace().map(|n| n.parse::<u16>().unwrap());
        (parts.next().unwrap(), parts.next().unwrap())
    } else {
        (49152, 65535)
    }
}

/// The lowest port a test listens on: above the ports of common services.
const LOWEST_TEST_PORT: u16 = 10_000;

/// Ports handed out in this process, so that no two tests in it, running in
/// parallel, are given the same one.
static GIVEN_PORTS: Mutex<Option<HashSet<u16>>> = Mutex::new(None);

/// A loopback port below the ephemeral range that nothing listens on now.
/// The receiver refuses a port in the range, and port 0, whose port the
/// system takes from the range (D-222), so each receiver in a test is given
/// a port of its own. Tests run in parallel, in this process and in others
/// (other test binaries, other checkouts on the same machine), so a port is
/// drawn at random from 10000 up to the range, is never given twice in this
/// process, and is tried with a bind first. A port another process takes
/// between that bind and the receiver's is caught by `Running::start`,
/// which starts the receiver again on another.
pub fn free_port() -> u16 {
    let (low, _) = ephemeral_range();
    assert!(
        low > LOWEST_TEST_PORT,
        "the ephemeral range starts at {low}: no room below it for test ports"
    );
    let span = u64::from(low - LOWEST_TEST_PORT);
    for _ in 0..1000 {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        );
        let port = LOWEST_TEST_PORT + (hasher.finish() % span) as u16;
        let mut given = GIVEN_PORTS.lock().unwrap();
        let given = given.get_or_insert_with(HashSet::new);
        if given.contains(&port) {
            continue;
        }
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            given.insert(port);
            return port;
        }
    }
    panic!("no free port below {low}");
}

/// A port in the ephemeral range, odd, as the kernel hands out first to a
/// socket that listens without naming a port. Whether anything listens on
/// it does not matter: the receiver must refuse it before it listens.
pub fn port_in_range() -> u16 {
    let (low, high) = ephemeral_range();
    (low + (high - low) / 2) | 1
}

/// The arguments every receiver in a test needs, before any extra ones, on
/// a free loopback port below the ephemeral range.
pub fn base_args(decoy: &Path, check_address: &str, address_file: &Path) -> Vec<String> {
    base_args_on(
        &format!("127.0.0.1:{}", free_port()),
        decoy,
        check_address,
        address_file,
    )
}

/// As `base_args`, listening on `listen`.
pub fn base_args_on(
    listen: &str,
    decoy: &Path,
    check_address: &str,
    address_file: &Path,
) -> Vec<String> {
    [
        "--listen",
        listen,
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

/// A `kh-receiver` process this test started. Killed when dropped.
pub struct Running {
    child: Child,
    pub addr: SocketAddr,
    pub credential: String,
    address_file: PathBuf,
    /// The receiver's standard error, printed into the test's output when
    /// dropped (shown when the test fails).
    stderr_file: PathBuf,
}

impl Running {
    /// Starts the receiver on `decoy`, sending checks to `check_address`,
    /// with a fresh random credential and `extra` options.
    pub fn start(decoy: &Decoy, check_address: &str, extra: &[&str]) -> Running {
        Running::start_with_env(decoy, check_address, extra, &[])
    }

    /// As `start`, with more environment variables for the receiver.
    pub fn start_with_env(
        decoy: &Decoy,
        check_address: &str,
        extra: &[&str],
        env: &[(&str, &str)],
    ) -> Running {
        let credential = random_string();
        let address_file = std::env::temp_dir().join(unique_id("kh-receiver-addr"));
        let stderr_file = std::env::temp_dir().join(unique_id("kh-receiver-stderr"));
        // A port another process took after `free_port` tried it: start
        // again on another (see `free_port`).
        for _ in 0..5 {
            let mut args = base_args(&decoy.dir, check_address, &address_file);
            args.extend(extra.iter().map(|s| s.to_string()));
            let mut child = Command::new(env!("CARGO_BIN_EXE_kh-receiver"))
                .args(&args)
                .envs(env.iter().copied())
                .env(CREDENTIAL_ENV, &credential)
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&stderr_file).unwrap())
                .spawn()
                .unwrap();
            if let Some(addr) = wait_for_address(&mut child, &address_file) {
                return Running {
                    child,
                    addr,
                    credential,
                    address_file,
                    stderr_file,
                };
            }
            let said = std::fs::read_to_string(&stderr_file).unwrap_or_default();
            let port_taken = said.contains("cannot listen on 127.0.0.1:")
                && said.to_ascii_lowercase().contains("in use");
            if !port_taken {
                let _ = std::fs::remove_file(&stderr_file);
                panic!("kh-receiver exited at start: {said}");
            }
        }
        panic!("kh-receiver found its port taken five times");
    }

    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.credential)
    }

    /// Every address the receiver listens on, as its address file lists
    /// them: loopback first.
    pub fn addresses(&self) -> Vec<SocketAddr> {
        std::fs::read_to_string(&self.address_file)
            .unwrap()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }

    /// `POST <target>` with the credential and `token`.
    pub fn call(&self, token: &str, target: &str, body: &str) -> Response {
        let bearer = self.bearer();
        send(
            self.addr,
            "POST",
            target,
            &[("authorization", &bearer), ("KillHook-Call-Token", token)],
            body.as_bytes(),
        )
    }
}

/// Waits for the receiver's loopback address in its address file, or
/// returns None if it exits first.
fn wait_for_address(child: &mut Child, address_file: &Path) -> Option<SocketAddr> {
    let start = Instant::now();
    loop {
        // The loopback address is the first line; any others follow.
        if let Ok(text) = std::fs::read_to_string(address_file) {
            if let Some(Ok(addr)) = text.lines().next().map(str::parse) {
                return Some(addr);
            }
        }
        if let Ok(Some(_)) = child.try_wait() {
            return None;
        }
        assert!(start.elapsed() < Duration::from_secs(10), "no address file");
        thread::sleep(Duration::from_millis(10));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.address_file);
        if let Ok(said) = std::fs::read_to_string(&self.stderr_file) {
            eprint!("{said}");
        }
        let _ = std::fs::remove_file(&self.stderr_file);
    }
}

/// Runs the receiver with `args` and `credential` (None leaves the
/// variable unset) and returns how it exited, waiting at most 10 s.
pub fn run_to_exit(args: &[String], credential: Option<&str>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_kh-receiver"));
    command
        .args(args)
        .env_remove(CREDENTIAL_ENV)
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
            panic!("kh-receiver did not exit");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}

// ---------------------------------------------------------------- events

/// The receiver's event log, one JSON value per line (D-158).
pub fn events(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {line}")))
        .collect()
}

/// The events of one call, in order.
pub fn events_of(path: &Path, call_id: &str) -> Vec<Value> {
    events(path)
        .into_iter()
        .filter(|event| event["call_id"] == call_id)
        .collect()
}

/// The names of one call's events, in order.
pub fn event_names(path: &Path, call_id: &str) -> Vec<String> {
    events_of(path, call_id)
        .iter()
        .map(|event| event["event"].as_str().unwrap_or("").to_string())
        .collect()
}

/// Microseconds since the Unix epoch, by the same clock the receiver uses.
pub fn now_us() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros() as i64
}
