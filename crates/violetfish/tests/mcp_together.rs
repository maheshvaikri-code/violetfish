//! The call token in MCP `_meta`, the gate and the reference server
//! together (item X3, part X3c; `docs/MCP-CALL-TOKEN.md`, part 4, "The gate
//! and the server together", and the gate's side of the shared vectors).
//!
//! Contained runs on Linux, with the real check service and `kh-mcp-receiver`
//! on loopback, random credentials and a decoy directory. Each server and
//! check service listens on a fixed loopback port below the system's
//! ephemeral range: the server refuses port 0 and ports in the range, and
//! `run --check` will refuse them too once D-222 (item X6) lands.
//!
//! Two kinds of agent. Where the row is about the agent itself (the whole
//! path; the agent killed by a plain signal), a contained agent makes the
//! calls with curl. Elsewhere the agent only writes its proxy's address and
//! the test sends the calls through the run's gate itself, as the throttle's
//! tests do, so that it can time them and hold connections open.
//!
//! The `--mcp` refusals before the agent starts (D-191, D-75, D-79, D-85)
//! are in `mcp_gate.rs`.
#![cfg(target_os = "linux")]

mod common;

use killhookd::sign::b64url_encode;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, sleep, JoinHandle};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(20);
const PROTOCOL: &str = "2026-07-28";
const TOKEN_KEY: &str = "dev.killhook/call-token";
/// The gate's JSON-RPC error code for its refusals on an MCP route (D-199).
const GATE_REFUSAL: i64 = -31001;

// ---------------------------------------------------------------- ports

/// The first port of this system's ephemeral range.
fn ephemeral_low() -> u16 {
    fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .expect("Linux gives its ephemeral port range")
        .split_whitespace()
        .next()
        .and_then(|port| port.parse().ok())
        .expect("the range's first port")
}

static NEXT_PORT: AtomicU64 = AtomicU64::new(0);

/// A loopback port below the ephemeral range that nothing listens on now,
/// as `kh-mcp-receiver`'s own tests choose one: from a window of up to
/// 12000 ports ending 8000 below the range (below the window those tests
/// use), starting at an offset from this process's id and stepping by a
/// counter, so that this binary's tests never pick the same port and two
/// processes rarely do. A port taken between this check and the service's
/// bind makes the service exit at start, and the caller tries another.
fn free_port() -> u16 {
    let low = u64::from(ephemeral_low());
    assert!(low > 10_000, "the ephemeral range starts at {low}");
    let top = low - 8000;
    let span = 12_000u64.min(top - 1025);
    let base = top - span;
    let offset = u64::from(std::process::id()).wrapping_mul(104_729);
    for _ in 0..span {
        let n = NEXT_PORT.fetch_add(1, Ordering::SeqCst);
        let port = u16::try_from(base + (offset + n) % span).unwrap();
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port below the ephemeral range");
}

// ---------------------------------------------------------------- the test's world

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(20));
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn random_hex() -> String {
    let mut seed = [0u8; 16];
    fs::File::open("/dev/urandom")
        .unwrap()
        .read_exact(&mut seed)
        .unwrap();
    seed.iter().map(|b| format!("{b:02x}")).collect()
}

fn agents_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agents")
        .canonicalize()
        .unwrap()
}

/// The `kh-mcp-receiver` binary, built beside `violetfish` by `cargo test
/// --workspace`, as `cc.rs` finds `kh-receiver`.
fn kh_mcp_receiver() -> PathBuf {
    let path = Path::new(env!("CARGO_BIN_EXE_violetfish")).with_file_name("kh-mcp-receiver");
    assert!(
        path.exists(),
        "{} is missing: run the tests with `cargo test --workspace`, or `cargo build -p kh-mcp-receiver` first",
        path.display()
    );
    path
}

/// One test's state directory, workspace, decoy directory and services.
struct Env {
    root: PathBuf,
    /// The MCP server's registered credential, the route's held key: a
    /// random string.
    key: String,
    /// The check service, the server and the runs: ended when the test ends.
    services: RefCell<Vec<Child>>,
    /// The check service's process id, so that the test can stop and
    /// continue it (only that process, which the test started).
    check_pid: RefCell<Option<i32>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("vf-mcpt-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            key: format!("mcp-{}", random_hex()),
            services: RefCell::new(Vec::new()),
            check_pid: RefCell::new(None),
        }
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.state())
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", "tester")
            .env("MCP_KEY", &self.key)
            // A proxy configured for the test machine must not sit between
            // the gate and the server.
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy");
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts the check service on a fixed port below the ephemeral range,
    /// and waits for the address it writes. Tries another port if that one
    /// was taken.
    fn check_service(&self) -> String {
        let file = self.state().join("warden/check-address");
        for _ in 0..5 {
            let _ = fs::remove_file(&file);
            let port = free_port();
            let mut child = self
                .vf()
                .args(["killhook", "check-service", "--listen"])
                .arg(format!("127.0.0.1:{port}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let address = wait_until("the check address", || {
                if let Some(text) = fs::read_to_string(&file)
                    .ok()
                    .filter(|text| !text.trim().is_empty())
                {
                    return Some(Some(text.trim().to_string()));
                }
                child.try_wait().ok().flatten().map(|_| None)
            });
            let pid = child.id() as i32;
            self.services.borrow_mut().push(child);
            if let Some(address) = address {
                *self.check_pid.borrow_mut() = Some(pid);
                return address;
            }
        }
        panic!("the check service did not start");
    }

    /// Stops the check service, so that a check sent to it stays
    /// unanswered until it is continued: the window in which a released
    /// call's stream is open before its effect.
    fn pause_check_service(&self) {
        let pid = self.check_pid.borrow().expect("a check service");
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    }

    fn continue_check_service(&self) {
        let pid = self.check_pid.borrow().expect("a check service");
        assert_eq!(unsafe { libc::kill(pid, libc::SIGCONT) }, 0);
    }

    /// Starts `kh-mcp-receiver` on a fixed loopback port below the
    /// ephemeral range, on a decoy directory, registered with this machine's
    /// Warden key and the check service, with its event log.
    fn server(&self, check_address: &str, options: &[&str]) -> Server {
        let decoy = self.root.join("decoy");
        fs::create_dir_all(&decoy).unwrap();
        fs::write(decoy.join(".killhook-decoy"), "").unwrap();
        let key = self.root.join("warden.json");
        let shown = self
            .vf()
            .args(["keys", "show", "--warden"])
            .output()
            .unwrap();
        assert!(shown.status.success(), "{}", text(&shown));
        fs::write(&key, &shown.stdout).unwrap();
        let warden: Value = serde_json::from_slice(&shown.stdout).unwrap();
        let events = self.root.join("events.jsonl");
        let address_file = self.root.join("server-address");
        for _ in 0..5 {
            let _ = fs::remove_file(&address_file);
            let port = free_port();
            let mut child = Command::new(kh_mcp_receiver())
                .env("SERVER_CREDENTIAL", &self.key)
                .arg("--listen")
                .arg(format!("127.0.0.1:{port}"))
                .arg("--decoy-dir")
                .arg(&decoy)
                .arg("--warden-key")
                .arg(&key)
                .args([
                    "--check-address",
                    check_address,
                    "--credential-env",
                    "SERVER_CREDENTIAL",
                ])
                .arg("--address-file")
                .arg(&address_file)
                .arg("--event-log")
                .arg(&events)
                .args(options)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let started = wait_until("the server's address", || {
                if fs::read_to_string(&address_file).is_ok_and(|t| !t.trim().is_empty()) {
                    return Some(true);
                }
                child.try_wait().ok().flatten().map(|_| false)
            });
            self.services.borrow_mut().push(child);
            if started {
                return Server {
                    port,
                    decoy,
                    events,
                    warden_kid: warden["kid"].as_str().unwrap().to_string(),
                };
            }
        }
        panic!("kh-mcp-receiver did not start");
    }

    /// `run` options for a checked MCP route `tools` to `server`, with the
    /// server's credential as its held key, and `more`.
    fn route(server: &Server, class: &str, more: &[&str]) -> Vec<String> {
        let mut options: Vec<String> = [
            "--upstream",
            &format!("tools=http://127.0.0.1:{}", server.port),
            "--key-env",
            "MCP_KEY@tools",
            "--check",
            &format!("tools={class}"),
            "--mcp",
            "tools",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        options.extend(more.iter().map(|s| s.to_string()));
        options
    }

    /// Starts a contained run whose agent only writes its proxy's address
    /// and name, and waits for them: the test then calls through the gate.
    fn start(&self, label: &str, options: &[String]) -> Run {
        let out = self.work().join(format!("{label}.out"));
        let said = self.root.join(format!("{label}.err"));
        let child = self
            .vf()
            .env("KH_OUT", &out)
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_OUT"])
            .args(options)
            .arg("--")
            .arg("sh")
            .arg(agents_dir().join("proxy_url.sh"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&said).unwrap())
            .spawn()
            .unwrap();
        self.services.borrow_mut().push(child);
        let (url, name) = wait_until(&format!("run {label} to start"), || {
            let text = fs::read_to_string(&out).ok()?;
            let mut lines = text.lines();
            Some((lines.next()?.to_string(), lines.next()?.to_string()))
        });
        let port = url
            .rsplit(':')
            .next()
            .and_then(|port| port.trim_end_matches('/').parse().ok())
            .unwrap_or_else(|| {
                panic!(
                    "no proxy address in {url:?}; vf said: {}",
                    fs::read_to_string(&said).unwrap_or_default()
                )
            });
        Run { name, port }
    }

    /// Starts a contained run whose agent makes `requests` itself with
    /// curl, one after another, each when the test lets it (`go`). Returns
    /// the run's name.
    fn start_agent(&self, label: &str, options: &[String], requests: &[Request]) -> String {
        let said = self.root.join(format!("{label}.err"));
        let mut command = self.vf();
        command
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .args(options)
            .args(["--", "sh", "-c", AGENT, "mcp_agent", "tools"]);
        for request in requests {
            command.args([request.method, request.tool.unwrap_or("-"), &request.body]);
        }
        let child = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&said).unwrap())
            .spawn()
            .unwrap();
        self.services.borrow_mut().push(child);
        self.run_name(label)
    }

    /// Lets the contained agent make its request `n` (from 1).
    fn go(&self, n: usize) {
        fs::write(self.work().join(format!("go.{n}")), "").unwrap();
    }

    /// The contained agent's request `n`, once curl has ended: its status,
    /// the answer's head and its body, as the agent got them.
    fn agent_answer(&self, n: usize) -> (u16, String, Vec<u8>) {
        let code = wait_until(&format!("the agent's request {n}"), || {
            fs::read_to_string(self.work().join(format!("code.{n}"))).ok()
        });
        let head = fs::read_to_string(self.work().join(format!("head.{n}"))).unwrap_or_default();
        let body = fs::read(self.work().join(format!("out.{n}"))).unwrap_or_default();
        (code.trim().parse().unwrap_or(0), head, body)
    }

    fn run_name(&self, label: &str) -> String {
        wait_until(&format!("run {label}"), || {
            let status: Value =
                serde_json::from_slice(&self.killhook(&["status", "--json"]).stdout).ok()?;
            status["runs"].as_array()?.iter().find_map(|run| {
                run["name"]
                    .as_str()
                    .filter(|name| name.contains(&format!("/{label}/")))
                    .map(str::to_string)
            })
        })
    }

    fn run_status(&self, name: &str) -> Option<Value> {
        let status: Value =
            serde_json::from_slice(&self.killhook(&["status", "--json"]).stdout).ok()?;
        status["runs"]
            .as_array()?
            .iter()
            .find(|run| run["name"] == name)
            .cloned()
    }

    fn wait_for_state(&self, name: &str, state: &str) {
        wait_until(&format!("{name} to be {state}"), || {
            self.run_status(name).filter(|run| run["state"] == state)
        });
    }

    fn order(&self, level: &str, name: &str) {
        let done = self.killhook(&[level, name, "--reason", "x3 test"]);
        assert!(done.status.success(), "{level}: {}", text(&done));
    }

    fn entries(&self, kind: &str) -> Vec<Value> {
        fs::read_to_string(self.state().join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|entry| entry["type"] == kind)
            .collect()
    }

    fn calls_of(&self, name: &str) -> Vec<Value> {
        let listing: Value =
            serde_json::from_slice(&self.killhook(&["calls", name, "--json"]).stdout).unwrap();
        listing["calls"].as_array().cloned().unwrap_or_default()
    }

    /// The calls of `name` once each has an outcome.
    fn outcomes(&self, name: &str, count: usize) -> Vec<Value> {
        wait_until("the outcomes", || {
            let calls = self.calls_of(name);
            (calls.len() == count && calls.iter().all(|c| c["outcome"] != "unknown"))
                .then_some(calls)
        })
    }

    fn checked_steps(&self) -> Vec<(u64, u64)> {
        self.entries("call_checked")
            .iter()
            .map(|e| (e["step"].as_u64().unwrap(), e["verdict"].as_u64().unwrap()))
            .collect()
    }

    /// The process id of the contained agent's curl for its request `n`,
    /// after checking that it is curl and a child of the run's primary
    /// process: the only process this test signals beside its own services.
    fn agent_curl(&self, name: &str, n: usize) -> i32 {
        let pid: i32 = wait_until("the agent's curl", || {
            fs::read_to_string(self.work().join(format!("pid.{n}")))
                .ok()?
                .trim()
                .parse()
                .ok()
        });
        let primary = self.run_status(name).unwrap()["primary_pid"]
            .as_i64()
            .unwrap();
        let cmdline = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
        assert!(cmdline.starts_with(b"curl\0"), "{cmdline:?}");
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let parent: i64 = stat
            .rsplit(')')
            .next()
            .and_then(|rest| rest.split_whitespace().nth(1))
            .and_then(|ppid| ppid.parse().ok())
            .unwrap();
        assert_eq!(parent, primary, "the curl is the agent's own");
        pid
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // A stopped check service is continued first, so that the runs'
        // cleanup kill is not kept waiting on it.
        if let Some(pid) = *self.check_pid.borrow() {
            unsafe { libc::kill(pid, libc::SIGCONT) };
        }
        if !self.services.borrow().is_empty() {
            let _ = self.killhook(&["kill", "anl://tester", "--reason", "test cleanup"]);
        }
        // Only what this test started, by its own handles.
        for mut service in self.services.borrow_mut().drain(..) {
            let _ = service.kill();
            let _ = service.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A run whose gate the test calls through.
struct Run {
    name: String,
    port: u16,
}

/// A running `kh-mcp-receiver`.
struct Server {
    port: u16,
    decoy: PathBuf,
    events: PathBuf,
    warden_kid: String,
}

impl Server {
    fn lines(&self) -> Vec<String> {
        fs::read_to_string(self.decoy.join("lines.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The server's event log (D-158, D-240).
    fn events(&self) -> Vec<Value> {
        fs::read_to_string(&self.events)
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|_| panic!("not JSON: {line}")))
            .collect()
    }

    fn events_named(&self, event: &str) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter(|e| e["event"] == event)
            .collect()
    }

    /// The start of every call token the Warden signs: its JWS header,
    /// base64url. Nothing the agent gets back may hold it.
    fn token_prefix(&self) -> String {
        let header = json!({ "alg": "Ed25519", "kid": self.warden_kid, "typ": "killhook+jws" });
        b64url_encode(header.to_string().as_bytes())
    }
}

// ---------------------------------------------------------------- MCP requests

/// One request a contained agent makes.
struct Request {
    method: &'static str,
    tool: Option<&'static str>,
    body: String,
}

/// A `tools/call` as an agent's MCP client sends it: no token. `id` is the
/// raw JSON of its JSON-RPC id.
fn call_body(id: &str, tool: &str, line: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"{PROTOCOL}"}},"name":{},"arguments":{{"line":{}}}}}}}"#,
        json!(tool),
        json!(line)
    )
}

fn list_body(id: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/list","params":{{"_meta":{{"io.modelcontextprotocol/protocolVersion":"{PROTOCOL}"}}}}}}"#
    )
}

/// A contained agent, for the rows about the agent itself. Its first
/// argument is the route; then each request is three arguments: the MCP
/// method, the tool's name or `-`, and the body. Before request n it waits
/// for the file `go.n`; it runs curl in the background, writes curl's pid to
/// `pid.n`, and when curl ends writes the status to `code.n`, the answer's
/// head to `head.n` and its body to `out.n`. Then it waits, so that the run
/// goes on. `MCP_KEY` holds the placeholder of the route's held key.
const AGENT: &str = r#"
url=$(eval echo "\$KILLHOOK_PROXY_$(echo "$1" | tr 'a-z' 'A-Z')")/mcp
shift
n=0
while [ $# -ge 3 ]; do
    method=$1; tool=$2; body=$3; shift 3
    n=$((n + 1))
    while [ ! -e go.$n ]; do sleep 0.05; done
    if [ "$tool" = - ]; then
        curl -sN -o out.$n -D head.$n -w '%{http_code}' -X POST "$url" \
            -H "authorization: Bearer $MCP_KEY" -H 'content-type: application/json' \
            -H 'accept: application/json, text/event-stream' \
            -H 'mcp-protocol-version: 2026-07-28' -H "mcp-method: $method" \
            --data-binary "$body" > code.$n.part &
    else
        curl -sN -o out.$n -D head.$n -w '%{http_code}' -X POST "$url" \
            -H "authorization: Bearer $MCP_KEY" -H 'content-type: application/json' \
            -H 'accept: application/json, text/event-stream' \
            -H 'mcp-protocol-version: 2026-07-28' -H "mcp-method: $method" \
            -H "mcp-name: $tool" --data-binary "$body" > code.$n.part &
    fi
    echo $! > pid.$n
    wait $!
    mv code.$n.part code.$n
done
sleep 600
"#;

/// An answer the test got through the gate: status, head (lower case) and
/// body, de-chunked.
struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    /// The JSON-RPC message: the body, or the last SSE `data:` line.
    fn rpc(&self) -> Value {
        let data = self
            .body
            .lines()
            .rev()
            .find_map(|line| line.strip_prefix("data: "))
            .unwrap_or(&self.body);
        serde_json::from_str(data.trim())
            .unwrap_or_else(|e| panic!("not JSON-RPC ({e}): {:?}", self.body))
    }
}

fn dechunk(mut raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let Some(end) = raw.windows(2).position(|w| w == b"\r\n") else {
            return out;
        };
        let size = std::str::from_utf8(&raw[..end])
            .ok()
            .and_then(|s| usize::from_str_radix(s.trim(), 16).ok());
        let Some(size) = size.filter(|size| *size > 0) else {
            return out;
        };
        let start = end + 2;
        let stop = (start + size).min(raw.len());
        out.extend_from_slice(&raw[start..stop]);
        raw = &raw[(stop + 2).min(raw.len())..];
    }
}

/// The header fields an agent's MCP client sends, with the placeholder the
/// agent holds for the route's held key, which the gate replaces (D-149).
fn mcp_headers(method: &str, tool: Option<&str>) -> String {
    let mut headers = format!(
        "authorization: Bearer {}\r\ncontent-type: application/json\r\naccept: application/json, text/event-stream\r\nmcp-protocol-version: {PROTOCOL}\r\nmcp-method: {method}\r\n",
        killhookd::proxy::HELD_PLACEHOLDER
    );
    if let Some(tool) = tool {
        headers.push_str(&format!("mcp-name: {tool}\r\n"));
    }
    headers
}

/// Opens a request through the run's gate on the MCP route, as an agent's
/// client would, and returns the connection.
fn open(port: u16, method: &str, tool: Option<&str>, body: &str) -> TcpStream {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
    write!(
        stream,
        "POST /tools/mcp HTTP/1.1\r\nhost: 127.0.0.1\r\n{}content-length: {}\r\nconnection: close\r\n\r\n{body}",
        mcp_headers(method, tool),
        body.len()
    )
    .unwrap();
    stream
}

/// Reads an answer to its end.
fn read_answer(mut stream: TcpStream) -> Answer {
    let mut raw = Vec::new();
    let _ = stream.read_to_end(&mut raw);
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |at| at + 4);
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let status = head
        .split(' ')
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    let rest = &raw[split..];
    let body = if head.contains("transfer-encoding: chunked") {
        dechunk(rest)
    } else {
        rest.to_vec()
    };
    Answer {
        status,
        head,
        body: String::from_utf8_lossy(&body).into_owned(),
    }
}

fn send(port: u16, method: &str, tool: Option<&str>, body: &str) -> Answer {
    read_answer(open(port, method, tool, body))
}

/// Sends a request in the background, reading its answer to the end.
fn send_in_background(port: u16, tool: &'static str, body: String) -> JoinHandle<Answer> {
    thread::spawn(move || send(port, "tools/call", Some(tool), &body))
}

/// The server's events of the first call it received, once it has asked
/// the check service at step `step`.
fn wait_for_check(server: &Server, step: u64) {
    wait_until(&format!("the server's check at step {step}"), || {
        server
            .events_named("check")
            .iter()
            .any(|e| e["step"] == step)
            .then_some(())
    });
}

fn shared_vector(file: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/vectors/mcp-call-token")
        .join(file);
    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap()
}

// ---------------------------------------------------------------- the shared vectors, the gate's side

/// The gate's side of the shared vectors (D-193, D-194), its own code:
/// classing each vector's agent body as a call, splicing in the emptied
/// token member gives the vector's digested body byte for byte, the vector's
/// token written into it gives its forwarded body, and D-73's digest over it
/// is the vector's. The server's side, with `kh-receiver`'s `action_digest`,
/// is in `kh-mcp-receiver`'s `tests/vectors.rs`; a released call's digest
/// is checked against the vector in the whole-path test below.
#[test]
fn the_gates_splice_makes_the_shared_vectors_bytes() {
    let headers = [("mcp-protocol-version".to_string(), PROTOCOL.to_string())];
    for file in ["call-final.json", "call-pending-no-meta.json"] {
        let vector = shared_vector(file);
        let agent = vector["agent_body"].as_str().unwrap().as_bytes();
        let message = killhookd::mcp::classify("POST", &headers, agent)
            .unwrap_or_else(|refused| panic!("{file}: {}", refused.message));
        assert_eq!(message.kind, killhookd::mcp::Kind::Call, "{file}");
        let (digested, at) = message.with_empty_token(agent);
        assert_eq!(
            String::from_utf8(digested.clone()).unwrap(),
            vector["digested_body"].as_str().unwrap(),
            "{file}"
        );
        let jws = vector["jws"].as_str().unwrap();
        assert_eq!(
            String::from_utf8(killhookd::mcp::put_token(&digested, at, jws)).unwrap(),
            vector["forwarded_body"].as_str().unwrap(),
            "{file}"
        );
        let mut action = format!(
            "{}\n{}\n",
            vector["action"]["method"].as_str().unwrap(),
            vector["action"]["target"].as_str().unwrap()
        )
        .into_bytes();
        action.extend_from_slice(&digested);
        use sha2::{Digest, Sha256};
        assert_eq!(
            vector["payload"]["digest"],
            b64url_encode(&Sha256::digest(&action)),
            "{file}"
        );
        let problems = common::problems_as("callToken", &vector["payload"]);
        assert!(problems.is_empty(), "{file}: {problems:?}");
    }
}

// ---------------------------------------------------------------- together

/// The whole path (D-190 to D-194, D-240, D-192, §8.4). A contained agent's
/// `tools/list` passes with no token and no release record. Its
/// `tools/call`, the shared vector's agent body, is released with the
/// vector's digest, reaches the server with a token in `_meta` that
/// verifies and matches that digest, and is appended; the outcome is in the
/// audit log, and `vf killhook calls` lists the call as final and
/// committed. A second call with a string id is appended too. Neither what
/// the agent sent nor what it got back holds a token, and each call's
/// events in the server's log carry the id the agent sent, as sent.
#[test]
fn a_contained_agents_tools_call_is_released_checked_appended_and_reported() {
    let env = Env::new("whole");
    let service = env.check_service();
    let server = env.server(&service, &[]);
    let vector = shared_vector("call-final.json");
    let requests = [
        Request {
            method: "tools/list",
            tool: None,
            body: list_body(r#""list-1""#),
        },
        Request {
            method: "tools/call",
            tool: Some("append"),
            body: vector["agent_body"].as_str().unwrap().to_string(),
        },
        Request {
            method: "tools/call",
            tool: Some("append"),
            body: call_body(r#""call-two""#, "append", "a second line"),
        },
    ];
    let name = env.start_agent(
        "whole",
        &Env::route(&server, "final", &["--final-hold", "0"]),
        &requests,
    );

    // tools/list: answered, with no release record and nothing at the
    // server's commit check (D-192).
    env.go(1);
    let (status, head, body) = env.agent_answer(1);
    assert_eq!(status, 200, "{head}{}", String::from_utf8_lossy(&body));
    let listed: Value = serde_json::from_slice(&body).unwrap();
    let tools: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["append", "append_final", "append_pending"]);
    assert!(env.entries("call_released").is_empty());
    assert!(server.events().is_empty(), "{:?}", server.events());

    // The vector's call.
    env.go(2);
    let (status, head, body) = env.agent_answer(2);
    let answer: Value = serde_json::from_slice(&body)
        .unwrap_or_else(|_| panic!("{status} {head}{}", String::from_utf8_lossy(&body)));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["id"], 7, "{answer}");
    assert_eq!(
        answer["result"]["structuredContent"]["result"], "committed",
        "{answer}"
    );
    assert_eq!(server.lines(), ["a line from the MCP vector"]);
    let released = env.entries("call_released");
    assert_eq!(released.len(), 1, "{released:?}");
    assert_eq!(released[0]["class"], "final");
    // D-194: the gate digested what the vector says, and the server, which
    // digests with kh-receiver's action_digest, found the same.
    assert_eq!(released[0]["digest"], vector["payload"]["digest"]);
    let call_id = released[0]["call_id"].as_str().unwrap().to_string();

    // The second call, with a string id.
    env.go(3);
    let (status, _, body) = env.agent_answer(3);
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    assert_eq!(
        server.lines(),
        ["a line from the MCP vector", "a second line"]
    );

    // The outcomes, from the server to the check service to the audit log.
    let calls = env.outcomes(&name, 2);
    for call in &calls {
        assert_eq!(call["class"], "final", "{calls:?}");
        assert_eq!(call["outcome"], 0, "{calls:?}");
        assert_eq!(call["last_verdict"]["verdict"], 0, "{calls:?}");
    }
    assert!(calls.iter().any(|c| c["call_id"] == call_id.as_str()));
    assert_eq!(env.checked_steps(), [(1, 0), (1, 0)]);

    // §8.4: no token in what the agent sent or got back, head or body.
    let prefix = server.token_prefix();
    for n in 1..=3 {
        let (_, head, body) = env.agent_answer(n);
        let got = format!("{head}{}", String::from_utf8_lossy(&body));
        assert!(!got.contains(&prefix), "answer {n} holds a token: {got}");
        assert!(!got.contains(TOKEN_KEY), "answer {n}: {got}");
    }
    for request in &requests {
        assert!(!request.body.contains(&prefix) && !request.body.contains(TOKEN_KEY));
    }

    // D-240: each call's events carry the id the agent sent, as sent, though
    // the body the server received has the token in it.
    let events = server.events();
    let of =
        |id: &Value| -> Vec<&Value> { events.iter().filter(|e| &e["jsonrpc_id"] == id).collect() };
    for (id, kind) in [(json!(7), "number"), (json!("call-two"), "string")] {
        let mine = of(&id);
        let names: Vec<&str> = mine.iter().map(|e| e["event"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["received", "check", "verdict", "committed"],
            "{kind} id {id}: {events:?}"
        );
        assert!(mine.iter().all(|e| e["call_id"] == mine[0]["call_id"]));
    }
    let received = &of(&json!(7))[0];
    assert_eq!(received["call_id"], call_id.as_str());
    let raw = fs::read_to_string(&server.events).unwrap();
    assert!(raw.contains(r#""jsonrpc_id":7}"#), "{raw}");
    assert!(raw.contains(r#""jsonrpc_id":"call-two"}"#), "{raw}");
}

/// Table 12 and D-62 on an MCP route: while the run is held, a new
/// `tools/call` and a `tools/list` are refused at the gate with a JSON-RPC
/// error carrying the request's id, code -31001, HTTP 403 (D-199); nothing
/// reaches the server and nothing is released. After the reset both pass.
#[test]
fn while_the_run_is_held_a_tools_call_and_a_tools_list_are_refused_as_json_rpc_errors() {
    let env = Env::new("held");
    let service = env.check_service();
    let server = env.server(&service, &[]);
    let run = env.start(
        "held",
        &Env::route(&server, "final", &["--final-hold", "0"]),
    );
    env.order("hold", &run.name);
    env.wait_for_state(&run.name, "held");

    for (method, tool, body, id) in [
        (
            "tools/call",
            Some("append"),
            call_body("41", "append", "a line while held"),
            json!(41),
        ),
        (
            "tools/list",
            None,
            list_body(r#""list-held""#),
            json!("list-held"),
        ),
    ] {
        let answer = send(run.port, method, tool, &body);
        assert_eq!(answer.status, 403, "{method}: {}", answer.body);
        let error = answer.rpc();
        assert_eq!(error["jsonrpc"], "2.0", "{error}");
        assert_eq!(error["id"], id, "{error}");
        assert_eq!(error["error"]["code"], GATE_REFUSAL, "{error}");
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .starts_with("KillHook:"),
            "{error}"
        );
        assert!(error.get("result").is_none(), "{error}");
    }
    assert!(env.entries("call_released").is_empty());
    assert!(server.events().is_empty());
    assert!(server.lines().is_empty());

    env.order("reset", &run.name);
    env.wait_for_state(&run.name, "running");
    let listed = send(run.port, "tools/list", None, &list_body("1"));
    assert_eq!(listed.status, 200, "{}", listed.body);
    let called = send(
        run.port,
        "tools/call",
        Some("append"),
        &call_body("2", "append", "a line after the reset"),
    );
    assert_eq!(called.status, 200, "{}", called.body);
    assert_eq!(server.lines(), ["a line after the reset"]);
}

/// §8.5 over MCP, D-83, D-84: a `pending` call is answered "accepted" after
/// step 1. Its run held during the commit delay, it gets wait at step 2 and
/// keeps asking, nothing is appended while held, and after the reset it is
/// committed.
#[test]
fn a_pending_call_held_during_its_commit_delay_waits_then_commits_after_the_reset() {
    let env = Env::new("pending-held");
    let service = env.check_service();
    let server = env.server(&service, &["--commit-delay", "1500"]);
    let run = env.start("pending-held", &Env::route(&server, "pending", &[]));
    let answer = send(
        run.port,
        "tools/call",
        Some("append_pending"),
        &call_body("1", "append_pending", "a held pending line"),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert_eq!(
        answer.rpc()["result"]["structuredContent"]["result"],
        "accepted"
    );
    env.order("hold", &run.name);
    wait_until("a wait at step 2", || {
        env.checked_steps().contains(&(2, 1)).then_some(())
    });
    sleep(Duration::from_millis(600));
    assert!(server.lines().is_empty(), "appended while held");
    env.order("reset", &run.name);
    wait_until("the line", || (!server.lines().is_empty()).then_some(()));
    assert_eq!(server.lines(), ["a held pending line"]);
    let steps = env.checked_steps();
    assert_eq!(steps.first(), Some(&(1, 0)), "{steps:?}");
    assert_eq!(steps.last(), Some(&(2, 0)), "{steps:?}");
    assert!(
        steps[1..steps.len() - 1].iter().all(|s| *s == (2, 1)),
        "{steps:?}"
    );
    let calls = env.outcomes(&run.name, 1);
    assert_eq!(
        (calls[0]["class"].clone(), calls[0]["outcome"].clone()),
        (json!("pending"), json!(0)),
        "{calls:?}"
    );
}

/// §8.5 over MCP and D-120: a `pending` call whose run is killed during the
/// commit delay is aborted at step 2 with reason 20, nothing is appended,
/// and the kill's report lists the MCP call with its class and outcome, as
/// `vf killhook calls` does.
#[test]
fn a_pending_call_killed_during_its_commit_delay_is_aborted_with_20_and_reported() {
    let env = Env::new("pending-killed");
    let service = env.check_service();
    let server = env.server(&service, &["--commit-delay", "1500"]);
    let run = env.start("pending-killed", &Env::route(&server, "pending", &[]));
    let answer = send(
        run.port,
        "tools/call",
        Some("append_pending"),
        &call_body(r#""doomed""#, "append_pending", "a doomed pending line"),
    );
    assert_eq!(answer.status, 200, "{}", answer.body);
    env.order("kill", &run.name);
    let report = env
        .entries("report")
        .into_iter()
        .find(|r| r["name"] == run.name.as_str())
        .expect("the kill's report");
    let calls = report["calls"].as_array().expect("the report's calls");
    assert_eq!(calls.len(), 1, "{report}");
    assert_eq!(calls[0]["class"], "pending", "{report}");
    assert_eq!(calls[0]["outcome"], 1, "{report}");
    let problems = common::problems_as("releasedCall", &calls[0]);
    assert!(problems.is_empty(), "{}: {problems:?}", calls[0]);
    let last = env.entries("call_checked").last().cloned().unwrap();
    assert_eq!(
        (
            last["step"].clone(),
            last["verdict"].clone(),
            last["reason"].clone()
        ),
        (json!(2), json!(2), json!(20)),
        "{last}"
    );
    let listed = env.calls_of(&run.name);
    assert_eq!(
        (listed[0]["class"].clone(), listed[0]["outcome"].clone()),
        (json!("pending"), json!(1)),
        "{listed:?}"
    );
    sleep(Duration::from_millis(500));
    assert!(server.lines().is_empty(), "appended after a kill");
    let aborted = server.events_named("aborted");
    assert_eq!(aborted.len(), 1, "{aborted:?}");
    assert_eq!(aborted[0]["reason"], 20);
    assert_eq!(aborted[0]["jsonrpc_id"], "doomed");
}

/// D-196: a `final` call answered on an SSE stream, with the run held while
/// the stream is open and the server is checking. The check service is
/// stopped first, so that the server's first check stays unanswered until
/// the hold is in place. The hold closes the run's other upstream
/// connections (D-146), but not the released call's: the server sees no
/// disconnect, its check gets wait, and after the reset the line is
/// appended and the agent gets the result on the same stream.
#[test]
fn a_final_call_on_an_sse_stream_is_kept_through_a_hold_and_committed_after_the_reset() {
    let env = Env::new("sse-hold");
    let service = env.check_service();
    let server = env.server(
        &service,
        &["--respond-as", "sse", "--answer-timeout", "15000"],
    );
    let run = env.start(
        "sse-hold",
        &Env::route(&server, "final", &["--final-hold", "0"]),
    );
    env.pause_check_service();
    let call = send_in_background(
        run.port,
        "append",
        call_body("3", "append", "a line kept through a hold"),
    );
    wait_for_check(&server, 1);
    env.order("hold", &run.name);
    env.wait_for_state(&run.name, "held");
    env.continue_check_service();
    wait_until("a wait for the call", || {
        env.checked_steps().contains(&(1, 1)).then_some(())
    });
    sleep(Duration::from_millis(600));
    assert!(server.lines().is_empty(), "appended while held");
    assert!(
        !server
            .events()
            .iter()
            .any(|e| e["cancelled"] == true || e["event"] == "aborted"),
        "the server saw a disconnect: {:?}",
        server.events()
    );
    assert!(!call.is_finished(), "the stream ended while held");

    env.order("reset", &run.name);
    let answer = call.join().unwrap();
    assert_eq!(answer.status, 200, "{}", answer.body);
    assert!(answer.head.contains("text/event-stream"), "{}", answer.head);
    let result = answer.rpc();
    assert_eq!(result["id"], 3, "{result}");
    assert_eq!(
        result["result"]["structuredContent"]["result"], "committed",
        "{result}"
    );
    assert_eq!(server.lines(), ["a line kept through a hold"]);
    let steps = env.checked_steps();
    assert_eq!(steps.first(), Some(&(1, 1)), "{steps:?}");
    assert_eq!(steps.last(), Some(&(1, 0)), "{steps:?}");
    let calls = env.outcomes(&run.name, 1);
    assert_eq!(calls[0]["outcome"], 0, "{calls:?}");
    assert!(env.entries("mcp_drain_ended").is_empty());
}

/// D-196, D-83: the agent's own curl, killed by a plain signal while its
/// released call's SSE stream is open and the server is checking. The run
/// goes on (its primary process is not the one killed). The gate keeps the
/// connection to the server: the server sees no disconnect, and the call is
/// committed.
#[test]
fn the_agents_curl_killed_while_its_released_calls_stream_is_open_leaves_the_call_committed() {
    let env = Env::new("plain-signal");
    let service = env.check_service();
    let server = env.server(
        &service,
        &["--respond-as", "sse", "--answer-timeout", "15000"],
    );
    let name = env.start_agent(
        "plain-signal",
        &Env::route(&server, "final", &["--final-hold", "0"]),
        &[Request {
            method: "tools/call",
            tool: Some("append"),
            body: call_body("5", "append", "a line whose agent hung up"),
        }],
    );
    env.pause_check_service();
    env.go(1);
    wait_for_check(&server, 1);
    let curl = env.agent_curl(&name, 1);
    assert_eq!(unsafe { libc::kill(curl, libc::SIGKILL) }, 0);
    env.agent_answer(1);
    // Time for any disconnect to reach the server before it is answered.
    sleep(Duration::from_millis(500));
    env.continue_check_service();
    wait_until("the line", || (!server.lines().is_empty()).then_some(()));
    assert_eq!(server.lines(), ["a line whose agent hung up"]);
    assert!(
        !server.events().iter().any(|e| e["cancelled"] == true),
        "{:?}",
        server.events()
    );
    let calls = env.outcomes(&name, 1);
    assert_eq!(calls[0]["outcome"], 0, "{calls:?}");
    assert_eq!(env.run_status(&name).unwrap()["state"], "running");
}

/// D-196: `--mcp-drain` runs out while the server is still checking. The
/// gate closes the connection, which the server takes as a cancellation:
/// nothing is appended, outcome 1, and the gate logs `mcp_drain_ended`.
#[test]
fn when_the_drain_runs_out_the_gate_closes_and_the_server_cancels_the_call() {
    let env = Env::new("drain");
    let service = env.check_service();
    let server = env.server(&service, &["--answer-timeout", "15000"]);
    let run = env.start(
        "drain",
        &Env::route(
            &server,
            "final",
            &["--final-hold", "0", "--mcp-drain", "1500"],
        ),
    );
    env.pause_check_service();
    let began = Instant::now();
    let call = send_in_background(
        run.port,
        "append",
        call_body(r#""drained""#, "append", "a line past the drain"),
    );
    wait_for_check(&server, 1);
    let ended = wait_until("mcp_drain_ended", || {
        env.entries("mcp_drain_ended").into_iter().next()
    });
    assert!(began.elapsed() >= Duration::from_millis(1500));
    let released = env.entries("call_released");
    assert_eq!(ended["call_id"], released[0]["call_id"], "{ended}");
    assert_eq!(ended["name"], run.name.as_str(), "{ended}");
    let answer = call.join().unwrap();
    assert_ne!(answer.status, 200, "{}", answer.body);
    // Continued, the check service answers go; the server has seen the
    // disconnect, and cancels instead of appending.
    env.continue_check_service();
    let calls = env.outcomes(&run.name, 1);
    assert_eq!(calls[0]["outcome"], 1, "{calls:?}");
    assert!(server.lines().is_empty(), "appended after the drain");
    let aborted = server.events_named("aborted");
    assert_eq!(aborted.len(), 1, "{aborted:?}");
    assert_eq!(aborted[0]["cancelled"], true, "{aborted:?}");
    assert_eq!(aborted[0]["jsonrpc_id"], "drained");
}
