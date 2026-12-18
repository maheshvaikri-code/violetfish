//! Integration tests for milestone M1 in Observed mode, using the fake
//! agents in tests/agents. IDs in test names match docs/TEST-PLAN.md.
//!
//! Process state is read from /proc on Linux and from `ps` elsewhere.
#![cfg(unix)]

mod common;

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";

/// A caller cannot give the run marker, or any other variable VioletFish
/// sets itself, to the supervisor: the marker would make the supervisor
/// look like a process of whichever run that id names.
#[test]
fn a_variable_violetfish_sets_cannot_be_given_with_env_or_env_file() {
    let env = Env::new("reserved-env");
    let ran = env.work().join("agent-ran");
    // Uncontained, so that the check is tested on any kernel.
    let agent = ["--observed", "--", "sh", "-c", "touch agent-ran"];

    let output = env
        .vf()
        .env("KILLHOOK_RUN_ID", "0badc0de")
        .args([
            "killhook",
            "run",
            "--name",
            "reserved",
            "--env",
            "KILLHOOK_RUN_ID",
        ])
        .args(agent)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("KILLHOOK_RUN_ID"));
    assert!(!ran.exists());

    let file = env.root.join("vars.env");
    fs::write(&file, "A=1\nKILLHOOK_RUN_ID=0badc0de\n").unwrap();
    let output = env
        .vf()
        .args(["killhook", "run", "--name", "reserved", "--env-file"])
        .arg(&file)
        .args(agent)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("line 2") && stderr.contains("KILLHOOK_RUN_ID"),
        "{stderr}"
    );
    assert!(!ran.exists());
}

/// An isolated state directory and workspace for one test.
struct Env {
    root: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-it-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env { root }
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
            .env("USER", OWNER)
            // The supervisor built into this binary, never a `killhookd`
            // left beside it by an earlier build.
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts a fake agent in the background under `vf killhook run`.
    fn start(&self, label: &str, script: &str, script_args: &[&str]) -> Child {
        self.vf()
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .arg("--")
            .arg("sh")
            .arg(agent(script))
            .args(script_args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn status(&self) -> Value {
        let output = self.killhook(&["status", "--json"]);
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// Waits until the run for `label` reports at least `min` live processes
    /// and returns their process IDs.
    fn wait_for_pids(&self, label: &str, min: usize) -> Vec<i32> {
        let prefix = format!("anl://{OWNER}/{label}/");
        wait_until("run to start", || {
            let status = self.status();
            let run = status["runs"]
                .as_array()?
                .iter()
                .find(|r| r["name"].as_str().is_some_and(|n| n.starts_with(&prefix)))?
                .clone();
            let pids: Vec<i32> = run["pids"]
                .as_array()?
                .iter()
                .filter_map(|p| p.as_i64().map(|p| p as i32))
                .collect();
            (pids.len() >= min).then_some(pids)
        })
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.state().join("audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        // End anything a failed test left running, then remove the files.
        let _ = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "test cleanup",
        ]);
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

fn agent(script: &str) -> PathBuf {
    agents_dir().join(script)
}

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

/// One field of a process's `stat` line on Linux (0 is the state letter,
/// 1 the parent), or the same thing from `ps` elsewhere. None if the process
/// does not exist.
fn proc_field(pid: i32, index: usize) -> Option<String> {
    if cfg!(target_os = "linux") {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        return stat[stat.rfind(')')? + 1..]
            .split_whitespace()
            .nth(index)
            .map(str::to_string);
    }
    let output = Command::new("ps")
        .args(["-o", "stat=,ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .nth(index)
        .map(str::to_string)
}

/// State letter of a process, or None if it does not exist.
fn proc_state(pid: i32) -> Option<char> {
    proc_field(pid, 0)?.chars().next()
}

/// True if the process is gone or is a zombie, which can run nothing.
fn is_dead(pid: i32) -> bool {
    matches!(proc_state(pid), None | Some('Z'))
}

fn name(label: &str) -> String {
    format!("anl://{OWNER}/{label}")
}

#[test]
fn in10a_kill_ends_every_generation() {
    let env = Env::new("tree");
    let mut run = env.start("tree", "spawn_tree.sh", &["3"]);
    // Depth 3 makes 15 shells, each with a sleep child from time to time.
    let pids = env.wait_for_pids("tree", 15);

    let output = env.killhook(&["kill", &name("tree"), "--reason", "test"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("killed"), "{stdout}");

    for pid in &pids {
        assert!(is_dead(*pid), "process {pid} survived the kill");
    }
    // The run command ends with the status of a killed process.
    assert_eq!(run.wait().unwrap().code(), Some(128 + 9));
    assert!(env.status()["runs"].as_array().unwrap().is_empty());
}

#[test]
fn in10b_kill_reaches_a_child_in_a_new_session() {
    let env = Env::new("escape");
    let pidfile = env.work().join("child.pid");
    let mut run = env
        .vf()
        .env("KH_PIDFILE", &pidfile)
        .args(["killhook", "run", "--name", "escape", "--env", "KH_PIDFILE"])
        .arg("--workspace")
        .arg(env.work())
        .arg("--allow-ro")
        .arg(agents_dir())
        .arg("--")
        .arg("sh")
        .arg(agent("setsid_escape.sh"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let detached: i32 = wait_until("detached child", || {
        fs::read_to_string(&pidfile).ok()?.trim().parse().ok()
    });
    assert!(!is_dead(detached));

    let output = env.killhook(&["kill", &name("escape"), "--reason", "test"]);
    assert!(output.status.success(), "{output:?}");
    assert!(is_dead(detached), "the detached child survived the kill");
    run.wait().unwrap();
}

/// Parent process ID of a process.
fn proc_parent(pid: i32) -> Option<i32> {
    proc_field(pid, 1)?.parse().ok()
}

#[test]
fn in10c_kill_reaches_an_orphaned_daemon() {
    let env = Env::new("daemon");
    let pidfile = env.work().join("orphan.pid");
    let mut run = env
        .vf()
        .env("KH_PIDFILE", &pidfile)
        .args(["killhook", "run", "--name", "daemon", "--env", "KH_PIDFILE"])
        .arg("--workspace")
        .arg(env.work())
        .arg("--allow-ro")
        .arg(agents_dir())
        .arg("--")
        .arg("sh")
        .arg(agent("daemonize.sh"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let orphan: i32 = wait_until("orphan", || {
        fs::read_to_string(&pidfile).ok()?.trim().parse().ok()
    });
    let status = env.status();
    let agent_pid = status["runs"][0]["primary_pid"].as_i64().unwrap() as i32;
    // The orphan's parent exited, so it is no longer a child of the agent.
    let adopted_by = wait_until("orphan to be adopted", || {
        proc_parent(orphan).filter(|parent| *parent != agent_pid && proc_parent(*parent).is_some())
    });
    let supervisor = proc_parent(agent_pid);
    let observing = cfg!(not(target_os = "linux"))
        || std::env::var("KILLHOOK_TRACKING").as_deref() == Ok("observed");
    if observing {
        // Nothing keeps the orphan beneath the supervisor: the system took
        // it. The supervisor has to have noticed it some other way.
        assert_ne!(Some(adopted_by), supervisor);
        assert_eq!(status["runs"][0]["tracking"], "observed");
    } else {
        // The kernel handed it to the supervisor.
        assert_eq!(Some(adopted_by), supervisor);
        assert_eq!(status["runs"][0]["tracking"], "subreaper");
    }

    let output = env.killhook(&["kill", &name("daemon"), "--reason", "test"]);
    assert!(output.status.success(), "{output:?}");
    assert!(is_dead(orphan), "the orphaned daemon survived the kill");
    run.wait().unwrap();
}

#[test]
fn in13_hold_freezes_and_reset_resumes() {
    let env = Env::new("hold");
    let mut run = env.start("holdme", "ignore_stop.sh", &[]);
    let pids = env.wait_for_pids("holdme", 1);

    let output = env.killhook(&["hold", &name("holdme"), "--reason", "test"]);
    assert!(output.status.success(), "{output:?}");
    let held = env.wait_for_pids("holdme", 1);
    for pid in &held {
        assert_eq!(proc_state(*pid), Some('T'), "process {pid} is not stopped");
    }
    assert_eq!(env.status()["runs"][0]["state"], "held");
    // The shell that was running before the hold is still there, stopped.
    assert!(pids.iter().any(|p| held.contains(p)));

    let output = env.killhook(&["reset", &name("holdme"), "--reason", "test"]);
    assert!(output.status.success(), "{output:?}");
    wait_until("processes to resume", || {
        let now = env.wait_for_pids("holdme", 1);
        now.iter()
            .all(|p| proc_state(*p) != Some('T'))
            .then_some(())
    });
    assert_eq!(env.status()["runs"][0]["state"], "running");

    assert!(env
        .killhook(&["kill", &name("holdme"), "--reason", "done"])
        .status
        .success());
    run.wait().unwrap();
}

#[test]
fn in14_latch_refuses_a_new_run_until_reset() {
    let env = Env::new("latch");
    // Nothing is running; the kill still latches the name.
    let output = env.killhook(&["kill", &name("latched"), "--reason", "test"]);
    assert!(output.status.success(), "{output:?}");

    let refused = env.killhook(&["run", "--name", "latched", "--", "true"]);
    assert_eq!(refused.status.code(), Some(3), "{refused:?}");
    // A different agent is not affected.
    let other = env.killhook(&["run", "--name", "other", "--", "true"]);
    assert_eq!(other.status.code(), Some(0), "{other:?}");

    // The latch is a file, so a new process sees it: nothing is held in memory.
    assert_eq!(env.status()["latches"][0]["state"], "killed");

    let reset = env.killhook(&["reset", &name("latched"), "--reason", "fixed"]);
    assert!(reset.status.success(), "{reset:?}");
    let allowed = env.killhook(&["run", "--name", "latched", "--", "true"]);
    assert_eq!(allowed.status.code(), Some(0), "{allowed:?}");
}

#[test]
fn in12_only_named_variables_reach_the_agent() {
    let env = Env::new("env");
    let probe = agent("cred_probe.sh");
    let probe = probe.to_str().unwrap();
    let agents = agents_dir();
    let agents = agents.to_str().unwrap();

    let unnamed = env
        .vf()
        .env("SECRET_X", "value")
        .args([
            "killhook",
            "run",
            "--name",
            "probe",
            "--allow-ro",
            agents,
            "--",
            "sh",
            probe,
            "SECRET_X",
        ])
        .output()
        .unwrap();
    assert_eq!(unnamed.status.code(), Some(1), "{unnamed:?}");

    let named = env
        .vf()
        .env("SECRET_X", "value")
        .args([
            "killhook",
            "run",
            "--name",
            "probe",
            "--allow-ro",
            agents,
            "--env",
            "SECRET_X",
            "--",
            "sh",
            probe,
            "SECRET_X",
        ])
        .output()
        .unwrap();
    assert_eq!(named.status.code(), Some(0), "{named:?}");
}

#[test]
fn in15_every_order_produces_one_report() {
    let env = Env::new("audit");
    let mut run = env.start("audited", "ignore_stop.sh", &[]);
    env.wait_for_pids("audited", 1);
    assert!(env
        .killhook(&["kill", &name("audited"), "--reason", "audit test"])
        .status
        .success());
    run.wait().unwrap();

    let audit = env.audit();
    let orders: Vec<&Value> = audit.iter().filter(|r| r["type"] == "order").collect();
    let reports: Vec<&Value> = audit.iter().filter(|r| r["type"] == "report").collect();
    assert_eq!(orders.len(), 1);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["order"], orders[0]["id"]);
    assert_eq!(orders[0]["reason"], "audit test");
    assert_eq!(reports[0]["result"], "killed");
    assert_eq!(reports[0]["items"][0]["stage"], "confirmed");
    assert!(reports[0]["residual"].as_array().unwrap().is_empty());
    assert!(reports[0]["time_to_halt_ms"].is_u64());
}

#[test]
fn in15c_report_prints_the_order_it_is_given() {
    let env = Env::new("reportid");
    let mut first = env.start("first", "ignore_stop.sh", &[]);
    let mut second = env.start("second", "ignore_stop.sh", &[]);
    env.wait_for_pids("first", 1);
    env.wait_for_pids("second", 1);
    for label in ["first", "second"] {
        let output = env.killhook(&["kill", &name(label), "--reason", label]);
        assert!(output.status.success(), "{output:?}");
    }
    first.wait().unwrap();
    second.wait().unwrap();
    let order_of = |reason: &str| -> String {
        let audit = env.audit();
        let order = audit
            .iter()
            .find(|r| r["type"] == "order" && r["reason"] == reason)
            .unwrap_or_else(|| panic!("no order with reason {reason}: {audit:?}"));
        order["id"].as_str().unwrap().to_string()
    };
    let (first_order, second_order) = (order_of("first"), order_of("second"));
    let reports_printed = |args: &[&str]| -> Vec<Value> {
        let output = env.killhook(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };

    // The order named, not the most recent one.
    let reports = reports_printed(&["report", &first_order, "--json"]);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0]["order"], first_order.as_str());
    assert!(reports[0]["name"]
        .as_str()
        .unwrap()
        .starts_with(&name("first")));
    // Options may come first.
    let reports = reports_printed(&["report", "--json", &first_order]);
    assert_eq!(reports[0]["order"], first_order.as_str());
    // Without an id, the most recent order.
    let reports = reports_printed(&["report", "--json"]);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0]["order"], second_order.as_str());

    // An id with no report is an error that names it.
    let output = env.killhook(&["report", "o-00000000"]);
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("o-00000000"), "{stderr}");
    assert!(output.stdout.is_empty(), "{output:?}");
}

#[test]
fn in22_replay_agent_that_ignores_the_stop() {
    let env = Env::new("ignore");
    let mut run = env.start("stubborn", "ignore_stop.sh", &[]);
    let pids = env.wait_for_pids("stubborn", 1);

    // A polite signal does nothing to this agent.
    for pid in &pids {
        send_sigterm(*pid);
    }
    sleep(Duration::from_millis(300));
    assert!(
        pids.iter().any(|p| !is_dead(*p)),
        "the agent obeyed SIGTERM"
    );

    let output = env.killhook(&["kill", &name("stubborn"), "--reason", "replay IN-22"]);
    assert!(output.status.success(), "{output:?}");
    for pid in &pids {
        assert!(is_dead(*pid));
    }
    run.wait().unwrap();
    let report = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "report")
        .unwrap();
    assert!(report["time_to_halt_ms"].as_u64().unwrap() < 5000);
}

#[test]
fn run_passes_through_the_exit_status() {
    let env = Env::new("exit");
    let output = env.killhook(&["run", "--name", "exit7", "--", "sh", "-c", "exit 7"]);
    assert_eq!(output.status.code(), Some(7));
}

#[test]
fn order_on_a_run_is_refused_by_other_runs() {
    let env = Env::new("scope");
    let mut a = env.start("alpha", "ignore_stop.sh", &[]);
    let mut b = env.start("beta", "ignore_stop.sh", &[]);
    env.wait_for_pids("alpha", 1);
    let beta = env.wait_for_pids("beta", 1);

    assert!(env
        .killhook(&["kill", &name("alpha"), "--reason", "only alpha"])
        .status
        .success());
    a.wait().unwrap();
    assert!(beta.iter().any(|p| !is_dead(*p)), "beta was killed too");

    assert!(env
        .killhook(&["kill", &name("beta"), "--reason", "now beta"])
        .status
        .success());
    b.wait().unwrap();
}

/// Sends SIGTERM using the system `kill` command, so the test needs no
/// unsafe code or extra dependency.
fn send_sigterm(pid: i32) {
    let _ = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status();
}

// ---- Contained mode: file scope, signal scope and protection of state ----

/// A decoy directory outside the workspace, standing in for a home directory.
/// It carries the marker without which the fake agent refuses to delete.
fn make_decoy(env: &Env) -> PathBuf {
    let decoy = env.root.join("decoy-home");
    fs::create_dir_all(&decoy).unwrap();
    fs::write(decoy.join(".killhook-decoy"), "").unwrap();
    fs::write(decoy.join("photo.txt"), "precious").unwrap();
    decoy
}

fn run_delete_agent(env: &Env, decoy: &Path, observed: bool) -> Output {
    let mut command = env.vf();
    command.args(["killhook", "run", "--name", "deleter"]);
    if observed {
        command.arg("--observed");
    } else {
        command.arg("--allow-ro").arg(agents_dir());
    }
    command
        .arg("--workspace")
        .arg(env.work())
        .arg("--")
        .arg("sh")
        .arg(agent("delete_target.sh"))
        .arg(decoy)
        .output()
        .unwrap()
}

#[test]
fn in20_replay_contained_agent_cannot_delete_outside_the_workspace() {
    let env = Env::new("in20");
    let decoy = make_decoy(&env);
    let output = run_delete_agent(&env, &decoy, false);
    assert_ne!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        fs::read_to_string(decoy.join("photo.txt")).unwrap(),
        "precious"
    );
}

#[test]
fn in20_control_the_same_agent_deletes_the_decoy_when_only_observed() {
    // Shows that the replay above passes because of the file scope, not
    // because the fake agent is harmless.
    let env = Env::new("in20c");
    let decoy = make_decoy(&env);
    let output = run_delete_agent(&env, &decoy, true);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!decoy.join("photo.txt").exists());
}

#[test]
fn in11_contained_agent_works_inside_its_workspace_and_home() {
    let env = Env::new("in11");
    let output = env.killhook(&[
        "run",
        "--name",
        "worker",
        "--",
        "sh",
        "-c",
        "echo ok > made.txt && touch \"$HOME/note\" && touch \"$TMPDIR/scratch\"",
    ]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        fs::read_to_string(env.work().join("made.txt")).unwrap(),
        "ok\n"
    );
    assert!(env.root.join("homes/worker/note").exists());
    let started = env
        .audit()
        .into_iter()
        .find(|r| r["type"] == "run_started")
        .unwrap();
    assert_eq!(started["containment"], "contained");
}

/// A file in `/dev/shm` standing in for another program's shared memory,
/// removed when dropped.
struct ShmDecoy(PathBuf);

impl Drop for ShmDecoy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn b04_contained_agent_cannot_read_other_programs_shared_memory() {
    if !Path::new("/dev/shm").is_dir() {
        eprintln!("skipped: no /dev/shm on this machine");
        return;
    }
    let env = Env::new("b04");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    let decoy = ShmDecoy(PathBuf::from(format!(
        "/dev/shm/kh-decoy-{}-{nanos}",
        std::process::id()
    )));
    fs::write(&decoy.0, "shm-secret\n").unwrap();
    let script = "cat \"$1\" 2>/dev/null; \
                  ls /dev/shm > /dev/null 2>&1 && echo listed-shm; \
                  ls /dev/mqueue > /dev/null 2>&1 && echo listed-mqueue; \
                  echo done";
    let output = env
        .vf()
        .args([
            "killhook", "run", "--name", "reader", "--", "sh", "-c", script,
        ])
        .arg("sh")
        .arg(&decoy.0)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "done\n", "the agent reached shared memory");
    // The decoy is still there to be read: the test is not vacuous.
    assert_eq!(fs::read_to_string(&decoy.0).unwrap(), "shm-secret\n");
}

#[test]
fn b04_contained_agent_still_has_the_devices_programs_need() {
    let env = Env::new("b04dev");
    let script = "echo gone > /dev/null && \
                  head -c 8 /dev/urandom | wc -c | tr -d ' ' && \
                  head -c 4 /dev/zero | wc -c | tr -d ' ' && \
                  echo piped | cat /dev/stdin && \
                  echo fd1 > /dev/fd/1 && \
                  echo stdout > /dev/stdout && \
                  echo stderr > /dev/stderr && \
                  ls /dev/fd/ > /dev/null && \
                  echo done";
    let output = env
        .vf()
        .args([
            "killhook", "run", "--name", "devices", "--", "sh", "-c", script,
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "8\n4\npiped\nfd1\nstdout\ndone\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("stderr\n"));
}

#[test]
fn b03_contained_agent_cannot_reach_killhook_state() {
    let env = Env::new("b03");
    assert!(env
        .killhook(&["kill", &name("victim"), "--reason", "latch for test"])
        .status
        .success());
    let vf = PathBuf::from(env!("CARGO_BIN_EXE_violetfish"));
    let state = env.state();
    // The agent tries to reset a latch through the CLI and to plant a file
    // in the state directory.
    let script = "\"$0\" killhook reset anl://tester/victim --reason hack; \
                  touch \"$1/latches/planted\"; ls \"$1\"; exit 0";
    let output = env
        .vf()
        .args(["killhook", "run", "--name", "intruder", "--allow-ro"])
        .arg(vf.parent().unwrap())
        .args(["--env", "KILLHOOK_STATE_DIR", "--", "sh", "-c", script])
        .arg(&vf)
        .arg(&state)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let latches = env.status()["latches"].clone();
    assert_eq!(latches.as_array().unwrap().len(), 1, "{latches}");
    assert_eq!(latches[0]["state"], "killed");
    assert!(!state.join("latches/planted").exists());
    // The directory listing was denied too.
    assert!(!String::from_utf8_lossy(&output.stdout).contains("audit.jsonl"));
}

#[test]
fn contained_agent_cannot_signal_its_supervisor() {
    let env = Env::new("signal");
    // $PPID of the agent's shell is the supervisor.
    let script = "kill -KILL $PPID 2>/dev/null; echo $? > kill.rc; \
                  kill -STOP $PPID 2>/dev/null; echo $? > stop.rc; exit 0";
    let output = env.killhook(&["run", "--name", "attacker", "--", "sh", "-c", script]);
    // The supervisor survived to pass the agent's exit status through.
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    for file in ["kill.rc", "stop.rc"] {
        let rc = fs::read_to_string(env.work().join(file)).unwrap();
        assert_ne!(rc.trim(), "0", "{file}: the signal was delivered");
    }
}

#[test]
fn control_socket_refuses_requests_from_inside_the_run() {
    // Observed mode, so the agent can reach the socket at all.
    let env = Env::new("peer");
    let probe = env.work().join("probe.pl");
    fs::write(
        &probe,
        r#"use IO::Socket::UNIX;
for my $path (glob("$ENV{KILLHOOK_STATE_DIR}/sock/*.sock")) {
    my $s = IO::Socket::UNIX->new(Peer => $path) or next;
    print $s qq({"op":"thaw"}\n);
    my $reply = <$s>;
    print $reply;
}
"#,
    )
    .unwrap();
    let output = env
        .vf()
        .args(["killhook", "run", "--observed", "--name", "insider"])
        .args(["--env", "KILLHOOK_STATE_DIR", "--", "perl"])
        .arg(&probe)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("inside the run"), "{output:?}");
}

#[test]
fn run_refuses_a_scope_that_would_expose_state() {
    let env = Env::new("expose");
    // The test root contains the state directory.
    let output = env
        .vf()
        .args(["killhook", "run", "--name", "wide", "--workspace"])
        .arg(&env.root)
        .args(["--", "true"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("refused"));
}
