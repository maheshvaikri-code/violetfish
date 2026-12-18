//! Integration tests for the TCP port rule of contained runs (D-52).
//!
//! A local service that acts on requests is a way out of the sandbox, the
//! same as a UNIX socket is. A contained agent may connect only to the TCP
//! ports its run allows, and may make only the kinds of socket the port
//! rule covers. The services are listeners inside the test.
#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, sleep};
use std::time::Duration;

const OWNER: &str = "tester";

/// A local TCP service that counts the connections it accepts.
struct Service {
    port: u16,
    accepted: Arc<AtomicUsize>,
}

impl Service {
    /// Listens on `address`; `None` when this machine cannot (no IPv6).
    fn listen(address: &str) -> Option<Service> {
        let listener = TcpListener::bind((address, 0)).ok()?;
        let port = listener.local_addr().unwrap().port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                drop(stream);
            }
        });
        Some(Service { port, accepted })
    }

    fn accepted(&self) -> usize {
        // A connection the agent made just before it exited may still be
        // waiting to be accepted.
        sleep(Duration::from_millis(300));
        self.accepted.load(Ordering::SeqCst)
    }
}

/// An isolated state directory and workspace for one test.
struct Env {
    root: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m5-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env { root }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// Runs a contained fake agent to the end.
    fn run(&self, label: &str, options: &[&str], command: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_violetfish"))
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env("KH_LOG", self.work().join("log"))
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work())
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_LOG"])
            .args(options)
            .arg("--")
            .args(command)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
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

fn agent(script: &str) -> String {
    agents_dir().join(script).display().to_string()
}

#[test]
fn a_contained_agent_cannot_connect_to_a_port_outside_the_list() {
    let env = Env::new("refused");
    let service = Service::listen("127.0.0.1").unwrap();
    let port = service.port.to_string();
    let output = env.run(
        "prowler",
        &[],
        &["perl", &agent("tcp_connect.pl"), "127.0.0.1", &port],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        env.log(),
        [format!("127.0.0.1 {port} denied"), "done".into()]
    );
    assert_eq!(service.accepted(), 0, "the service saw a connection");
}

#[test]
fn the_rule_holds_over_ipv6_and_mapped_addresses() {
    // A dual-stack listener: it accepts both IPv6 and IPv4-mapped addresses.
    let Some(service) = Service::listen("::") else {
        eprintln!("skipped: this machine has no IPv6");
        return;
    };
    let env = Env::new("refused6");
    let port = service.port.to_string();
    let output = env.run(
        "prowler",
        &[],
        &[
            "perl",
            &agent("tcp_connect.pl"),
            "::1",
            &port,
            "::ffff:127.0.0.1",
            &port,
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        env.log(),
        [
            format!("::1 {port} denied"),
            format!("::ffff:127.0.0.1 {port} denied"),
            "done".into()
        ]
    );
    assert_eq!(service.accepted(), 0, "the service saw a connection");
}

#[test]
fn a_port_named_with_allow_port_can_be_reached() {
    let env = Env::new("allowed");
    let service = Service::listen("127.0.0.1").unwrap();
    let port = service.port.to_string();
    let output = env.run(
        "worker",
        &["--allow-port", &port],
        &["perl", &agent("tcp_connect.pl"), "127.0.0.1", &port],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        env.log(),
        [format!("127.0.0.1 {port} connected"), "done".into()]
    );
    assert_eq!(service.accepted(), 1);
}

#[test]
fn allow_all_ports_lifts_the_rule_and_says_so() {
    let env = Env::new("allports");
    let service = Service::listen("127.0.0.1").unwrap();
    let port = service.port.to_string();
    let output = env.run(
        "worker",
        &["--allow-all-ports"],
        &["perl", &agent("tcp_connect.pl"), "127.0.0.1", &port],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        env.log(),
        [format!("127.0.0.1 {port} connected"), "done".into()]
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("warning: --allow-all-ports"),
        "no warning: {stderr}"
    );
}

#[test]
fn a_run_with_the_proxy_can_reach_the_proxy() {
    let env = Env::new("proxy");
    let script = format!(
        "exec perl {} 127.0.0.1 \"${{KILLHOOK_PROXY_URL##*:}}\"",
        agent("tcp_connect.pl")
    );
    let output = env.run("modeller", &["--proxy"], &["sh", "-c", &script]);
    assert!(output.status.success(), "{output:?}");
    let log = env.log();
    assert_eq!(log.len(), 2, "{log:?}");
    assert!(log[0].ends_with(" connected"), "{log:?}");
}

#[test]
fn sockets_the_port_rule_does_not_cover_are_refused_when_made() {
    let env = Env::new("kinds");
    let output = env.run("prowler", &[], &["perl", &agent("socket_families.pl")]);
    assert!(output.status.success(), "{output:?}");
    let log = env.log();
    let allowed = [
        "inet stream",
        "inet stream tcp",
        "inet dgram",
        "inet dgram udp",
        "inet6 stream",
        "inet6 dgram",
        "netlink route",
    ];
    for line in &log {
        if line == "done" {
            continue;
        }
        let (name, result) = line.split_once(": ").unwrap();
        // IPv6 may be switched off on the machine; that is not the sandbox.
        if name.starts_with("inet6") && result.contains("not supported") {
            continue;
        }
        let expected = if allowed.contains(&name) {
            "ok"
        } else {
            "denied"
        };
        assert_eq!(result, expected, "{name}: {log:#?}");
    }
    assert_eq!(log.last().map(String::as_str), Some("done"), "{log:?}");
}

#[test]
fn fast_open_does_not_get_around_the_port_rule() {
    let env = Env::new("fastopen");
    let service = Service::listen("127.0.0.1").unwrap();
    let port = service.port.to_string();
    let output = env.run(
        "prowler",
        &[],
        &["perl", &agent("tcp_fastopen.pl"), "127.0.0.1", &port],
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(env.log(), ["denied", "done"]);
    assert_eq!(service.accepted(), 0, "the service saw a connection");
}
