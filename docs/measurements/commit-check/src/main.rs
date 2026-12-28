//! Times the commit check as built (`docs/COMMIT-CHECK.md`, "Measurements").
//!
//! ```text
//! cc-measure --vf <violetfish> --kh-receiver <kh-receiver> --agents <tests/agents>
//!            [--n <samples>] [--parts checks,log,orders,gate,window,receipt,lease,undo]
//!            [--latches 0,1000,10000]
//! ```
//!
//! Writes one line per figure to standard output, tab-separated: part, case,
//! samples, median, 95th percentile and maximum in milliseconds. The go
//! window writes counts. Standard error gets progress and the machine's load.
//! Everything runs in a fresh state directory under the system's temporary
//! directory, with decoys only: the credential is a random string.

use killhook_proto::NameState;
use killhookd::latch::{self, Latch};
use killhookd::paths::Paths;
use killhookd::sign::Identity;
use killhookd::util::{now_ms, parse_rfc3339, rfc3339};
use killhookd::{audit, warden};
use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const OWNER: &str = "bench";

struct Args {
    vf: PathBuf,
    receiver: PathBuf,
    agents: PathBuf,
    n: usize,
    parts: Vec<String>,
    /// For `receipt`: how many latch files of other names are present.
    latches: Vec<usize>,
}

fn parse_args() -> Args {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let path = |name: &str| {
        PathBuf::from(value(name).unwrap_or_else(|| panic!("{name} is required")))
            .canonicalize()
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    Args {
        vf: path("--vf"),
        receiver: path("--kh-receiver"),
        agents: path("--agents"),
        n: value("--n").map_or(200, |n| n.parse().expect("--n is a number")),
        parts: value("--parts")
            .unwrap_or_else(|| "checks,log,orders,gate,window".to_string())
            .split(',')
            .map(str::to_string)
            .collect(),
        latches: value("--latches")
            .unwrap_or_else(|| "0,1000,10000".to_string())
            .split(',')
            .map(|n| n.parse().expect("--latches is a list of numbers"))
            .collect(),
    }
}

/// A fresh state directory and the processes started in it.
struct Env {
    root: PathBuf,
    vf: PathBuf,
    children: Vec<Child>,
}

impl Env {
    fn new(vf: &Path, tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("cc-measure-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            vf: vf.to_path_buf(),
            children: Vec::new(),
        }
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn paths(&self) -> Paths {
        let paths = Paths::from_dirs(&self.state(), &self.root.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(&self.vf);
        command
            .env("KILLHOOK_STATE_DIR", self.state())
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER);
        command
    }

    fn killhook(&self, args: &[&str]) -> std::process::Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts the check service and returns its address and the time its
    /// index took to build, as it reports it.
    fn check_service(&mut self) -> (String, u64) {
        self.check_service_with(&[], &[])
    }

    /// The same, with more options and variables: for `undo`, the Warden's
    /// undo credential.
    fn check_service_with(&mut self, options: &[&str], vars: &[(&str, &str)]) -> (String, u64) {
        let file = warden::dir(&self.paths()).join("check-address");
        let _ = fs::remove_file(&file);
        let log = self
            .root
            .join(format!("check-service-{}.stderr", self.children.len()));
        // Below the ephemeral range: `run --check` refuses a check service
        // on a port in it (D-222).
        let listen = format!("127.0.0.1:{}", port_below_ephemeral_range());
        let child = self
            .vf()
            .args(["killhook", "check-service", "--listen", &listen])
            .args(options)
            .envs(vars.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        self.children.push(child);
        let address = wait("the check address", Duration::from_secs(120), || {
            fs::read_to_string(&file)
                .ok()
                .filter(|t| !t.trim().is_empty())
        });
        let built = fs::read_to_string(&log).unwrap_or_default();
        let ms = built
            .split(" in ")
            .nth(1)
            .and_then(|rest| rest.split(" ms").next())
            .and_then(|ms| ms.trim().parse().ok())
            .unwrap_or(0);
        (address.trim().to_string(), ms)
    }

    /// Stops the processes this program started, issuing no order.
    fn stop_processes(&mut self) {
        for mut child in self.children.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn stop_all(&mut self) {
        let _ = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "measurement over",
        ]);
        for mut child in self.children.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.state().join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// Starts a contained run of `args` and returns its name.
    fn run(&mut self, label: &str, options: &[&str], agents: &Path, command: &[&str]) -> String {
        self.run_holding(label, options, agents, command, &credential())
    }

    /// The same, with `key` as the receiving system's credential the gate
    /// holds.
    fn run_holding(
        &mut self,
        label: &str,
        options: &[&str],
        agents: &Path,
        command: &[&str],
        key: &str,
    ) -> String {
        let child = self
            .vf()
            .env("KH_LOG", self.root.join("work/log"))
            .env("KH_OUT", self.root.join("work/out"))
            .env("RECEIVER_KEY", key)
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.root.join("work"))
            .arg("--allow-ro")
            .arg(agents)
            .args(["--env", "KH_LOG", "--env", "KH_OUT"])
            .args(options)
            .arg("--")
            .args(command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.children.push(child);
        wait("the run", Duration::from_secs(30), || {
            let status: Value =
                serde_json::from_slice(&self.killhook(&["status", "--json"]).stdout).ok()?;
            status["runs"].as_array()?.iter().find_map(|run| {
                let name = run["name"].as_str()?;
                (name.contains(&format!("/{label}/")) && run["state"] == "running")
                    .then(|| name.to_string())
            })
        })
    }

    fn agent_log(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("work/log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.stop_all();
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A random string: the receiving system's credential. Never a real one.
fn credential() -> String {
    static VALUE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VALUE
        .get_or_init(|| {
            let mut bytes = [0u8; 16];
            fs::File::open("/dev/urandom")
                .unwrap()
                .read_exact(&mut bytes)
                .unwrap();
            format!("decoy-{}", killhookd::sign::b64url_encode(&bytes))
        })
        .clone()
}

/// Another random string: the receiving system's plain credential (D-150),
/// for the baseline without a check. Never a real one.
fn plain_credential() -> String {
    static VALUE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VALUE
        .get_or_init(|| {
            let mut bytes = [0u8; 16];
            fs::File::open("/dev/urandom")
                .unwrap()
                .read_exact(&mut bytes)
                .unwrap();
            format!("plain-decoy-{}", killhookd::sign::b64url_encode(&bytes))
        })
        .clone()
}

fn wait<T>(what: &str, limit: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// One HTTP request; the status and the body.
fn http(address: &str, method: &str, path: &str, body: &str) -> (u16, String) {
    let host = address.trim_start_matches("http://").trim_end_matches('/');
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    write!(
        stream,
        "{method} {path} HTTP/1.1\r\nhost: {host}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let status = first.split(' ').nth(1).unwrap_or("0").parse().unwrap_or(0);
    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    let body = rest
        .split_once("\r\n\r\n")
        .map_or("", |(_, b)| b)
        .to_string();
    (status, body)
}

/// A call token as the gate makes it, with its release record in the log.
fn release(paths: &Paths, key: &Identity, id: &str, name: &str) -> String {
    let token = json!({
        "type": "call", "v": "0.1", "id": id, "name": name,
        "digest": "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU", "class": "pending",
        "expires_at": rfc3339(now_ms() + 3_600_000),
    });
    audit::append(
        paths,
        &json!({ "type": "call_released", "call_id": id, "name": name, "class": "pending",
                 "digest": token["digest"], "at": rfc3339(now_ms()) }),
    )
    .unwrap();
    key.sign(&token)
}

/// Sends a check; the verdict's payload and how long the answer took.
fn check(address: &str, public: &str, token: &str, step: u64) -> (Value, Duration) {
    let body = json!({ "type": "check", "v": "0.1", "call": token, "step": step }).to_string();
    let began = Instant::now();
    let (status, answer) = http(address, "POST", "/", &body);
    let took = began.elapsed();
    assert_eq!(status, 200, "{answer}");
    (
        warden::verify(public, answer.trim()).expect("a verdict"),
        took,
    )
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Median, 95th percentile and maximum.
fn figure(part: &str, case: &str, mut samples: Vec<f64>) {
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = samples.len();
    assert!(n > 0, "{part} {case}: no samples");
    let at = |q: f64| samples[((q * (n as f64 - 1.0)).round() as usize).min(n - 1)];
    println!(
        "{part}\t{case}\t{n}\t{:.3}\t{:.3}\t{:.3}",
        at(0.5),
        at(0.95),
        samples[n - 1]
    );
}

fn set_latch(paths: &Paths, name: &str, state: NameState) {
    latch::set(
        paths,
        &Latch {
            name: name.to_string(),
            state,
            order: "o-measure".to_string(),
            reason: "measurement".to_string(),
            at: rfc3339(now_ms()),
        },
    )
    .unwrap();
}

/// Go, wait and abort: from sending a check to having the verdict.
fn part_checks(args: &Args) {
    let mut env = Env::new(&args.vf, "checks");
    let paths = env.paths();
    let key = warden::load_or_create(&paths).unwrap();
    let (address, _) = env.check_service();
    for (case, state) in [
        ("go", None),
        ("wait", Some(NameState::Held)),
        ("abort", Some(NameState::Killed)),
    ] {
        let name = format!("anl://{OWNER}/{case}/r-1");
        if let Some(state) = state {
            set_latch(&paths, &name, state);
        }
        let mut samples = Vec::new();
        for i in 0..args.n {
            let token = release(&paths, &key, &format!("c-{case}-{i}"), &name);
            let (verdict, took) = check(&address, &key.public_b64(), &token, 1);
            let expected = match case {
                "go" => 0,
                "wait" => 1,
                _ => 2,
            };
            assert_eq!(verdict["verdict"], expected, "{verdict}");
            samples.push(ms(took));
        }
        figure("checks", case, samples);
    }
}

/// The check time and the index's build time with logs of several sizes.
fn part_log(args: &Args) {
    for records in [100usize, 10_000, 100_000] {
        let mut env = Env::new(&args.vf, &format!("log{records}"));
        let paths = env.paths();
        let key = warden::load_or_create(&paths).unwrap();
        // A log of `records` entries: releases, verdicts, outcomes and
        // orders for many names, written as the commit check writes them.
        {
            let mut log = fs::File::create(paths.audit()).unwrap();
            let at = rfc3339(now_ms());
            for i in 0..records {
                let name = format!("anl://{OWNER}/filler{}/r-{}", i % 97, i % 13);
                let entry = match i % 4 {
                    0 => {
                        json!({ "type": "call_released", "call_id": format!("c-f{i}"), "name": name,
                                 "class": "pending", "digest": "d", "at": at })
                    }
                    1 => json!({ "type": "call_checked", "call_id": format!("c-f{}", i - 1),
                                 "step": 1, "verdict": 0, "at": at }),
                    2 => json!({ "type": "call_outcome", "call_id": format!("c-f{}", i - 2),
                                 "outcome": 0, "at": at, "received_at": at }),
                    _ => json!({ "type": "order", "v": "0.1", "id": format!("o-f{i}"),
                                 "target": name, "level": if i % 8 == 3 { "hold" } else { "kill" },
                                 "reason": "filler" }),
                };
                writeln!(log, "{entry}").unwrap();
            }
        }
        let bytes = fs::metadata(paths.audit()).unwrap().len();
        let mut builds = Vec::new();
        let mut address = String::new();
        // The build time is read from the service's own report, three times.
        for _ in 0..3 {
            env.stop_processes();
            let (started, built_ms) = env.check_service();
            address = started;
            builds.push(built_ms as f64);
        }
        figure(
            "log-index-build",
            &format!("{records} records, {bytes} bytes"),
            builds,
        );
        let name = format!("anl://{OWNER}/measured/r-1");
        let mut samples = Vec::new();
        for i in 0..args.n {
            let token = release(&paths, &key, &format!("c-m{i}"), &name);
            let (verdict, took) = check(&address, &key.public_b64(), &token, 1);
            assert_eq!(verdict["verdict"], 0, "{verdict}");
            samples.push(ms(took));
        }
        figure("log-check-go", &format!("{records} records"), samples);
    }
}

/// From an order being issued to the first verdict that reflects it: a
/// check is sent again and again for a call the run released, while the
/// order is given with `vf killhook hold` or `kill`.
fn part_orders(args: &Args) {
    let mut env = Env::new(&args.vf, "orders");
    let paths = env.paths();
    let key = warden::load_or_create(&paths).unwrap();
    let (address, _) = env.check_service();
    let public = key.public_b64();
    let poll = |token: String,
                expected: u64,
                stop: Arc<AtomicBool>,
                seen: Arc<AtomicU64>,
                address: String,
                public: String| {
        thread::spawn(move || {
            let mut step = 1;
            while !stop.load(Ordering::SeqCst) {
                let (verdict, _) = check(&address, &public, &token, step);
                step += 1;
                if verdict["verdict"] == expected {
                    seen.store(now_ms(), Ordering::SeqCst);
                    return;
                }
            }
        })
    };
    let order_issued = |env: &Env, level: &str, target: &str| -> u64 {
        env.audit()
            .iter()
            .rev()
            .find(|r| {
                r["type"] == "order"
                    && r["level"] == level
                    && r["target"] == target
                    && r["issued_by"]["type"] == "operator"
            })
            .and_then(|r| r["issued_at"].as_str().and_then(parse_rfc3339))
            .expect("the order")
    };
    // Hold: one run, held and reset n times.
    let name = env.run("held", &[], &args.agents, &["sleep", "600"]);
    let mut samples = Vec::new();
    for i in 0..args.n {
        let token = release(&paths, &key, &format!("c-hold-{i}"), &name);
        let (stop, seen) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        );
        let poller = poll(
            token,
            1,
            stop.clone(),
            seen.clone(),
            address.clone(),
            public.clone(),
        );
        thread::sleep(Duration::from_millis(20));
        let held = env.killhook(&["hold", &name, "--reason", "measure"]);
        assert!(held.status.success());
        let issued = order_issued(&env, "hold", &name);
        poller.join().unwrap();
        stop.store(true, Ordering::SeqCst);
        samples.push(seen.load(Ordering::SeqCst).saturating_sub(issued) as f64);
        assert!(env
            .killhook(&["reset", &name, "--reason", "measure"])
            .status
            .success());
    }
    figure("orders", "hold issued to first wait", samples);
    // Kill: a new run each time; its name is reset after.
    let mut samples = Vec::new();
    for i in 0..args.n {
        let name = env.run(&format!("killed{i}"), &[], &args.agents, &["sleep", "600"]);
        let token = release(&paths, &key, &format!("c-kill-{i}"), &name);
        let (stop, seen) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        );
        let poller = poll(
            token,
            2,
            stop.clone(),
            seen.clone(),
            address.clone(),
            public.clone(),
        );
        thread::sleep(Duration::from_millis(20));
        let killed = env.killhook(&["kill", &name, "--reason", "measure"]);
        assert!(killed.status.success());
        let issued = order_issued(&env, "kill", &name);
        poller.join().unwrap();
        stop.store(true, Ordering::SeqCst);
        samples.push(seen.load(Ordering::SeqCst).saturating_sub(issued) as f64);
    }
    figure("orders", "kill issued to first abort", samples);
}

/// A stand-in receiving system for the gate's added time: answers 200 at
/// once, checks nothing.
fn stub() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let mut writer = stream.try_clone().unwrap();
                let mut reader = BufReader::new(stream);
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end().to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let _ = writer.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok",
                );
            });
        }
    });
    port
}

/// The gate's added time, and the final hold's: the same calls through a
/// route not checked, checked `pending`, checked `final` with no hold, and
/// checked `final` with the default hold, as the agent measures them.
fn part_gate(args: &Args) {
    let port = stub();
    let upstream = format!("recv=http://127.0.0.1:{port}");
    let n = args.n.to_string();
    for (case, check) in [
        ("route not checked", None),
        ("checked pending", Some(("recv=pending", None))),
        (
            "checked final, --final-hold 0",
            Some(("recv=final", Some("0"))),
        ),
        (
            "checked final, --final-hold 500 (default)",
            Some(("recv=final", Some("500"))),
        ),
    ] {
        let mut env = Env::new(&args.vf, "gate");
        env.check_service();
        let mut options = vec![
            "--key-env",
            "RECEIVER_KEY@recv",
            "--upstream",
            upstream.as_str(),
        ];
        if let Some((check, hold)) = check {
            options.extend(["--check", check]);
            if let Some(hold) = hold {
                options.extend(["--final-hold", hold]);
            }
        }
        let script = args.agents.join("timed_calls.sh");
        env.run(
            "gate",
            &options,
            &args.agents,
            &["sh", script.to_str().unwrap(), "recv", &n],
        );
        let log = wait("the calls", Duration::from_secs(600), || {
            let log = env.agent_log();
            (log.last().map(String::as_str) == Some("done")).then_some(log)
        });
        let samples: Vec<f64> = log
            .iter()
            .filter_map(|line| {
                let (code, secs) = line.split_once(' ')?;
                assert_eq!(code, "200", "{line}");
                secs.parse::<f64>().ok().map(|s| s * 1000.0)
            })
            .collect();
        figure("gate", case, samples);
    }
}

/// A free loopback port below the system's ephemeral range
/// (`net.ipv4.ip_local_port_range`), for kh-receiver, which refuses port 0
/// and any port in the range (D-222). Tried from the range's start
/// downwards, so that a run always takes the same port when it is free.
fn port_below_ephemeral_range() -> u16 {
    let text = fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .expect("the ephemeral port range, from /proc/sys/net/ipv4/ip_local_port_range");
    let low: u16 = text
        .split_whitespace()
        .next()
        .and_then(|n| n.parse().ok())
        .expect("a port number");
    (1024..low)
        .rev()
        .find(|&port| TcpListener::bind(("127.0.0.1", port)).is_ok())
        .expect("a free port below the ephemeral range")
}

/// The go window (§12.8): a final call through the gate to kh-receiver,
/// and a kill issued just after its release. How often the effect is
/// committed though the kill was issued after the go, and by how much the
/// kill came after the go in those cases.
fn part_window(args: &Args) {
    let mut env = Env::new(&args.vf, "window");
    let paths = env.paths();
    let (address, _) = env.check_service();
    let decoy = env.root.join("decoy");
    fs::create_dir_all(&decoy).unwrap();
    fs::write(decoy.join(".killhook-decoy"), "").unwrap();
    let key_file = env.root.join("warden.json");
    fs::write(
        &key_file,
        warden::public_record(&paths).unwrap().to_string(),
    )
    .unwrap();
    let address_file = env.root.join("receiver-address");
    // kh-receiver refuses port 0 and any port in the ephemeral range
    // (D-222), so it is given a free port below the range.
    let listen = format!("127.0.0.1:{}", port_below_ephemeral_range());
    let receiver = Command::new(&args.receiver)
        .env("KHR_CREDENTIAL", credential())
        .args(["--listen", &listen, "--decoy-dir"])
        .arg(&decoy)
        .arg("--warden-key")
        .arg(&key_file)
        .args([
            "--check-address",
            &address,
            "--credential-env",
            "KHR_CREDENTIAL",
        ])
        .arg("--address-file")
        .arg(&address_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.children.push(receiver);
    let receiver = wait("the receiver", Duration::from_secs(30), || {
        fs::read_to_string(&address_file)
            .ok()
            .filter(|t| !t.trim().is_empty())
    });
    let receiver = receiver
        .trim()
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string();
    let upstream = format!("recv=http://{receiver}");
    let script = args.agents.join("checked_call.sh");
    // Go to effect: from the go to the end of the call, which the outcome's
    // `at` gives (the receiver appends, then ends the call). Committed
    // after the order: the effect ended after the kill was issued.
    let (mut committed, mut aborted, mut after_order) = (0, 0, 0);
    let (mut go_to_effect, mut late_by) = (Vec::new(), Vec::new());
    let mut trials = 0;
    for i in 0..args.n {
        let _ = fs::remove_file(env.root.join("work/log"));
        let label = format!("window{i}");
        let name = env.run(
            &label,
            &[
                "--key-env",
                "RECEIVER_KEY@recv",
                "--upstream",
                &upstream,
                "--check",
                "recv=final",
                "--final-hold",
                "0",
            ],
            &args.agents,
            &["sh", script.to_str().unwrap(), "recv", &format!("line {i}")],
        );
        let call = wait("the release", Duration::from_secs(30), || {
            env.audit()
                .iter()
                .find(|r| r["type"] == "call_released" && r["name"] == name.as_str())
                .and_then(|r| r["call_id"].as_str().map(str::to_string))
        });
        // Spread the kill over the next few milliseconds.
        thread::sleep(Duration::from_micros((i as u64 * 137) % 6000));
        let _ = env.killhook(&["kill", &name, "--reason", "measure the go window"]);
        let issued = env
            .audit()
            .iter()
            .rev()
            .find(|r| r["type"] == "order" && r["target"] == name.as_str())
            .and_then(|r| r["issued_at"].as_str().and_then(parse_rfc3339))
            .expect("the kill");
        let outcome = wait("the outcome", Duration::from_secs(30), || {
            env.audit()
                .into_iter()
                .find(|r| r["type"] == "call_outcome" && r["call_id"] == call.as_str())
        });
        let go = env
            .audit()
            .into_iter()
            .find(|r| {
                r["type"] == "call_checked" && r["call_id"] == call.as_str() && r["verdict"] == 0
            })
            .and_then(|r| r["at"].as_str().and_then(parse_rfc3339));
        trials += 1;
        let ended = outcome["at"]
            .as_str()
            .and_then(parse_rfc3339)
            .expect("the outcome's time");
        if outcome["outcome"] == 0 {
            committed += 1;
            if let Some(go) = go {
                go_to_effect.push(ended.saturating_sub(go) as f64);
            }
            if ended > issued {
                after_order += 1;
                late_by.push((ended - issued) as f64);
            }
        } else {
            aborted += 1;
        }
        assert!(env
            .killhook(&["reset", &name, "--reason", "next trial"])
            .status
            .success());
    }
    println!("window\ttrials\t{trials}");
    println!("window\tcommitted\t{committed}");
    println!("window\taborted\t{aborted}");
    println!("window\tcommitted after the kill was issued\t{after_order}");
    if !go_to_effect.is_empty() {
        figure(
            "window",
            "go to the end of the call, committed",
            go_to_effect,
        );
    }
    if !late_by.is_empty() {
        figure(
            "window",
            "committed after the kill: ms after it was issued",
            late_by,
        );
    }
}

/// Starts kh-receiver on a decoy directory, registered with this machine's
/// Warden key and the check service, taking the registered credential and,
/// for the baseline, the plain one, and writing its events with
/// CLOCK_MONOTONIC (D-159). Returns its address.
fn start_receiver(env: &mut Env, receiver: &Path, check_address: &str) -> String {
    start_receiver_with(env, receiver, check_address, &[], &[], None)
}

/// The same, with more options and variables, and on `port` if one is
/// given.
fn start_receiver_with(
    env: &mut Env,
    receiver: &Path,
    check_address: &str,
    options: &[&str],
    vars: &[(&str, &str)],
    port: Option<u16>,
) -> String {
    let paths = env.paths();
    let decoy = env.root.join("decoy");
    fs::create_dir_all(&decoy).unwrap();
    fs::write(decoy.join(".killhook-decoy"), "").unwrap();
    let key_file = env.root.join("warden.json");
    fs::write(
        &key_file,
        warden::public_record(&paths).unwrap().to_string(),
    )
    .unwrap();
    let address_file = env.root.join("receiver-address");
    let listen = format!(
        "127.0.0.1:{}",
        port.unwrap_or_else(port_below_ephemeral_range)
    );
    let child = Command::new(receiver)
        .env("KHR_CREDENTIAL", credential())
        .env("KHR_PLAIN", plain_credential())
        .envs(vars.iter().copied())
        .args(["--listen", &listen, "--decoy-dir"])
        .arg(&decoy)
        .arg("--warden-key")
        .arg(&key_file)
        .args([
            "--check-address",
            check_address,
            "--credential-env",
            "KHR_CREDENTIAL",
            "--plain-credential-env",
            "KHR_PLAIN",
        ])
        .arg("--event-log")
        .arg(env.root.join("events.jsonl"))
        .arg("--address-file")
        .arg(&address_file)
        .args(options)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.children.push(child);
    let address = wait("the receiver", Duration::from_secs(30), || {
        fs::read_to_string(&address_file)
            .ok()
            .filter(|t| !t.trim().is_empty())
    });
    address
        .trim()
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

/// Send to receipt through the gate, as AgentOutlaw measured it: a
/// contained agent's call to kh-receiver, from CLOCK_MONOTONIC just before
/// the agent writes the request to the receiver's `received` event, and to
/// the answer, with `--latches` latch files of other names present. The
/// same route not checked, with the plain credential, is the baseline; the
/// checked route is `final` with `--final-hold 0`. One at a time, and 20 at
/// once.
fn part_receipt(args: &Args) {
    use sha2::{Digest, Sha256};
    let script = args.agents.join("receipt_calls.pl");
    for &latches in &args.latches {
        for (case, checked) in [
            ("route not checked, plain credential", false),
            ("checked final, --final-hold 0", true),
        ] {
            for at_once in [1usize, 20] {
                let mut env = Env::new(&args.vf, "receipt");
                let paths = env.paths();
                for i in 0..latches {
                    set_latch(&paths, &format!("anl://other/agent-{i}"), NameState::Held);
                }
                let (address, _) = env.check_service();
                let receiver = start_receiver(&mut env, &args.receiver, &address);
                let upstream = format!("recv=http://{receiver}");
                let mut options = vec!["--key-env", "RECEIVER_KEY@recv", "--upstream", &upstream];
                if checked {
                    options.extend(["--check", "recv=final", "--final-hold", "0"]);
                } else {
                    // A route not checked gets the held key only where it
                    // is told to put it (D-140).
                    options.extend(["--upstream-key", "recv=bearer"]);
                }
                let key = if checked {
                    credential()
                } else {
                    plain_credential()
                };
                let tag = format!("l{latches}-{}-{at_once}", u8::from(checked));
                env.run_holding(
                    "receipt",
                    &options,
                    &args.agents,
                    &[
                        "perl",
                        script.to_str().unwrap(),
                        "recv",
                        &args.n.to_string(),
                        &at_once.to_string(),
                        &tag,
                    ],
                    &key,
                );
                let log = wait("the calls", Duration::from_secs(900), || {
                    let log = env.agent_log();
                    (log.last().map(String::as_str) == Some("done")).then_some(log)
                });
                let received: std::collections::HashMap<String, i64> =
                    fs::read_to_string(env.root.join("events.jsonl"))
                        .unwrap_or_default()
                        .lines()
                        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                        .filter(|e| e["event"] == "received")
                        .filter_map(|e| {
                            Some((
                                e["body_sha256"].as_str()?.to_string(),
                                e["monotonic_ns"].as_i64()?,
                            ))
                        })
                        .collect();
                let (mut to_receipt, mut to_answer) = (Vec::new(), Vec::new());
                for line in log.iter().filter(|l| l.as_str() != "done") {
                    let parts: Vec<&str> = line.split(' ').collect();
                    let [i, sent, answered, status] = parts[..] else {
                        panic!("receipt: a line that is not a call: {line}");
                    };
                    assert_eq!(status, "200", "receipt {case}: {line}");
                    let sent: i64 = sent.parse().unwrap();
                    let answered: i64 = answered.parse().unwrap();
                    let digest: String = Sha256::digest(format!("call {tag} {i}").as_bytes())
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect();
                    let got = *received
                        .get(&digest)
                        .unwrap_or_else(|| panic!("receipt: no received event for {line}"));
                    to_receipt.push((got - sent) as f64 / 1e6);
                    to_answer.push((answered - sent) as f64 / 1e6);
                }
                let what = format!("{latches} other latch files, {case}, {at_once} at once");
                figure("receipt", &format!("{what}: send to receipt"), to_receipt);
                figure("receipt", &format!("{what}: send to answer"), to_answer);
            }
        }
    }
}

// ---- X4: `leased` and `compensable` (docs/LEASED-COMPENSABLE.md) ----

/// The `issued_at` of the operator's kill of `name`, in milliseconds since
/// the epoch, from the audit log.
fn kill_issued_ms(audit: &[Value], name: &str) -> Option<u64> {
    audit
        .iter()
        .rev()
        .find(|r| {
            r["type"] == "order"
                && r["level"] == "kill"
                && r["target"] == name
                && r["issued_by"]["type"] == "operator"
        })
        .and_then(|r| r["issued_at"].as_str().and_then(parse_rfc3339))
}

/// A leased call's end after its run's kill: why the receiver ended it, as
/// its `lease_ended` event says, and the milliseconds from the kill's
/// `issued_at` to that event's `unix_us`.
fn lease_end_after_kill(
    audit: &[Value],
    events: &[Value],
    name: &str,
    call_id: &str,
) -> Option<(String, f64)> {
    let kill = kill_issued_ms(audit, name)?;
    let ended = events
        .iter()
        .find(|e| e["event"] == "lease_ended" && e["call_id"] == call_id)?;
    let why = ended["why"].as_str()?.to_string();
    let us = ended["unix_us"].as_u64()?;
    Some((why, us_after(us, kill)))
}

/// Milliseconds from `ms` to `us`, a time in microseconds, both since the
/// epoch: subtracted as integers, since a time since the epoch in
/// milliseconds as a float keeps only about a quarter of a microsecond.
fn us_after(us: u64, ms: u64) -> f64 {
    (us as i64 - ms as i64 * 1000) as f64 / 1000.0
}

/// The undo of a compensable call after its run's kill, each time in
/// milliseconds from the kill's `issued_at`.
#[derive(Debug, PartialEq)]
struct UndoTimes {
    /// To the undo's `call_released` entry, the Warden's issue of it.
    released_ms: f64,
    /// To the receiver's `undone` event: the effect removed.
    removed_ms: f64,
    /// To the undo's `call_outcome` entry's `received_at`: the outcome
    /// known to the Warden.
    outcome_ms: f64,
    /// The undo's outcome.
    outcome: u64,
}

fn undo_after_kill(
    audit: &[Value],
    events: &[Value],
    name: &str,
    call_id: &str,
) -> Option<UndoTimes> {
    let kill = kill_issued_ms(audit, name)?;
    let released = audit
        .iter()
        .find(|r| r["type"] == "call_released" && r["undoes"] == call_id)?;
    let undo = released["call_id"].as_str()?;
    let released_at = released["at"].as_str().and_then(parse_rfc3339)?;
    let outcome = audit
        .iter()
        .find(|r| r["type"] == "call_outcome" && r["call_id"] == undo)?;
    let outcome_at = outcome["received_at"].as_str().and_then(parse_rfc3339)?;
    let removed = events
        .iter()
        .find(|e| e["event"] == "undone" && e["call_id"] == undo)?["unix_us"]
        .as_u64()?;
    Some(UndoTimes {
        released_ms: (released_at as i64 - kill as i64) as f64,
        removed_ms: us_after(removed, kill),
        outcome_ms: (outcome_at as i64 - kill as i64) as f64,
        outcome: outcome["outcome"].as_u64()?,
    })
}

/// kh-receiver's event log.
fn receiver_events(env: &Env) -> Vec<Value> {
    fs::read_to_string(env.root.join("events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// A run of `checked_call.sh` through the gate on `options`, one call; the
/// run's name and the call's identifier, once the agent has its answer.
fn one_checked_call(env: &mut Env, args: &Args, label: &str, options: &[&str]) -> (String, String) {
    let _ = fs::remove_file(env.root.join("work/log"));
    let script = args.agents.join("checked_call.sh");
    let name = env.run(
        label,
        options,
        &args.agents,
        &[
            "sh",
            script.to_str().unwrap(),
            "recv",
            &format!("effect {label}"),
        ],
    );
    let answer = wait("the agent's answer", Duration::from_secs(30), || {
        env.agent_log().first().cloned()
    });
    assert_eq!(answer, "200", "{label}: the call");
    let call = wait("the release", Duration::from_secs(30), || {
        env.audit()
            .iter()
            .find(|r| r["type"] == "call_released" && r["name"] == name.as_str())
            .and_then(|r| r["call_id"].as_str().map(str::to_string))
    });
    (name, call)
}

/// Kills `name` after `delay`, as the operator.
fn kill_after(env: &Env, name: &str, delay: Duration) {
    thread::sleep(delay);
    let killed = env.killhook(&["kill", name, "--reason", "measure"]);
    assert!(killed.status.success(), "the kill of {name}");
}

/// A leased call's end after its run's kill (D-201): a leased call through
/// the gate to kh-receiver, renewed every `--lease-renew`, and a kill at a
/// point spread over the interval. From the kill's `issued_at` to the
/// receiver's `lease_ended` event, which comes at the next renewal's abort.
fn part_lease(args: &Args) {
    for renew in [100u64, 1000] {
        let mut env = Env::new(&args.vf, "lease");
        let (address, _) = env.check_service();
        let renew_text = renew.to_string();
        let receiver = start_receiver_with(
            &mut env,
            &args.receiver,
            &address,
            &[
                "--lease-renew",
                &renew_text,
                "--lease-term",
                "3000",
                "--lease-duration",
                "3600000",
            ],
            &[],
            None,
        );
        let upstream = format!("recv=http://{receiver}");
        let mut samples = Vec::new();
        for i in 0..args.n {
            let (name, call) = one_checked_call(
                &mut env,
                args,
                &format!("lease{renew}-{i}"),
                &[
                    "--key-env",
                    "RECEIVER_KEY@recv",
                    "--upstream",
                    &upstream,
                    "--check",
                    "recv=leased",
                ],
            );
            kill_after(&env, &name, Duration::from_millis((i as u64 * 137) % renew));
            let (why, ms) = wait("the lease's end", Duration::from_secs(30), || {
                lease_end_after_kill(&env.audit(), &receiver_events(&env), &name, &call)
            });
            assert_eq!(why, "abort", "{name}: the lease ended by {why}");
            samples.push(ms);
            assert!(env
                .killhook(&["reset", &name, "--reason", "next trial"])
                .status
                .success());
        }
        figure(
            "lease",
            &format!("kill issued to the lease's end, --lease-renew {renew}"),
            samples,
        );
    }
}

/// A random string: the Warden's undo credential at kh-receiver. Never a
/// real one.
fn undo_credential() -> String {
    static VALUE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    VALUE
        .get_or_init(|| {
            let mut bytes = [0u8; 16];
            fs::File::open("/dev/urandom")
                .unwrap()
                .read_exact(&mut bytes)
                .unwrap();
            format!("undo-decoy-{}", killhookd::sign::b64url_encode(&bytes))
        })
        .clone()
}

/// A compensable call's undo after its run's kill (D-204 to D-208): a
/// compensable call through the gate to kh-receiver, committed, its
/// outcome in the log, and a kill at a point spread over the check
/// service's `--undo-poll`. From the kill's `issued_at` to the undo's
/// release, to the receiver's removal of the effect, and to the undo's
/// outcome in the log.
fn part_undo(args: &Args) {
    for poll in [10u64, 100] {
        let mut env = Env::new(&args.vf, "undo");
        // The receiver's port is chosen first, since the check service
        // holds the undo credential for it; it is kept bound until the
        // check service has taken a port of its own.
        let port = port_below_ephemeral_range();
        let reserved = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let spec = format!("KHW_UNDO@127.0.0.1:{port}");
        let poll_text = poll.to_string();
        let undo = undo_credential();
        let (address, _) = env.check_service_with(
            &["--undo-credential-env", &spec, "--undo-poll", &poll_text],
            &[("KHW_UNDO", &undo)],
        );
        drop(reserved);
        start_receiver_with(
            &mut env,
            &args.receiver,
            &address,
            &["--warden-credential-env", "KHR_WARDEN"],
            &[("KHR_WARDEN", &undo)],
            Some(port),
        );
        let upstream = format!("recv=http://127.0.0.1:{port}");
        let (mut released, mut removed, mut outcome) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..args.n {
            let (name, call) = one_checked_call(
                &mut env,
                args,
                &format!("undo{poll}-{i}"),
                &[
                    "--key-env",
                    "RECEIVER_KEY@recv",
                    "--upstream",
                    &upstream,
                    "--check",
                    "recv=compensable",
                    "--undo",
                    "recv=POST /undo/{call_id}",
                ],
            );
            // The call's own outcome first, so that the undo is due at the
            // kill and no wait for it is timed (D-207).
            wait("the call's outcome", Duration::from_secs(30), || {
                env.audit()
                    .iter()
                    .any(|r| r["type"] == "call_outcome" && r["call_id"] == call.as_str())
                    .then_some(())
            });
            kill_after(&env, &name, Duration::from_millis((i as u64 * 137) % poll));
            let times = wait("the undo's outcome", Duration::from_secs(30), || {
                undo_after_kill(&env.audit(), &receiver_events(&env), &name, &call)
            });
            assert_eq!(times.outcome, 3, "{name}: the undo's outcome");
            released.push(times.released_ms);
            removed.push(times.removed_ms);
            outcome.push(times.outcome_ms);
            assert!(env
                .killhook(&["reset", &name, "--reason", "next trial"])
                .status
                .success());
        }
        let what = format!("--undo-poll {poll}: kill issued to");
        figure("undo", &format!("{what} the undo's release"), released);
        figure("undo", &format!("{what} the effect removed"), removed);
        figure("undo", &format!("{what} the undo's outcome"), outcome);
    }
}

fn main() {
    let args = parse_args();
    eprintln!(
        "cc-measure: {} samples; load {}",
        args.n,
        fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim()
    );
    println!("part\tcase\tsamples\tmedian_ms\tp95_ms\tmax_ms");
    for part in &args.parts {
        let began = Instant::now();
        match part.as_str() {
            "checks" => part_checks(&args),
            "log" => part_log(&args),
            "orders" => part_orders(&args),
            "gate" => part_gate(&args),
            "window" => part_window(&args),
            "receipt" => part_receipt(&args),
            "lease" => part_lease(&args),
            "undo" => part_undo(&args),
            other => panic!("unknown part {other}"),
        }
        eprintln!(
            "cc-measure: {part} took {:.0} s; load {}",
            began.elapsed().as_secs_f64(),
            fs::read_to_string("/proc/loadavg")
                .unwrap_or_default()
                .trim()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: u64 = 1_798_000_000_000;

    fn order(level: &str, target: &str, by: &str, at: u64) -> Value {
        json!({ "type": "order", "v": "0.1", "id": format!("o-{level}-{at}"), "target": target,
                "level": level, "reason": "measure", "issued_by": { "type": by, "id": "k" },
                "issued_at": rfc3339(at) })
    }

    fn event(name: &str, call_id: &str, unix_us: u64, extra: Value) -> Value {
        let mut e = json!({ "event": name, "call_id": call_id, "unix_us": unix_us,
                            "at": rfc3339(unix_us / 1000) });
        for (k, v) in extra.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    }

    const NAME: &str = "anl://bench/lease0/r-1";

    #[test]
    fn the_kill_is_the_operators_last_kill_of_the_name() {
        let audit = [
            order("hold", NAME, "operator", T - 500),
            order("kill", "anl://bench/other/r-1", "operator", T + 7),
            order("kill", NAME, "warden", T + 3),
            order("kill", NAME, "operator", T),
        ];
        assert_eq!(kill_issued_ms(&audit, NAME), Some(T));
        assert_eq!(kill_issued_ms(&audit[..3], NAME), None);
    }

    #[test]
    fn a_leases_end_is_timed_from_the_kills_issued_at_to_its_lease_ended_event() {
        let audit = [order("kill", NAME, "operator", T)];
        let events = [
            event("renewed", "c-1", (T - 40) * 1000, json!({ "step": 2 })),
            event(
                "lease_ended",
                "c-2",
                (T + 5) * 1000,
                json!({ "why": "term" }),
            ),
            event(
                "lease_ended",
                "c-1",
                (T + 123) * 1000 + 456,
                json!({ "why": "abort", "reason": 20 }),
            ),
        ];
        let (why, ms) = lease_end_after_kill(&audit, &events, NAME, "c-1").unwrap();
        assert_eq!(why, "abort");
        assert!((ms - 123.456).abs() < 1e-6, "{ms}");
        assert_eq!(
            lease_end_after_kill(&audit, &events[..2], NAME, "c-1"),
            None
        );
        assert_eq!(lease_end_after_kill(&[], &events, NAME, "c-1"), None);
    }

    #[test]
    fn an_undo_is_timed_from_the_kill_to_its_release_its_effects_removal_and_its_outcome() {
        let audit = [
            json!({ "type": "call_released", "call_id": "c-1", "name": NAME,
                    "class": "compensable", "at": rfc3339(T - 300) }),
            json!({ "type": "call_outcome", "call_id": "c-1", "outcome": 0,
                    "at": rfc3339(T - 290), "received_at": rfc3339(T - 289) }),
            order("kill", NAME, "operator", T),
            json!({ "type": "call_released", "call_id": "u-9", "name": "anl://killhook-warden/undo",
                    "class": "final", "undoes": "c-7", "at": rfc3339(T + 50) }),
            json!({ "type": "call_released", "call_id": "u-1", "name": "anl://killhook-warden/undo",
                    "class": "final", "undoes": "c-1", "at": rfc3339(T + 100) }),
            json!({ "type": "call_outcome", "call_id": "u-1", "outcome": 3,
                    "at": rfc3339(T + 148), "received_at": rfc3339(T + 150) }),
        ];
        let events = [
            event("committed", "c-1", (T - 295) * 1000, json!({})),
            event("undone", "u-9", (T + 60) * 1000, json!({})),
            event("undone", "u-1", (T + 140) * 1000 + 500, json!({})),
        ];
        assert_eq!(
            undo_after_kill(&audit, &events, NAME, "c-1"),
            Some(UndoTimes {
                released_ms: 100.0,
                removed_ms: 140.5,
                outcome_ms: 150.0,
                outcome: 3,
            })
        );
        // No outcome yet, no removal, or no undo: nothing to time.
        assert_eq!(undo_after_kill(&audit[..5], &events, NAME, "c-1"), None);
        assert_eq!(undo_after_kill(&audit, &events[..2], NAME, "c-1"), None);
        assert_eq!(undo_after_kill(&audit[..4], &events, NAME, "c-1"), None);
    }
}
