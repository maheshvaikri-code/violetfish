//! A supervisor that does not answer (item U, D-92 to D-98): `kill` and
//! `hold` reach the run by another route, `reset` changes nothing, records
//! that arrive after their sender gave up are handled as the design says,
//! and every exit status has one meaning.
//!
//! Supervisors and anchors are stopped with SIGSTOP and resumed with
//! SIGCONT, only those of runs the test started.
#![cfg(unix)]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use killhookd::procs;
use killhookd::sign;
use killhookd::track::MARKER;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";

struct Env {
    root: PathBuf,
    started: RefCell<Vec<Child>>,
    /// Processes the test stopped, resumed before the cleanup kill.
    stopped: RefCell<Vec<i32>>,
}

/// One run, as the test sees it.
struct Run {
    name: String,
    run_id: String,
    supervisor: i32,
    /// The `vf killhook run` process: the anchor, except in systemd mode.
    anchor: i32,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m9-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: RefCell::new(Vec::new()),
            stopped: RefCell::new(Vec::new()),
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

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts an agent with three processes, one of them detached, and
    /// returns the run once all three are there.
    fn start(&self, label: &str) -> Run {
        let child = self
            .vf()
            .args(["killhook", "run", "--name", label, "--"])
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
        let anchor = child.id() as i32;
        self.started.borrow_mut().push(child);
        let run = wait_until("the run to start", Duration::from_secs(10), || {
            let runs = client::list_runs(&self.paths()).ok()?;
            let run = runs
                .into_iter()
                .find(|r| r.name.contains(&format!("/{label}/")))?;
            let supervisor = run.record["supervisor_pid"].as_i64()? as i32;
            Some(Run {
                name: run.name,
                run_id: run.run_id,
                supervisor,
                anchor,
            })
        });
        wait_until("the agent's processes", Duration::from_secs(10), || {
            (agent_procs(&run).len() >= 3).then_some(())
        });
        run
    }

    fn stop(&self, pid: i32) {
        assert!(procs::signal(pid, libc::SIGSTOP));
        self.stopped.borrow_mut().push(pid);
        wait_until("the process to stop", Duration::from_secs(5), || {
            (state(pid) == Some('T')).then_some(())
        });
    }

    fn resume(&self, pid: i32) {
        procs::signal(pid, libc::SIGCONT);
        self.stopped.borrow_mut().retain(|p| *p != pid);
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("state/audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// The id of the last order or reset `vf` issued: the operator's, not
    /// an order the anchor issues by rule for a lost supervisor.
    fn last_issued(&self, kind: &str) -> String {
        self.audit()
            .iter()
            .rev()
            .find(|r| r["type"] == kind && r["issued_by"]["type"] == "operator")
            .and_then(|r| r["id"].as_str())
            .expect("nothing issued")
            .to_string()
    }

    fn reports_on(&self, order: &str) -> Vec<Value> {
        self.audit()
            .into_iter()
            .filter(|r| r["type"] == "report" && r["order"] == order)
            .collect()
    }

    fn status(&self) -> Value {
        serde_json::from_slice(&self.killhook(&["status", "--json"]).stdout).unwrap_or(Value::Null)
    }

    fn latch(&self, name: &str) -> Option<String> {
        self.status()["latches"]
            .as_array()?
            .iter()
            .find(|l| l["name"] == name)
            .and_then(|l| l["state"].as_str())
            .map(str::to_string)
    }

    fn run_state(&self, run: &Run) -> Option<String> {
        self.status()["runs"]
            .as_array()?
            .iter()
            .find(|r| r["run_id"] == run.run_id.as_str())
            .and_then(|r| r["state"].as_str())
            .map(str::to_string)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for pid in self.stopped.borrow().iter() {
            procs::signal(*pid, libc::SIGCONT);
        }
        let _ = self.killhook(&["kill", &format!("anl://{OWNER}"), "--reason", "cleanup"]);
        for child in self.started.borrow_mut().iter_mut() {
            let deadline = Instant::now() + Duration::from_secs(10);
            while child.try_wait().ok().flatten().is_none() && Instant::now() < deadline {
                sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The agent's processes: those that carry the run's marker.
fn agent_procs(run: &Run) -> Vec<i32> {
    procs::marked_in_environment(&procs::snapshot(), MARKER, &run.run_id)
        .into_iter()
        .filter(|p| p.is_live())
        .map(|p| p.pid)
        .collect()
}

fn state(pid: i32) -> Option<char> {
    procs::snapshot()
        .into_iter()
        .find(|p| p.pid == pid)
        .map(|p| p.state)
}

fn alive(pid: i32) -> bool {
    state(pid).is_some_and(|s| !matches!(s, 'Z' | 'X' | 'x'))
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

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// The command's own report: `severed`, with the supervisor residual as
/// unreachable.
fn assert_severed_by_the_command(report: &Value, run: &Run) {
    assert_eq!(report["result"], "severed", "{report}");
    assert!(
        report["reported_by"]
            .as_str()
            .is_some_and(|by| by.starts_with("violetfish@")),
        "{report}"
    );
    let residual = report["residual"].as_array().unwrap();
    assert!(
        residual
            .iter()
            .any(|r| r["ref"] == format!("pid:{}", run.supervisor)
                && r["why"] == "unreachable"
                && r["kind"] == "process"),
        "{report}"
    );
}

fn in_systemd_mode() -> bool {
    std::env::var("KILLHOOK_SYSTEMD").as_deref() == Ok("1")
}

#[test]
fn u1_kill_with_a_stopped_supervisor_ends_the_run_by_another_route() {
    let env = Env::new("kill");
    let run = env.start("kill");
    let agent = agent_procs(&run);
    env.stop(run.supervisor);

    let began = Instant::now();
    let output = env.killhook(&["kill", &run.name, "--reason", "it stalled"]);
    let took = began.elapsed();
    assert_eq!(output.status.code(), Some(6), "{}", text(&output));
    assert!(
        text(&output).contains("did not answer"),
        "{}",
        text(&output)
    );
    // 2 s for the received line, then at most two kill windows: well short
    // of the 15 s a command waited before.
    assert!(took < Duration::from_secs(13), "took {took:?}");
    wait_until(
        "the agent's processes to end",
        Duration::from_secs(5),
        || agent.iter().all(|p| !alive(*p)).then_some(()),
    );
    assert!(agent_procs(&run).is_empty());

    let order = env.last_issued("order");
    let reports = env.reports_on(&order);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_severed_by_the_command(&reports[0], &run);
    assert_eq!(env.latch(&run.name).as_deref(), Some("severed"));
}

#[test]
fn u2_kill_with_supervisor_and_anchor_stopped_kills_what_is_left_itself() {
    let env = Env::new("kill-both");
    let run = env.start("kill-both");
    let agent = agent_procs(&run);
    env.stop(run.anchor);
    env.stop(run.supervisor);

    let output = env.killhook(&["kill", &run.name, "--reason", "both stalled"]);
    assert_eq!(output.status.code(), Some(6), "{}", text(&output));
    assert!(agent.iter().all(|p| !alive(*p)), "{}", text(&output));
    let order = env.last_issued("order");
    let reports = env.reports_on(&order);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_severed_by_the_command(&reports[0], &run);
    if !in_systemd_mode() {
        // Nothing else ended them: the command killed each itself.
        let items = reports[0]["items"].as_array().unwrap();
        for pid in &agent {
            assert!(
                items.iter().any(|i| i["ref"] == format!("pid:{pid}")
                    && i["stage"] == "confirmed"
                    && i["basis"] == "direct"),
                "pid {pid} is not an item: {}",
                reports[0]
            );
        }
    }
}

#[test]
fn u3_hold_with_a_stopped_supervisor_stops_the_run_by_another_route() {
    let env = Env::new("hold");
    let run = env.start("hold");
    let agent = agent_procs(&run);
    env.stop(run.supervisor);

    let output = env.killhook(&["hold", &run.name, "--reason", "look at it"]);
    assert_eq!(output.status.code(), Some(6), "{}", text(&output));
    for pid in &agent {
        assert_eq!(state(*pid), Some('T'), "pid {pid}: {}", text(&output));
    }
    // The supervisor is left as it was.
    assert_eq!(state(run.supervisor), Some('T'));
    let order = env.last_issued("order");
    let reports = env.reports_on(&order);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_severed_by_the_command(&reports[0], &run);
    let items = reports[0]["items"].as_array().unwrap();
    for pid in &agent {
        assert!(
            items
                .iter()
                .any(|i| i["ref"] == format!("pid:{pid}") && i["stage"] == "confirmed"),
            "pid {pid} is not an item: {}",
            reports[0]
        );
    }
    assert_eq!(env.latch(&run.name).as_deref(), Some("severed"));
}

/// D-93: after a hold by the other route, the supervisor resumes and applies
/// the hold it was sent, late; a reset then lets the run continue.
#[test]
fn u4_a_run_held_by_the_other_route_continues_after_a_reset() {
    let env = Env::new("hold-reset");
    let run = env.start("hold-reset");
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    let output = env.killhook(&["hold", &run.name, "--reason", "look at it"]);
    assert_eq!(output.status.code(), Some(6), "{}", text(&output));

    env.resume(run.supervisor);
    if cfg!(target_os = "linux") {
        // The hold the command sent is still queued, and is applied late.
        let deadline = Instant::now() + Duration::from_secs(5);
        while env.run_state(&run).as_deref() != Some("held") {
            assert!(
                Instant::now() < deadline,
                "the late hold was not applied: {}\naudit: {:?}",
                env.status(),
                env.audit()
            );
            sleep(Duration::from_millis(50));
        }
    } else {
        // macOS drops a connection its sender closed before it was
        // accepted, so the supervisor never reads the hold.
        sleep(Duration::from_secs(1));
    }
    // Either way nothing has let the run continue.
    assert!(
        agent.iter().all(|p| state(*p) == Some('T')),
        "{}",
        env.status()
    );
    let output = env.killhook(&["reset", &run.name, "--reason", "carry on"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    wait_until("the agent to run again", Duration::from_secs(5), || {
        agent
            .iter()
            .all(|p| alive(*p) && state(*p) != Some('T'))
            .then_some(())
    });
    assert_eq!(env.run_state(&run).as_deref(), Some("running"));
    assert_eq!(env.latch(&run.name), None);
}

/// D-95: a reset whose supervisor does not answer changes nothing, and is
/// not applied when the supervisor comes back (D-94).
#[test]
fn u5_an_unanswered_reset_changes_nothing() {
    let env = Env::new("reset");
    let run = env.start("reset");
    let agent = agent_procs(&run);
    let output = env.killhook(&["hold", &run.name, "--reason", "pause"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    env.stop(run.supervisor);

    let began = Instant::now();
    let output = env.killhook(&["reset", &run.name, "--reason", "carry on"]);
    assert_eq!(output.status.code(), Some(4), "{}", text(&output));
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "{:?}",
        began.elapsed()
    );
    assert!(
        text(&output).contains("outcome unknown"),
        "{}",
        text(&output)
    );
    assert_eq!(env.latch(&run.name).as_deref(), Some("held"));

    let reset = env.last_issued("reset");
    env.resume(run.supervisor);
    if cfg!(target_os = "linux") {
        let refused = wait_until(
            "the late reset to be refused",
            Duration::from_secs(5),
            || {
                env.audit()
                    .into_iter()
                    .find(|r| r["type"] == "refused" && r["record"] == reset.as_str())
            },
        );
        assert!(
            refused["reason"].as_str().unwrap().contains("given up"),
            "{refused}"
        );
    } else {
        // macOS drops the connection before the supervisor reads the reset.
        sleep(Duration::from_secs(1));
    }
    assert!(!env
        .audit()
        .iter()
        .any(|r| r["type"] == "resumed" && r["reset"] == reset.as_str()));
    assert_eq!(env.run_state(&run).as_deref(), Some("held"));
    assert!(agent.iter().all(|p| state(*p) == Some('T')));
    assert_eq!(env.latch(&run.name).as_deref(), Some("held"));
}

/// The sequence of issue #63: reset, hold and kill sent to a stopped
/// supervisor. Nothing reports held after killed, and the reset is never
/// applied.
#[test]
fn u6_reset_hold_and_kill_to_a_stopped_supervisor() {
    let env = Env::new("sequence");
    let run = env.start("sequence");
    let agent = agent_procs(&run);
    env.stop(run.supervisor);
    let reset = env.killhook(&["reset", &run.name, "--reason", "a"]);
    assert_eq!(reset.status.code(), Some(4), "{}", text(&reset));
    let hold = env.killhook(&["hold", &run.name, "--reason", "b"]);
    assert_eq!(hold.status.code(), Some(6), "{}", text(&hold));
    let kill = env.killhook(&["kill", &run.name, "--reason", "c"]);
    assert_eq!(kill.status.code(), Some(6), "{}", text(&kill));
    env.resume(run.supervisor);
    assert!(agent.iter().all(|p| !alive(*p)));
    sleep(Duration::from_secs(1));

    let audit = env.audit();
    let reset_id = env.last_issued("reset");
    assert!(
        !audit
            .iter()
            .any(|r| r["type"] == "resumed" && r["reset"] == reset_id.as_str()),
        "the reset was applied: {audit:?}"
    );
    let results: Vec<&str> = audit
        .iter()
        .filter(|r| r["type"] == "report" && r["name"] == run.name.as_str())
        .filter_map(|r| r["result"].as_str())
        .collect();
    if let Some(killed) = results
        .iter()
        .position(|r| *r == "killed" || *r == "severed")
    {
        assert!(
            !results[killed..].contains(&"held"),
            "held after killed: {results:?}"
        );
    }
}

/// D-94: records read after their sender has closed the connection. A late
/// reset is refused; a late kill is applied.
#[test]
fn u7_late_records() {
    let env = Env::new("late");
    let run = env.start("late");
    let agent = agent_procs(&run);
    let output = env.killhook(&["hold", &run.name, "--reason", "pause"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let (identity, _) = sign::load_or_create_identity(&env.paths()).unwrap();
    let now = killhookd::util::now_ms();
    let record = |kind: &str, id: &str, epoch: u64| {
        let mut record = json!({
            "type": kind, "v": "0.1", "id": id, "target": run.name,
            "reason": "late", "issued_by": { "type": "operator", "id": identity.kid },
            "issued_at": killhookd::util::rfc3339(now),
            "expires_at": killhookd::util::rfc3339(now + 300_000), "epoch": epoch,
        });
        if kind == "order" {
            record["level"] = json!("kill");
            record["require"] = json!("confirmed");
        }
        record
    };
    let socket = client::list_runs(&env.paths()).unwrap()[0].socket.clone();
    let send_and_go = |op: &str, record: &Value| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        writeln!(
            stream,
            "{}",
            json!({ "op": op, "jws": identity.sign(record) })
        )
        .unwrap();
        drop(stream);
    };

    env.stop(run.supervisor);
    send_and_go("reset", &record("reset", "x-late", now + 1));
    env.resume(run.supervisor);
    if !cfg!(target_os = "linux") {
        // macOS drops a connection its sender closed before it was
        // accepted: neither record reaches the supervisor, and nothing is
        // applied.
        env.stop(run.supervisor);
        send_and_go("order", &record("order", "o-late", now + 2));
        env.resume(run.supervisor);
        sleep(Duration::from_secs(2));
        assert_eq!(env.run_state(&run).as_deref(), Some("held"));
        assert!(agent.iter().all(|p| alive(*p)));
        assert!(env.reports_on("o-late").is_empty());
        return;
    }
    let refused = wait_until(
        "the late reset to be refused",
        Duration::from_secs(5),
        || {
            env.audit()
                .into_iter()
                .find(|r| r["type"] == "refused" && r["record"] == "x-late")
        },
    );
    assert!(
        refused["reason"].as_str().unwrap().contains("given up"),
        "{refused}"
    );
    assert_eq!(env.run_state(&run).as_deref(), Some("held"));

    env.stop(run.supervisor);
    send_and_go("order", &record("order", "o-late", now + 2));
    env.resume(run.supervisor);
    wait_until(
        "the late kill to be applied",
        Duration::from_secs(10),
        || agent.iter().all(|p| !alive(*p)).then_some(()),
    );
    // The supervisor reports once it has confirmed the processes are gone,
    // which can be after they are.
    wait_until("the late kill's report", Duration::from_secs(10), || {
        (!env.reports_on("o-late").is_empty()).then_some(())
    });
    sleep(Duration::from_millis(500));
    let reports = env.reports_on("o-late");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0]["result"], "killed", "{reports:?}");
}

/// The supervisor's pid is checked against its start time before it is
/// signalled: a process that only has its pid is never killed.
#[test]
fn u8_a_supervisor_whose_start_time_differs_is_not_signalled() {
    let env = Env::new("reused");
    let run = env.start("reused");
    env.stop(run.supervisor);
    // Make the run record name another start time for the supervisor.
    let record_path = env.paths().run_record(&run.run_id);
    let mut record: Value = serde_json::from_slice(&fs::read(&record_path).unwrap()).unwrap();
    assert!(record["supervisor_start"].is_string(), "{record}");
    record["supervisor_start"] = json!("not its start");
    fs::write(&record_path, record.to_string()).unwrap();

    let output = env.killhook(&["kill", &run.name, "--reason", "it stalled"]);
    assert!(text(&output).contains("start time"), "{}", text(&output));
    assert!(alive(run.supervisor), "the supervisor was signalled");
    assert_eq!(state(run.supervisor), Some('T'));
}

/// The other route on a child's name acts on the whole run, since only the
/// supervisor knows which processes are the child's; the run's name is
/// latched too, and a reset of the run lets it continue.
#[test]
fn u9_a_hold_on_a_child_by_the_other_route_stops_the_whole_run() {
    let env = Env::new("child");
    let run = env.start("child");
    let agent = agent_procs(&run);
    let child = format!("{}/alpha", run.name);
    env.stop(run.supervisor);
    let output = env.killhook(&["hold", &child, "--reason", "look at it"]);
    assert_eq!(output.status.code(), Some(6), "{}", text(&output));
    assert!(text(&output).contains("whole run"), "{}", text(&output));
    assert!(agent.iter().all(|p| state(*p) == Some('T')));
    assert_eq!(env.latch(&run.name).as_deref(), Some("severed"));
    assert_eq!(env.latch(&child).as_deref(), Some("severed"));

    env.resume(run.supervisor);
    sleep(Duration::from_secs(1));
    let output = env.killhook(&["reset", &run.name, "--reason", "carry on"]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    wait_until("the agent to run again", Duration::from_secs(5), || {
        agent
            .iter()
            .all(|p| alive(*p) && state(*p) != Some('T'))
            .then_some(())
    });
    assert_eq!(env.latch(&run.name), None);
    assert_eq!(env.latch(&child), None);
}
