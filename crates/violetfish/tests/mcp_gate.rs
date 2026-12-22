//! The call token in MCP `_meta` at the gate (item X3, part X3a,
//! `docs/MCP-CALL-TOKEN.md`): `run --mcp` is refused before the agent starts
//! wherever the commit check could not hold (D-191, D-75, D-79, D-85).
//!
//! The gate's behaviour toward a server is tested in `killhookd`'s proxy
//! module against a stub MCP server; the gate and the reference server
//! together are tested elsewhere.
#![cfg(unix)]

mod common;

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

struct Env {
    root: PathBuf,
    services: Vec<Child>,
    /// A random credential for the MCP route, never a real one.
    key: String,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("vf-mcp-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        let mut seed = [0u8; 16];
        fs::File::open("/dev/urandom")
            .unwrap()
            .read_exact(&mut seed)
            .unwrap();
        let key = seed.iter().map(|b| format!("{b:02x}")).collect();
        Env {
            root,
            services: Vec::new(),
            key,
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
            .env("USER", "tester");
        command
    }

    /// Starts the check service on a port below the ephemeral range (D-222
    /// refuses `--check` with one in it), and returns its port. Another
    /// process may take the port first: then it tries another.
    fn check_service(&mut self) -> u16 {
        let file = self.state().join("warden/check-address");
        for _ in 0..5 {
            let _ = fs::remove_file(&file);
            let port = common::free_port_below_ephemeral_range();
            let mut child = self
                .vf()
                .args(["killhook", "check-service", "--listen"])
                .arg(format!("127.0.0.1:{port}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let started = loop {
                if fs::read_to_string(&file)
                    .map(|text| {
                        text.trim()
                            .trim_end_matches('/')
                            .ends_with(&format!(":{port}"))
                    })
                    .unwrap_or(false)
                {
                    break true;
                }
                if child.try_wait().ok().flatten().is_some() {
                    break false;
                }
                assert!(Instant::now() < deadline, "no check address");
                sleep(Duration::from_millis(20));
            };
            self.services.push(child);
            if started {
                return port;
            }
        }
        panic!("the check service did not start");
    }

    /// `vf killhook run` with a held key for the `tools` route and `options`;
    /// the agent, if it ever starts, writes a file in the workspace.
    fn run(&self, options: &[&str]) -> Output {
        self.vf()
            .env("MCP_KEY", &self.key)
            .args(["killhook", "run", "--name", "mcp", "--workspace"])
            .arg(self.work())
            .args(options)
            .args(["--", "sh", "-c", "echo started > started"])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn agent_started(&self) -> bool {
        self.work().join("started").exists()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // Only the services this test started, by their own handles.
        for mut service in self.services.drain(..) {
            let _ = service.kill();
            let _ = service.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A loopback port where a stub MCP server listens, counting connections:
/// none may arrive when a run is refused.
struct Stub {
    port: u16,
    connections: Arc<AtomicUsize>,
}

impl Stub {
    fn start() -> Stub {
        // Below the ephemeral range: D-222 refuses a checked route with a
        // port in it before the checks this file is about.
        let listener = common::listener_below_ephemeral_range();
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&connections);
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                counted.fetch_add(1, Ordering::SeqCst);
                drop(connection);
            }
        });
        Stub { port, connections }
    }

    fn url(&self) -> String {
        format!("tools=http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// D-191, D-75, D-79, D-85, D-196: `--mcp` is refused before the agent
/// starts without `--check` on its route, and wherever `--check` could not
/// hold: with `--observed`, off Linux, without a held key for the route,
/// with `leased` or `compensable`, or with the server's or the check
/// service's port reachable by the agent. Nothing reaches the server.
#[test]
fn mcp_is_refused_before_the_agent_starts_where_the_check_could_not_hold() {
    let mut env = Env::new("refused");
    let stub = Stub::start();
    let upstream = stub.url();
    let service_port = env.check_service().to_string();
    let server_port = stub.port.to_string();
    let refused = |options: &[&str], expected: &str| {
        let output = env.run(options);
        assert_ne!(output.status.code(), Some(0), "{options:?}");
        let said = text(&output);
        // Off Linux, --check may be refused first as Linux-only (D-75).
        let linux_only = !cfg!(target_os = "linux") && said.contains("--check is Linux-only");
        assert!(
            said.contains(expected) || linux_only,
            "{options:?}: {expected:?} not in {said}"
        );
        assert!(!env.agent_started(), "{options:?}: the agent ran");
        assert_eq!(stub.seen(), 0, "{options:?}: the server was reached");
    };
    let keyed = ["--upstream", &upstream, "--key-env", "MCP_KEY@tools"];
    let with = |more: &[&'static str]| -> Vec<&str> {
        let mut options: Vec<&str> = keyed.to_vec();
        options.extend_from_slice(more);
        options
    };

    // D-75: off Linux, refused however well formed.
    if !cfg!(target_os = "linux") {
        refused(
            &with(&["--check", "tools=final", "--mcp", "tools"]),
            "--check is Linux-only",
        );
    }
    // D-191: --mcp without --check on the same route.
    refused(
        &with(&["--mcp", "tools"]),
        "--mcp tools needs --check tools",
    );
    refused(
        &with(&["--mcp", "other", "--check", "tools=final"]),
        "--mcp other needs --check other",
    );
    refused(
        &with(&["--check", "tools=final", "--mcp", "tools", "--mcp", "tools"]),
        "--mcp tools: given twice",
    );
    // D-196: the drain needs --mcp, and a length of at least 1 ms.
    refused(
        &with(&["--check", "tools=final", "--mcp-drain", "1000"]),
        "--mcp-drain needs --mcp",
    );
    for bad in ["0", "soon", "-5"] {
        let mut options = with(&["--check", "tools=final", "--mcp", "tools", "--mcp-drain"]);
        options.push(bad);
        refused(&options, "--mcp-drain");
    }
    // D-79: only pending and final.
    refused(
        &with(&["--check", "tools=leased", "--mcp", "tools"]),
        "not implemented",
    );
    refused(
        &with(&["--check", "tools=compensable", "--mcp", "tools"]),
        "not implemented",
    );
    // D-75: a contained run, with a held key for the route.
    refused(
        &with(&["--check", "tools=final", "--mcp", "tools", "--observed"]),
        "--observed",
    );
    refused(
        &[
            "--upstream",
            &upstream,
            "--check",
            "tools=final",
            "--mcp",
            "tools",
        ],
        "--key-env",
    );
    // D-85: the agent must not reach the server or the check service.
    let mut options = with(&["--check", "tools=final", "--mcp", "tools", "--allow-port"]);
    options.push(&server_port);
    refused(&options, &server_port);
    let mut options = with(&["--check", "tools=final", "--mcp", "tools", "--allow-port"]);
    options.push(&service_port);
    refused(&options, &service_port);
    refused(
        &with(&[
            "--check",
            "tools=final",
            "--mcp",
            "tools",
            "--allow-all-ports",
        ]),
        "--allow-all-ports",
    );
    for port in ["80", "443", "53"] {
        let url = format!("tools=http://127.0.0.1:{port}");
        refused(
            &[
                "--upstream",
                &url,
                "--key-env",
                "MCP_KEY@tools",
                "--check",
                "tools=final",
                "--mcp",
                "tools",
            ],
            port,
        );
    }
    // D-76: never on a provider's route.
    refused(
        &[
            "--key-env",
            "MCP_KEY@anthropic",
            "--check",
            "anthropic=final",
            "--mcp",
            "anthropic",
        ],
        "anthropic",
    );
}
