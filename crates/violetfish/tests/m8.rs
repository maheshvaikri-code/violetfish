//! H2 (D-60): with `KILLHOOK_SYSTEMD=1` the supervisor runs as the main
//! process of a systemd user service of its own, so that the run is killed
//! by its control group even if the anchor and the supervisor die together.
//!
//! The tests that need a user manager are skipped, with a message, where
//! none is reachable, unless `KILLHOOK_REQUIRE_SYSTEMD` is set and not
//! empty: then a missing user manager is a failure.
#![cfg(target_os = "linux")]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";

/// True if this test cannot run here and was skipped.
fn no_user_manager() -> bool {
    let state = Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default();
    if matches!(state.as_str(), "running" | "degraded") {
        return false;
    }
    assert!(
        std::env::var("KILLHOOK_REQUIRE_SYSTEMD")
            .unwrap_or_default()
            .is_empty(),
        "KILLHOOK_REQUIRE_SYSTEMD is set, but no systemd user manager is reachable (state: {state:?})"
    );
    eprintln!("skipped: no systemd user manager is reachable (state: {state:?})");
    true
}

struct Env {
    root: PathBuf,
    started: Vec<Child>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m8-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: Vec::new(),
        }
    }

    fn paths(&self) -> Paths {
        let state = self.root.join("state");
        Paths::from_dirs(&state, &state.join("sock"))
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env("KILLHOOKD_BIN", "self")
            .env("KILLHOOK_SYSTEMD", "1")
            .current_dir(self.root.join("work"));
        command
    }

    fn start(&mut self, label: &str, extra: &[&str], script: &str) -> u32 {
        let child = self
            .vf()
            .args(["killhook", "run", "--name", label])
            .args(extra)
            .args(["--", "sh", "-c", script])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        self.started.push(child);
        pid
    }

    fn status(&self) -> Value {
        let output = self
            .vf()
            .args(["killhook", "status", "--json"])
            .output()
            .unwrap();
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
    }

    /// The run's id and its supervisor's process id, once it has started.
    fn running(&self, at_least: usize) -> (String, i32, Vec<i32>) {
        wait_until("the run to start", Duration::from_secs(15), || {
            let run = client::list_runs(&self.paths()).ok()?.into_iter().next()?;
            let supervisor = run.record["supervisor_pid"].as_i64()? as i32;
            let status = self.status();
            let pids: Vec<i32> = status["runs"].as_array()?.first()?["pids"]
                .as_array()?
                .iter()
                .filter_map(|pid| pid.as_i64().map(|pid| pid as i32))
                .collect();
            (pids.len() >= at_least).then(|| (run.run_id.clone(), supervisor, pids))
        })
    }

    fn audit(&self) -> String {
        fs::read_to_string(self.root.join("state/audit.jsonl")).unwrap_or_default()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self
            .vf()
            .args([
                "killhook",
                "kill",
                &format!("anl://{OWNER}"),
                "--reason",
                "cleanup",
            ])
            .output();
        for child in &mut self.started {
            let _ = child.kill();
            let _ = child.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn wait_until<T>(what: &str, within: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

/// Whether `pid` exists and is not a zombie.
fn alive(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        !stat
            .rsplit(')')
            .next()
            .unwrap_or("")
            .trim_start()
            .starts_with('Z')
    })
}

fn kill(args: &[&str]) {
    let _ = Command::new("kill")
        .args(args)
        .stderr(Stdio::null())
        .status();
}

fn unit(run_id: &str) -> String {
    format!("killhook-{run_id}.service")
}

fn run_once(env: &Env, extra_env: &[(&str, Option<&str>)], args: &[&str]) -> Output {
    let mut command = env.vf();
    for (name, value) in extra_env {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command
        .args(["killhook", "run", "--name", "once"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn with_h2_the_supervisor_is_the_main_process_of_a_service_of_its_own() {
    if no_user_manager() {
        return;
    }
    let mut env = Env::new("unit");
    env.start("unit", &[], "sleep 30");
    let (run_id, supervisor, _) = env.running(1);
    let cgroup = fs::read_to_string(format!("/proc/{supervisor}/cgroup")).unwrap();
    assert!(
        cgroup.trim_end().ends_with(&format!("/{}", unit(&run_id))),
        "the supervisor is not in a service of its own: {cgroup}"
    );
}

#[test]
fn with_h2_an_agent_does_not_outlive_its_anchor_and_supervisor_killed_together() {
    if no_user_manager() {
        return;
    }
    let mut env = Env::new("both");
    let anchor = env.start("both", &[], "sleep 301 & (setsid sleep 302 &) ; sleep 303");
    let (_, supervisor, pids) = env.running(4);

    // Nothing is left above the run to fail it closed.
    kill(&["-KILL", "--", &anchor.to_string(), &supervisor.to_string()]);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut left = pids.clone();
    while Instant::now() < deadline && !left.is_empty() {
        left.retain(|pid| alive(*pid));
        sleep(Duration::from_millis(100));
    }
    for pid in &left {
        kill(&["-KILL", "--", &pid.to_string()]);
    }
    assert!(
        left.is_empty(),
        "{} of the agent's {} processes outlived their anchor and supervisor: {left:?}",
        left.len(),
        pids.len()
    );

    // The name is latched by the service's stop command, and the loss is on
    // record once, issued by rule.
    let latches = wait_until("the name to be latched", Duration::from_secs(10), || {
        let latches = env.status()["latches"].as_array()?.clone();
        (!latches.is_empty()).then_some(latches)
    });
    // Severed, as the report says (D-99).
    assert_eq!(latches[0]["state"], "severed", "{latches:?}");
    let audit = env.audit();
    // The order says it was issued by a rule, not by an operator, and names
    // it; the `severed` report names that order. The report itself carries
    // no issuer: the draft's report has none (item S3).
    let records: Vec<Value> = audit
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    let by_rule: Vec<&Value> = records
        .iter()
        .filter(|record| {
            record["issued_by"]["type"] == "rule" && record["issued_by"]["id"] == "supervisor-lost"
        })
        .collect();
    let kinds: Vec<&str> = by_rule.iter().filter_map(|r| r["type"].as_str()).collect();
    assert_eq!(kinds, ["order"], "{audit}");
    let severed: Vec<&Value> = records
        .iter()
        .filter(|r| r["type"] == "report" && r["result"] == "severed")
        .collect();
    assert_eq!(severed.len(), 1, "{audit}");
    assert_eq!(severed[0]["order"], by_rule[0]["id"], "{audit}");
    assert!(audit.contains("\"severed\""), "{audit}");
}

#[test]
fn with_h2_no_variable_of_the_run_is_written_into_the_service() {
    if no_user_manager() {
        return;
    }
    let plain = format!("plain-{}", std::process::id());
    let key = format!("key-{}", std::process::id());
    let mut env = Env::new("secrets");
    let child = env
        .vf()
        .env("H2_PLAIN", &plain)
        .env("H2_KEY", &key)
        .args(["killhook", "run", "--name", "secrets"])
        .args(["--env", "H2_PLAIN", "--key-env", "H2_KEY@anthropic"])
        .args(["--upstream", "anthropic=http://127.0.0.1:9"])
        .args([
            "--",
            "sh",
            "-c",
            "printf '%s %s\\n' \"$H2_PLAIN\" \"$H2_KEY\" > seen; sleep 30",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.push(child);
    let (run_id, _, _) = env.running(1);
    let seen = wait_until("the agent's variables", Duration::from_secs(10), || {
        fs::read_to_string(env.root.join("work/seen"))
            .ok()
            .filter(|seen| seen.ends_with('\n'))
    });

    // The agent has what it was given: the plain variable, and a placeholder
    // for the key.
    assert_eq!(seen.trim(), format!("{plain} killhook-held"));

    // The service exists, and neither value was written into it.
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let file = PathBuf::from(runtime)
        .join("systemd/transient")
        .join(unit(&run_id));
    let definition = fs::read_to_string(&file)
        .unwrap_or_else(|e| panic!("no service definition at {}: {e}", file.display()));
    let shown = Command::new("systemctl")
        .args(["--user", "show", &unit(&run_id), "-p", "Environment"])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&shown.stdout);
    for value in [&plain, &key] {
        assert!(!definition.contains(value.as_str()), "{definition}");
        assert!(!shown.contains(value.as_str()), "{shown}");
    }
}

#[test]
fn with_h2_and_no_user_manager_the_anchor_is_used_and_says_so() {
    let env = Env::new("nomanager");
    let output = run_once(
        &env,
        &[
            ("XDG_RUNTIME_DIR", None),
            ("DBUS_SESSION_BUS_ADDRESS", None),
        ],
        &["--", "sh", "-c", "exit 7"],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(7), "{stderr}");
    assert!(
        stderr.contains("KILLHOOK_SYSTEMD") && stderr.contains("anchor"),
        "no warning that the anchor was used: {stderr}"
    );
}

#[test]
fn with_h2_an_uncontained_run_is_warned_that_it_can_leave_the_service() {
    if no_user_manager() {
        return;
    }
    let env = Env::new("observed");
    let output = run_once(&env, &[], &["--observed", "--", "sh", "-c", "exit 0"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("can leave the service"),
        "no warning for an uncontained run: {stderr}"
    );
}
