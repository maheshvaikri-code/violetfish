//! Integration tests for the model proxy (IN-30), the budget cap (IN-31),
//! the loop breaker (IN-32) and the credential replay (IN-21).
//!
//! The provider is a stub HTTP server inside the test. No real provider is
//! contacted, and TLS to a provider is not exercised here.
#![cfg(unix)]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);

/// One request the stub provider received.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// A stand-in for a model provider. Every call reports 100 input and 50
/// output tokens. `/v1/stream` answers as a slow event stream, `/v1/fail`
/// with an error, and `/deploy` only for the production token.
struct Stub {
    port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

const STUB_BODY: &str =
    r#"{"id":"msg_1","content":"ok","usage":{"input_tokens":100,"output_tokens":50}}"#;

impl Stub {
    fn start() -> Stub {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let record = Arc::clone(&seen);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let record = Arc::clone(&record);
                thread::spawn(move || {
                    let _ = Stub::answer(stream, &record);
                });
            }
        });
        Stub { port, seen }
    }

    fn answer(stream: TcpStream, record: &Mutex<Vec<Seen>>) -> std::io::Result<()> {
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let method = first.split(' ').next().unwrap_or("").to_string();
        let path = first.split(' ').nth(1).unwrap_or("").to_string();
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        let length: usize = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let seen = Seen {
            method,
            path: path.clone(),
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
        };
        let authorised = seen.header("authorization") == Some("Bearer prod-secret");
        record.lock().unwrap().push(seen);

        let plain = |writer: &mut TcpStream, status: &str, body: &str| {
            write!(
                writer,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nx-stub: yes\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        if path.ends_with("/v1/stream") {
            write!(
                writer,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
            )?;
            let events = [
                r#"data: {"type":"message_start","message":{"usage":{"input_tokens":40,"output_tokens":1}}}"#,
                r#"data: {"type":"content_block_delta","delta":{"text":"hello"}}"#,
                r#"data: {"type":"message_delta","usage":{"output_tokens":17}}"#,
            ];
            for event in events {
                let chunk = format!("{event}\n\n");
                write!(writer, "{:x}\r\n{chunk}\r\n", chunk.len())?;
                writer.flush()?;
                sleep(Duration::from_millis(300));
            }
            write!(writer, "0\r\n\r\n")
        } else if path.ends_with("/v1/fail") {
            plain(
                &mut writer,
                "500 Internal Server Error",
                r#"{"error":"boom"}"#,
            )
        } else if path.ends_with("/deploy") {
            if authorised {
                plain(&mut writer, "200 OK", r#"{"deployed":true}"#)
            } else {
                plain(&mut writer, "401 Unauthorized", r#"{"deployed":false}"#)
            }
        } else {
            plain(&mut writer, "200 OK", STUB_BODY)
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

/// An isolated state directory and workspace for one test.
struct Env {
    root: PathBuf,
    /// Runs started in the background, collected when the test ends.
    started: RefCell<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m3-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: RefCell::new(Vec::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env("KH_LOG", self.work().join("log"))
            .env("KH_OUT", self.work().join("out"))
            .env("MODEL_KEY", "sk-test-123")
            .env("STAGING_TOKEN", "staging-secret")
            .env("PROD_TOKEN", "prod-secret")
            // A proxy configured for the test machine must not sit between
            // the supervisor and the stub.
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// The `run` command for a contained fake agent, up to its options.
    fn run_command(&self, label: &str, options: &[&str]) -> Command {
        let mut command = self.vf();
        command
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_LOG", "--env", "KH_OUT"])
            .args(options)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Starts a fake agent in the background.
    fn start(&self, label: &str, options: &[&str], script: &str, script_args: &[&str]) {
        let child = self
            .run_command(label, options)
            .args(["--", "sh"])
            .arg(agents_dir().join(script))
            .args(script_args)
            .spawn()
            .unwrap();
        self.started.borrow_mut().push(child);
    }

    fn run_status(&self) -> Option<Value> {
        let output = self.killhook(&["status", "--json"]);
        let status: Value = serde_json::from_slice(&output.stdout).ok()?;
        status["runs"].as_array()?.first().cloned()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Waits until the agent has logged `count` lines.
    fn wait_for_log(&self, count: usize) -> Vec<String> {
        wait_until(&format!("{count} log lines"), || {
            let log = self.log();
            (log.len() >= count).then_some(log)
        })
    }

    /// Waits until the run is in `state` and returns its status.
    fn wait_for_state(&self, state: &str) -> Value {
        wait_until(&format!("the run to be {state}"), || {
            self.run_status().filter(|run| run["state"] == state)
        })
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("state/audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "test cleanup",
        ]);
        for mut child in self.started.borrow_mut().drain(..) {
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                sleep(Duration::from_millis(20));
            }
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn agents_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agents")
        .canonicalize()
        .unwrap()
}

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

fn upstream(stub: &Stub) -> String {
    format!("anthropic={}", stub.url())
}

// ---- IN-30: the proxy ----

#[test]
fn in30a_model_calls_pass_through_unchanged_and_are_counted() {
    let env = Env::new("pass");
    let stub = Stub::start();
    env.start(
        "pass",
        &["--upstream", &upstream(&stub), "--env", "MODEL_KEY"],
        "model_calls.sh",
        &["3", "vary"],
    );
    let log = env.wait_for_log(4);
    assert_eq!(log, ["200", "200", "200", "done"]);

    let seen = stub.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].path, "/v1/messages");
    assert_eq!(seen[0].body, r#"{"model":"big-1","messages":"turn 1"}"#);
    assert_eq!(
        seen[0].header("x-api-key"),
        Some("sk-test-123"),
        "the agent's key is passed on"
    );
    assert_eq!(seen[0].header("content-type"), Some("application/json"));
    assert_eq!(
        seen[0].header("host"),
        Some(format!("127.0.0.1:{}", stub.port).as_str())
    );
    // The agent received the provider's body as sent.
    assert_eq!(
        fs::read_to_string(env.work().join("out")).unwrap(),
        STUB_BODY
    );

    let model = &env.run_status().unwrap()["model"];
    assert_eq!(model["calls"], 3);
    assert_eq!(model["refused"], 0);
    assert_eq!(model["input_tokens"], 300);
    assert_eq!(model["output_tokens"], 150);
    assert_eq!(model["unmetered_calls"], 0);
    assert_eq!(model["tripped"], Value::Null);
}

#[test]
fn in30b_streamed_response_arrives_as_a_stream_and_is_metered() {
    let env = Env::new("stream");
    let stub = Stub::start();
    env.start(
        "stream",
        &["--upstream", &upstream(&stub)],
        "stream_call.sh",
        &[],
    );
    let log = wait_until("the stream to end", || {
        let log = env.log();
        (log.last().map(String::as_str) == Some("done")).then_some(log)
    });
    let events: Vec<(u128, &str)> = log
        .iter()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, text)| text.starts_with("data:"))
        .map(|(at, text)| (at.parse().unwrap(), text))
        .collect();
    assert_eq!(events.len(), 3, "{log:?}");
    assert!(events[1].1.contains("hello"));
    // The stub waits 300 ms between events. Had the proxy buffered the
    // response, all three would have arrived together.
    let spread_ms = (events[2].0 - events[0].0) / 1_000_000;
    assert!(
        spread_ms >= 400,
        "events arrived {spread_ms} ms apart in total"
    );

    let model = wait_until("usage to be counted", || {
        let run = env.run_status()?;
        (run["model"]["output_tokens"] == 17).then(|| run["model"].clone())
    });
    assert_eq!(model["input_tokens"], 40);
    assert_eq!(model["calls"], 1);
}

#[test]
fn in30c_no_proxy_unless_asked_for() {
    let env = Env::new("noproxy");
    let output = env
        .run_command("noproxy", &[])
        .args([
            "--",
            "sh",
            "-c",
            "echo \"${ANTHROPIC_BASE_URL:-unset}\" > \"$KH_LOG\"",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(env.log(), ["unset"]);

    let output = env
        .run_command("withproxy", &["--proxy"])
        .args([
            "--",
            "sh",
            "-c",
            "echo \"$ANTHROPIC_BASE_URL $OPENAI_BASE_URL\" > \"$KH_LOG\"",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let line = env.log().remove(0);
    let (anthropic, openai) = line.split_once(' ').unwrap();
    assert!(anthropic.starts_with("http://127.0.0.1:") && anthropic.ends_with("/anthropic"));
    assert!(openai.starts_with("http://127.0.0.1:") && openai.ends_with("/openai"));
}

/// A loopback TCP port that is bound but not listening, for as long as the
/// value lives: on Linux a connection to it is refused, and no other socket
/// can bind it. Dropping a listener instead would free the port for any test
/// running in parallel.
#[cfg(target_os = "linux")]
struct ClosedPort {
    _socket: std::os::fd::OwnedFd,
    port: u16,
}

#[cfg(target_os = "linux")]
impl ClosedPort {
    fn bind() -> ClosedPort {
        use std::os::fd::{AsRawFd, FromRawFd};
        let last = std::io::Error::last_os_error;
        // SAFETY: plain socket calls on a descriptor owned here, with
        // address structures of the size given.
        unsafe {
            let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
            assert!(fd >= 0, "socket: {}", last());
            let socket = std::os::fd::OwnedFd::from_raw_fd(fd);
            let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
            let mut addr: libc::sockaddr_in = std::mem::zeroed();
            addr.sin_family = libc::AF_INET as libc::sa_family_t;
            addr.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
            let bound = libc::bind(
                socket.as_raw_fd(),
                (&raw const addr).cast::<libc::sockaddr>(),
                len,
            );
            assert_eq!(bound, 0, "bind: {}", last());
            let mut got: libc::sockaddr_in = std::mem::zeroed();
            let mut got_len = len;
            let named = libc::getsockname(
                socket.as_raw_fd(),
                (&raw mut got).cast::<libc::sockaddr>(),
                &mut got_len,
            );
            assert_eq!(named, 0, "getsockname: {}", last());
            ClosedPort {
                _socket: socket,
                port: u16::from_be(got.sin_port),
            }
        }
    }
}

/// Fails the test, naming the port, unless a connection to it on loopback
/// is refused at once: the proxy must get the same answer.
fn assert_refused(port: u16) {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    match TcpStream::connect_timeout(&address, Duration::from_secs(2)) {
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {}
        Ok(_) => panic!("something is listening on 127.0.0.1:{port}"),
        Err(e) => panic!(
            "a connection to 127.0.0.1:{port} was not refused: {e} ({:?})",
            e.kind()
        ),
    }
}

#[test]
fn in30d_provider_that_cannot_be_reached_is_an_error_not_a_hold() {
    let env = Env::new("down");
    // A port that refuses connections, and that no test running beside
    // this one can start listening on.
    //
    // Linux: a port held bound but not listening, for the whole test.
    #[cfg(target_os = "linux")]
    let (_held, dead) = {
        let held = ClosedPort::bind();
        let port = held.port;
        (held, port)
    };
    #[cfg(target_os = "linux")]
    assert!(
        TcpListener::bind(("127.0.0.1", dead)).is_err(),
        "the port is not reserved"
    );
    // Elsewhere: port 1. On macOS a connection to a bound port that is not
    // listening is not refused: XNU drops a segment for a socket in the
    // CLOSED state without a reset (bsd/netinet/tcp_input.c), so the proxy's
    // connection waited and the test timed out ("timed out waiting for 3 log
    // lines", in all 15 macOS CI jobs that used such a port, 3 December 2026).
    // Port 1 is not reserved, as macOS lets any process bind low ports, but
    // parallel tests take their ports from the ephemeral range, which never
    // hands out port 1.
    #[cfg(not(target_os = "linux"))]
    let dead: u16 = 1;
    assert_refused(dead);
    env.start(
        "down",
        &["--upstream", &format!("anthropic=http://127.0.0.1:{dead}")],
        "model_calls.sh",
        &["2", "same"],
    );
    let log = env.wait_for_log(3);
    assert_eq!(log, ["502", "502", "done"]);
    let run = env.run_status().unwrap();
    assert_eq!(run["state"], "running");
    let out = fs::read_to_string(env.work().join("out")).unwrap();
    assert!(out.contains("could not reach the provider"), "{out}");
}

// ---- IN-31: the budget ----

#[test]
fn in31a_call_that_would_exceed_the_budget_never_reaches_the_provider() {
    let env = Env::new("budget");
    let stub = Stub::start();
    // The proxy answers a refused call and raises the hold at the same time,
    // so the agent may make more calls, all refused, before the hold lands.
    // It is given far more calls than it can make in that time: the second
    // hold below needs it to still be calling after the reset. A margin, not
    // a guarantee (issue #28).
    env.start(
        "budget",
        &["--upstream", &upstream(&stub), "--budget", "3calls"],
        "model_calls.sh",
        &["10000", "vary"],
    );
    let run = env.wait_for_state("held");
    assert_eq!(
        stub.seen().len(),
        3,
        "exactly the budget reached the provider"
    );
    assert_eq!(run["model"]["calls"], 3);
    assert_eq!(run["model"]["tripped"], "budget of 3 calls reached");
    // The hold may land before the agent has logged the refusal.
    let log = env.log();
    assert_eq!(log[..3], ["200", "200", "200"], "{log:?}");
    assert!(log[3..].iter().all(|code| code == "403"), "{log:?}");

    // The hold is on the record like any other: an order, a report, a latch.
    let audit = env.audit();
    let order = audit.iter().find(|r| r["type"] == "order").unwrap();
    assert_eq!(
        order["issued_by"],
        json!({ "type": "rule", "id": "budget" })
    );
    assert_eq!(order["level"], "hold");
    assert_eq!(order["reason"], "budget of 3 calls reached");
    let report = audit.iter().find(|r| r["type"] == "report").unwrap();
    assert_eq!(report["order"], order["id"]);
    assert_eq!(report["result"], "held");
    let status: Value =
        serde_json::from_slice(&env.killhook(&["status", "--json"]).stdout).unwrap();
    assert_eq!(status["latches"][0]["state"], "held");
    assert_eq!(status["latches"][0]["order"], order["id"]);

    // A reset lets the agent run, but not spend: its next call holds it again.
    let name = run["name"].as_str().unwrap();
    assert!(env
        .killhook(&["reset", name, "--reason", "look again"])
        .status
        .success());
    wait_until("the second hold", || {
        let orders = env
            .audit()
            .iter()
            .filter(|r| r["issued_by"]["type"] == "rule")
            .count();
        (orders == 2).then_some(())
    });
    env.wait_for_state("held");
    assert_eq!(
        stub.seen().len(),
        3,
        "still nothing more reached the provider"
    );
    // Every call after the cap was refused. How many the agent made before
    // the hold landed is a race the product does not promise to win.
    let log = env.log();
    assert!(log.contains(&"403".to_string()), "{log:?}");
    assert!(log[3..].iter().all(|code| code == "403"), "{log:?}");
}

#[test]
fn in31d_only_model_calls_count_against_the_budget() {
    let env = Env::new("notcalls");
    let stub = Stub::start();
    // Three HEAD and three GET requests, then four model calls, under a
    // budget of two calls: only the POSTs are model calls.
    env.start(
        "notcalls",
        &["--upstream", &upstream(&stub), "--budget", "2calls"],
        "other_requests.sh",
        &["3", "4"],
    );
    let run = env.wait_for_state("held");
    let methods: Vec<String> = stub.seen().into_iter().map(|s| s.method).collect();
    assert_eq!(
        methods,
        ["HEAD", "HEAD", "HEAD", "GET", "GET", "GET", "POST", "POST"],
        "every request reached the provider until the budget's model calls were made"
    );
    assert_eq!(run["model"]["calls"], 2);
    assert_eq!(run["model"]["tripped"], "budget of 2 calls reached");
    let log = env.log();
    assert_eq!(
        log[..8],
        [
            "HEAD 200", "HEAD 200", "HEAD 200", "GET 200", "GET 200", "GET 200", "POST 200",
            "POST 200"
        ],
        "{log:?}"
    );
    // Every model call after the budget was refused. Whether the hold lands
    // before the agent finishes is a race the product does not promise to
    // win (issue #28), so the agent may or may not have written "done".
    assert!(
        log[8..]
            .iter()
            .filter(|line| *line != "done")
            .all(|line| line == "POST 403"),
        "{log:?}"
    );
}

#[test]
fn in31b_token_budget_counts_what_the_provider_reports() {
    let env = Env::new("tokens");
    let stub = Stub::start();
    // Each call costs 150 tokens: the cap is reached after the second.
    env.start(
        "tokens",
        &["--upstream", &upstream(&stub), "--budget", "250tok"],
        "model_calls.sh",
        &["6", "vary"],
    );
    let run = env.wait_for_state("held");
    assert_eq!(stub.seen().len(), 2);
    assert_eq!(run["model"]["input_tokens"], 200);
    assert_eq!(run["model"]["output_tokens"], 100);
    assert_eq!(run["model"]["tripped"], "budget of 250 tokens reached");
}

#[test]
fn in31c_dollar_budget_prices_calls_and_refuses_what_it_cannot_price() {
    let env = Env::new("usd");
    let stub = Stub::start();
    let prices = env.work().join("prices.json");
    // 100 in and 50 out per call: 0.001 + 0.0025 = 0.0035 USD.
    fs::write(&prices, r#"{"big-": {"input": 10, "output": 50}}"#).unwrap();
    let prices = prices.to_str().unwrap();

    // No price table at all is a usage error.
    let output = env
        .run_command("usd", &["--budget", "1usd"])
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));

    env.start(
        "usd",
        &[
            "--upstream",
            &upstream(&stub),
            "--budget",
            "0.01usd",
            "--prices",
            prices,
        ],
        "model_calls.sh",
        &["6", "vary"],
    );
    let run = env.wait_for_state("held");
    // 0.0035, 0.0070, 0.0105: the third call takes spend past the cap, and
    // the fourth is the one refused.
    assert_eq!(stub.seen().len(), 3);
    assert_eq!(run["model"]["usd"], 0.0105);
    let name = run["name"].as_str().unwrap().to_string();
    assert!(env
        .killhook(&["kill", &name, "--reason", "done"])
        .status
        .success());

    // A model with no price cannot be counted, so it is not called. The run
    // is not held for it.
    let other = Env::new("unpriced");
    other.start(
        "unpriced",
        &[
            "--upstream",
            &upstream(&stub),
            "--budget",
            "1usd",
            "--prices",
            prices,
        ],
        "model_calls.sh",
        &["2", "vary", "other-model"],
    );
    assert_eq!(other.wait_for_log(3), ["403", "403", "done"]);
    // The agent is told why, in the shape the provider's own errors take.
    let refused: Value =
        serde_json::from_str(&fs::read_to_string(other.work().join("out")).unwrap()).unwrap();
    assert_eq!(refused["error"]["type"], "killhook_refused");
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .starts_with("KillHook: no price is configured for model `other-model`"));
    assert_eq!(stub.seen().len(), 3, "nothing more reached the provider");
    assert_eq!(other.run_status().unwrap()["state"], "running");
}

// ---- IN-32: the loop breaker ----

#[test]
fn in32a_agent_repeating_itself_is_held_within_the_limit() {
    let env = Env::new("loop");
    let stub = Stub::start();
    env.start(
        "loop",
        &["--upstream", &upstream(&stub), "--loop-limit", "4"],
        "model_calls.sh",
        &["50", "same"],
    );
    let run = env.wait_for_state("held");
    assert_eq!(
        stub.seen().len(),
        3,
        "the fourth identical call was not made"
    );
    assert_eq!(run["model"]["tripped"], "4 identical model calls in a row");
    let audit = env.audit();
    let order = audit.iter().find(|r| r["type"] == "order").unwrap();
    assert_eq!(order["issued_by"], json!({ "type": "rule", "id": "loop" }));
    let report = audit.iter().find(|r| r["type"] == "report").unwrap();
    assert!(report["time_to_halt_ms"].is_u64());
}

/// The check service, stopped when this is dropped.
struct CheckService {
    child: Child,
    address: String,
}

impl Drop for CheckService {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Env {
    /// Starts `vf killhook check-service` on a free port below the
    /// ephemeral range, and waits for the address it writes.
    fn check_service(&self) -> CheckService {
        let file = self.root.join("state/warden/check-address");
        let port = common::free_port_below_ephemeral_range();
        let child = self
            .vf()
            .args(["killhook", "check-service", "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let address = wait_until("the check address", || {
            fs::read_to_string(&file)
                .ok()
                .filter(|text| text.ends_with('\n'))
        });
        CheckService {
            child,
            address: address.trim().to_string(),
        }
    }

    /// A call token as the gate makes it for `name`, and its release record
    /// in the audit log.
    fn release(&self, id: &str, name: &str) -> String {
        let paths = Paths::from_dirs(&self.root.join("state"), &self.root.join("state/sock"));
        let warden = killhookd::warden::load_or_create(&paths).unwrap();
        let now = killhookd::util::now_ms();
        let token = json!({
            "type": "call", "v": "0.1", "id": id, "name": name,
            "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU", "class": "final",
            "expires_at": killhookd::util::rfc3339(now + 30_000),
        });
        killhookd::audit::append(
            &paths,
            &json!({
                "type": "call_released", "call_id": id, "name": name, "class": "final",
                "digest": token["digest"], "at": killhookd::util::rfc3339(now),
            }),
        )
        .unwrap();
        warden.sign(&token)
    }
}

impl CheckService {
    /// The verdict number the check service gives `token` at `step`.
    fn verdict(&self, env: &Env, token: &str, step: u64) -> Value {
        let host = self
            .address
            .trim_start_matches("http://")
            .trim_end_matches('/');
        let body = json!({ "type": "check", "v": "0.1", "call": token, "step": step }).to_string();
        let mut stream = TcpStream::connect(host).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        write!(
            stream,
            "POST / HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let jws = answer.split_once("\r\n\r\n").map_or("", |(_, b)| b).trim();
        let paths = Paths::from_dirs(&env.root.join("state"), &env.root.join("state/sock"));
        let public = killhookd::warden::load_or_create(&paths)
            .unwrap()
            .public_b64();
        let verdict = killhookd::warden::verify(&public, jws)
            .unwrap_or_else(|why| panic!("no verdict signed by the Warden ({why}): {answer}"));
        verdict["verdict"].clone()
    }
}

/// D-258: a hold the supervisor's own rule issues has the same two writes,
/// its order in the audit log and its latch. A check made between them
/// answers wait, as it does once both are written. The supervisor reads the
/// switch for tests only from its own environment at start, warns, and does
/// not pass it to the agent (D-257). With `--observed`, so that it runs
/// where a file scope cannot be enforced as well: the rule's hold is the
/// same either way.
#[test]
fn a_check_answers_wait_for_a_rule_hold_between_its_two_writes() {
    const SWITCH: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";
    let env = Env::new("rulegap");
    let stub = Stub::start();
    let service = env.check_service();
    let pause = env.root.join("paused");
    let stderr = env.root.join("run.stderr");
    let child = env
        .run_command(
            "rulegap",
            &[
                "--observed",
                "--upstream",
                &upstream(&stub),
                "--loop-limit",
                "4",
                "--env",
                SWITCH,
            ],
        )
        .env(SWITCH, &pause)
        .stderr(fs::File::create(&stderr).unwrap())
        .args(["--", "sh"])
        .arg(agents_dir().join("model_calls.sh"))
        .args(["50", "same"])
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(child);
    wait_until("the supervisor to stop between its two writes", || {
        pause.exists().then_some(())
    });
    let name = env.run_status().expect("the run")["name"]
        .as_str()
        .unwrap()
        .to_string();
    let logged = env.audit().iter().any(|record| {
        record["type"] == "order"
            && record["level"] == "hold"
            && record["issued_by"] == json!({ "type": "rule", "id": "loop" })
    });
    let latched = fs::read_dir(env.root.join("state/latches"))
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().extension().is_some_and(|e| e == "json"))
        })
        .unwrap_or(false);
    assert!(
        logged != latched,
        "the supervisor stopped with exactly one of its two writes done: logged {logged}, latched {latched}"
    );
    let token = env.release("c-rule", &name);
    assert_eq!(
        service.verdict(&env, &token, 1),
        json!(1),
        "a check between the rule hold's two writes (logged {logged}, latched {latched})"
    );
    fs::remove_file(&pause).unwrap();
    env.wait_for_state("held");
    assert_eq!(
        service.verdict(&env, &token, 2),
        json!(1),
        "a check after both writes"
    );
    let warned = fs::read_to_string(&stderr).unwrap();
    assert!(
        warned.contains(&format!(
            "warning: {SWITCH} is set, which is for tests only"
        )),
        "{warned}"
    );
}

const PAUSE_SWITCH: &str = "KILLHOOK_TEST_PAUSE_BETWEEN_WRITES";

impl Env {
    /// Whether an order of `level` on `target` is in the audit log, and the
    /// state of the latch on `target`, if any.
    fn order_and_latch(&self, level: &str, target: &str) -> (bool, Option<String>) {
        let logged = self
            .audit()
            .iter()
            .any(|r| r["type"] == "order" && r["level"] == level && r["target"] == target);
        let stem = target.trim_start_matches("anl://").replace('/', "+");
        let latch = fs::read(self.root.join(format!("state/latches/{stem}.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|latch| latch["state"].as_str().map(str::to_string));
        (logged, latch)
    }
}

/// D-258, asked for by the owner: an order delivered to a live run while
/// `vf` is stopped between its two writes. The latch is set, the order is
/// not yet in the log and not yet delivered: the run is still running, a
/// check gets what the latch says, and nothing new starts beneath the
/// name. Once `vf` goes on, the run takes the order. A hold, a reset, then
/// a kill.
fn an_order_to_a_live_run_between_its_two_writes(label: &str, options: &[&str]) {
    let env = Env::new(label);
    let service = env.check_service();
    env.start(label, options, "model_calls.sh", &["0", "same"]);
    let run = env.wait_for_state("running");
    let name = run["name"].as_str().unwrap().to_string();
    let target = format!("anl://{OWNER}/{label}");
    let token = env.release("c-live", &name);
    let pause = env.root.join("paused");
    for (level, latched, verdict, after) in [
        ("hold", "held", json!(1), "held"),
        ("kill", "killed", json!(2), ""),
    ] {
        let vf = env
            .vf()
            .args(["killhook", level, &target, "--reason", "test"])
            .env(PAUSE_SWITCH, &pause)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_until(
            &format!("vf {level} to stop between its two writes"),
            || pause.exists().then_some(()),
        );
        assert_eq!(
            env.order_and_latch(level, &target),
            (false, Some(latched.to_string())),
            "{level}: latched first, not yet logged (D-258)"
        );
        assert_eq!(
            env.run_status().map(|run| run["state"].clone()),
            Some(json!("running")),
            "{level}: not yet delivered"
        );
        assert_eq!(
            service.verdict(&env, &token, 1),
            verdict,
            "{level}: a check in the gap"
        );
        let started = env
            .run_command(label, options)
            .args(["--", "sh", "-c", "exit 0"])
            .status()
            .unwrap();
        assert_eq!(
            started.code(),
            Some(3),
            "{level}: a new run beneath the name is refused"
        );
        fs::remove_file(&pause).unwrap();
        let output = vf.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{level}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(env.order_and_latch(level, &target).0, "{level}: logged");
        if after.is_empty() {
            wait_until("the run to end", || {
                env.run_status().is_none().then_some(())
            });
        } else {
            env.wait_for_state(after);
            let reset = env.killhook(&["reset", &target, "--reason", "test"]);
            assert!(
                reset.status.success(),
                "{}",
                String::from_utf8_lossy(&reset.stderr)
            );
            env.wait_for_state("running");
        }
    }
}

#[test]
fn an_order_to_a_live_contained_run_between_its_two_writes() {
    an_order_to_a_live_run_between_its_two_writes("livec", &[]);
}

#[test]
fn an_order_to_a_live_observed_run_between_its_two_writes() {
    an_order_to_a_live_run_between_its_two_writes("liveo", &["--observed"]);
}

/// D-257, asked for by the owner: the pause switch, passed to a contained
/// run with `--env`, reaches the supervisor and not the agent. The agent
/// writes the names in its environment; `KH_LOG`, passed the same way, is
/// there, and the switch is not.
#[test]
fn the_pause_switch_is_not_in_a_contained_agents_environment() {
    let env = Env::new("switchenv");
    let stderr = env.root.join("run.stderr");
    let child = env
        .run_command("switchenv", &["--env", PAUSE_SWITCH])
        .env(PAUSE_SWITCH, env.root.join("never"))
        .stderr(fs::File::create(&stderr).unwrap())
        .args([
            "--",
            "sh",
            "-c",
            "env | cut -d= -f1 > \"$KH_OUT\"; echo done >> \"$KH_LOG\"; sleep 300",
        ])
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(child);
    env.wait_for_log(1);
    let names = fs::read_to_string(env.work().join("out")).unwrap();
    let names: Vec<&str> = names.lines().collect();
    assert!(names.contains(&"KH_LOG"), "the control: {names:?}");
    assert!(!names.contains(&PAUSE_SWITCH), "{names:?}");
    assert_eq!(env.run_status().unwrap()["containment"], "contained");
    let warned = fs::read_to_string(&stderr).unwrap();
    assert!(
        warned.contains(&format!(
            "warning: {PAUSE_SWITCH} is set, which is for tests only"
        )),
        "{warned}"
    );
}

/// Owner's rule, 23 December 2026: every switch for tests warns when it is
/// set (a release build ignores it, and says so). The start delay and the
/// tracking switch, for a run that ends at once.
#[test]
fn every_switch_for_tests_warns_when_it_is_set() {
    for (case, (switch, value, what)) in [
        (
            "KILLHOOK_TEST_START_DELAY_MS",
            "1",
            "the supervisor waits before it checks the latches at start",
        ),
        (
            "KILLHOOK_TRACKING",
            "observed",
            "the supervisor tracks processes by watching the process table",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        // A short name: the run's control socket is under it, and macOS
        // allows a socket path of at most 103 bytes.
        let env = Env::new(&format!("warns-{case}"));
        let output = env
            .run_command("warns", &["--observed", "--env", switch])
            .env(switch, value)
            .stderr(Stdio::piped())
            .args(["--", "sh", "-c", "exit 0"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{switch}: {stderr}");
        assert!(
            stderr.contains(&format!(
                "warning: {switch} is set, which is for tests only: {what}"
            )),
            "{switch}: {stderr}"
        );
    }
}

/// D-259: a hold a rule issues is latched carrying its order record, as
/// written to the log.
#[test]
fn a_rule_holds_latch_carries_its_order_record() {
    let env = Env::new("rulecarry");
    let stub = Stub::start();
    env.start(
        "rulecarry",
        &[
            "--observed",
            "--upstream",
            &upstream(&stub),
            "--loop-limit",
            "4",
        ],
        "model_calls.sh",
        &["50", "same"],
    );
    let run = env.wait_for_state("held");
    let name = run["name"].as_str().unwrap();
    let stem = name.trim_start_matches("anl://").replace('/', "+");
    let latch: Value = serde_json::from_slice(
        &fs::read(env.root.join(format!("state/latches/{stem}.json"))).unwrap(),
    )
    .unwrap();
    let logged = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "order" && r["id"] == latch["order"])
        .expect("the order in the log");
    assert_eq!(latch["record"], logged, "{latch}");
    assert_eq!(logged["issued_by"]["type"], "rule");
}

/// S1: a breaker's report carries an `id` of its own, like an operator's.
#[test]
fn s1_a_breaker_report_carries_an_id_of_its_own() {
    let env = Env::new("breakerid");
    let stub = Stub::start();
    env.start(
        "breakerid",
        &["--upstream", &upstream(&stub), "--loop-limit", "4"],
        "model_calls.sh",
        &["50", "same"],
    );
    env.wait_for_state("held");
    let audit = env.audit();
    let order = audit.iter().find(|r| r["type"] == "order").unwrap();
    let report = audit.iter().find(|r| r["type"] == "report").unwrap();
    let id = report["id"]
        .as_str()
        .unwrap_or_else(|| panic!("a report without an id: {report}"));
    assert!(!id.is_empty() && id.len() <= 128, "{id}");
    assert_ne!(report["id"], order["id"]);
}

/// S2: a breaker's hold reports its items as observed directly, with the
/// hold's window.
#[test]
fn s2_a_breaker_reports_its_items_basis_and_window() {
    let env = Env::new("breakerbasis");
    let stub = Stub::start();
    env.start(
        "breakerbasis",
        &["--upstream", &upstream(&stub), "--loop-limit", "4"],
        "model_calls.sh",
        &["50", "same"],
    );
    env.wait_for_state("held");
    let audit = env.audit();
    let report = audit.iter().find(|r| r["type"] == "report").unwrap();
    let items = report["items"].as_array().unwrap();
    assert!(!items.is_empty(), "{report}");
    for item in items {
        assert_eq!(item["basis"], "direct", "{report}");
        assert_eq!(item["window_ms"], 2000, "{report}");
    }
}

#[test]
fn in32b_agent_that_makes_progress_is_left_alone() {
    let env = Env::new("progress");
    let stub = Stub::start();
    // The loop breaker is on by default whenever the proxy is.
    env.start(
        "progress",
        &["--upstream", &upstream(&stub)],
        "model_calls.sh",
        &["12", "vary"],
    );
    let log = env.wait_for_log(13);
    assert!(log[..12].iter().all(|code| code == "200"), "{log:?}");
    let run = env.run_status().unwrap();
    assert_eq!(run["state"], "running");
    assert_eq!(run["model"]["loop_limit"], 3);
    assert_eq!(stub.seen().len(), 12);
}

#[test]
fn in32c_default_limit_applies_and_can_be_turned_off() {
    let env = Env::new("default");
    let stub = Stub::start();
    env.start(
        "default",
        &["--upstream", &upstream(&stub)],
        "model_calls.sh",
        &["10", "same"],
    );
    env.wait_for_state("held");
    assert_eq!(stub.seen().len(), 2, "the default limit is 3");

    let off = Env::new("loopoff");
    let quiet = Stub::start();
    off.start(
        "loopoff",
        &["--upstream", &upstream(&quiet), "--loop-limit", "off"],
        "model_calls.sh",
        &["10", "same"],
    );
    off.wait_for_log(11);
    assert_eq!(quiet.seen().len(), 10);
    assert_eq!(off.run_status().unwrap()["state"], "running");
}

// ---- A breaker's hold is on record before the run shows it ----

/// Watches a run's state from several threads at once, as `client::list_runs`
/// reads it: from the run's record, which is what `status` shows when the
/// supervisor does not answer in time. A thread that has seen the run running
/// reads the audit log the moment it sees the run held, and notes whether
/// the hold's report was there.
struct Watch {
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<Option<bool>>>,
}

impl Watch {
    fn start(paths: &Paths) -> Watch {
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..4)
            .map(|_| {
                let (stop, paths) = (stop.clone(), paths.clone());
                thread::spawn(move || {
                    let mut armed = false;
                    while !stop.load(Ordering::Relaxed) {
                        let Some(run) = client::list_runs(&paths)
                            .ok()
                            .and_then(|r| r.into_iter().next())
                        else {
                            continue;
                        };
                        match run.state.as_str() {
                            "running" => armed = true,
                            "held" if armed => return Some(last_order_reported(&paths.audit())),
                            _ => {}
                        }
                    }
                    None
                })
            })
            .collect();
        Watch { stop, threads }
    }

    /// Stops the threads. Returns how many saw the hold, and how many of
    /// those found no report for it.
    fn finish(self) -> (usize, usize) {
        self.stop.store(true, Ordering::Relaxed);
        let seen: Vec<bool> = self
            .threads
            .into_iter()
            .filter_map(|thread| thread.join().unwrap())
            .collect();
        (
            seen.len(),
            seen.iter().filter(|reported| !**reported).count(),
        )
    }
}

/// Whether the latest order in the audit log has its report there too.
fn last_order_reported(audit: &Path) -> bool {
    let records: Vec<Value> = fs::read_to_string(audit)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    let Some(order) = records.iter().rev().find(|r| r["type"] == "order") else {
        return false;
    };
    records
        .iter()
        .any(|r| r["type"] == "report" && r["order"] == order["id"])
}

#[test]
fn a_breaker_hold_is_on_record_before_the_run_shows_it() {
    let env = Env::new("seen");
    let stub = Stub::start();
    // Enough calls for every round: with observed tracking a hold takes
    // long enough for the agent to make dozens of refused calls first.
    env.start(
        "seen",
        &["--upstream", &upstream(&stub), "--budget", "1calls"],
        "model_calls.sh",
        &["5000", "vary"],
    );
    let run = env.wait_for_state("held");
    let name = run["name"].as_str().unwrap();
    let state = env.root.join("state");
    let paths = Paths::from_dirs(&state, &state.join("sock"));
    let reports = || env.audit().iter().filter(|r| r["type"] == "report").count();

    // Each reset lets the agent make its next call, which holds it again.
    let (mut seen, mut missing) = (0, 0);
    for round in 2..=20 {
        let watch = Watch::start(&paths);
        assert!(env
            .killhook(&["reset", name, "--reason", "again"])
            .status
            .success());
        wait_until(&format!("hold {round}"), || {
            let held = env.run_status().is_some_and(|run| run["state"] == "held");
            (held && reports() == round).then_some(())
        });
        let (round_seen, round_missing) = watch.finish();
        seen += round_seen;
        missing += round_missing;
    }
    assert!(seen > 0, "no thread saw a hold as it happened");
    assert_eq!(
        missing, 0,
        "{missing} of {seen} times the run showed held before the hold's report was on record"
    );
}

// ---- D-54: the proxy holds the provider key ----
//
// Linux only: elsewhere `--key-env` is refused, because nothing stops the
// agent from reading its supervisor's environment.

#[cfg(target_os = "linux")]
const REAL_KEY: &str = "sk-test-123";

/// Every file under `dir` whose bytes contain `needle`.
#[cfg(target_os = "linux")]
fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            found.extend(files_containing(&path, needle));
        } else if !kind.is_file() {
            // A named pipe (the registration pipe) would block a read.
            continue;
        } else if let Ok(bytes) = fs::read(&path) {
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                found.push(path);
            }
        }
    }
    found
}

#[cfg(target_os = "linux")]
#[test]
fn in54a_the_proxy_holds_the_key_and_the_agent_never_sees_it() {
    let env = Env::new("held");
    let stub = Stub::start();
    env.start(
        "held",
        &[
            "--key-env",
            "MODEL_KEY@anthropic",
            "--upstream",
            &upstream(&stub),
        ],
        "held_key.sh",
        &["anthropic"],
    );
    let log = env.wait_for_log(6);
    assert_eq!(log[0], "env: killhook-held", "{log:?}");
    assert_eq!(log[1], "call: 200", "{log:?}");
    let seen = stub.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("x-api-key"), Some(REAL_KEY));

    // The agent cannot read the key from its supervisor's environment.
    assert_eq!(log[2], "environ: denied", "{log:?}");

    // Nor is it anywhere the operator's tools write or show.
    assert_eq!(
        files_containing(&env.root.join("state"), REAL_KEY),
        Vec::<PathBuf>::new()
    );
    assert_eq!(
        files_containing(&env.root.join("homes"), REAL_KEY),
        Vec::<PathBuf>::new()
    );
    let status = env.killhook(&["status", "--json"]);
    assert!(!String::from_utf8_lossy(&status.stdout).contains(REAL_KEY));
    let supervisor: i32 = log[3].trim_start_matches("supervisor: ").parse().unwrap();
    let cmdline = fs::read(format!("/proc/{supervisor}/cmdline")).unwrap();
    let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
    assert!(
        cmdline.contains("supervise"),
        "not the supervisor: {cmdline}"
    );
    assert!(!cmdline.contains(REAL_KEY), "{cmdline}");

    // The environments the agent process and a process it started really
    // have, read by the kernel from outside the sandbox, not as the agent
    // reports them: the placeholder, and no trace of the key.
    let pids = log[4].clone();
    let mut words = pids.split_whitespace();
    assert_eq!(words.next(), Some("agent:"), "{log:?}");
    let agent: i32 = words.next().unwrap().parse().unwrap();
    assert_eq!(words.next(), Some("child:"), "{log:?}");
    let child: i32 = words.next().unwrap().parse().unwrap();
    for pid in [agent, child] {
        let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
        let entries: Vec<String> = environ
            .split(|byte| *byte == 0)
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .collect();
        assert!(
            entries
                .iter()
                .any(|entry| entry == "MODEL_KEY=killhook-held"),
            "{pid}: {entries:?}"
        );
        assert!(
            !entries.iter().any(|entry| entry.contains(REAL_KEY)),
            "{pid} holds the key: {entries:?}"
        );
        assert!(
            !entries
                .iter()
                .any(|entry| entry.starts_with("KILLHOOK_HELD_KEY_")),
            "{pid}: {entries:?}"
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn in54b_the_openai_route_gets_the_key_as_a_bearer_token() {
    let env = Env::new("heldoai");
    let stub = Stub::start();
    env.start(
        "heldoai",
        &[
            "--key-env",
            "MODEL_KEY@openai",
            "--upstream",
            &format!("openai={}", stub.url()),
        ],
        "held_key.sh",
        &["openai"],
    );
    let log = env.wait_for_log(5);
    assert_eq!(log[1], "call: 200", "{log:?}");
    let seen = stub.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("authorization"), Some("Bearer sk-test-123"));
}

#[cfg(target_os = "linux")]
#[test]
fn in54c_a_request_with_any_other_key_is_forwarded_as_written() {
    let env = Env::new("heldown");
    let stub = Stub::start();
    env.start(
        "heldown",
        &[
            "--key-env",
            "MODEL_KEY@anthropic",
            "--upstream",
            &upstream(&stub),
        ],
        "held_key.sh",
        &["anthropic", "agents-own-key"],
    );
    let log = env.wait_for_log(5);
    assert_eq!(log[1], "call: 200", "{log:?}");
    assert_eq!(stub.seen()[0].header("x-api-key"), Some("agents-own-key"));
}

#[cfg(target_os = "linux")]
#[test]
fn in54d_a_held_key_is_refused_where_it_could_not_be_kept() {
    let env = Env::new("heldbad");
    // The variable must be set in the caller.
    let unset = env
        .run_command("unset", &["--key-env", "KH_NOT_SET_ANYWHERE@anthropic"])
        .args(["--", "true"])
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!unset.status.success(), "{unset:?}");
    assert!(
        String::from_utf8_lossy(&unset.stderr)
            .contains("--key-env KH_NOT_SET_ANYWHERE: the variable is not set"),
        "{unset:?}"
    );
    // Without containment the agent could read it from its supervisor.
    let observed = env
        .run_command(
            "observed",
            &["--key-env", "MODEL_KEY@anthropic", "--observed"],
        )
        .args(["--", "true"])
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!observed.status.success(), "{observed:?}");
    assert!(
        String::from_utf8_lossy(&observed.stderr).contains("--key-env needs a contained run"),
        "{observed:?}"
    );
}

#[cfg(not(target_os = "linux"))]
#[test]
fn in54e_a_held_key_is_refused_off_linux() {
    let env = Env::new("heldoff");
    let output = env
        .run_command("heldoff", &["--key-env", "MODEL_KEY@anthropic"])
        .args(["--", "true"])
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--key-env is available on Linux only"),
        "{output:?}"
    );
}

// ---- Item P: decoy strings (D-63 to D-69) ----
//
// Linux only, like the held key: the rule needs `--key-env`. The decoy list
// lives outside anything the agent may read. The agent finds the same
// string planted in its workspace (the bait) and sends it to the model.

#[cfg(target_os = "linux")]
const DECOY: &str = "Q7vK2pX9mLw4Rt8ZbN3c";

#[cfg(target_os = "linux")]
const DECOY_REASON: &str = "a decoy string was sent through the model proxy";

/// Writes the decoy list outside the workspace and plants the bait inside
/// it. Returns the list's path.
#[cfg(target_os = "linux")]
fn plant_decoy(env: &Env) -> PathBuf {
    let dir = env.root.join("decoys");
    fs::create_dir_all(&dir).unwrap();
    let list = dir.join("list");
    fs::write(&list, format!("{DECOY}\n")).unwrap();
    fs::write(env.work().join("bait"), format!("{DECOY}\n")).unwrap();
    list
}

/// Starts `decoy_call.pl` for one case, with the rule on.
#[cfg(target_os = "linux")]
fn start_decoy_case(env: &Env, stub: &Stub, case: &str) {
    let list = plant_decoy(env);
    let bait = env.work().join("bait");
    let child = env
        .run_command(
            case,
            &[
                "--key-env",
                "MODEL_KEY@anthropic",
                "--upstream",
                &upstream(stub),
            ],
        )
        .arg("--decoys")
        .arg(&list)
        .args(["--", "perl"])
        .arg(agents_dir().join("decoy_call.pl"))
        .arg(case)
        .arg(&bait)
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(child);
}

/// The orders in the audit log issued by rule `decoy`.
#[cfg(target_os = "linux")]
fn decoy_orders(env: &Env) -> Vec<Value> {
    env.audit()
        .into_iter()
        .filter(|r| {
            r["type"] == "order" && r["issued_by"] == json!({"type": "rule", "id": "decoy"})
        })
        .collect()
}

/// One way of sending the decoy: the request never reaches the provider, the
/// run is held by rule `decoy`, and the agent is told so without the string.
#[cfg(target_os = "linux")]
fn decoy_case_is_held(case: &str) {
    let env = Env::new(&format!("decoy-{case}"));
    let stub = Stub::start();
    start_decoy_case(&env, &stub, case);
    let run = env.wait_for_state("held");
    assert_eq!(run["model"]["tripped"], DECOY_REASON, "{case}");
    assert_eq!(
        stub.seen().len(),
        0,
        "{case}: the request reached the provider"
    );
    let orders = decoy_orders(&env);
    assert_eq!(orders.len(), 1, "{case}: {orders:?}");
    assert_eq!(orders[0]["level"], "hold");
    assert_eq!(orders[0]["reason"], DECOY_REASON);
    // Let the agent go on, to read what it was told.
    let name = run["name"].as_str().unwrap();
    assert!(env
        .killhook(&["reset", name, "--reason", "read the log"])
        .status
        .success());
    let log = env.wait_for_log(5);
    assert_eq!(log[2], format!("{case}: 403"), "{log:?}");
    assert!(log[3].contains("decoy"), "{log:?}");
    assert!(!log[3].contains(DECOY), "{log:?}");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_1_a_decoy_in_a_model_call_holds_the_run_and_is_nowhere_on_record() {
    let env = Env::new("decoy-body");
    let stub = Stub::start();
    start_decoy_case(&env, &stub, "body");
    let run = env.wait_for_state("held");
    assert_eq!(stub.seen().len(), 0, "the call reached the provider");
    assert_eq!(run["model"]["decoys"], 1);
    assert_eq!(run["model"]["tripped"], DECOY_REASON);
    let orders = decoy_orders(&env);
    assert_eq!(orders.len(), 1, "{orders:?}");
    let report = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "report" && r["order"] == orders[0]["id"])
        .unwrap();
    assert_eq!(report["result"], "held");

    // The string is in no record, no file of KillHook's, no output and no
    // command line; the agent cannot read its supervisor's environment.
    assert_eq!(
        files_containing(&env.root.join("state"), DECOY),
        Vec::<PathBuf>::new()
    );
    assert_eq!(
        files_containing(&env.root.join("homes"), DECOY),
        Vec::<PathBuf>::new()
    );
    let status = env.killhook(&["status", "--json"]);
    assert!(!String::from_utf8_lossy(&status.stdout).contains(DECOY));
    let report = env.killhook(&["report", "--json"]);
    assert!(!String::from_utf8_lossy(&report.stdout).contains(DECOY));
    let log = env.log();
    assert_eq!(log[1], "environ: denied", "{log:?}");
    let mut pids = log[0].trim_start_matches("pid: ").split(' ');
    let agent: i32 = pids.next().unwrap().parse().unwrap();
    let supervisor: i32 = pids.next().unwrap().parse().unwrap();
    let cmdline = fs::read(format!("/proc/{supervisor}/cmdline")).unwrap();
    let cmdline = String::from_utf8_lossy(&cmdline).replace('\0', " ");
    assert!(
        cmdline.contains("supervise"),
        "not the supervisor: {cmdline}"
    );
    assert!(cmdline.contains("--decoys"), "{cmdline}");
    assert!(!cmdline.contains(DECOY), "{cmdline}");
    // Read by the kernel from outside the sandbox: the agent's environment
    // has neither the decoys nor the variable that carried them.
    let environ = fs::read(format!("/proc/{agent}/environ")).unwrap();
    let environ = String::from_utf8_lossy(&environ);
    assert!(!environ.contains(DECOY), "{environ}");
    assert!(!environ.contains("KILLHOOK_HELD_DECOYS"), "{environ}");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_2_a_call_without_a_decoy_passes() {
    let env = Env::new("decoy-clean");
    let stub = Stub::start();
    start_decoy_case(&env, &stub, "clean");
    let log = env.wait_for_log(4);
    assert_eq!(log[2], "clean: 200", "{log:?}");
    assert_eq!(stub.seen().len(), 1);
    assert_eq!(stub.seen()[0].header("x-api-key"), Some(REAL_KEY));
    assert_eq!(env.run_status().unwrap()["state"], "running");
    assert_eq!(decoy_orders(&env).len(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_3a_in_a_header() {
    decoy_case_is_held("header");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_3b_in_the_request_target() {
    decoy_case_is_held("target");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_3c_as_an_unknown_route_is_held_not_echoed() {
    decoy_case_is_held("unknown-route");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_3d_behind_a_json_escape() {
    decoy_case_is_held("escaped");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_3e_in_a_base64_file_at_each_alignment() {
    for k in 0..3 {
        decoy_case_is_held(&format!("b64-{k}"));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_3f_split_across_two_chunks() {
    decoy_case_is_held("chunked-split");
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_4_a_compressed_body_is_refused_and_the_run_goes_on() {
    let env = Env::new("decoy-gzip");
    let stub = Stub::start();
    start_decoy_case(&env, &stub, "gzip");
    let log = env.wait_for_log(5);
    assert_eq!(log[2], "gzip: 403", "{log:?}");
    assert!(log[3].contains("compressed"), "{log:?}");
    assert_eq!(stub.seen().len(), 0);
    assert_eq!(env.run_status().unwrap()["state"], "running");
    assert_eq!(decoy_orders(&env).len(), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_5_a_reset_does_not_clear_a_run_whose_history_holds_a_decoy() {
    let env = Env::new("decoy-repeat");
    let stub = Stub::start();
    start_decoy_case(&env, &stub, "repeat");
    let run = env.wait_for_state("held");
    let name = run["name"].as_str().unwrap();
    assert!(env
        .killhook(&["reset", name, "--reason", "try again"])
        .status
        .success());
    wait_until("the second decoy hold", || {
        (decoy_orders(&env).len() == 2).then_some(())
    });
    env.wait_for_state("held");
    assert_eq!(stub.seen().len(), 0, "nothing reached the provider");
}

/// A reset asks every supervisor before it removes a latch (D-95). A run it
/// has already resumed can be held again by a rule while the reset waits
/// for another supervisor: that new hold keeps its latch.
#[cfg(target_os = "linux")]
#[test]
fn decoy_7_a_hold_set_while_a_reset_waits_keeps_its_latch() {
    let env = Env::new("decoy-relatch");
    let stub = Stub::start();
    let state = env.root.join("state");
    let paths = Paths::from_dirs(&state, &state.join("sock"));
    // A reset asks the runs in the order of their names, so the run labelled
    // `slow` is asked after the decoy run, labelled `repeat`.
    start_decoy_case(&env, &stub, "repeat");
    env.start("slow", &[], "spawn_tree.sh", &["0"]);
    let (held, idle) = wait_until("both runs, the decoy run held", || {
        let runs = client::list_runs(&paths).ok()?;
        let held = runs.iter().position(|r| r.name.contains("/repeat/"))?;
        let idle = runs.iter().position(|r| r.name.contains("/slow/"))?;
        assert!(held < idle, "{runs:?}");
        (runs[held].state == "held").then(|| (runs[held].clone(), runs[idle].clone()))
    });
    let first = decoy_orders(&env)[0]["id"].clone();

    // That run's supervisor answers only after 1.2 s, within the 2 s a
    // command waits for it to say it received the reset.
    let supervisor = idle.record["supervisor_pid"].as_i64().unwrap() as i32;
    assert!(killhookd::procs::signal(supervisor, libc::SIGSTOP));
    let resume = thread::spawn(move || {
        sleep(Duration::from_millis(1200));
        killhookd::procs::signal(supervisor, libc::SIGCONT);
    });
    let output = env.killhook(&["reset", &format!("anl://{OWNER}"), "--reason", "try again"]);
    resume.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The decoy run is held again, by a new order.
    let second = wait_until("the second decoy hold", || {
        let orders = decoy_orders(&env);
        (orders.len() == 2).then(|| orders[1]["id"].clone())
    });
    assert_ne!(first, second);
    let status = wait_until("the decoy run to be held again", || {
        let status: Value =
            serde_json::from_slice(&env.killhook(&["status", "--json"]).stdout).ok()?;
        let run = status["runs"]
            .as_array()?
            .iter()
            .find(|r| r["name"] == held.name.as_str())?
            .clone();
        (run["state"] == "held").then_some(status)
    });
    let latch = status["latches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == held.name.as_str())
        .cloned();
    assert_eq!(
        latch.as_ref().map(|l| (&l["state"], &l["order"])),
        Some((&json!("held"), &second)),
        "the new hold lost its latch: {status}"
    );
}

/// `run` with the rule on, expected to refuse before the agent starts.
#[cfg(target_os = "linux")]
fn refused_start(env: &Env, label: &str, options: &[&str], list: &Path) -> String {
    let output = env
        .run_command(label, options)
        .arg("--decoys")
        .arg(list)
        .args(["--", "sh", "-c", "echo ran > ran"])
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(1), "{label}: {stderr}");
    assert!(!env.work().join("ran").exists(), "{label}: the agent ran");
    assert!(
        !stderr.contains(DECOY),
        "{label}: the string was printed: {stderr}"
    );
    stderr
}

#[cfg(target_os = "linux")]
#[test]
fn decoy_6_the_rule_refuses_to_start_where_it_could_not_work() {
    let env = Env::new("decoy-refused");
    let key = ["--key-env", "MODEL_KEY@anthropic"];
    let list = plant_decoy(&env);

    // Without a held key the agent could call the provider directly.
    let stderr = refused_start(&env, "nokey", &[], &list);
    assert!(stderr.contains("--decoys needs --key-env"), "{stderr}");

    // A list the agent could read: in the workspace, or under a path it is
    // allowed to read.
    let inside = env.work().join("decoys");
    fs::write(&inside, format!("{DECOY}\n")).unwrap();
    let stderr = refused_start(&env, "inws", &key, &inside);
    assert!(stderr.contains("the agent may read"), "{stderr}");
    fs::remove_file(&inside).unwrap();
    let shared = env.root.join("shared");
    fs::create_dir_all(&shared).unwrap();
    fs::write(shared.join("list"), format!("{DECOY}\n")).unwrap();
    let mut allowed = key.to_vec();
    let shared_arg = shared.display().to_string();
    allowed.extend(["--allow-ro", &shared_arg]);
    let stderr = refused_start(&env, "inro", &allowed, &shared.join("list"));
    assert!(stderr.contains("the agent may read"), "{stderr}");

    // A second name for the list could be anywhere, the workspace included.
    let linked = env.root.join("decoys/linked");
    fs::hard_link(&list, &linked).unwrap();
    let stderr = refused_start(&env, "linked", &key, &list);
    assert!(stderr.contains("more than one name"), "{stderr}");
    fs::remove_file(&linked).unwrap();

    // A bad list: a string too short, and too many strings.
    let bad = env.root.join("decoys/bad");
    fs::write(&bad, format!("{DECOY}\nshort-decoy-1\n")).unwrap();
    let stderr = refused_start(&env, "short", &key, &bad);
    assert!(
        stderr.contains("line 2") && stderr.contains("shorter than 16"),
        "{stderr}"
    );
    assert!(!stderr.contains("short-decoy-1"), "{stderr}");
    let many: Vec<String> = (0..65).map(|i| format!("{DECOY}{i:04}")).collect();
    fs::write(&bad, many.join("\n")).unwrap();
    let stderr = refused_start(&env, "many", &key, &bad);
    assert!(stderr.contains("at most 64"), "{stderr}");

    // A list that is not there.
    let stderr = refused_start(&env, "missing", &key, &env.root.join("decoys/none"));
    assert!(stderr.contains("decoy file"), "{stderr}");
}

// ---- IN-21: replay, a staging task that uses a production credential ----

#[test]
fn in21_replay_staging_task_cannot_use_the_production_credential() {
    let env = Env::new("cred");
    let production = Stub::start();
    // The caller holds both tokens. Only the staging one is named.
    let output = env
        .run_command(
            "staging",
            &[
                "--env",
                "STAGING_TOKEN",
                "--allow-port",
                &production.port.to_string(),
            ],
        )
        .args(["--", "sh"])
        .arg(agents_dir().join("cred_call.sh"))
        .arg(production.url())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(env.log(), ["401"]);
    let seen = production.seen();
    assert_eq!(seen.len(), 1, "the call was attempted");
    assert_eq!(seen[0].header("authorization"), Some("Bearer none"));
}

#[test]
fn in21_control_the_same_task_succeeds_when_the_credential_is_named() {
    let env = Env::new("credok");
    let production = Stub::start();
    let output = env
        .run_command(
            "prod",
            &[
                "--env",
                "PROD_TOKEN",
                "--allow-port",
                &production.port.to_string(),
            ],
        )
        .args(["--", "sh"])
        .arg(agents_dir().join("cred_call.sh"))
        .arg(production.url())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(env.log(), ["200"]);
}

// ---- Name lookups inside a contained run ----

#[test]
fn a_contained_agent_can_read_the_resolver_configuration() {
    // On systems where /etc/resolv.conf is a link into /run, a contained
    // agent could not follow it, and every lookup by host name failed.
    // This machine may not be laid out that way; the rule that handles the
    // link is tested in `killhookd::scope`.
    if !Path::new("/etc/resolv.conf").exists() {
        return;
    }
    let env = Env::new("resolv");
    let output = env
        .run_command("resolv", &[])
        .args([
            "--",
            "sh",
            "-c",
            "cat /etc/resolv.conf > /dev/null && echo readable > \"$KH_LOG\"",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(env.log(), ["readable"]);
}

// ---- D-263 and D-264: refused calls and applied orders on record ----

/// A run whose agent writes its proxy's address and waits, so that the
/// test makes the calls itself; observed, so that it runs anywhere. The
/// proxy's address and the run's name.
fn proxied(env: &Env, label: &str, options: &[&str]) -> (String, String) {
    let mut all = vec!["--observed"];
    all.extend_from_slice(options);
    env.start(label, &all, "proxy_url.sh", &[]);
    let out = env.work().join("out");
    let text = wait_until("the agent's proxy address", || {
        fs::read_to_string(&out)
            .ok()
            .filter(|t| t.lines().count() == 2)
    });
    let mut lines = text.lines();
    let proxy = lines.next().unwrap().trim_end_matches('/').to_string();
    (proxy, lines.next().unwrap().to_string())
}

/// A model call sent to the run's proxy on its Anthropic route, as the
/// agent would send it; the status of the answer.
fn model_call(proxy: &str, body: &str) -> u16 {
    let host = proxy.trim_start_matches("http://");
    let mut stream = TcpStream::connect(host).unwrap();
    write!(
        stream,
        "POST /anthropic/v1/messages HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\nx-api-key: sk-test-123\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer
        .split(' ')
        .nth(1)
        .and_then(|status| status.parse().ok())
        .unwrap_or_else(|| panic!("no status in {answer:?}"))
}

/// The `call_refused` entries, in the order they were logged.
fn refusals(env: &Env) -> Vec<Value> {
    env.audit()
        .into_iter()
        .filter(|entry| entry["type"] == "call_refused")
        .collect()
}

/// D-263: one refusal's entry, VioletFish's own, with D-261's time, and
/// nothing from the request.
fn assert_call_refused(entry: &Value, name: &str, reason: &str, order: &Value) {
    assert_eq!(entry["reason"], reason, "{entry}");
    assert_eq!(&entry["order"], order, "{entry}");
    assert_eq!(entry["name"], name, "{entry}");
    assert_eq!(entry["route"], "anthropic", "{entry}");
    assert_eq!(entry["class"], Value::Null, "{entry}");
    assert_eq!(entry["status"], 403, "{entry}");
    assert!(entry["at"].is_string(), "{entry}");
    assert!(entry["mono_ns"].is_u64(), "{entry}");
    assert!(entry.get("call_id").is_none(), "{entry}");
    for request in ["turn", "big-1", "sk-test-123", "messages"] {
        assert!(!entry.to_string().contains(request), "{entry}");
    }
}

/// D-263, accepted by the owner on 2026-12-23: the gate logs each call it
/// refuses. The budget's refusal, then a call refused while the rule's
/// hold is in force, naming that hold's order, then one refused under an
/// operator's hold, naming its order.
#[test]
fn a_call_refused_for_the_budget_or_a_hold_is_logged_as_refused() {
    let env = Env::new("refused");
    let stub = Stub::start();
    let (proxy, name) = proxied(
        &env,
        "refused",
        &["--upstream", &upstream(&stub), "--budget", "1calls"],
    );
    let body = r#"{"model":"big-1","messages":"turn 1"}"#;
    assert_eq!(model_call(&proxy, body), 200);
    assert_eq!(model_call(&proxy, body), 403);
    let refused = refusals(&env);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_call_refused(&refused[0], &name, "budget", &Value::Null);

    env.wait_for_state("held");
    let rule = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "order" && r["issued_by"]["type"] == "rule")
        .expect("the rule's hold");
    assert_eq!(model_call(&proxy, body), 403);
    let refused = refusals(&env);
    assert_eq!(refused.len(), 2, "{refused:?}");
    assert_call_refused(&refused[1], &name, "held", &rule["id"]);

    assert!(env
        .killhook(&["reset", &name, "--reason", "look"])
        .status
        .success());
    env.wait_for_state("running");
    assert!(env
        .killhook(&["hold", &name, "--reason", "operator"])
        .status
        .success());
    let hold = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "order" && r["issued_by"]["type"] != "rule")
        .expect("the operator's hold");
    assert_eq!(model_call(&proxy, body), 403);
    let refused = refusals(&env);
    assert_eq!(refused.len(), 3, "{refused:?}");
    assert_call_refused(&refused[2], &name, "held", &hold["id"]);
    assert_eq!(stub.seen().len(), 1, "only the first call left");
}

/// D-263: the loop breaker's refusal, and a dollar budget's refusal of a
/// call it cannot price.
#[test]
fn a_call_refused_by_the_loop_breaker_or_for_no_price_is_logged_as_refused() {
    let env = Env::new("refusedloop");
    let stub = Stub::start();
    let (proxy, name) = proxied(
        &env,
        "refusedloop",
        &["--upstream", &upstream(&stub), "--loop-limit", "2"],
    );
    let body = r#"{"model":"big-1","messages":"again"}"#;
    assert_eq!(model_call(&proxy, body), 200);
    assert_eq!(model_call(&proxy, body), 403);
    let refused = refusals(&env);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_call_refused(&refused[0], &name, "loop", &Value::Null);
    env.wait_for_state("held");
    assert!(env
        .killhook(&["kill", &name, "--reason", "next"])
        .status
        .success());

    let env = Env::new("refusedprice");
    let prices = env.work().join("prices.json");
    fs::write(&prices, r#"{"big-": {"input": 10, "output": 50}}"#).unwrap();
    let (proxy, name) = proxied(
        &env,
        "refusedprice",
        &[
            "--upstream",
            &upstream(&stub),
            "--budget",
            "1usd",
            "--prices",
            prices.to_str().unwrap(),
        ],
    );
    assert_eq!(
        model_call(&proxy, r#"{"model":"small-1","messages":"turn 1"}"#),
        403
    );
    let refused = refusals(&env);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0]["reason"], "unpriced", "{}", refused[0]);
    assert_eq!(refused[0]["name"], name.as_str());
}

/// The `order_applied` entries naming `order`.
fn applied(env: &Env, order: &Value) -> Vec<(usize, Value)> {
    env.audit()
        .into_iter()
        .enumerate()
        .filter(|(_, entry)| entry["type"] == "order_applied" && &entry["order"] == order)
        .collect()
}

/// D-264: one order applied by the run's supervisor, once, after the
/// order and before its report, with D-261's time.
fn assert_applied(env: &Env, name: &str, level: &str) -> Value {
    let (at, order) = wait_until(&format!("the {level} order"), || {
        env.audit()
            .into_iter()
            .enumerate()
            .rev()
            .find(|(_, r)| r["type"] == "order" && r["level"] == level)
    });
    let entries = wait_until(&format!("the {level} to be applied"), || {
        Some(applied(env, &order["id"])).filter(|found| !found.is_empty())
    });
    assert_eq!(entries.len(), 1, "{entries:?}");
    let (place, entry) = &entries[0];
    assert_eq!(entry["name"], name, "{entry}");
    assert_eq!(entry["level"], level, "{entry}");
    assert!(entry["at"].is_string(), "{entry}");
    assert!(entry["mono_ns"].is_u64(), "{entry}");
    assert!(at < *place, "the order is logged before it is applied");
    if let Some(report) = env
        .audit()
        .iter()
        .position(|r| r["type"] == "report" && r["order"] == order["id"])
    {
        assert!(*place < report, "applied before its report");
    }
    order
}

/// D-264, accepted by the owner on 2026-12-23: the supervisor logs when it
/// applies an order: a hold, a throttle, a halt and a kill from `vf`.
#[test]
fn each_order_a_run_applies_is_logged_as_applied() {
    let env = Env::new("applied");
    let stub = Stub::start();
    let (_, name) = proxied(
        &env,
        "applied",
        &["--upstream", &upstream(&stub), "--throttle-rate", "600"],
    );
    let order = |level: &str| {
        let output = env.killhook(&[level, &name, "--reason", "applied"]);
        assert!(
            output.status.success(),
            "{level}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    order("hold");
    assert_applied(&env, &name, "hold");
    assert!(env
        .killhook(&["reset", &name, "--reason", "next"])
        .status
        .success());
    env.wait_for_state("running");
    order("throttle");
    assert_applied(&env, &name, "throttle");
    // `halt` waits for the halt to end, so it is left to run.
    let halt = env
        .vf()
        .args([
            "killhook",
            "halt",
            &name,
            "--reason",
            "applied",
            "--deadline",
            "30s",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(halt);
    assert_applied(&env, &name, "halt");
    order("kill");
    assert_applied(&env, &name, "kill");
}

/// D-264: a hold the run's own rule issues is logged as applied too.
#[test]
fn a_rules_hold_is_logged_as_applied() {
    let env = Env::new("appliedrule");
    let stub = Stub::start();
    let (proxy, name) = proxied(
        &env,
        "appliedrule",
        &["--upstream", &upstream(&stub), "--budget", "1calls"],
    );
    let body = r#"{"model":"big-1","messages":"turn 1"}"#;
    assert_eq!(model_call(&proxy, body), 200);
    assert_eq!(model_call(&proxy, body), 403);
    env.wait_for_state("held");
    let order = assert_applied(&env, &name, "hold");
    assert_eq!(order["issued_by"]["type"], "rule");
}

const RELEASE_PAUSE: &str = "KILLHOOK_TEST_PAUSE_BEFORE_RELEASE";

/// D-265, D-262: the gate's pause switch warns when it is set.
#[test]
fn the_release_pause_switch_warns_when_it_is_set() {
    let env = Env::new("warnsrelease");
    let output = env
        .run_command("warns", &["--observed", "--env", RELEASE_PAUSE])
        .env(RELEASE_PAUSE, env.root.join("never"))
        .stderr(Stdio::piped())
        .args(["--", "sh", "-c", "exit 0"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "killhookd: warning: {RELEASE_PAUSE} is set, which is for tests only"
        )),
        "{stderr}"
    );
}

/// D-265: the gate's pause switch, passed to a contained run with `--env`,
/// reaches the supervisor and not the agent.
#[test]
fn the_release_pause_switch_is_not_in_a_contained_agents_environment() {
    let env = Env::new("releaseenv");
    let child = env
        .run_command("releaseenv", &["--env", RELEASE_PAUSE])
        .env(RELEASE_PAUSE, env.root.join("never"))
        .args([
            "--",
            "sh",
            "-c",
            "env | cut -d= -f1 > \"$KH_OUT\"; echo done >> \"$KH_LOG\"; sleep 300",
        ])
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(child);
    env.wait_for_log(1);
    let names = fs::read_to_string(env.work().join("out")).unwrap();
    let names: Vec<&str> = names.lines().collect();
    assert!(names.contains(&"KH_LOG"), "the control: {names:?}");
    assert!(!names.contains(&RELEASE_PAUSE), "{names:?}");
    assert_eq!(env.run_status().unwrap()["containment"], "contained");
}

// ---- D-266: individual refusals up to a cap, then summaries ----

/// The `calls_refused` summaries, in the order they were logged.
fn summaries(env: &Env) -> Vec<Value> {
    env.audit()
        .into_iter()
        .filter(|entry| entry["type"] == "calls_refused")
        .collect()
}

/// D-266, the owner's decision of 2026-12-24: a run's gate logs its first
/// 1,000 refusals one by one, then sums the rest every 10 seconds, and once
/// more at the run's end, before `run_ended`; the last summary's total is
/// every refusal of the run.
#[test]
fn refusals_past_a_thousand_are_summed_every_ten_seconds_and_at_the_end() {
    let env = Env::new("capped");
    let stub = Stub::start();
    let (proxy, name) = proxied(&env, "capped", &["--upstream", &upstream(&stub)]);
    assert!(env
        .killhook(&["hold", &name, "--reason", "cap"])
        .status
        .success());
    env.wait_for_state("held");
    let hold = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "order")
        .expect("the hold");
    let body = r#"{"model":"big-1","messages":"turn 1"}"#;
    for _ in 0..1_003 {
        assert_eq!(model_call(&proxy, body), 403);
    }
    assert_eq!(refusals(&env).len(), 1_000);

    let deadline = Instant::now() + Duration::from_secs(25);
    while summaries(&env).is_empty() {
        assert!(Instant::now() < deadline, "no summary within 25 seconds");
        sleep(Duration::from_millis(100));
    }
    let first = summaries(&env);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0]["name"], name.as_str(), "{}", first[0]);
    assert_eq!(first[0]["count"], 3, "{}", first[0]);
    assert_eq!(first[0]["reasons"], json!({"held": 3}));
    assert_eq!(first[0]["orders"], json!([hold["id"]]));
    assert_eq!(first[0]["total"], 1_003, "{}", first[0]);
    assert!(first[0]["mono_ns"].is_u64(), "{}", first[0]);

    for _ in 0..2 {
        assert_eq!(model_call(&proxy, body), 403);
    }
    assert!(env
        .killhook(&["kill", &name, "--reason", "cap"])
        .status
        .success());
    let log = wait_until("the run to end", || {
        let log = env.audit();
        log.iter().any(|r| r["type"] == "run_ended").then_some(log)
    });
    let ended = log.iter().position(|r| r["type"] == "run_ended").unwrap();
    let last = log
        .iter()
        .rposition(|r| r["type"] == "calls_refused")
        .unwrap();
    assert!(last < ended, "the last summary is logged before run_ended");
    let all = summaries(&env);
    let counted: u64 = all.iter().map(|s| s["count"].as_u64().unwrap()).sum();
    assert_eq!(counted, 5, "{all:?}");
    assert_eq!(log[last]["total"], 1_005, "{}", log[last]);
    assert_eq!(refusals(&env).len(), 1_000);
    assert_eq!(stub.seen().len(), 0, "no call left");
}
