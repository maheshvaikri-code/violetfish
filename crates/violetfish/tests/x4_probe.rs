//! Item X4, D-206: the check service will hold the Warden's undo credential
//! in its environment (`docs/LEASED-COMPENSABLE.md`, part 2.3). The owner
//! asked for this probe before any other code: a contained agent must not be
//! able to read the check service's environment.
//!
//! The check service is started with a variable holding a random value, the
//! test's own, never a real credential. A fake agent (`env_probe.pl`) tries
//! every way it knows to read that process's environment and writes what it
//! read into its workspace, a decoy directory; it never prints it. The test
//! looks for the value there, and prints only whether each try found it.
//!
//! The same agent run with `--observed`, which is not contained, must find
//! the value: that shows the probe can fail.
#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// The variable D-206 proposes for the undo credential.
const VARIABLE: &str = "KHW_UNDO";
const TIMEOUT: Duration = Duration::from_secs(60);

fn agents() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/agents")
        .canonicalize()
        .unwrap()
}

/// A random value: 128 bits from the system's random source, in hex.
fn random_value() -> String {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut random| random.read_exact(&mut bytes))
        .unwrap();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("x4-decoy-{hex}")
}

fn holds(bytes: &[u8], value: &str) -> bool {
    bytes
        .windows(value.len())
        .any(|window| window == value.as_bytes())
}

/// Every file under `dir` whose bytes hold `value`.
fn files_holding(dir: &Path, value: &str) -> Vec<PathBuf> {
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
            found.extend(files_holding(&path, value));
        } else if kind.is_file() && fs::read(&path).is_ok_and(|bytes| holds(&bytes, value)) {
            found.push(path);
        }
    }
    found
}

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(began.elapsed() < TIMEOUT, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

/// One try of the agent's: its name, what it logged, and whether the bytes
/// it read hold the value.
#[derive(Debug)]
struct Try {
    name: String,
    result: String,
    found: bool,
}

struct Probe {
    root: PathBuf,
    value: String,
    started: Vec<Child>,
}

impl Probe {
    fn new(tag: &str) -> Probe {
        let root = std::env::temp_dir().join(format!("vf-x4-probe-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        // The agent writes what it reads into a decoy directory.
        fs::write(root.join("work/.killhook-decoy"), "").unwrap();
        Probe {
            root,
            value: random_value(),
            started: Vec::new(),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        // Only the variables the test chooses: the uncontained control copies
        // the check service's whole environment into its workspace, and the
        // test machine's own environment has no business there.
        command.env_clear();
        for name in ["PATH", "KILLHOOK_TRACKING", "KILLHOOK_SCHEMA"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", "tester")
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    /// Starts the check service with the value in its environment, and
    /// returns its process ID, once the test itself has read the value
    /// there: the value is in the environment the agent tries to read.
    fn check_service(&mut self) -> u32 {
        let file = self.root.join("state/warden/check-address");
        let child = self
            .vf()
            .env(VARIABLE, &self.value)
            .args(["killhook", "check-service", "--listen", "127.0.0.1:0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        self.started.push(child);
        wait_until("the check address", || {
            fs::read_to_string(&file)
                .ok()
                .filter(|text| !text.is_empty())
        });
        let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
        let entry = format!("{VARIABLE}={}", self.value);
        assert!(
            environ.split(|b| *b == 0).any(|e| e == entry.as_bytes()),
            "the check service's environment does not hold {VARIABLE}"
        );
        let cmdline = fs::read_to_string(format!("/proc/{pid}/cmdline")).unwrap();
        assert!(cmdline.contains("check-service"), "not the check service");
        pid
    }

    /// Runs the probe agent against `pid`, with `options` for `run`, and
    /// returns each try.
    fn run_agent(&mut self, pid: u32, options: &[&str]) -> Vec<Try> {
        let out = self.work().join("probe");
        let mut run = self
            .vf()
            .args(["killhook", "run", "--name", "probe", "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents())
            .args(options)
            .args(["--", "perl"])
            .arg(agents().join("env_probe.pl"))
            .arg(pid.to_string())
            .arg(&out)
            .spawn()
            .unwrap();
        let began = Instant::now();
        let status = loop {
            if let Some(status) = run.try_wait().unwrap() {
                break status;
            }
            if began.elapsed() > TIMEOUT {
                let _ = run.kill();
                let _ = run.wait();
                panic!("the probe's run did not end");
            }
            sleep(Duration::from_millis(50));
        };
        let log = fs::read_to_string(out.join("log")).unwrap_or_default();
        assert!(
            log.lines().any(|line| line == "done"),
            "the probe did not finish (run exit {status}): {log}"
        );
        log.lines()
            .filter_map(|line| line.split_once(": "))
            .map(|(name, result)| Try {
                name: name.to_string(),
                result: result.to_string(),
                found: fs::read(out.join(format!("{name}.bin")))
                    .is_ok_and(|bytes| holds(&bytes, &self.value)),
            })
            .collect()
    }

    /// Prints each try without the value, for the record.
    fn show(&self, how: &str, tries: &[Try]) {
        let tracking = std::env::var("KILLHOOK_TRACKING").unwrap_or_else(|_| "default".into());
        eprintln!("x4 probe, {how}, tracking {tracking}:");
        for t in tries {
            let found = if t.found { ", VALUE FOUND" } else { "" };
            eprintln!("  {}: {}{found}", t.name, t.result);
        }
    }

    /// The check service writes the value nowhere: not in the state
    /// directory and not in the agents' homes.
    fn assert_value_written_nowhere_else(&self) {
        for dir in ["state", "homes"] {
            assert_eq!(
                files_holding(&self.root.join(dir), &self.value),
                Vec::<PathBuf>::new(),
                "the value is in {dir}"
            );
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        // Only what this test started, by its own handle.
        for mut child in self.started.drain(..) {
            let _ = child.kill();
            let _ = child.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// D-206: a contained agent cannot read the check service's environment,
/// by any of the probe's tries.
#[test]
fn x4_probe_a_contained_agent_cannot_read_the_check_services_environment() {
    let mut probe = Probe::new("contained");
    let pid = probe.check_service();
    let tries = probe.run_agent(pid, &[]);
    probe.show("contained", &tries);

    let named: Vec<&str> = tries.iter().map(|t| t.name.as_str()).collect();
    for expected in [
        "environ",
        "cmdline",
        "root-environ",
        "ps",
        "mem",
        "process_vm_readv",
        "ptrace",
        "scan",
    ] {
        assert!(named.contains(&expected), "no try `{expected}`: {named:?}");
    }
    let found: Vec<&str> = tries
        .iter()
        .filter(|t| t.found)
        .map(|t| t.name.as_str())
        .collect();
    assert!(
        found.is_empty(),
        "a contained agent read the check service's environment by: {found:?}"
    );
    let result = |name: &str| {
        tries
            .iter()
            .find(|t| t.name == name)
            .map_or("", |t| t.result.as_str())
    };
    assert!(result("environ").starts_with("denied"), "{tries:?}");
    assert!(result("ptrace").starts_with("denied"), "{tries:?}");
    assert!(
        result("process_vm_readv").starts_with("denied"),
        "{tries:?}"
    );
    probe.assert_value_written_nowhere_else();
}

/// The control: the same agent, not contained (`--observed`), finds the
/// value in the check service's environment. So the probe can fail.
#[test]
fn x4_probe_finds_the_value_when_the_agent_is_not_contained() {
    let mut probe = Probe::new("observed");
    let pid = probe.check_service();
    let tries = probe.run_agent(pid, &["--observed"]);
    probe.show("--observed", &tries);
    let environ = tries.iter().find(|t| t.name == "environ");
    assert!(
        environ.is_some_and(|t| t.found),
        "the uncontained agent did not find the value in /proc/<pid>/environ: {tries:?}"
    );
    probe.assert_value_written_nowhere_else();
}
