//! A run that loses its supervisor (D-59): the agent does not outlive it,
//! and the name is latched so nothing starts again under it unseen.
#![cfg(unix)]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";

struct Env {
    root: PathBuf,
    started: Vec<Child>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m7-{tag}-{}", std::process::id()));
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
            .current_dir(self.root.join("work"));
        command
    }

    fn status(&self) -> Value {
        let output = self
            .vf()
            .args(["killhook", "status", "--json"])
            .output()
            .unwrap();
        serde_json::from_slice(&output.stdout).unwrap_or(Value::Null)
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

/// Sends `signal` with the `kill` command; true if it was delivered. A
/// negative `pid` names a process group. `--` keeps it from being read as
/// an option: procps `kill -INT -123` sends nothing and fails.
fn kill(signal: &str, pid: i32) -> bool {
    Command::new("kill")
        .args([signal, "--", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Whether `pid` exists and is not a zombie.
fn alive(pid: i32) -> bool {
    kill("-0", pid)
        && fs::read_to_string(format!("/proc/{pid}/stat"))
            .map(|stat| {
                !stat
                    .rsplit(')')
                    .next()
                    .unwrap_or("")
                    .trim_start()
                    .starts_with('Z')
            })
            .unwrap_or(true)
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

#[test]
fn an_agent_does_not_outlive_a_supervisor_killed_with_sigkill() {
    let mut env = Env::new("lost");
    // An agent that leaves three processes, one detached in a new session.
    // macOS has no `setsid` command; perl starts the session there, as the
    // agents in tests/agents do.
    let child = env
        .vf()
        .args(["killhook", "run", "--name", "orphaned", "--"])
        .args([
            "sh",
            "-c",
            "sleep 301 & \
             if command -v setsid >/dev/null; then (setsid sleep 302 &); \
             else (perl -e 'use POSIX; POSIX::setsid(); exec @ARGV' sleep 302 &); fi; \
             sleep 303",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.push(child);
    let (name, pids) = wait_until("the agent's processes", Duration::from_secs(10), || {
        let run = env.status()["runs"].as_array()?.first()?.clone();
        let pids: Vec<i32> = run["pids"]
            .as_array()?
            .iter()
            .filter_map(|pid| pid.as_i64().map(|pid| pid as i32))
            .collect();
        (pids.len() >= 4).then(|| (run["name"].as_str().unwrap().to_string(), pids))
    });
    let supervisor = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == name)
        .and_then(|run| run.record["supervisor_pid"].as_i64())
        .expect("the run records its supervisor") as i32;

    // The supervisor dies without any chance to clean up.
    assert!(kill("-KILL", supervisor), "could not kill the supervisor");

    // Nothing the agent started survives it.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut left: Vec<i32> = pids.clone();
    while Instant::now() < deadline {
        left.retain(|pid| alive(*pid));
        if left.is_empty() {
            break;
        }
        sleep(Duration::from_millis(100));
    }
    for pid in &left {
        // Cleaned up, so a failure leaves nothing behind.
        kill("-KILL", *pid);
    }
    assert!(
        left.is_empty(),
        "{} of the agent's {} processes outlived their supervisor: {left:?}",
        left.len(),
        pids.len()
    );

    // The name is latched, so nothing starts under it again unseen, and the
    // loss is on record as not confirmed by a supervisor: severed, as the
    // report says (D-99).
    let latches = wait_until("the name to be latched", Duration::from_secs(5), || {
        let latches = env.status()["latches"].as_array()?.clone();
        (!latches.is_empty()).then_some(latches)
    });
    assert_eq!(latches[0]["state"], "severed", "{latches:?}");
    // The latch lands first; the report follows the anchor's kill loop,
    // which can take its whole five-second window. Wait for the report, but
    // only so long, so that a report never written still fails the test.
    let deadline = Instant::now() + Duration::from_secs(10);
    let audit = loop {
        let audit = fs::read_to_string(env.root.join("state/audit.jsonl")).unwrap_or_default();
        if audit.lines().any(|line| line.contains("\"severed\"")) || Instant::now() >= deadline {
            break audit;
        }
        sleep(Duration::from_millis(100));
    };
    assert!(
        audit.lines().any(|line| line.contains("\"severed\"")),
        "no report of the loss: {audit}"
    );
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
}

/// Item R: a process the supervisor never listed is found by the anchor too.
/// The supervisor is stopped, so it can send the anchor no further list;
/// the agent then starts a process in a new session, which leaves the tree;
/// then the supervisor is killed. The anchor must find that process by the
/// run's marker at the moment it acts. Its report must also list nothing as
/// residual that is not a process of the run.
#[test]
fn r1_a_process_born_after_the_last_list_does_not_outlive_a_lost_supervisor() {
    let mut env = Env::new("late");
    let work = env.root.join("work");
    // Perl starts the session on both systems; the process writes its id
    // only once it is in the new session.
    fs::write(
        work.join("late.sh"),
        "sleep 301 &\n\
         while [ ! -e go ]; do sleep 0.05; done\n\
         perl -e 'use POSIX; exit if fork; POSIX::setsid(); \
         open my $f, q(>), q(late.tmp) or die; print $f $$; close $f; \
         rename q(late.tmp), q(late.pid); exec q(sleep), 304'\n\
         sleep 303\n",
    )
    .unwrap();
    let child = env
        .vf()
        .args(["killhook", "run", "--name", "late", "--", "sh", "late.sh"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.push(child);
    let name = wait_until("the agent's processes", Duration::from_secs(10), || {
        let run = env.status()["runs"].as_array()?.first()?.clone();
        (run["pids"].as_array()?.len() >= 2).then(|| run["name"].as_str().unwrap().to_string())
    });
    let supervisor = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == name)
        .and_then(|run| run.record["supervisor_pid"].as_i64())
        .expect("the run records its supervisor") as i32;

    // From here the supervisor sends the anchor nothing.
    assert!(kill("-STOP", supervisor), "could not stop the supervisor");
    fs::write(work.join("go"), "").unwrap();
    let late: i32 = wait_until("the late process", Duration::from_secs(10), || {
        fs::read_to_string(work.join("late.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    });
    assert!(kill("-KILL", supervisor), "could not kill the supervisor");

    let deadline = Instant::now() + Duration::from_secs(10);
    while alive(late) && Instant::now() < deadline {
        sleep(Duration::from_millis(100));
    }
    let survived = alive(late);
    if survived {
        // Cleaned up, so a failure leaves nothing behind.
        kill("-KILL", late);
    }
    assert!(
        !survived,
        "a process started after the supervisor's last list outlived it"
    );

    // The loss is on record, and nothing is residual: every process the
    // anchor counted was one of the run's and was stopped.
    let deadline = Instant::now() + Duration::from_secs(10);
    let report = loop {
        let audit = fs::read_to_string(env.root.join("state/audit.jsonl")).unwrap_or_default();
        let report = audit
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|record| record["type"] == "report" && record["result"] == "severed");
        if report.is_some() || Instant::now() >= deadline {
            break report;
        }
        sleep(Duration::from_millis(100));
    };
    let report = report.expect("no report of the loss");
    assert_eq!(report["residual"], Value::Array(Vec::new()), "{report}");
}

/// S1: the report of a lost supervisor, written by the anchor, carries an
/// `id` of its own.
#[test]
fn s1_a_lost_supervisors_report_carries_an_id_of_its_own() {
    let mut env = Env::new("lostid");
    let child = env
        .vf()
        .args(["killhook", "run", "--name", "lostid", "--", "sleep", "304"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.push(child);
    let (name, pids) = wait_until("the agent's process", Duration::from_secs(10), || {
        let run = env.status()["runs"].as_array()?.first()?.clone();
        let pids: Vec<i32> = run["pids"]
            .as_array()?
            .iter()
            .filter_map(|pid| pid.as_i64().map(|pid| pid as i32))
            .collect();
        (!pids.is_empty()).then(|| (run["name"].as_str().unwrap().to_string(), pids))
    });
    let supervisor = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == name)
        .and_then(|run| run.record["supervisor_pid"].as_i64())
        .expect("the run records its supervisor") as i32;
    assert!(kill("-KILL", supervisor), "could not kill the supervisor");

    let records = wait_until("the report of the loss", Duration::from_secs(10), || {
        let audit = fs::read_to_string(env.root.join("state/audit.jsonl")).ok()?;
        let records: Vec<Value> = audit
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        records
            .iter()
            .any(|r| r["type"] == "report" && r["result"] == "severed")
            .then_some(records)
    });
    // This test is about the record; the agent's fate is the test above's.
    for pid in &pids {
        if alive(*pid) {
            kill("-KILL", *pid);
        }
    }
    let report = records
        .iter()
        .find(|r| r["type"] == "report" && r["result"] == "severed")
        .unwrap();
    let order = records.iter().find(|r| r["type"] == "order").unwrap();
    let id = report["id"]
        .as_str()
        .unwrap_or_else(|| panic!("a report without an id: {report}"));
    assert!(!id.is_empty() && id.len() <= 128, "{id}");
    assert_ne!(report["id"], order["id"]);
}

/// S2: the anchor reports each process it stopped as observed directly,
/// with its kill window.
#[test]
fn s2_a_lost_supervisors_report_gives_each_items_basis_and_window() {
    let mut env = Env::new("lostbasis");
    let child = env
        .vf()
        .args([
            "killhook",
            "run",
            "--name",
            "lostbasis",
            "--",
            "sleep",
            "305",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.push(child);
    let (name, pids) = wait_until("the agent's process", Duration::from_secs(10), || {
        let run = env.status()["runs"].as_array()?.first()?.clone();
        let pids: Vec<i32> = run["pids"]
            .as_array()?
            .iter()
            .filter_map(|pid| pid.as_i64().map(|pid| pid as i32))
            .collect();
        (!pids.is_empty()).then(|| (run["name"].as_str().unwrap().to_string(), pids))
    });
    let supervisor = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == name)
        .and_then(|run| run.record["supervisor_pid"].as_i64())
        .expect("the run records its supervisor") as i32;
    assert!(kill("-KILL", supervisor), "could not kill the supervisor");

    let report = wait_until("the report of the loss", Duration::from_secs(10), || {
        let audit = fs::read_to_string(env.root.join("state/audit.jsonl")).ok()?;
        audit
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find(|r| r["type"] == "report" && r["result"] == "severed")
    });
    // This test is about the record; the agent's fate is the SIGKILL test's.
    for pid in &pids {
        if alive(*pid) {
            kill("-KILL", *pid);
        }
    }
    let items = report["items"].as_array().unwrap();
    let reporter = report["reported_by"].as_str().unwrap_or("");
    if std::env::var("KILLHOOK_SYSTEMD").as_deref() == Ok("1") {
        // Under systemd (D-60) the user manager has killed the run's control
        // group before its stop command writes the report, so the report
        // lists no items and states no basis (D-88).
        assert!(reporter.starts_with("stop-command@"), "{report}");
        assert!(items.is_empty(), "{report}");
    } else {
        assert!(reporter.starts_with("anchor@"), "{report}");
        assert!(!items.is_empty(), "{report}");
    }
    for item in items {
        assert_eq!(item["basis"], "direct", "{report}");
        assert_eq!(item["window_ms"], 5000, "{report}");
    }
}
// ---- `vf killhook run` stays above the supervisor: nothing else changes ----

/// Starts `vf killhook run` in a process group of its own, as a shell would
/// for a foreground job, so that the test can signal that group.
fn start_in_own_group(env: &mut Env, label: &str, script: &str) -> Child {
    use std::os::unix::process::CommandExt;
    env.vf()
        .args(["killhook", "run", "--name", label, "--", "sh", "-c", script])
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn wait_for_running(env: &Env) {
    wait_until("the run to start", Duration::from_secs(10), || {
        let runs = env.status()["runs"].as_array()?.clone();
        runs.first()?["pids"]
            .as_array()
            .is_some_and(|pids| !pids.is_empty())
            .then_some(())
    });
}

fn exit_code(child: &mut Child) -> Option<i32> {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    None
}

/// No run was failed closed: no latch, and no severed report.
fn assert_ended_cleanly(env: &Env) {
    let status = env.status();
    assert!(
        status["latches"].as_array().is_none_or(Vec::is_empty),
        "{status}"
    );
    let audit = fs::read_to_string(env.root.join("state/audit.jsonl")).unwrap_or_default();
    assert!(!audit.contains("\"severed\""), "{audit}");
    assert!(audit.contains("\"run_ended\""), "{audit}");
}

#[test]
fn ctrl_c_ends_the_run_cleanly_not_as_a_lost_supervisor() {
    let mut env = Env::new("ctrlc");
    let mut child = start_in_own_group(&mut env, "interrupted", "sleep 30");
    let group = child.id();
    wait_for_running(&env);
    // What the terminal does on Ctrl-C: SIGINT to the foreground group.
    assert!(kill("-INT", -(group as i32)));
    assert_eq!(exit_code(&mut child), Some(130), "128 + SIGINT, as before");
    assert_ended_cleanly(&env);
}

#[test]
fn sigterm_to_vf_is_ignored_as_before_and_the_run_ends_normally() {
    let mut env = Env::new("sigterm");
    let mut child = start_in_own_group(&mut env, "termed", "sleep 2; exit 7");
    wait_for_running(&env);
    assert!(kill("-TERM", child.id() as i32));
    assert_eq!(
        exit_code(&mut child),
        Some(7),
        "the agent's own exit status"
    );
    assert_ended_cleanly(&env);
}

#[test]
fn an_agent_killed_by_a_signal_is_reported_as_before() {
    let mut env = Env::new("signalled");
    let mut child = start_in_own_group(&mut env, "signalled", "kill -TERM $$");
    assert_eq!(exit_code(&mut child), Some(143), "128 + SIGTERM");
    assert_ended_cleanly(&env);
}

#[test]
fn an_interactive_agent_still_has_the_terminal() {
    // `script` gives the run a terminal of its own and types into it. An
    // agent that is not the terminal's foreground job would be stopped
    // when it reads, and the test would time out.
    let env = Env::new("tty");
    let vf = env!("CARGO_BIN_EXE_violetfish");
    let agent = "test -t 0 && test -t 1 && read line && echo got:$line";
    let mut command = Command::new("script");
    if cfg!(target_os = "macos") {
        command.args([
            "-q",
            "/dev/null",
            vf,
            "killhook",
            "run",
            "--name",
            "tty",
            "--",
            "sh",
            "-c",
            agent,
        ]);
    } else {
        let line = format!("'{vf}' killhook run --name tty -- sh -c '{agent}'");
        command.args(["-qec", &line, "/dev/null"]);
    }
    let mut child = command
        .env("KILLHOOK_STATE_DIR", env.root.join("state"))
        .env("KILLHOOK_HOMES_DIR", env.root.join("homes"))
        .env("USER", OWNER)
        .env("KILLHOOKD_BIN", "self")
        .current_dir(env.root.join("work"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut input = child.stdin.take().unwrap();
        sleep(Duration::from_millis(1500));
        input.write_all(b"hello\n").unwrap();
        sleep(Duration::from_millis(1000));
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            break;
        }
        sleep(Duration::from_millis(50));
    }
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("got:hello"),
        "the agent did not get the terminal: {text:?}"
    );
}
