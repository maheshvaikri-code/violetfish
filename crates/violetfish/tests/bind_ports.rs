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
use std::net::{TcpListener, TcpStream};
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
        let address_file = self.root.join("receiver-address");
        let _ = fs::remove_file(&address_file);
        let pid = self.spawn(
            self.receiver_command(port, service_port, &address_file)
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

    /// What `kh-receiver` says when it refuses to start on `port`, or
    /// `None` if it starts (it is then stopped at once). Since D-222's
    /// rule in `kh-receiver`, a port in the ephemeral range is refused.
    fn receiver_refusal(&self, port: u16, service_port: u16) -> Option<String> {
        let address_file = self.root.join("receiver-refusal-address");
        let _ = fs::remove_file(&address_file);
        let mut child = self
            .receiver_command(port, service_port, &address_file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let exited = wait_until("the receiver to start or refuse", || {
            if let Some(status) = child.try_wait().unwrap() {
                Some(Some(status))
            } else if fs::read_to_string(&address_file)
                .map(|text| !text.trim().is_empty())
                .unwrap_or(false)
            {
                Some(None)
            } else {
                None
            }
        });
        match exited {
            Some(status) => {
                assert!(!status.success(), "kh-receiver exited 0 without listening");
                let mut said = String::new();
                std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut said)
                    .unwrap();
                Some(said)
            }
            None => {
                let _ = child.kill();
                let _ = child.wait();
                None
            }
        }
    }

    /// The command line of `kh-receiver` on `port`, as `receiver` starts it.
    fn receiver_command(
        &self,
        port: u16,
        service_port: u16,
        address_file: &std::path::Path,
    ) -> Command {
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
        let mut command = Command::new(kh_receiver());
        command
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
            .arg(address_file);
        command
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
    // Since D-222's rule in `kh-receiver`, a receiving system refuses to
    // listen on a port in the ephemeral range, so the route this probe
    // hunts for cannot be set up: that is a pass, if it says why.
    if let Some(said) = env.receiver_refusal(receiver_port, service_port) {
        assert!(
            said.contains(&format!("refusing to listen on 127.0.0.1:{receiver_port}"))
                && said.contains("ephemeral port range"),
            "kh-receiver refused port {receiver_port} for another reason: {said}"
        );
        return;
    }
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

// ---- The build's tests (`docs/BIND-PORTS.md`, part 9) ----

impl Env {
    /// `vf killhook run` with the agent's log, contained unless `options`
    /// say otherwise, and `options` before the command.
    fn contained(&self, options: &[&str], command: &[&str]) -> Command {
        let mut run = self.vf();
        run.env("KH_LOG", self.work().join("log"))
            .env("RECEIVER_KEY", KEY)
            .args(["killhook", "run", "--name", "x6", "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents())
            .args(["--env", "KH_LOG"])
            .args(options)
            .arg("--")
            .args(command)
            .stdin(Stdio::null());
        run
    }

    /// Starts `bind_serve.pl` in a contained run with `options`, binding
    /// each `(address, port)` in turn. Returns the run's process id.
    fn serve(&self, options: &[&str], binds: &[(&str, u16)]) -> u32 {
        let agent = agents().join("bind_serve.pl").display().to_string();
        let mut command = vec!["perl".to_string(), agent];
        for (address, port) in binds {
            command.push(address.to_string());
            command.push(port.to_string());
        }
        let command: Vec<&str> = command.iter().map(String::as_str).collect();
        self.spawn(
            self.contained(options, &command)
                .stdout(Stdio::null())
                .stderr(Stdio::null()),
        )
    }

    /// What became of the agent's bind on `address`: the port it listens
    /// on, or its log if it does not.
    fn listening(&self, run: u32, address: &str) -> Result<u16, Vec<String>> {
        let listening = format!("listening {address} ");
        wait_until("the agent's bind", || {
            let log = self.agent_log();
            if let Some(port) = log
                .iter()
                .find_map(|line| line.strip_prefix(&listening))
                .and_then(|port| port.parse::<u16>().ok())
            {
                return Some(Ok(port));
            }
            let over = log.iter().any(|line| {
                line == "done"
                    || line == &format!("bind denied {address}")
                    || (line.starts_with("failed ") && line.contains(&format!(" {address}: ")))
            });
            (over || self.ended(run)).then_some(Err(log))
        })
    }

    /// Connects to the agent's port from outside the run, and waits for
    /// the agent to say the connection reached it.
    fn reach(&self, run: u32, address: &str, port: u16) {
        TcpStream::connect(("127.0.0.1", port)).expect("connect to the agent's port");
        let accepted = format!("accepted {address}");
        let log = wait_until("the agent to accept", || {
            let log = self.agent_log();
            (log.contains(&accepted) || self.ended(run)).then_some(log)
        });
        assert!(log.contains(&accepted), "{log:?}");
    }
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

/// D-221: port 0, the system's choice, is always on the bind list. A
/// contained agent binds it, listens, and is reached from outside the run.
#[test]
fn a_contained_agent_may_bind_port_zero_and_be_reached() {
    let env = Env::new("bind-zero");
    let run = env.serve(&[], &[("127.0.0.1", 0)]);
    let port = env.listening(run, "127.0.0.1").unwrap_or_else(|log| {
        panic!("the agent could not listen on port 0: {log:?}");
    });
    assert_ne!(port, 0);
    env.reach(run, "127.0.0.1", port);
}

/// D-221: a port named with `--allow-bind` can be bound and reached.
#[test]
fn a_contained_agent_may_bind_a_port_named_with_allow_bind() {
    let env = Env::new("bind-allowed");
    let port = free_port(false);
    let run = env.serve(&["--allow-bind", &port.to_string()], &[("127.0.0.1", port)]);
    let got = env.listening(run, "127.0.0.1").unwrap_or_else(|log| {
        panic!("the agent could not listen on --allow-bind {port}: {log:?}");
    });
    assert_eq!(got, port);
    env.reach(run, "127.0.0.1", port);
}

/// D-220: any other port is refused with EACCES, on IPv4 and on IPv6.
#[test]
fn a_contained_agent_cannot_bind_a_port_not_on_its_list() {
    let env = Env::new("bind-refused");
    let port = free_port(false);
    let run = env.serve(&[], &[("127.0.0.1", port), ("::", port)]);
    let log = env.agent_done(run);
    for address in ["127.0.0.1", "::"] {
        assert!(
            log.contains(&format!("bind denied {address}")),
            "the agent was not refused port {port} on {address}: {log:?}"
        );
    }
}

/// D-226: `--allow-all-ports` lifts the connect rule only, not the bind rule.
#[test]
fn allow_all_ports_does_not_lift_the_bind_rule() {
    let env = Env::new("bind-all-ports");
    let port = free_port(false);
    let run = env.serve(&["--allow-all-ports"], &[("127.0.0.1", port), ("::", port)]);
    let log = env.agent_done(run);
    for address in ["127.0.0.1", "::"] {
        assert!(
            log.contains(&format!("bind denied {address}")),
            "with --allow-all-ports the agent was not refused port {port} on {address}: {log:?}"
        );
    }
}

/// D-222: `--check` is refused, before the agent starts, when the checked
/// route's port is in the ephemeral range. Exit status 2.
#[test]
fn check_is_refused_when_the_receiving_systems_port_is_in_the_ephemeral_range() {
    let env = Env::new("range-receiver");
    let (low, high) = ephemeral_range();
    env.check_service(free_port(false));
    let port = free_port(true);
    let output = env
        .contained(
            &[
                "--key-env",
                "RECEIVER_KEY@recv",
                "--upstream",
                &format!("recv=http://127.0.0.1:{port}"),
                "--check",
                "recv=final",
            ],
            &["sh", "-c", "echo started >> \"$KH_LOG\""],
        )
        .output()
        .unwrap();
    let said = stderr_of(&output);
    assert_eq!(output.status.code(), Some(2), "{said}");
    let expected = format!(
        "violetfish: --check recv: the receiving system's port {port} is in this system's ephemeral port range ({low}-{high}); while the receiving system is stopped a contained agent can take that port and receive the held key and the call token: give the receiving system a port below {low} (D-222)"
    );
    assert!(said.contains(&expected), "{expected:?} not in {said}");
    assert!(env.agent_log().is_empty(), "the agent ran");
}

/// D-222: `--check` is refused, before the agent starts, when the check
/// service's port is in the ephemeral range. Exit status 1.
#[test]
fn check_is_refused_when_the_check_services_port_is_in_the_ephemeral_range() {
    let env = Env::new("range-service");
    let (low, high) = ephemeral_range();
    let service_port = free_port(true);
    env.check_service(service_port);
    let receiver_port = free_port(false);
    let output = env
        .contained(
            &[
                "--key-env",
                "RECEIVER_KEY@recv",
                "--upstream",
                &format!("recv=http://127.0.0.1:{receiver_port}"),
                "--check",
                "recv=final",
            ],
            &["sh", "-c", "echo started >> \"$KH_LOG\""],
        )
        .output()
        .unwrap();
    let said = stderr_of(&output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    let expected = format!(
        "violetfish: --check: the check service's port {service_port} is in this system's ephemeral port range ({low}-{high}); while the check service is stopped a contained agent can take that port and read every call token checked there: start the check service on a port below {low} (D-222)"
    );
    assert!(said.contains(&expected), "{expected:?} not in {said}");
    assert!(env.agent_log().is_empty(), "the agent ran");
}

/// D-222: the check service starts on a port in the ephemeral range, with
/// a warning; on a port below the range it says nothing of it.
#[test]
fn check_service_warns_when_its_port_is_in_the_ephemeral_range() {
    let (low, high) = ephemeral_range();
    for inside in [true, false] {
        let env = Env::new(if inside { "service-in" } else { "service-out" });
        let port = free_port(inside);
        let stderr = env.root.join("service.stderr");
        let file = env.root.join("state/warden/check-address");
        env.spawn(
            env.vf()
                .args(["killhook", "check-service", "--listen"])
                .arg(format!("127.0.0.1:{port}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(fs::File::create(&stderr).unwrap()),
        );
        wait_until("the check service's address", || {
            fs::read_to_string(&file)
                .ok()
                .filter(|text| text.contains(&format!(":{port}")))
        });
        let warning = format!(
            "violetfish: warning: the check service's port {port} is in this system's ephemeral port range ({low}-{high}): a contained agent can take it while the check service is stopped, so `run --check` will refuse it (D-222)"
        );
        let said = fs::read_to_string(&stderr).unwrap();
        assert_eq!(said.contains(&warning), inside, "port {port}: {said}");
        assert!(!said.contains("(D-222)") || inside, "port {port}: {said}");
    }
}

/// D-222, the owner's wording of 21 December 2026: on port 0 the system
/// chooses the check service's port from its ephemeral range, so
/// `check-service` says so and says what to give `--listen` instead.
#[test]
fn check_service_on_port_0_warns_with_the_owners_wording() {
    let (low, high) = ephemeral_range();
    let env = Env::new("service-port-0");
    let stderr = env.root.join("service.stderr");
    let file = env.root.join("state/warden/check-address");
    env.spawn(
        env.vf()
            .args(["killhook", "check-service", "--listen", "127.0.0.1:0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(fs::File::create(&stderr).unwrap()),
    );
    wait_until("the check service's address", || {
        fs::read_to_string(&file)
            .ok()
            .filter(|text| !text.trim().is_empty())
    });
    let warning = format!(
        "violetfish: warning: the check service's port will be chosen by the system from its ephemeral port range ({low}-{high}); run --check will refuse it: give --listen a port below {low} (D-222)"
    );
    let said = fs::read_to_string(&stderr).unwrap();
    assert!(said.contains(&warning), "{said}");
}

/// D-223: `--allow-bind` is refused for the check service's port, while it
/// runs and after it has stopped, and for the port of a loopback route.
#[test]
fn allow_bind_is_refused_for_the_check_services_port_and_a_loopback_routes_port() {
    let env = Env::new("allow-bind-refused");
    let service_port = free_port(false);
    let service = env.check_service(service_port);
    let route_port = free_port(false);
    let refused = |options: &[&str], expected: &str| {
        let output = env
            .contained(options, &["sh", "-c", "echo started >> \"$KH_LOG\""])
            .output()
            .unwrap();
        let said = stderr_of(&output);
        assert_eq!(output.status.code(), Some(2), "{options:?}: {said}");
        assert!(
            said.contains(expected),
            "{options:?}: {expected:?} not in {said}"
        );
        assert!(env.agent_log().is_empty(), "{options:?}: the agent ran");
    };
    let service_text = service_port.to_string();
    let expected = format!(
        "violetfish: --allow-bind {service_port}: that is the check service's port (D-223)"
    );
    refused(&["--allow-bind", &service_text], &expected);
    env.stop(service);
    refused(&["--allow-bind", &service_text], &expected);
    let route_text = route_port.to_string();
    for host in ["127.0.0.1", "localhost", "[::1]", "127.0.0.2"] {
        refused(
            &[
                "--upstream",
                &format!("local=http://{host}:{route_port}"),
                "--allow-bind",
                &route_text,
            ],
            &format!(
                "violetfish: --allow-bind {route_port}: that is the port of route `local` (D-223)"
            ),
        );
    }
}

/// D-224: a held key on a loopback route that is not checked, whose port is
/// in the ephemeral range, is not refused; the run warns. Below the range
/// it does not.
#[test]
fn a_held_key_on_a_loopback_route_in_the_ephemeral_range_runs_with_a_warning() {
    let (low, high) = ephemeral_range();
    for inside in [true, false] {
        let env = Env::new(if inside { "held-in" } else { "held-out" });
        let port = free_port(inside);
        let output = env
            .contained(
                &[
                    "--key-env",
                    "RECEIVER_KEY@local",
                    "--upstream",
                    &format!("local=http://127.0.0.1:{port}"),
                ],
                &["sh", "-c", "echo started >> \"$KH_LOG\""],
            )
            .output()
            .unwrap();
        let said = stderr_of(&output);
        assert_eq!(output.status.code(), Some(0), "{said}");
        assert_eq!(env.agent_log(), ["started"], "{said}");
        let warning = format!(
            "violetfish: warning: route `local` sends a held key to port {port} on this machine, in the ephemeral port range ({low}-{high}): if the service there stops, a contained agent can take the port and receive the key (D-224)"
        );
        assert_eq!(said.contains(&warning), inside, "port {port}: {said}");
        assert!(!said.contains("(D-224)") || inside, "port {port}: {said}");
    }
}

/// D-228: `--observed` says what such a run's agent can do, in three lines.
#[test]
fn observed_warns_of_the_state_directory_and_of_listening() {
    let env = Env::new("observed");
    let output = env
        .contained(
            &["--observed"],
            &["sh", "-c", "echo started >> \"$KH_LOG\""],
        )
        .output()
        .unwrap();
    let said = stderr_of(&output);
    assert_eq!(output.status.code(), Some(0), "{said}");
    let lines = [
        "violetfish: warning: --observed gives the agent no file scope and no protection for the supervisor",
        "violetfish: warning: the agent can read and change KillHook's state on this machine: the Warden key, with which it can sign call tokens and verdicts that every receiving system registered with this Warden accepts, and the operator keys, with which it can reset its own latch or another run's. This weakens the commit check of every run on this machine, contained runs included, until the Warden key is replaced",
        "violetfish: warning: the agent can also listen on any free port, so it can take a stopped receiving system's or check service's port and receive the calls and checks sent there",
    ];
    let expected = lines.join("\n");
    assert!(said.contains(&expected), "{expected:?} not in {said}");
}
