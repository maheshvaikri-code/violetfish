//! Item V, part 2: model providers through the proxy (`docs/PROVIDERS.md`,
//! tests V-1 to V-11).
//!
//! Each provider is a stub inside the test that speaks its framing and
//! checks its key in its place, against a random key the test made. No real
//! provider is contacted and no real key is used. Linux only: elsewhere
//! `--key-env` is refused.
#![cfg(target_os = "linux")]

mod common;

use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

const OWNER: &str = "tester";
const TIMEOUT: Duration = Duration::from_secs(20);
/// Every call reports 11 input and 7 output tokens, in each shape.
const INPUT: u64 = 11;
const OUTPUT: u64 = 7;

// ---- The providers ----

/// How the agent sends its key.
#[derive(Clone, Copy)]
enum Auth {
    Bearer,
    Header(&'static str),
    Query(&'static str),
}

/// One provider's calls as an agent makes them.
#[derive(Clone, Copy)]
struct Provider {
    /// A label for log lines and files.
    label: &'static str,
    /// The proxy's route.
    route: &'static str,
    /// The agent's variable with the key's placeholder.
    key_var: &'static str,
    /// The agent's variable with the proxy's base URL for the route.
    base_var: &'static str,
    plain: &'static str,
    stream: &'static str,
    auth: Auth,
    /// The body of a plain call, without its closing brace; a streamed call
    /// adds `stream_extra`.
    body: &'static str,
    stream_extra: &'static str,
}

const CHAT_BODY: &str = r#"{"model":"gpt-x","messages":[{"role":"user","content":"hi"}]"#;
const USAGE_ON: &str = r#","stream":true,"stream_options":{"include_usage":true}"#;
const GEMINI_BODY: &str = r#"{"contents":[{"parts":[{"text":"hi"}]}]"#;

const PROVIDERS: [Provider; 10] = [
    Provider {
        label: "openai",
        route: "openai",
        key_var: "OPENAI_API_KEY",
        base_var: "OPENAI_BASE_URL",
        plain: "v1/chat/completions",
        stream: "v1/chat/completions",
        auth: Auth::Bearer,
        body: CHAT_BODY,
        stream_extra: USAGE_ON,
    },
    Provider {
        label: "responses",
        route: "openai",
        key_var: "OPENAI_API_KEY",
        base_var: "OPENAI_BASE_URL",
        plain: "v1/responses",
        stream: "v1/responses",
        auth: Auth::Bearer,
        body: r#"{"model":"gpt-x","input":"hi""#,
        stream_extra: r#","stream":true"#,
    },
    Provider {
        label: "gemini",
        route: "gemini",
        key_var: "GEMINI_API_KEY",
        base_var: "KILLHOOK_PROXY_GEMINI",
        plain: "v1beta/models/gemini-x:generateContent",
        stream: "v1beta/models/gemini-x:streamGenerateContent?alt=sse",
        auth: Auth::Header("x-goog-api-key"),
        body: GEMINI_BODY,
        stream_extra: "",
    },
    Provider {
        label: "geminiquery",
        route: "gemini",
        key_var: "GEMINI_API_KEY",
        base_var: "KILLHOOK_PROXY_GEMINI",
        plain: "v1beta/models/gemini-x:generateContent",
        stream: "v1beta/models/gemini-x:streamGenerateContent?alt=sse",
        auth: Auth::Query("key"),
        body: GEMINI_BODY,
        stream_extra: "",
    },
    Provider {
        label: "geminiarray",
        route: "gemini",
        key_var: "GEMINI_API_KEY",
        base_var: "KILLHOOK_PROXY_GEMINI",
        plain: "v1beta/models/gemini-x:generateContent",
        stream: "v1beta/models/gemini-x:streamGenerateContent",
        auth: Auth::Header("x-goog-api-key"),
        body: GEMINI_BODY,
        stream_extra: "",
    },
    Provider {
        label: "geminioai",
        route: "geminioai",
        key_var: "GEMINI_API_KEY",
        base_var: "KILLHOOK_PROXY_GEMINIOAI",
        plain: "chat/completions",
        stream: "chat/completions",
        auth: Auth::Bearer,
        body: CHAT_BODY,
        stream_extra: USAGE_ON,
    },
    Provider {
        label: "xai",
        route: "xai",
        key_var: "XAI_API_KEY",
        base_var: "KILLHOOK_PROXY_XAI",
        plain: "v1/chat/completions",
        stream: "v1/chat/completions",
        auth: Auth::Bearer,
        body: CHAT_BODY,
        stream_extra: USAGE_ON,
    },
    Provider {
        label: "deepseek",
        route: "deepseek",
        key_var: "DEEPSEEK_API_KEY",
        base_var: "KILLHOOK_PROXY_DEEPSEEK",
        plain: "chat/completions",
        stream: "chat/completions",
        auth: Auth::Bearer,
        body: CHAT_BODY,
        // DeepSeek reports usage in a stream without being asked.
        stream_extra: r#","stream":true"#,
    },
    Provider {
        label: "qwen",
        route: "qwen",
        key_var: "DASHSCOPE_API_KEY",
        base_var: "KILLHOOK_PROXY_QWEN",
        plain: "chat/completions",
        stream: "chat/completions",
        auth: Auth::Bearer,
        body: CHAT_BODY,
        stream_extra: USAGE_ON,
    },
    Provider {
        label: "local",
        route: "local",
        key_var: "LOCAL_KEY",
        base_var: "KILLHOOK_PROXY_LOCAL",
        plain: "v1/chat/completions",
        stream: "v1/chat/completions",
        auth: Auth::Bearer,
        body: CHAT_BODY,
        stream_extra: USAGE_ON,
    },
];

/// The routes the operator adds, each with its key's places, and the
/// variable whose key belongs to it.
const ROUTES: [(&str, &str, &str); 6] = [
    (
        "gemini",
        "header:x-goog-api-key,query:key",
        "GEMINI_API_KEY",
    ),
    ("geminioai", "bearer", "GEMINI_API_KEY"),
    ("xai", "bearer", "XAI_API_KEY"),
    ("deepseek", "bearer", "DEEPSEEK_API_KEY"),
    ("qwen", "bearer", "DASHSCOPE_API_KEY"),
    ("local", "bearer", "LOCAL_KEY"),
];

/// The held keys, with the routes each may go to (D-141). The OpenAI key
/// names none, so it goes where a key went before: the built-in routes.
const KEYS: [(&str, &str); 6] = [
    ("OPENAI_API_KEY", ""),
    ("GEMINI_API_KEY", "@gemini@geminioai"),
    ("XAI_API_KEY", "@xai"),
    ("DEEPSEEK_API_KEY", "@deepseek"),
    ("DASHSCOPE_API_KEY", "@qwen"),
    ("LOCAL_KEY", "@local"),
];

fn key_var_of(route: &str) -> &'static str {
    match route {
        "openai" | "anthropic" => "OPENAI_API_KEY",
        other => {
            ROUTES
                .iter()
                .find(|(name, _, _)| *name == other)
                .expect("a route")
                .2
        }
    }
}

/// A random string, never a real credential.
fn random_key(tag: &str) -> String {
    let mut bytes = [0u8; 18];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .unwrap();
    let text: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("test-{tag}-{text}")
}

// ---- The stub provider ----

/// One request the stub received, as it arrived.
#[derive(Debug, Clone)]
struct Seen {
    route: String,
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Default)]
struct Record {
    seen: Vec<Seen>,
    /// Endless streams: route and when each started and ended.
    started: Vec<(String, Instant)>,
    ended: Vec<(String, Instant)>,
}

/// A stand-in for every provider at once. The route is the first segment of
/// the path, as each route's upstream is `<stub>/<route>`.
struct Stub {
    port: u16,
    record: Arc<Mutex<Record>>,
}

/// What each framing answers.
const CHAT_PLAIN: &str = r#"{"id":"c1","choices":[{"message":{"role":"assistant","content":"ok"}}],"usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}}"#;
const RESPONSES_PLAIN: &str =
    r#"{"id":"r1","output":[],"usage":{"input_tokens":11,"output_tokens":7,"total_tokens":18}}"#;
const GEMINI_PLAIN: &str = r#"{"candidates":[{"content":{"parts":[{"text":"ok"}]}}],"usageMetadata":{"promptTokenCount":9,"toolUsePromptTokenCount":2,"candidatesTokenCount":5,"thoughtsTokenCount":2,"cachedContentTokenCount":3,"totalTokenCount":18}}"#;

/// The pieces of a streamed answer, sent 300 ms apart.
fn stream_pieces(route: &str, target: &str, body: &str) -> (&'static str, Vec<String>) {
    let sse = "text/event-stream";
    let usage_asked = body.contains("include_usage");
    if route == "openai" && target.ends_with("/responses") {
        // C: event lines; usage in response.completed; no [DONE].
        return (
            sse,
            vec![
                "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n".into(),
                "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\"}\n\n".into(),
                "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"usage\":{\"input_tokens\":11,\"output_tokens\":7}}}\n\n".into(),
            ],
        );
    }
    if route == "gemini" {
        let first = r#"{"candidates":[{"content":{"parts":[{"text":"o"}]}}],"usageMetadata":{"promptTokenCount":9,"toolUsePromptTokenCount":2,"candidatesTokenCount":1}}"#;
        let last = r#"{"candidates":[{"content":{"parts":[{"text":"k"}]}}],"usageMetadata":{"promptTokenCount":9,"toolUsePromptTokenCount":2,"candidatesTokenCount":5,"thoughtsTokenCount":2,"totalTokenCount":18}}"#;
        if target.contains("alt=sse") {
            // D: each event a whole response, CRLF line ends.
            return (
                sse,
                vec![
                    format!("data: {first}\r\n\r\n"),
                    format!("data: {last}\r\n\r\n"),
                    "data: {\"candidates\":[]}\r\n\r\n".into(),
                ],
            );
        }
        // E: one JSON array, sent a piece at a time.
        return (
            "application/json; charset=UTF-8",
            vec![format!("[{first}"), format!(",\r\n{last}"), "]".into()],
        );
    }
    let delta = |text: &str, usage: &str| {
        format!("{{\"id\":\"c1\",\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}}}}]{usage}}}")
    };
    let usage = r#""usage":{"prompt_tokens":11,"completion_tokens":7,"total_tokens":18}"#;
    if route == "deepseek" {
        // B: usage in the last content chunk, null before it.
        return (
            sse,
            vec![
                format!("data: {}\n\n", delta("o", ",\"usage\":null")),
                format!("data: {}\n\n", delta("k", &format!(",{usage}"))),
                "data: [DONE]\n\n".into(),
            ],
        );
    }
    // A: usage in a last chunk with no choices, only if asked for.
    let last = if usage_asked {
        format!("data: {{\"id\":\"c1\",\"choices\":[],{usage}}}\n\ndata: [DONE]\n\n")
    } else {
        "data: [DONE]\n\n".to_string()
    };
    let mut pieces = vec![
        format!("data: {}\n\n", delta("o", "")),
        format!("data: {}\n\n", delta("k", "")),
        last,
    ];
    if route == "local" {
        // F: comments, ids and CRLF line ends, as llama-server sends.
        pieces = pieces
            .into_iter()
            .enumerate()
            .map(|(i, piece)| format!(": ping\nid: {i}\n{piece}").replace('\n', "\r\n"))
            .collect();
    }
    (sse, pieces)
}

fn plain_answer(route: &str, target: &str) -> &'static str {
    if route == "gemini" {
        GEMINI_PLAIN
    } else if target.ends_with("/responses") {
        RESPONSES_PLAIN
    } else {
        CHAT_PLAIN
    }
}

impl Stub {
    /// `keys` maps each route to the key it accepts.
    fn start(keys: HashMap<String, String>) -> Stub {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let record = Arc::new(Mutex::new(Record::default()));
        let shared = Arc::clone(&record);
        let keys = Arc::new(keys);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let record = Arc::clone(&shared);
                let keys = Arc::clone(&keys);
                thread::spawn(move || {
                    let _ = Stub::answer(stream, &record, &keys);
                });
            }
        });
        Stub { port, record }
    }

    fn answer(
        stream: TcpStream,
        record: &Mutex<Record>,
        keys: &HashMap<String, String>,
    ) -> std::io::Result<()> {
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut words = first.split(' ');
        let method = words.next().unwrap_or("").to_string();
        let target = words.next().unwrap_or("").to_string();
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        let length: usize = headers
            .iter()
            .find(|(name, _)| name == "content-length")
            .and_then(|(_, value)| value.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let route = target
            .trim_start_matches('/')
            .split(['/', '?'])
            .next()
            .unwrap_or("")
            .to_string();
        let seen = Seen {
            route: route.clone(),
            method,
            target: target.clone(),
            headers,
            body: String::from_utf8_lossy(&body).to_string(),
        };
        // The key in this provider's place, and nowhere else.
        let expected = keys.get(&route).cloned().unwrap_or_default();
        let query_key = target
            .split_once('?')
            .map(|(_, query)| query)
            .unwrap_or("")
            .split('&')
            .find_map(|pair| pair.strip_prefix("key="))
            .map(str::to_string);
        let authorised = !expected.is_empty()
            && if route == "gemini" {
                seen.header("x-goog-api-key") == Some(expected.as_str())
                    || query_key.as_deref() == Some(expected.as_str())
            } else {
                seen.header("authorization") == Some(format!("Bearer {expected}").as_str())
            };
        let endless = seen.body.contains("stub_endless");
        let streamed = seen.body.contains("\"stream\":true") || target.contains(":stream");
        record.lock().unwrap().seen.push(seen.clone());

        if !authorised {
            let body = r#"{"error":{"message":"invalid key"}}"#;
            return write!(
                writer,
                "HTTP/1.1 401 Unauthorized\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
        if endless {
            write!(
                writer,
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
            )?;
            let mut announced = false;
            loop {
                let event = "data: {\"choices\":[{\"delta\":{\"content\":\"more\"}}]}\n\n";
                let sent =
                    write!(writer, "{:x}\r\n{event}\r\n", event.len()).and_then(|_| writer.flush());
                if sent.is_err() {
                    record.lock().unwrap().ended.push((route, Instant::now()));
                    return Ok(());
                }
                if !announced {
                    record
                        .lock()
                        .unwrap()
                        .started
                        .push((route.clone(), Instant::now()));
                    announced = true;
                }
                sleep(Duration::from_millis(100));
            }
        }
        if streamed {
            let (content_type, pieces) = stream_pieces(&route, &target, &seen.body);
            write!(
                writer,
                "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\nx-stub: {route}\r\ntransfer-encoding: chunked\r\nconnection: close\r\n\r\n"
            )?;
            for piece in pieces {
                write!(writer, "{:x}\r\n{piece}\r\n", piece.len())?;
                writer.flush()?;
                sleep(Duration::from_millis(300));
            }
            return write!(writer, "0\r\n\r\n");
        }
        let body = plain_answer(&route, &target);
        write!(
            writer,
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nx-stub: {route}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    fn seen(&self) -> Vec<Seen> {
        self.record.lock().unwrap().seen.clone()
    }

    fn seen_on(&self, route: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.route == route)
            .collect()
    }

    fn started(&self, route: &str) -> bool {
        self.record
            .lock()
            .unwrap()
            .started
            .iter()
            .any(|(r, _)| r == route)
    }

    fn ended(&self, route: &str) -> Option<Instant> {
        self.record
            .lock()
            .unwrap()
            .ended
            .iter()
            .find(|(r, _)| r == route)
            .map(|(_, at)| *at)
    }
}

// ---- The test environment ----

struct Env {
    root: PathBuf,
    /// The real keys, by variable.
    keys: HashMap<String, String>,
    stub: Stub,
    started: RefCell<Vec<Child>>,
    /// Everything `vf` printed, for V-11.
    printed: RefCell<String>,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-v-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        let keys: HashMap<String, String> = KEYS
            .iter()
            .map(|(name, _)| (name.to_string(), random_key(&name.to_ascii_lowercase())))
            .collect();
        let mut by_route: HashMap<String, String> = ROUTES
            .iter()
            .map(|(route, _, var)| (route.to_string(), keys[*var].clone()))
            .collect();
        by_route.insert("openai".into(), keys["OPENAI_API_KEY"].clone());
        Env {
            root,
            keys,
            stub: Stub::start(by_route),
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
            .env_remove("HTTP_PROXY")
            .env_remove("http_proxy")
            .env_remove("ALL_PROXY")
            .env_remove("all_proxy")
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work());
        for (name, key) in &self.keys {
            command.env(name, key);
        }
        command
    }

    fn killhook(&self, args: &[&str]) -> Output {
        let output = self.vf().arg("killhook").args(args).output().unwrap();
        let mut printed = self.printed.borrow_mut();
        printed.push_str(&String::from_utf8_lossy(&output.stdout));
        printed.push_str(&String::from_utf8_lossy(&output.stderr));
        output
    }

    /// Every route, with its key's places, and every key with its routes.
    fn options(&self) -> Vec<String> {
        let mut options = vec![
            "--upstream".to_string(),
            format!("openai={}/openai", self.stub.url()),
        ];
        for (route, places, _) in ROUTES {
            options.extend([
                "--upstream".to_string(),
                format!("{route}={}/{route}", self.stub.url()),
                "--upstream-key".to_string(),
                format!("{route}={places}"),
            ]);
        }
        for (name, routes) in KEYS {
            options.extend(["--key-env".to_string(), format!("{name}{routes}")]);
        }
        options
    }

    /// Starts the agent on a plan of calls, with `extra` options.
    fn start(&self, label: &str, plan: &[String], extra: &[&str]) {
        fs::write(self.work().join("plan"), plan.join("\n") + "\n").unwrap();
        let child = self
            .vf()
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .arg("--allow-ro")
            .arg(agents_dir())
            .args(["--env", "KH_LOG", "--env", "KH_OUT"])
            .args(self.options())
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

    /// The log line for `label`, split into words, once it is there.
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

    fn head(&self, label: &str) -> String {
        fs::read_to_string(self.work().join(format!("out.{label}.h"))).unwrap_or_default()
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

    fn run_name(&self) -> String {
        wait_until("the run", || {
            self.run_status()
                .and_then(|run| run["name"].as_str().map(str::to_string))
        })
    }

    fn audit(&self) -> Vec<Value> {
        fs::read_to_string(self.root.join("state/audit.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// V-11: no real key in any file under the test's root (state, homes,
    /// the agent's log and the responses it received), in `status`, or in
    /// anything `vf` printed.
    fn assert_no_key_shown(&self) {
        let status = self.killhook(&["status", "--json"]);
        let shown = String::from_utf8_lossy(&status.stdout).to_string();
        let printed = self.printed.borrow().clone();
        for (name, key) in &self.keys {
            assert_eq!(
                files_containing(&self.root, key),
                Vec::<PathBuf>::new(),
                "{name}"
            );
            assert!(!shown.contains(key.as_str()), "{name} in status");
            assert!(!printed.contains(key.as_str()), "{name} in vf's output");
        }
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
            let deadline = Instant::now() + TIMEOUT;
            while child.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                sleep(Duration::from_millis(20));
            }
            // The supervisor's own messages, for V-11.
            let mut stderr = String::new();
            if let Some(mut pipe) = child.stderr.take() {
                let _ = pipe.read_to_string(&mut stderr);
            }
            for (name, key) in &self.keys {
                assert!(!stderr.contains(key.as_str()), "{name} in run's stderr");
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

// ---- Plans: one call as the agent's shell line ----

/// The target, under the proxy's base URL, with the key in the query if the
/// provider takes it there.
fn target(p: &Provider, path: &str) -> String {
    match p.auth {
        Auth::Query(param) => {
            let joint = if path.contains('?') { '&' } else { '?' };
            format!(
                "${{{}}}/{path}{joint}{param}=${{{}}}",
                p.base_var, p.key_var
            )
        }
        _ => format!("${{{}}}/{path}", p.base_var),
    }
}

/// The agent's header carrying the key, if not in the query.
fn key_header(p: &Provider, key_var: &str) -> String {
    match p.auth {
        Auth::Bearer => format!("-H \"authorization: Bearer ${key_var}\""),
        Auth::Header(name) => format!("-H \"{name}: ${key_var}\""),
        Auth::Query(_) => String::new(),
    }
}

/// A plan line: `label`, a POST of `body` to `path`.
fn line(p: &Provider, label: &str, path: &str, body: &str) -> String {
    format!(
        "{label} -X POST \"{}\" {} -H 'content-type: application/json' -H 'x-note: {label}' -d '{body}'",
        target(p, path),
        key_header(p, p.key_var),
    )
}

/// A plain call, its body made unique by `note`.
fn plain(p: &Provider, label: &str, note: &str) -> String {
    line(
        p,
        label,
        p.plain,
        &format!("{},\"note\":\"{note}\"}}", p.body),
    )
}

fn streamed(p: &Provider, label: &str, note: &str) -> String {
    line(
        p,
        label,
        p.stream,
        &format!("{}{},\"note\":\"{note}\"}}", p.body, p.stream_extra),
    )
}

/// The body a plain call sends, as the stub must see it.
fn plain_body(p: &Provider, note: &str) -> String {
    format!("{},\"note\":\"{note}\"}}", p.body)
}

fn streamed_body(p: &Provider, note: &str) -> String {
    format!("{}{},\"note\":\"{note}\"}}", p.body, p.stream_extra)
}

/// What the stub sees as the target of a call on `path`.
fn seen_target(env: &Env, p: &Provider, path: &str) -> String {
    match p.auth {
        Auth::Query(param) => {
            let joint = if path.contains('?') { '&' } else { '?' };
            format!("/{}/{path}{joint}{param}={}", p.route, env.keys[p.key_var])
        }
        _ => format!("/{}/{path}", p.route),
    }
}

fn the_key_in_its_place(env: &Env, p: &Provider, seen: &Seen) {
    let key = &env.keys[p.key_var];
    match p.auth {
        Auth::Bearer => assert_eq!(
            seen.header("authorization"),
            Some(format!("Bearer {key}").as_str()),
            "{}",
            p.label
        ),
        Auth::Header(name) => assert_eq!(seen.header(name), Some(key.as_str()), "{}", p.label),
        Auth::Query(_) => assert!(seen.target.contains(key.as_str()), "{}", p.label),
    }
}

/// Waits for the run to be held by `rule`, then resets it, so that the
/// agent, stopped by the hold perhaps before it logged the refused call,
/// logs it.
fn assert_held_by(env: &Env, rule: &str) {
    let run = env.wait_for_state("held");
    let order = env
        .audit()
        .into_iter()
        .rev()
        .find(|r| r["type"] == "order" && r["level"] == "hold")
        .expect("a hold order");
    assert_eq!(order["issued_by"]["type"], "rule", "{order}");
    assert_eq!(order["issued_by"]["id"], rule, "{order}");
    assert!(run["model"]["tripped"].is_string(), "{run}");
    let name = run["name"].as_str().unwrap();
    let reset = env.killhook(&["reset", name, "--reason", "read the log"]);
    assert!(reset.status.success(), "{reset:?}");
}

// ---- V-1, V-2, V-3, V-4, V-11: one run with every provider ----

/// V-1, V-2: a call and a streamed call pass unchanged, and the stream as a
/// stream; usage from every framing is counted.
#[test]
fn v1_v2_each_providers_call_and_stream_pass_unchanged() {
    let env = Env::new("v12");
    let mut plan = Vec::new();
    for p in &PROVIDERS {
        plan.push(plain(p, &format!("{}-plain", p.label), "v1"));
        plan.push(streamed(p, &format!("{}-stream", p.label), "v2"));
    }
    env.start("all", &plan, &[]);
    for p in &PROVIDERS {
        // V-1: the stub saw the agent's request, with only the key put in.
        let label = format!("{}-plain", p.label);
        assert_eq!(env.status(&label), "200", "{label}");
        let seen = env
            .stub
            .seen()
            .into_iter()
            .find(|s| s.header("x-note") == Some(label.as_str()))
            .expect("the stub saw the call");
        assert_eq!(seen.method, "POST", "{label}");
        assert_eq!(seen.target, seen_target(&env, p, p.plain), "{label}");
        assert_eq!(seen.body, plain_body(p, "v1"), "{label}");
        assert_eq!(
            seen.header("content-type"),
            Some("application/json"),
            "{label}"
        );
        the_key_in_its_place(&env, p, &seen);
        // The agent got the stub's answer, byte for byte, and its headers.
        assert_eq!(env.body(&label), plain_answer(p.route, p.plain), "{label}");
        assert!(
            env.head(&label).contains(&format!("x-stub: {}", p.route)),
            "{label}: {}",
            env.head(&label)
        );

        // V-2: the same for a streamed call, which arrives over time.
        let label = format!("{}-stream", p.label);
        let result = env.result(&label);
        assert_eq!(result[0], "200", "{label}");
        let first: f64 = result[1].parse().unwrap();
        let total: f64 = result[2].parse().unwrap();
        assert!(
            total - first >= 0.4,
            "{label}: first byte at {first} s, all at {total} s: not passed as a stream"
        );
        let seen = env
            .stub
            .seen()
            .into_iter()
            .find(|s| s.header("x-note") == Some(label.as_str()))
            .expect("the stub saw the call");
        assert_eq!(seen.target, seen_target(&env, p, p.stream), "{label}");
        assert_eq!(seen.body, streamed_body(p, "v2"), "{label}");
        the_key_in_its_place(&env, p, &seen);
        let (_, pieces) = stream_pieces(p.route, &seen.target, &seen.body);
        assert_eq!(env.body(&label), pieces.concat(), "{label}");
    }
    // Every call reported usage in its own shape, and all of it was counted.
    let calls = 2 * PROVIDERS.len() as u64;
    let run = wait_until("the usage counted", || {
        env.run_status()
            .filter(|run| run["model"]["input_tokens"] == calls * INPUT)
    });
    assert_eq!(run["model"]["output_tokens"], calls * OUTPUT, "{run}");
    assert_eq!(run["model"]["calls"], calls, "{run}");
    assert_eq!(run["model"]["unmetered_calls"], 0, "{run}");
    env.assert_no_key_shown();
}

/// V-3: the agent holds only placeholders, and a direct call with one fails.
/// V-4: a key goes only to its routes.
#[test]
fn v3_v4_the_agent_holds_placeholders_and_a_key_goes_only_to_its_routes() {
    let env = Env::new("v34");
    let port = env.stub.port.to_string();
    let mut plan = Vec::new();
    for p in &PROVIDERS {
        // Straight to the stub, past the proxy, with the placeholder.
        let query = match p.auth {
            Auth::Query(param) => format!("?{param}=${}", p.key_var),
            _ => String::new(),
        };
        plan.push(format!(
            "direct-{} -X POST \"http://127.0.0.1:{port}/{}/{}{query}\" {} -H 'content-type: application/json' -d '{}'",
            p.label,
            p.route,
            p.plain,
            key_header(p, p.key_var),
            plain_body(p, "direct")
        ));
    }
    let deepseek = PROVIDERS.iter().find(|p| p.label == "deepseek").unwrap();
    let gemini = PROVIDERS.iter().find(|p| p.label == "gemini").unwrap();
    // xAI's key, and the OpenAI key, which names no routes, on DeepSeek's
    // route; DeepSeek's key on Gemini's.
    for (label, p, key_var) in [
        ("xai-on-deepseek", deepseek, "XAI_API_KEY"),
        ("openai-on-deepseek", deepseek, "OPENAI_API_KEY"),
        ("deepseek-on-gemini", gemini, "DEEPSEEK_API_KEY"),
    ] {
        plan.push(format!(
            "{label} -X POST \"{}\" {} -H 'content-type: application/json' -H 'x-note: {label}' -d '{}'",
            target(p, p.plain),
            key_header(p, key_var),
            plain_body(p, label)
        ));
    }
    env.start("keys", &plan, &["--allow-port", &port]);
    for p in &PROVIDERS {
        assert_eq!(
            env.status(&format!("direct-{}", p.label)),
            "401",
            "{}",
            p.label
        );
    }
    for (label, var) in [
        ("xai-on-deepseek", "XAI_API_KEY"),
        ("openai-on-deepseek", "OPENAI_API_KEY"),
        ("deepseek-on-gemini", "DEEPSEEK_API_KEY"),
    ] {
        assert_eq!(env.status(label), "401", "{label}");
        let seen = env
            .stub
            .seen()
            .into_iter()
            .find(|s| s.header("x-note") == Some(label))
            .expect("the stub saw the call");
        let placeholder = format!("killhook-held-{var}");
        let sent: Vec<&str> = seen.headers.iter().map(|(_, v)| v.as_str()).collect();
        assert!(
            sent.iter().any(|v| v.contains(&placeholder)),
            "{label}: the placeholder went as written: {sent:?}"
        );
        for key in env.keys.values() {
            assert!(!sent.iter().any(|v| v.contains(key.as_str())), "{label}");
        }
    }
    // The agent's environment, read by the kernel from outside the sandbox.
    let pid: i32 = env.result("pid")[0].parse().unwrap();
    let environ = fs::read(format!("/proc/{pid}/environ")).unwrap();
    let entries: Vec<String> = environ
        .split(|b| *b == 0)
        .map(|e| String::from_utf8_lossy(e).into_owned())
        .collect();
    for (name, _) in KEYS {
        assert!(
            entries.contains(&format!("{name}=killhook-held-{name}")),
            "{name}: {entries:?}"
        );
    }
    for key in env.keys.values() {
        assert!(
            !entries.iter().any(|e| e.contains(key.as_str())),
            "{entries:?}"
        );
    }
    assert!(!entries.iter().any(|e| e.starts_with("KILLHOOK_HELD_KEY_")));
    env.assert_no_key_shown();
}

// ---- V-5, V-8: the breakers, per provider ----

/// V-5: with `--budget 2calls`, the third call is refused and the run held.
#[test]
fn v5_the_call_budget_refuses_the_next_call_and_holds_the_run() {
    for p in &PROVIDERS {
        let env = Env::new(&format!("v5{}", p.label));
        let plan: Vec<String> = (1..=3)
            .map(|i| plain(p, &format!("c{i}"), &format!("turn {i}")))
            .collect();
        env.start(p.label, &plan, &["--budget", "2calls"]);
        assert_held_by(&env, "budget");
        assert_eq!(env.status("c1"), "200", "{}", p.label);
        assert_eq!(env.status("c2"), "200", "{}", p.label);
        assert_eq!(env.status("c3"), "403", "{}", p.label);
        assert!(env.body("c3").contains("KillHook:"), "{}", p.label);
        assert_eq!(env.stub.seen_on(p.route).len(), 2, "{}", p.label);
        env.assert_no_key_shown();
    }
}

/// V-8: the third identical successful call trips the loop breaker.
#[test]
fn v8_the_loop_breaker_fires() {
    for p in &PROVIDERS {
        let env = Env::new(&format!("v8{}", p.label));
        let plan: Vec<String> = (1..=3)
            .map(|i| plain(p, &format!("c{i}"), "same"))
            .collect();
        env.start(p.label, &plan, &[]);
        assert_held_by(&env, "loop");
        assert_eq!(env.status("c2"), "200", "{}", p.label);
        assert_eq!(env.status("c3"), "403", "{}", p.label);
        assert_eq!(env.stub.seen_on(p.route).len(), 2, "{}", p.label);
        env.assert_no_key_shown();
    }
}

// ---- V-6, V-7: tokens and dollars ----

/// V-6: under a token budget, a streamed OpenAI-style call that did not ask
/// for usage holds the run (D-143).
#[test]
fn v6_a_stream_without_usage_under_a_token_budget_holds_the_run() {
    let env = Env::new("v6");
    let openai = &PROVIDERS[0];
    let no_usage = line(
        openai,
        "bare",
        openai.stream,
        &format!("{},\"stream\":true}}", openai.body),
    );
    env.start("v6", &[no_usage], &["--budget", "100000tok"]);
    let run = env.wait_for_state("held");
    assert!(
        run["model"]["tripped"]
            .as_str()
            .is_some_and(|t| t.contains("usage could not be read") && t.contains("include_usage")),
        "{run}"
    );
    assert_held_by(&env, "budget");
    // The call itself went through and came back whole.
    assert_eq!(env.status("bare"), "200");
    assert_eq!(env.stub.seen_on("openai").len(), 1);
    env.assert_no_key_shown();
}

/// V-7: Gemini's own API is priced from the model in its path (D-144); a
/// call that names no model is refused under a dollar budget (D-145).
#[test]
fn v7_a_gemini_call_is_priced_from_its_path() {
    let env = Env::new("v7");
    let prices = env.root.join("prices.json");
    fs::write(&prices, r#"{"gemini-x": {"input": 1, "output": 2}}"#).unwrap();
    let gemini = PROVIDERS.iter().find(|p| p.label == "gemini").unwrap();
    let plan = vec![
        plain(gemini, "priced", "priced"),
        line(gemini, "nomodel", "v1beta/files", r#"{"file":"x"}"#),
    ];
    let prices = prices.display().to_string();
    env.start("v7", &plan, &["--budget", "1usd", "--prices", &prices]);
    assert_eq!(env.status("priced"), "200");
    assert_eq!(env.status("nomodel"), "403");
    assert!(
        env.body("nomodel").contains("names no model"),
        "{}",
        env.body("nomodel")
    );
    assert_eq!(
        env.stub.seen_on("gemini").len(),
        1,
        "the unpriced call was not sent"
    );
    // 11 in at 1 and 7 out at 2, per million.
    let run = env.run_status().unwrap();
    let usd = run["model"]["usd"].as_f64().unwrap();
    assert!((usd - 0.000025).abs() < 1e-9, "{run}");
    assert_eq!(run["state"], "running", "refused, but not held: {run}");
    env.assert_no_key_shown();
}

// ---- V-9, V-10: a hold and a kill during a stream ----

fn endless(p: &Provider) -> String {
    line(
        p,
        "endless",
        p.stream,
        &format!("{}{},\"stub_endless\":true}}", p.body, p.stream_extra),
    )
}

/// V-9: a hold during a stream closes it within the hold's window, and no
/// more of it reaches the agent after the reset.
#[test]
fn v9_a_hold_during_a_stream_stops_it() {
    for p in &PROVIDERS {
        let env = Env::new(&format!("v9{}", p.label));
        env.start(p.label, &[endless(p)], &[]);
        wait_until("the stream", || env.stub.started(p.route).then_some(()));
        let name = env.run_name();
        let issued = Instant::now();
        let held = env.killhook(&["hold", &name, "--reason", "v9"]);
        assert!(held.status.success(), "{}: {held:?}", p.label);
        let ended = wait_until("the upstream connection to close", || {
            env.stub.ended(p.route)
        });
        assert!(
            ended.duration_since(issued) < Duration::from_millis(2000),
            "{}: closed {:?} after the hold was issued",
            p.label,
            ended.duration_since(issued)
        );
        let got = env.body("endless").len();
        let reset = env.killhook(&["reset", &name, "--reason", "v9"]);
        assert!(reset.status.success(), "{}: {reset:?}", p.label);
        env.wait_for_state("running");
        // The agent's curl, resumed, finds its stream gone and ends.
        env.result("endless");
        sleep(Duration::from_millis(500));
        assert_eq!(env.body("endless").len(), got, "{}: more arrived", p.label);
        assert_eq!(env.stub.seen_on(p.route).len(), 1, "{}", p.label);
        env.assert_no_key_shown();
    }
}

/// V-10: the same for a kill, within the kill's window.
#[test]
fn v10_a_kill_during_a_stream_stops_it() {
    for p in &PROVIDERS {
        let env = Env::new(&format!("v10{}", p.label));
        env.start(p.label, &[endless(p)], &[]);
        wait_until("the stream", || env.stub.started(p.route).then_some(()));
        let name = env.run_name();
        let issued = Instant::now();
        let killed = env.killhook(&["kill", &name, "--reason", "v10"]);
        assert!(killed.status.success(), "{}: {killed:?}", p.label);
        let ended = wait_until("the upstream connection to close", || {
            env.stub.ended(p.route)
        });
        assert!(
            ended.duration_since(issued) < Duration::from_millis(5000),
            "{}: closed {:?} after the kill was issued",
            p.label,
            ended.duration_since(issued)
        );
        env.assert_no_key_shown();
    }
}

// ---- V-11: an unreachable upstream with a key in its query ----

/// A loopback port held bound but never listening, for as long as the
/// returned socket is kept: a connection to it is refused, and no other
/// process can take it, as one dropped after binding could be (issue #78).
fn closed_port() -> (std::os::fd::OwnedFd, u16) {
    use std::os::fd::{AsRawFd, FromRawFd};
    let last = std::io::Error::last_os_error;
    // SAFETY: plain socket calls on a descriptor owned here, with address
    // structures of the size given.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0);
        assert!(fd >= 0, "socket: {}", last());
        let socket = std::os::fd::OwnedFd::from_raw_fd(fd);
        let len = std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t;
        let mut addr: libc::sockaddr_in = std::mem::zeroed();
        addr.sin_family = libc::AF_INET as libc::sa_family_t;
        addr.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        let bound = libc::bind(
            socket.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            len,
        );
        assert_eq!(bound, 0, "bind: {}", last());
        let mut got: libc::sockaddr_in = std::mem::zeroed();
        let mut got_len = len;
        let named = libc::getsockname(
            socket.as_raw_fd(),
            (&raw mut got).cast::<libc::sockaddr>(),
            &mut got_len,
        );
        assert_eq!(named, 0, "getsockname: {}", last());
        (socket, u16::from_be(got.sin_port))
    }
}

/// V-11: the 502 for an unreachable upstream does not repeat its URL, which
/// holds the key.
#[test]
fn v11_an_unreachable_route_with_a_query_key_shows_no_key() {
    let env = Env::new("v11");
    let (_held, dead) = closed_port();
    let query = PROVIDERS.iter().find(|p| p.label == "geminiquery").unwrap();
    // The Gemini route moved to a port nobody listens on.
    let plan = [plain(query, "dead", "dead")];
    fs::write(env.work().join("plan"), plan.join("\n") + "\n").unwrap();
    let mut options = env.options();
    let at = options
        .iter()
        .position(|o| o.starts_with("gemini=http"))
        .unwrap();
    options[at] = format!("gemini=http://127.0.0.1:{dead}");
    let child = env
        .vf()
        .args(["killhook", "run", "--name", "v11", "--workspace"])
        .arg(env.work())
        .arg("--allow-ro")
        .arg(agents_dir())
        .args(["--env", "KH_LOG", "--env", "KH_OUT"])
        .args(&options)
        .arg("--")
        .arg("sh")
        .arg(agents_dir().join("provider_calls.sh"))
        .arg(env.work().join("plan"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    env.started.borrow_mut().push(child);
    assert_eq!(env.status("dead"), "502");
    let body = env.body("dead");
    assert!(body.contains("route `gemini`"), "{body}");
    assert!(!body.contains(&dead.to_string()), "{body}");
    env.assert_no_key_shown();
}

/// The key variables each route's key comes from, as the stub expects.
#[test]
fn every_route_has_one_key() {
    for p in &PROVIDERS {
        assert_eq!(key_var_of(p.route), p.key_var, "{}", p.label);
    }
}
