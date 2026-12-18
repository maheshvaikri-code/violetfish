//! Regression tests for defects found by an independent review on
//! 2 December 2026: orders issued in parallel, first-use key creation in
//! parallel, one run reaching another run's supervisor, and a kill landing
//! while a run is starting.
#![cfg(unix)]

mod common;

use killhookd::client;
use killhookd::paths::Paths;
use killhookd::sign;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::Mutex;
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(10);

struct Env {
    root: PathBuf,
    started: Mutex<Vec<Child>>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m4-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            started: Mutex::new(Vec::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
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
            .env("KH_LOG", self.work().join("log"))
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Starts a contained fake agent in the background.
    fn start(&self, label: &str, interpreter: &str, script: &str, args: &[&str]) {
        self.start_with(label, &[], interpreter, script, args);
    }

    /// The same, with extra options for `run`.
    fn start_with(
        &self,
        label: &str,
        options: &[&str],
        interpreter: &str,
        script: &str,
        args: &[&str],
    ) {
        let child = self
            .vf()
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(options)
            .args(["--env", "KH_LOG", "--", interpreter])
            .arg(agents_dir().join(script))
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.started.lock().unwrap().push(child);
    }

    /// The live status of every run, by label.
    fn runs(&self) -> Vec<Value> {
        let output = self.killhook(&["status", "--json"]);
        serde_json::from_slice::<Value>(&output.stdout)
            .ok()
            .and_then(|status| status["runs"].as_array().cloned())
            .unwrap_or_default()
    }

    fn run_named(&self, label: &str) -> Option<Value> {
        let prefix = format!("anl://{OWNER}/{label}/");
        self.runs()
            .into_iter()
            .find(|run| run["name"].as_str().is_some_and(|n| n.starts_with(&prefix)))
    }

    /// Waits until the run has processes and returns its name.
    fn wait_for_run(&self, label: &str) -> String {
        wait_until(&format!("run {label}"), || {
            let run = self.run_named(label)?;
            let started = run["pids"].as_array().is_some_and(|p| !p.is_empty());
            started.then(|| run["name"].as_str().unwrap().to_string())
        })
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
        let prefix = format!("anl://{OWNER}");
        let _ = self.killhook(&["reset", &prefix, "--reason", "test cleanup"]);
        let _ = self.killhook(&["kill", &prefix, "--reason", "test cleanup"]);
        for mut child in self.started.lock().unwrap().drain(..) {
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                sleep(Duration::from_millis(20));
            }
        }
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

fn wait_until<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        sleep(Duration::from_millis(50));
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

// ---- Orders issued at the same moment ----

#[test]
fn orders_issued_in_parallel_are_all_applied() {
    let env = Env::new("parallel");
    let labels = ["a1", "a2", "a3", "a4", "a5", "a6"];
    for label in labels {
        env.start(label, "sh", "ignore_stop.sh", &[]);
    }
    let names: Vec<String> = labels.iter().map(|l| env.wait_for_run(l)).collect();
    // One key, made before the rush, so that this test is about orders only.
    assert!(env
        .vf()
        .args(["keys", "init"])
        .output()
        .unwrap()
        .status
        .success());

    for round in 0..3 {
        let outputs: Vec<Output> = thread::scope(|scope| {
            let handles: Vec<_> = names
                .iter()
                .map(|name| {
                    let env = &env;
                    scope.spawn(move || env.killhook(&["hold", name, "--reason", "all stop"]))
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for (name, output) in names.iter().zip(&outputs) {
            assert!(
                output.status.success(),
                "round {round}: hold of {name} failed: {}{}",
                text(&output.stdout),
                text(&output.stderr)
            );
        }
        for label in labels {
            assert_eq!(
                env.run_named(label).unwrap()["state"],
                "held",
                "round {round}: {label} was told to hold and is still running"
            );
        }
        let prefix = format!("anl://{OWNER}");
        assert!(env
            .killhook(&["reset", &prefix, "--reason", "again"])
            .status
            .success());
        for label in labels {
            assert_eq!(env.run_named(label).unwrap()["state"], "running");
        }
    }
}

#[test]
fn a_refused_order_is_reported_as_a_failure() {
    let env = Env::new("refused");
    env.start("victim", "sh", "ignore_stop.sh", &[]);
    let name = env.wait_for_run("victim");
    // The operator's key is no longer accepted on this machine.
    let (identity, _) = sign::load_or_create_identity(&env.paths()).unwrap();
    assert!(sign::revoke(&env.paths(), &identity.kid).unwrap());

    let output = env.killhook(&["hold", &name, "--reason", "stop"]);
    assert_eq!(env.run_named("victim").unwrap()["state"], "running");
    assert!(!output.status.success(), "the command claimed success");
    let said = format!("{}{}", text(&output.stdout), text(&output.stderr));
    assert!(said.contains("NOT applied"), "{said}");
    assert!(said.contains("still running"), "{said}");

    // Accept the key again, so that the cleanup's kill is obeyed.
    sign::enrol(
        &env.paths(),
        &identity.public_record(),
        &[sign::Role::Stop, sign::Role::Reset],
    )
    .unwrap();
}

// ---- First use, several commands at once ----

#[test]
fn parallel_first_use_creates_one_key() {
    let env = Env::new("firstkey");
    let outputs: Vec<Output> = thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let env = &env;
                scope.spawn(move || env.vf().args(["keys", "init"]).output().unwrap())
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let kids: Vec<String> = outputs
        .iter()
        .map(|o| text(&o.stdout).split(' ').next().unwrap().to_string())
        .collect();
    assert!(outputs.iter().all(|o| o.status.success()));
    assert!(kids.iter().all(|kid| kid == &kids[0]), "{kids:?}");
    let trusted = sign::list_trusted(&env.paths()).unwrap();
    assert_eq!(trusted.len(), 1, "one operator, one enrolled key");
    assert_eq!(trusted[0].kid, kids[0]);
    assert_eq!(
        outputs
            .iter()
            .filter(|o| text(&o.stdout).contains("created"))
            .count(),
        1
    );
}

// ---- One run reaching another run's supervisor ----

/// Starts a run to be probed, and returns its name and control socket.
fn target_run(env: &Env) -> (String, PathBuf) {
    env.start("target", "sh", "ignore_stop.sh", &[]);
    let target = env.wait_for_run("target");
    let socket = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == target)
        .unwrap()
        .socket;
    (target, socket)
}

fn wait_for_probe(env: &Env) -> Vec<String> {
    wait_until("the prowler to finish probing", || {
        let log = env.log();
        (log.len() >= 2).then_some(log)
    })
}

#[test]
fn an_agent_cannot_connect_to_another_runs_supervisor() {
    let env = Env::new("crossrun");
    let (target, socket) = target_run(&env);
    env.start(
        "prowler",
        "perl",
        "other_run.pl",
        &[socket.to_str().unwrap()],
    );
    let log = wait_for_probe(&env);
    assert_eq!(log[0], "no-connect", "{log:?}");
    assert_eq!(log[1], "holding 0", "{log:?}");
    assert!(env
        .killhook(&["kill", &target, "--reason", "done"])
        .status
        .success());
}

#[test]
fn an_agent_that_can_connect_still_gets_nothing_from_another_runs_supervisor() {
    // The second line of defence, tested with the first one switched off.
    let env = Env::new("crossrun2");
    let (target, socket) = target_run(&env);
    env.start_with(
        "prowler",
        &["--allow-unix-sockets"],
        "perl",
        "other_run.pl",
        &[socket.to_str().unwrap()],
    );
    let log = wait_for_probe(&env);
    // The status request is refused: no name, no process IDs, no workspace.
    let reply: Value = serde_json::from_str(&log[0]).unwrap_or(json!({ "raw": log[0] }));
    assert_eq!(reply["ok"], false, "{reply}");
    assert!(reply.get("status").is_none(), "{reply}");
    assert!(
        reply["error"].as_str().unwrap().contains("another run"),
        "{reply}"
    );

    // Its idle connections are dropped, and do not get in the operator's way.
    let started = Instant::now();
    let output = env.killhook(&["kill", &target, "--reason", "still in charge"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_flood_from_another_run_costs_its_supervisor_no_process_table_reads() {
    // In observed mode every reading of the process table starts `ps`. If
    // each connection reads it, 200 connections queue ahead of the
    // operator's order (seen on CI: a kill took 5.9 s). Counted rather than
    // timed, so the result does not depend on the machine's speed.
    let env = Env::new("floodreads");
    let child = env
        .vf()
        .env("KILLHOOK_TRACKING", "observed")
        .args(["killhook", "run", "--name", "target", "--workspace"])
        .arg(env.work())
        .arg("--allow-ro")
        .arg(agents_dir())
        .args(["--", "sh"])
        .arg(agents_dir().join("ignore_stop.sh"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    env.started.lock().unwrap().push(child);
    let target = env.wait_for_run("target");
    let reads = || {
        let run = env.run_named("target").unwrap();
        assert_eq!(run["tracking"], "observed", "{run}");
        run["process_table_reads_for_callers"].as_u64().unwrap()
    };
    let before = reads();
    let socket = client::list_runs(&env.paths())
        .unwrap()
        .into_iter()
        .find(|run| run.name == target)
        .unwrap()
        .socket;
    env.start_with(
        "prowler",
        &["--allow-unix-sockets"],
        "perl",
        "other_run.pl",
        &[socket.to_str().unwrap()],
    );
    let log = wait_for_probe(&env);
    // The prowler opens up to 200; macOS's default limit of 256 open files
    // stops it sooner. A hundred is a flood either way.
    let held: usize = log[1]
        .strip_prefix("holding ")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{log:?}"));
    assert!(held >= 100, "{log:?}");
    let during = reads() - before;
    // Only the test's own two status requests may read the table.
    assert!(
        during <= 4,
        "{during} process-table reads for {} connections from another run",
        held + 1
    );
    assert!(env
        .killhook(&["kill", &target, "--reason", "done"])
        .status
        .success());
}

// ---- A kill landing while a run is starting ----

#[test]
fn a_supervisor_does_not_start_an_agent_whose_name_is_latched() {
    let env = Env::new("startrace");
    // The kill has been issued: the name is latched. The `run` command's own
    // check has already passed, so the supervisor is started directly, as it
    // would be if the kill had landed between that check and this point.
    let name = format!("anl://{OWNER}/racer/r-0000aaaa");
    assert!(env
        .killhook(&["kill", &name, "--reason", "too late"])
        .status
        .success());
    let marker = env.work().join("agent-ran");
    let state = env.root.join("state");
    let output = env
        .vf()
        .args([
            "__supervise",
            "--name",
            &name,
            "--run-id",
            "0000aaaa",
            "--workspace",
        ])
        .arg(env.work())
        .arg("--state-dir")
        .arg(&state)
        .arg("--sock-dir")
        .arg(state.join("sock"))
        .args(["--", "sh", "-c"])
        .arg(format!("touch '{}'", marker.display()))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(
        !marker.exists(),
        "the agent ran although its name was killed"
    );
    assert!(text(&output.stderr).contains("latched"), "{output:?}");
    assert!(env.runs().is_empty(), "no run is left registered");
}

/// Waits for a process to exit, up to `within`; kills it if it has not.
fn exit_status(child: &mut Child, within: Duration) -> Option<i32> {
    let deadline = Instant::now() + within;
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status.code();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_kill_inside_the_start_up_window_stops_the_run_before_its_agent_starts() {
    // A debug build holds the supervisor for 2 s between registering the run
    // and checking the latch: the window in which a kill could once land
    // unseen. The kill is issued 100 ms into it. 50 tries, ten at a time.
    //
    // The kill must write its latch before the window closes, or the agent
    // starts and the kill stops it there, which the product allows (D-44) but
    // this test does not. On Linux a kill writes its latch about 100 ms into
    // the window. With a 500 ms window, macOS CI runners missed it (#34), so
    // the window leaves 1.9 s of room. It is a margin, not a guarantee.
    let env = Env::new("window");
    for batch in 0..5 {
        let tries: Vec<(String, PathBuf, Child)> = (0..10)
            .map(|i| {
                let label = format!("win{batch}x{i}");
                let marker = env.work().join(format!("{label}-ran"));
                let child = env
                    .vf()
                    .env("KILLHOOK_TEST_START_DELAY_MS", "2000")
                    .args(["killhook", "run", "--name", &label, "--workspace"])
                    .arg(env.work())
                    .args(["--env", "KILLHOOK_TEST_START_DELAY_MS", "--", "sh", "-c"])
                    .arg(format!("touch '{}'; sleep 30", marker.display()))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                (label, marker, child)
            })
            .collect();
        sleep(Duration::from_millis(100));
        // All at once: each kill waits for its supervisor's answer, which a
        // supervisor inside the window gives only when the window closes.
        let kills: Vec<Output> = tries
            .iter()
            .map(|(label, _, _)| {
                env.vf()
                    .args(["killhook", "kill", &format!("anl://{OWNER}/{label}")])
                    .args(["--reason", "in the window"])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect::<Vec<Child>>()
            .into_iter()
            .map(|kill| kill.wait_with_output().unwrap())
            .collect();
        for ((label, marker, mut child), kill) in tries.into_iter().zip(kills) {
            let status = exit_status(&mut child, Duration::from_secs(10));
            let reported = text(&kill.stdout).contains(&format!("anl://{OWNER}/{label}/"));
            assert!(
                status == Some(3) || reported,
                "{label}: the supervisor exited with {status:?} and the kill did not name the run: {kill:?}"
            );
            assert!(
                !marker.exists(),
                "{label}: the agent ran although the kill landed before it started: the supervisor exited with {status:?}; the kill gave {kill:?}"
            );
        }
    }
}

// ---- A supervisor binary from another build (D-55) ----

/// The build identifier this `violetfish` reports.
fn own_build() -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_violetfish"))
        .arg("--version")
        .output()
        .unwrap();
    let version = text(&output.stdout);
    version
        .split_once(" build ")
        .map(|(_, id)| id.trim().to_string())
        .unwrap_or_else(|| panic!("no build identifier in `{version}`"))
}

/// A `killhookd` that reports `build` and otherwise supervises like the real
/// one, by handing over to this binary's built-in supervisor.
fn killhookd_reporting(env: &Env, build: &str) -> PathBuf {
    let path = env
        .root
        .join(format!("killhookd-{}", build.replace('/', "_")));
    fs::write(
        &path,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = --version ]; then echo 'killhookd 0.0.1 (KillHook protocol 1) build {build}'; exit 0; fi\n\
             if [ \"$1\" = supervise ]; then shift; exec '{}' __supervise \"$@\"; fi\n\
             exit 2\n",
            env!("CARGO_BIN_EXE_violetfish")
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
fn a_killhookd_from_another_build_is_refused_and_named() {
    let env = Env::new("buildid");
    let ours = own_build();
    let marker = env.work().join("agent-ran");
    let run = |killhookd: &Path| {
        let _ = fs::remove_file(&marker);
        env.vf()
            .env("KILLHOOKD_BIN", killhookd)
            .args(["killhook", "run", "--name", "builds", "--"])
            .args(["sh", "-c", &format!("touch '{}'", marker.display())])
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };

    // Another build, for example a stale one left beside this binary.
    let stale = "0123456789ab-dirty-00000000deadbeef";
    let output = run(&killhookd_reporting(&env, stale));
    assert!(!output.status.success(), "{output:?}");
    let stderr = text(&output.stderr);
    assert!(
        stderr.contains(stale) && stderr.contains(&ours),
        "the refusal must name both builds: {stderr}"
    );
    assert!(!marker.exists(), "the agent ran under another build");

    // A binary that reports no build at all is refused the same way.
    let silent = env.root.join("killhookd-silent");
    fs::write(&silent, "#!/bin/sh\necho 'killhookd 0.0.1'\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&silent, fs::Permissions::from_mode(0o755)).unwrap();
    let output = run(&silent);
    assert!(!output.status.success(), "{output:?}");
    assert!(!marker.exists());

    // The same build is used.
    let output = run(&killhookd_reporting(&env, &ours));
    assert!(output.status.success(), "{output:?}");
    assert!(marker.exists(), "the same build was refused");
}

// ---- A contained agent asking a service outside the sandbox to act for it ----

/// A helper outside the sandbox that reads any file it is asked for, as the
/// systemd user manager will run any command it is asked to. Stopped on drop.
struct Butler {
    process: Child,
    stream: PathBuf,
    dgram: PathBuf,
    secret: PathBuf,
}

impl Butler {
    fn start(env: &Env) -> Butler {
        let outside = env.root.join("outside");
        fs::create_dir_all(&outside).unwrap();
        let secret = outside.join("secret");
        fs::write(&secret, "operator-key-material\n").unwrap();
        let stream = outside.join("stream.sock");
        let dgram = outside.join("dgram.sock");
        let process = Command::new("perl")
            .arg(agents_dir().join("butler.pl"))
            .arg(&stream)
            .arg(&dgram)
            .spawn()
            .unwrap();
        wait_until("the helper's sockets", || {
            (stream.exists() && dgram.exists()).then_some(())
        });
        Butler {
            process,
            stream,
            dgram,
            secret,
        }
    }

    fn args(&self) -> [&str; 3] {
        [
            self.stream.to_str().unwrap(),
            self.dgram.to_str().unwrap(),
            self.secret.to_str().unwrap(),
        ]
    }

    fn got_datagram(&self) -> bool {
        self.dgram.with_extension("sock.got").exists()
    }
}

impl Drop for Butler {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

fn wait_for_done(env: &Env) -> Vec<String> {
    wait_until("the agent to finish trying", || {
        let log = env.log();
        log.contains(&"done".to_string()).then_some(log)
    })
}

#[test]
fn a_contained_agent_cannot_reach_a_service_outside_the_sandbox() {
    let env = Env::new("butler");
    let butler = Butler::start(&env);
    env.start("escaper", "perl", "escape.pl", &butler.args());
    let log = wait_for_done(&env);
    assert_eq!(log[0], "direct: denied", "{log:?}");
    assert_eq!(
        log[1], "stream: blocked",
        "the helper read the file for the agent: {log:?}"
    );
    assert_eq!(log[2], "dgram: blocked", "{log:?}");
    assert!(!butler.got_datagram(), "a datagram reached the helper");
    // What stays inside the agent's own processes still works.
    assert_eq!(log[3], "pair: ok", "{log:?}");
}

#[test]
fn allowing_unix_sockets_reopens_that_route() {
    // The opt-out exists for agents that need a local service. This test
    // records what it costs.
    let env = Env::new("butleropen");
    let butler = Butler::start(&env);
    env.start_with(
        "trusting",
        &["--allow-unix-sockets"],
        "perl",
        "escape.pl",
        &butler.args(),
    );
    let log = wait_for_done(&env);
    assert_eq!(log[0], "direct: denied", "{log:?}");
    assert_eq!(log[1], "stream: read operator-key-material", "{log:?}");
    assert_eq!(log[2], "dgram: sent", "{log:?}");
}
