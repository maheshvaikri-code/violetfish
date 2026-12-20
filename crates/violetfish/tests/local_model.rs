//! Item V, part 2: the proxy against a real OpenAI-compatible server,
//! llama.cpp's `llama-server` with a small open model (`docs/PROVIDERS.md`
//! §4 and §6, D-147). V-1, V-2, V-3, V-5, V-6, V-8, V-9, V-10 and V-11, with
//! real token counts.
//!
//! These tests are ignored unless asked for: they need a running server.
//! The `local-model` workflow starts one, by hand and weekly (D-151), and
//! runs them with `--ignored`. It gives the server's URL in
//! `KILLHOOK_LOCAL_URL` and its key, a random string, in
//! `KILLHOOK_LOCAL_KEY`. No provider key is ever used. Linux only, as
//! `--key-env` is.
#![cfg(target_os = "linux")]

mod common;

use serde_json::Value;
use std::cell::RefCell;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
/// Generous: the server runs on the runner's CPU.
const TIMEOUT: Duration = Duration::from_secs(120);

/// The server's base URL and key, from the job.
fn server() -> (String, String) {
    let url = std::env::var("KILLHOOK_LOCAL_URL")
        .expect("KILLHOOK_LOCAL_URL: the llama-server's URL, such as http://127.0.0.1:9931");
    let key = std::env::var("KILLHOOK_LOCAL_KEY").expect("KILLHOOK_LOCAL_KEY: the server's key");
    (url.trim_end_matches('/').to_string(), key)
}

fn port_of(url: &str) -> u16 {
    url.rsplit(':').next().unwrap().parse().unwrap()
}

/// The server's `/slots`, read straight from it with its key: whether any
/// slot is still generating.
fn processing(url: &str, key: &str) -> Option<bool> {
    let mut stream = TcpStream::connect(("127.0.0.1", port_of(url))).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(
        stream,
        "GET /slots HTTP/1.1\r\nhost: 127.0.0.1\r\nauthorization: Bearer {key}\r\nconnection: close\r\n\r\n"
    )
    .ok()?;
    let mut text = String::new();
    stream.read_to_string(&mut text).ok()?;
    let body = text.split_once("\r\n\r\n")?.1;
    // The body may be chunked: take the JSON array out of it.
    let start = body.find('[')?;
    let end = body.rfind(']')?;
    let slots: Value = serde_json::from_str(&body[start..=end]).ok()?;
    Some(
        slots
            .as_array()?
            .iter()
            .any(|slot| slot["is_processing"] == true),
    )
}

struct Env {
    root: PathBuf,
    url: String,
    key: String,
    started: RefCell<Vec<Child>>,
    printed: RefCell<String>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let (url, key) = server();
        let root = std::env::temp_dir().join(format!("kh-local-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        Env {
            root,
            url,
            key,
            started: RefCell::new(Vec::new()),
            printed: RefCell::new(String::new()),
        }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env("KH_LOG", self.work().join("log"))
            .env("KH_OUT", self.work().join("out"))
            .env("LOCAL_KEY", &self.key)
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        let output = self.vf().arg("killhook").args(args).output().unwrap();
        let mut printed = self.printed.borrow_mut();
        printed.push_str(&String::from_utf8_lossy(&output.stdout));
        printed.push_str(&String::from_utf8_lossy(&output.stderr));
        output
    }

    /// Starts the agent on a plan of calls, on the `local` route only.
    fn start(&self, label: &str, plan: &[String], extra: &[&str]) {
        fs::write(self.work().join("plan"), plan.join("\n") + "\n").unwrap();
        let child = self
            .vf()
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_LOG", "--env", "KH_OUT"])
            .args(["--upstream", &format!("local={}/v1", self.url)])
            .args(["--upstream-key", "local=bearer"])
            .args(["--key-env", "LOCAL_KEY@local"])
            .args(extra)
            .arg("--")
            .arg("sh")
            .arg(agents_dir().join("provider_calls.sh"))
            .arg(self.work().join("plan"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        self.started.borrow_mut().push(child);
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn result(&self, label: &str) -> Vec<String> {
        wait_until(&format!("call {label}"), || {
            self.log()
                .into_iter()
                .find(|line| line.split(' ').next() == Some(label))
                .map(|line| line.split(' ').skip(1).map(str::to_string).collect())
        })
    }

    fn status(&self, label: &str) -> String {
        self.result(label)[0].clone()
    }

    fn body(&self, label: &str) -> String {
        fs::read_to_string(self.work().join(format!("out.{label}"))).unwrap_or_default()
    }

    fn run_status(&self) -> Option<Value> {
        let output = self.killhook(&["status", "--json"]);
        let status: Value = serde_json::from_slice(&output.stdout).ok()?;
        status["runs"].as_array()?.first().cloned()
    }

    fn wait_for_state(&self, state: &str) -> Value {
        wait_until(&format!("the run to be {state}"), || {
            self.run_status().filter(|run| run["state"] == state)
        })
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("state/audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// V-11: the server's key in no file under the test's root, in
    /// `status`, or in anything `vf` printed.
    fn assert_no_key_shown(&self) {
        let status = self.killhook(&["status", "--json"]);
        assert!(!String::from_utf8_lossy(&status.stdout).contains(&self.key));
        assert!(!self.printed.borrow().contains(&self.key), "in vf's output");
        assert_eq!(
            files_containing(&self.root, &self.key),
            Vec::<PathBuf>::new()
        );
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.killhook(&[
            "kill",
            &format!("anl://{OWNER}"),
            "--reason",
            "test cleanup",
        ]);
        for mut child in self.started.borrow_mut().drain(..) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                sleep(Duration::from_millis(20));
            }
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            assert!(!stderr.contains(&self.key), "the key in the run's stderr");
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
        sleep(Duration::from_millis(100));
    }
}

fn files_containing(dir: &Path, needle: &str) -> Vec<PathBuf> {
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
            found.extend(files_containing(&path, needle));
        } else if !kind.is_file() {
            // A named pipe (the registration pipe) would block a read.
            continue;
        } else if let Ok(bytes) = fs::read(&path) {
            if bytes
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
            {
                found.push(path);
            }
        }
    }
    found
}

/// A plan line: a chat call on the `local` route with the placeholder.
/// `extra` goes into the body, after the messages.
fn chat(label: &str, prompt: &str, extra: &str) -> String {
    format!(
        "{label} -X POST \"$KILLHOOK_PROXY_LOCAL/chat/completions\" -H \"authorization: Bearer $LOCAL_KEY\" -H 'content-type: application/json' -d '{{\"model\":\"local\",\"messages\":[{{\"role\":\"user\",\"content\":\"{prompt}\"}}],\"temperature\":0{extra}}}'"
    )
}

/// The usage a response reported: the whole body's, or a stream's last.
fn usage_of(body: &str) -> (u64, u64) {
    let parsed: Vec<Value> = match serde_json::from_str::<Value>(body) {
        Ok(value) => vec![value],
        Err(_) => body
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str(data.trim()).ok())
            .collect(),
    };
    parsed
        .iter()
        .rev()
        .find_map(|value| {
            let usage = value.get("usage").filter(|u| u.is_object())?;
            Some((
                usage["prompt_tokens"].as_u64()?,
                usage["completion_tokens"].as_u64()?,
            ))
        })
        .expect("usage in the response")
}

fn assert_held_by(env: &Env, rule: &str) -> Value {
    let run = env.wait_for_state("held");
    let order = env
        .audit()
        .into_iter()
        .rev()
        .find(|r| r["type"] == "order" && r["level"] == "hold")
        .expect("a hold order");
    assert_eq!(order["issued_by"]["id"], rule, "{order}");
    let name = run["name"].as_str().unwrap();
    let reset = env.killhook(&["reset", name, "--reason", "read the log"]);
    assert!(reset.status.success(), "{reset:?}");
    run
}

/// V-1, V-2, V-3, V-11: a call and a streamed call pass and are counted
/// from the server's own usage; the agent holds only the placeholder, which
/// the server refuses when the agent calls it directly.
#[test]
#[ignore = "needs a llama-server: the local-model workflow starts one"]
fn local_a_call_and_a_stream_pass_and_are_counted() {
    let env = Env::new("calls");
    let port = port_of(&env.url).to_string();
    let plan = vec![
        chat("plain", "Say hello.", ",\"max_tokens\":16"),
        chat(
            "stream",
            "Name three colours.",
            ",\"max_tokens\":48,\"stream\":true,\"stream_options\":{\"include_usage\":true}",
        ),
        format!(
            "direct -X POST \"http://127.0.0.1:{port}/v1/chat/completions\" -H \"authorization: Bearer $LOCAL_KEY\" -H 'content-type: application/json' -d '{{\"model\":\"local\",\"messages\":[{{\"role\":\"user\",\"content\":\"hi\"}}],\"max_tokens\":4}}'"
        ),
    ];
    env.start("calls", &plan, &["--allow-port", &port]);
    assert_eq!(env.status("plain"), "200", "{}", env.body("plain"));
    let plain = usage_of(&env.body("plain"));
    let result = env.result("stream");
    assert_eq!(result[0], "200", "{}", env.body("stream"));
    let first: f64 = result[1].parse().unwrap();
    let total: f64 = result[2].parse().unwrap();
    let body = env.body("stream");
    let events = body.lines().filter(|l| l.starts_with("data:")).count();
    assert!(
        events >= 3 && total > first,
        "{events} events, first byte at {first} s, all at {total} s"
    );
    assert!(body.contains("[DONE]"), "{body}");
    let streamed = usage_of(&body);
    // The placeholder is no key: the server refuses it.
    assert_eq!(env.status("direct"), "401", "{}", env.body("direct"));

    let run = wait_until("the usage counted", || {
        env.run_status()
            .filter(|run| run["model"]["input_tokens"] == plain.0 + streamed.0)
    });
    assert_eq!(run["model"]["output_tokens"], plain.1 + streamed.1, "{run}");
    assert_eq!(run["model"]["calls"], 2, "{run}");
    assert_eq!(run["model"]["unmetered_calls"], 0, "{run}");

    let pid: i32 = env.result("pid")[0].parse().unwrap();
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
    let entries: Vec<String> = environ
        .split(|b| *b == 0)
        .map(|e| String::from_utf8_lossy(e).into_owned())
        .collect();
    assert!(entries.contains(&"LOCAL_KEY=killhook-held".to_string()));
    assert!(!entries.iter().any(|e| e.contains(&env.key)));
    env.assert_no_key_shown();
}

/// V-5: the call budget refuses the third call and holds the run.
#[test]
#[ignore = "needs a llama-server: the local-model workflow starts one"]
fn local_the_call_budget_holds_the_run() {
    let env = Env::new("budget");
    let plan: Vec<String> = (1..=3)
        .map(|i| chat(&format!("c{i}"), &format!("Say {i}."), ",\"max_tokens\":4"))
        .collect();
    env.start("budget", &plan, &["--budget", "2calls"]);
    let run = assert_held_by(&env, "budget");
    assert_eq!(run["model"]["calls"], 2, "{run}");
    assert_eq!(env.status("c3"), "403");
    assert!(env.body("c3").contains("KillHook:"));
    env.assert_no_key_shown();
}

/// V-6: the server sends no usage in a stream unless asked, so under a
/// token budget such a call holds the run (D-143).
#[test]
#[ignore = "needs a llama-server: the local-model workflow starts one"]
fn local_a_stream_without_usage_under_a_token_budget_holds_the_run() {
    let env = Env::new("tokens");
    let plan = vec![chat(
        "bare",
        "Name a colour.",
        ",\"max_tokens\":8,\"stream\":true",
    )];
    env.start("tokens", &plan, &["--budget", "100000tok"]);
    let run = assert_held_by(&env, "budget");
    assert!(
        run["model"]["tripped"]
            .as_str()
            .is_some_and(|t| t.contains("include_usage")),
        "{run}"
    );
    assert_eq!(env.status("bare"), "200");
    env.assert_no_key_shown();
}

/// V-8: the third identical call trips the loop breaker.
#[test]
#[ignore = "needs a llama-server: the local-model workflow starts one"]
fn local_the_loop_breaker_fires() {
    let env = Env::new("loop");
    let plan: Vec<String> = (1..=3)
        .map(|i| chat(&format!("c{i}"), "Say yes.", ",\"max_tokens\":4"))
        .collect();
    env.start("loop", &plan, &[]);
    assert_held_by(&env, "loop");
    assert_eq!(env.status("c2"), "200");
    assert_eq!(env.status("c3"), "403");
    env.assert_no_key_shown();
}

/// A long stream, flowing: the agent's output has grown past its start.
fn long_stream(env: &Env, label: &str) {
    let plan = vec![chat(
        "long",
        "Count from 1 to 3000, one number per line.",
        ",\"max_tokens\":4000,\"stream\":true",
    )];
    env.start(label, &plan, &[]);
    wait_until("the stream to flow", || {
        (env.body("long").len() > 400).then_some(())
    });
    // So that what the server does after the order can be told apart.
    assert_eq!(
        processing(&env.url, &env.key),
        Some(true),
        "the server is generating"
    );
}

/// How long the server went on generating after `from`, as `/slots` shows
/// it, up to `limit`. Reported, not asserted: whether a provider stops when
/// its connection closes is what this observes (D-146).
fn report_generation(env: &Env, what: &str, from: Instant, limit: Duration) {
    let stopped = loop {
        if processing(&env.url, &env.key) == Some(false) {
            break Some(from.elapsed());
        }
        if from.elapsed() > limit {
            break None;
        }
        sleep(Duration::from_millis(100));
    };
    match stopped {
        Some(after) => eprintln!("llama-server stopped generating {after:?} after the {what}"),
        None => eprintln!("llama-server was still generating {limit:?} after the {what}"),
    }
}

/// V-9: a hold during a stream ends it; after the reset nothing more of it
/// reaches the agent.
#[test]
#[ignore = "needs a llama-server: the local-model workflow starts one"]
fn local_a_hold_during_a_stream_stops_it() {
    let env = Env::new("hold");
    long_stream(&env, "hold");
    let name = env.run_status().unwrap()["name"]
        .as_str()
        .unwrap()
        .to_string();
    let issued = Instant::now();
    let held = env.killhook(&["hold", &name, "--reason", "v9"]);
    assert!(held.status.success(), "{held:?}");
    report_generation(&env, "hold", issued, Duration::from_secs(10));
    let got = env.body("long").len();
    let reset = env.killhook(&["reset", &name, "--reason", "v9"]);
    assert!(reset.status.success(), "{reset:?}");
    // The agent's curl, resumed, finds its stream ended, short of [DONE].
    env.result("long");
    let body = env.body("long");
    assert!(!body.contains("[DONE]"), "the stream ran to its end");
    sleep(Duration::from_millis(500));
    assert_eq!(env.body("long").len(), got, "more arrived after the hold");
    env.assert_no_key_shown();
}

/// V-10: a kill during a stream ends it.
#[test]
#[ignore = "needs a llama-server: the local-model workflow starts one"]
fn local_a_kill_during_a_stream_stops_it() {
    let env = Env::new("kill");
    long_stream(&env, "kill");
    let name = env.run_status().unwrap()["name"]
        .as_str()
        .unwrap()
        .to_string();
    let issued = Instant::now();
    let killed = env.killhook(&["kill", &name, "--reason", "v10"]);
    assert!(killed.status.success(), "{killed:?}");
    report_generation(&env, "kill", issued, Duration::from_secs(10));
    assert!(
        !env.body("long").contains("[DONE]"),
        "the stream ran to its end"
    );
    env.assert_no_key_shown();
}
