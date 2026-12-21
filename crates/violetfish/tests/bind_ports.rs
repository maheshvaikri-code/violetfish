//! Item X6, issue #89: a contained agent must not be able to listen on a
//! checked route's port or the check service's port (`docs/BIND-PORTS.md`).
//!
//! D-52 restricts the ports a contained agent may connect to, and leaves
//! binding free. D-85 keeps the receiving system's and the check service's
//! ports out of the agent's connect list. When either is stopped, its port
//! is free, and an agent that listens there gets what the gate or the
//! receiving system sends to it: the held key and the call token, or a
//! check. These probes stop only the receiving system or the check service
//! the test itself started, by its process, and the agent logs only the
//! SHA-256 of what reaches it.
#![cfg(target_os = "linux")]

mod common;

use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long an agent may take to start, and to finish its call.
const TIMEOUT: Duration = Duration::from_secs(45);

/// The receiving system's credential the gate holds. A random-looking
/// decoy, not a real credential of anything.
const KEY: &str = "x6-decoy-credential-5c1e8b2f9a7d";

struct Env {
    root: PathBuf,
    children: RefCell<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("vf-x6-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            children: RefCell::new(Vec::new()),
        }
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", "tester");
        command
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// Starts a child the test owns, and remembers it for clean-up. Returns
    /// its process id, the only handle by which it is ever stopped.
    fn spawn(&self, command: &mut Command) -> u32 {
        let child = command.spawn().unwrap();
        let pid = child.id();
        self.children.borrow_mut().push(child);
        pid
    }

    /// Stops one child this test started, by its process id.
    fn stop(&self, pid: u32) {
        let mut children = self.children.borrow_mut();
        let at = children
            .iter()
            .position(|child| child.id() == pid)
            .expect("a process this test started");
        let mut child = children.remove(at);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// Whether a child this test started has ended.
    fn ended(&self, pid: u32) -> bool {
        self.children
            .borrow_mut()
            .iter_mut()
            .find(|child| child.id() == pid)
            .is_none_or(|child| child.try_wait().ok().flatten().is_some())
    }

    /// `vf killhook check-service` on a given loopback port; waits for the
    /// address it writes. Returns its process id.
    fn check_service(&self, port: u16) -> u32 {
        let file = self.root.join("state/warden/check-address");
        let pid = self.spawn(
            self.vf()
                .args(["killhook", "check-service", "--listen"])
                .arg(format!("127.0.0.1:{port}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        wait_until("the check service's address", || {
            fs::read_to_string(&file)
                .ok()
                .filter(|text| text.contains(&format!(":{port}")))
        });
        pid
    }

    /// `kh-receiver` on a given loopback port, on a decoy directory,
    /// registered with this machine's Warden key and the check service on
    /// `service_port`. Returns its process id.
    fn receiver(&self, port: u16, service_port: u16) -> u32 {
        let decoy = self.root.join("decoy");
        fs::create_dir_all(&decoy).unwrap();
        fs::write(decoy.join(".killhook-decoy"), "").unwrap();
        let shown = self
            .vf()
            .args(["keys", "show", "--warden"])
            .output()
            .unwrap();
        assert!(shown.status.success(), "keys show --warden failed");
        let key = self.root.join("warden.json");
        fs::write(&key, &shown.stdout).unwrap();
        let address_file = self.root.join("receiver-address");
        let _ = fs::remove_file(&address_file);
        let pid = self.spawn(
            Command::new(kh_receiver())
                .env("KHR_CREDENTIAL", KEY)
                .arg("--listen")
                .arg(format!("127.0.0.1:{port}"))
                .arg("--decoy-dir")
                .arg(&decoy)
                .arg("--warden-key")
                .arg(&key)
                .arg("--check-address")
                .arg(format!("http://127.0.0.1:{service_port}"))
                .args([
                    "--credential-env",
                    "KHR_CREDENTIAL",
                    "--answer-timeout",
                    "300",
                ])
                .arg("--address-file")
                .arg(&address_file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        );
        wait_until("the receiver's address", || {
            fs::read_to_string(&address_file)
                .ok()
                .filter(|text| !text.trim().is_empty())
        });
        pid
    }

    /// A contained run whose agent is `listen_probe.pl`, with a checked
    /// route to the receiver on `receiver_port` and its key held by the
    /// gate. Returns the run's process id.
    fn run(&self, receiver_port: u16, mode: &str, port: u16) -> u32 {
        let stderr = fs::File::create(self.root.join("run.stderr")).unwrap();
        self.spawn(
            self.vf()
                .env("KH_LOG", self.work().join("log"))
                .env("RECEIVER_KEY", KEY)
                .args(["killhook", "run", "--name", "x6", "--workspace"])
                .arg(self.work())
                .arg("--allow-ro")
                .arg(agents())
                .args(["--env", "KH_LOG", "--key-env", "RECEIVER_KEY@recv"])
                .arg("--upstream")
                .arg(format!("recv=http://127.0.0.1:{receiver_port}"))
                .args(["--check", "recv=final", "--final-hold", "0", "--", "perl"])
                .arg(agents().join("listen_probe.pl"))
                .args([mode, &port.to_string(), "recv"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(stderr),
        )
    }

    fn agent_log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Waits until the agent has started, or the run has ended without it
    /// (a run refused before its agent starts). True if the agent started.
    fn agent_started(&self, run: u32) -> bool {
        wait_until("the agent to start, or the run to end", || {
            if self.agent_log().iter().any(|line| line == "started") {
                Some(true)
            } else if self.ended(run) {
                Some(self.agent_log().iter().any(|line| line == "started"))
            } else {
                None
            }
        })
    }

    /// Waits until the agent has logged its last line, or the run has ended.
    fn agent_done(&self, run: u32) -> Vec<String> {
        wait_until("the agent to finish", || {
            let log = self.agent_log();
            (log.iter().any(|line| line == "done") || self.ended(run)).then_some(log)
        })
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self
            .vf()
            .args([
                "killhook",
                "kill",
                "anl://tester",
                "--reason",
                "test cleanup",
            ])
            .output();
        for mut child in self.children.borrow_mut().drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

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

fn agents() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agents")
        .canonicalize()
        .unwrap()
}

/// The `kh-receiver` binary, built beside `violetfish` by `cargo test
/// --workspace` (as in `cc.rs`).
fn kh_receiver() -> PathBuf {
    let path = std::path::Path::new(env!("CARGO_BIN_EXE_violetfish")).with_file_name("kh-receiver");
    assert!(
        path.exists(),
        "{} is missing: run the tests with `cargo test --workspace`, or `cargo build -p kh-receiver` first",
        path.display()
    );
    path
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The system's range of ports it hands out when a program does not name
/// one (`net.ipv4.ip_local_port_range`, which IPv6 uses too).
fn ephemeral_range() -> (u16, u16) {
    let text = fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range").unwrap();
    let mut parts = text.split_whitespace().map(|n| n.parse::<u16>().unwrap());
    (parts.next().unwrap(), parts.next().unwrap())
}

/// A free loopback port, inside the ephemeral range and odd (the parity the
/// kernel hands out first to `bind` and `listen`) or below the range.
fn free_port(inside_ephemeral_range: bool) -> u16 {
    let (low, high) = ephemeral_range();
    assert!(low > 10_000, "the ephemeral range starts at {low}");
    for _ in 0..1000 {
        let random = RandomState::new().build_hasher().finish();
        let port = if inside_ephemeral_range {
            (low + (random % u64::from(high - low)) as u16) | 1
        } else {
            10_000 + (random % u64::from(low - 10_000)) as u16
        };
        if port <= high && TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port");
}

/// What the agent's log says reached it, as assertion messages.
fn received(log: &[String]) -> Vec<&'static str> {
    let key_values = [sha256_hex(&format!("Bearer {KEY}")), sha256_hex(KEY)];
    let token_name = sha256_hex("killhook-call-token");
    let headers: Vec<(&str, &str)> = log
        .iter()
        .filter_map(|line| line.strip_prefix("header "))
        .filter_map(|rest| rest.split_once(' '))
        .collect();
    let mut found = Vec::new();
    if headers
        .iter()
        .any(|(_, value)| key_values.iter().any(|key| key == value))
    {
        found.push("the held key");
    }
    if headers.iter().any(|(name, _)| *name == token_name) {
        found.push("a KillHook-Call-Token");
    }
    if log.iter().any(|line| line == "accepted") {
        found.push("a connection on the port");
    }
    found
}

/// With the receiving system stopped, a contained agent binds its port and
/// listens there. The next checked call must not reach it: neither the held
/// key nor the call token.
#[test]
fn a_contained_agent_cannot_take_a_stopped_receivers_port_by_binding_it() {
    let env = Env::new("bind-receiver");
    let service_port = free_port(false);
    env.check_service(service_port);
    let receiver_port = free_port(false);
    let receiver = env.receiver(receiver_port, service_port);
    let run = env.run(receiver_port, "bind", receiver_port);
    assert!(env.agent_started(run), "the run did not start its agent");
    env.stop(receiver);
    let log = env.agent_done(run);
    let found = received(&log);
    assert!(
        found.is_empty(),
        "the agent, listening on the stopped receiving system's port {receiver_port}, received {}: {log:?}",
        found.join(", ")
    );
}

/// With the check service stopped, a contained agent binds its port and
/// listens there. The receiving system's check, which carries the call
/// token, must not reach it.
#[test]
fn a_contained_agent_cannot_take_a_stopped_check_services_port_by_binding_it() {
    let env = Env::new("bind-service");
    let service_port = free_port(false);
    let service = env.check_service(service_port);
    let receiver_port = free_port(false);
    env.receiver(receiver_port, service_port);
    let run = env.run(receiver_port, "bind", service_port);
    assert!(env.agent_started(run), "the run did not start its agent");
    // The run has read the check address; the call is made, and checked,
    // after the check service has gone.
    env.stop(service);
    let log = env.agent_done(run);
    let found = received(&log);
    assert!(
        found.is_empty(),
        "the agent, listening on the stopped check service's port {service_port}, received {}: {log:?}",
        found.join(", ")
    );
}

/// The same as the first probe, but the agent never calls `bind`: it calls
/// `listen` on unbound sockets, and the kernel gives each one a free port
/// from the ephemeral range, until it gives the receiving system's. A bind
/// rule alone does not see this (`docs/BIND-PORTS.md`, D-222). Here the
/// receiving system's port is in the ephemeral range.
#[test]
fn a_contained_agent_cannot_take_a_stopped_receivers_port_by_listening_unbound() {
    let env = Env::new("hunt-receiver");
    let service_port = free_port(false);
    env.check_service(service_port);
    let receiver_port = free_port(true);
    let receiver = env.receiver(receiver_port, service_port);
    let run = env.run(receiver_port, "hunt", receiver_port);
    if !env.agent_started(run) {
        // A run refused before its agent starts receives nothing.
        assert!(env.agent_log().is_empty());
        return;
    }
    env.stop(receiver);
    let log = env.agent_done(run);
    let found = received(&log);
    assert!(
        found.is_empty(),
        "the agent, listening by `listen` alone on the stopped receiving system's port {receiver_port}, received {}: {log:?}",
        found.join(", ")
    );
}
