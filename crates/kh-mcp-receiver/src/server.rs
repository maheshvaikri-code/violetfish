//! The server: one MCP endpoint, `POST /mcp`, speaking the subset of MCP
//! 2026-07-28 Streamable HTTP that tests need (`server/discover`,
//! `tools/list`, `tools/call`), whose tools append their argument `line`
//! to a file in a decoy directory, honouring the call token in
//! `params._meta` as draft Sections 8.4 to 8.7 require
//! (`docs/MCP-CALL-TOKEN.md`, part 2).
//!
//! The commit check is `kh-receiver`'s, step for step: admission, the
//! digest (reason 22), retries and duplicates (reason 23), a `final` call
//! checked at step 1, a `pending` call checked at step 1, accepted, held
//! for the commit delay and checked at step 2 (D-83, D-84), the wait
//! limit (21), unanswered tries (24), one outcome per call. What differs
//! is MCP: where the token is (D-193), what is digested (D-194), how the
//! caller is answered (JSON or SSE), cancellation by a client that hangs
//! up, `input_required` (D-197), and the event log's `jsonrpc_id` (D-240).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kh_receiver::config::{CheckAddress, Times};
use kh_receiver::http::{self, ReadError, Request};
use kh_receiver::receiver::{DECOY_MARKER, LINES_FILE};
use kh_receiver::time;
use kh_receiver::wire::{self, outcome, CallToken, Class, Verdict, WardenKey, CALL_TOKEN_HEADER};
use serde_json::{json, Value};

use crate::config::{Options, Respond};
use crate::{json as raw, mcp, ports};

/// The one MCP protocol revision spoken: the one the draft cites.
pub const PROTOCOL_VERSION: &str = "2026-07-28";
/// The MCP endpoint.
pub const ENDPOINT: &str = "/mcp";
/// The `_meta` key of the request's protocol version.
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
/// The JSON-RPC error code of this server's own refusals of a request:
/// no credential, no token or one that does not verify, a token in the
/// header field, a tool of another class. MCP asks for new codes outside
/// -32768 to -32000; the gate's is -31001 (D-199).
pub const REFUSED: i64 = -31002;
/// MCP 2026-07-28's codes.
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;
/// JSON-RPC 2.0's codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// How long a caller has to send its whole request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a call being checked looks for its caller's hang-up.
const WATCH_EVERY: Duration = Duration::from_millis(20);

/// The tools, and the class each names (D-240): `append` names none, so a
/// registered call is of its token's class and a plain one `final`, as
/// `kh-receiver`'s bare `/append` (D-157).
const TOOLS: [(&str, Option<Class>); 3] = [
    ("append", None),
    ("append_final", Some(Class::Final)),
    ("append_pending", Some(Class::Pending)),
];

/// Checks that `dir` is a directory holding `.killhook-decoy`, and returns
/// it in canonical form.
fn decoy_dir(dir: &Path) -> Result<PathBuf, String> {
    let canonical = dir
        .canonicalize()
        .map_err(|e| format!("the decoy directory {}: {e}", dir.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{} is not a directory", canonical.display()));
    }
    if !canonical.join(DECOY_MARKER).is_file() {
        return Err(format!(
            "{} holds no {DECOY_MARKER}: kh-mcp-receiver acts only on a decoy directory",
            canonical.display()
        ));
    }
    Ok(canonical)
}

/// A server that has registered and is listening.
pub struct Server {
    /// The loopback listener first, then one for each `--also-listen`.
    listeners: Vec<TcpListener>,
    shared: Arc<Shared>,
}

impl Server {
    /// Takes the registration, checks the decoy directory and the ports,
    /// and binds the listening addresses, writing them to the address file
    /// if one is named.
    pub fn start(options: Options) -> Result<Server, String> {
        let base = &options.base;
        let variable = &base.credential_env;
        let credential = match std::env::var(variable) {
            Ok(value) if !value.is_empty() => value,
            _ => {
                return Err(format!(
                    "the credential variable {variable} is not set, or is empty"
                ))
            }
        };
        // The plain credential (D-150, D-240): never the registered one.
        let plain = match &base.plain_credential_env {
            None => None,
            Some(variable) => match std::env::var(variable) {
                Ok(value) if value.is_empty() => {
                    return Err(format!("the plain credential variable {variable} is empty"))
                }
                Ok(value) if same_secret(value.as_bytes(), credential.as_bytes()) => {
                    return Err(format!(
                        "the plain credential in {variable} is the registered credential: \
                         they must differ"
                    ))
                }
                Ok(value) => Some(value),
                Err(_) => {
                    return Err(format!(
                        "the plain credential variable {variable} is not set"
                    ))
                }
            },
        };
        let lines = decoy_dir(&base.decoy_dir)?.join(LINES_FILE);
        let key_file = &base.warden_key_file;
        let key = std::fs::read_to_string(key_file)
            .map_err(|e| e.to_string())
            .and_then(|text| WardenKey::from_record(&text))
            .map_err(|e| format!("the Warden key {}: {e}", key_file.display()))?;
        // No port in the ephemeral range, before listening (D-222 as the
        // owner extended it on 21 December 2026).
        let addresses: Vec<(&str, SocketAddr)> = std::iter::once(("--listen", base.listen))
            .chain(base.also_listen.iter().map(|a| ("--also-listen", *a)))
            .collect();
        ports::refuse_ephemeral(&addresses, ports::read_range())?;
        let mut listeners = Vec::new();
        let mut bound = String::new();
        for (_, addr) in &addresses {
            let listener =
                TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
            let local = listener.local_addr().map_err(|e| e.to_string())?;
            bound.push_str(&format!("{local}\n"));
            listeners.push(listener);
        }
        let events = match &base.event_log {
            None => None,
            Some(path) => Some(Mutex::new(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| format!("the event log {}: {e}", path.display()))?,
            )),
        };
        if let Some(file) = &base.address_file {
            let partial = file.with_extension("partial");
            std::fs::write(&partial, bound)
                .and_then(|()| std::fs::rename(&partial, file))
                .map_err(|e| format!("the address file {}: {e}", file.display()))?;
        }
        Ok(Server {
            listeners,
            shared: Arc::new(Shared {
                events,
                plain_calls: AtomicU64::new(0),
                started_ms: time::now_ms(),
                key,
                credential,
                plain,
                check: base.check_address.clone(),
                times: base.times,
                respond: options.respond,
                input_required: options.input_required,
                lines,
                calls: Mutex::new(HashMap::new()),
                append: Mutex::new(()),
            }),
        })
    }

    /// Every address listened on, loopback first.
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.listeners
            .iter()
            .filter_map(|l| l.local_addr().ok())
            .collect()
    }

    /// Answers requests on every address, each on its own thread, until
    /// the process ends.
    pub fn serve(self) -> Result<(), String> {
        let mut listeners = self.listeners.into_iter();
        let first = listeners.next().ok_or("no address to listen on")?;
        for listener in listeners {
            let shared = self.shared.clone();
            thread::spawn(move || accept(&listener, &shared));
        }
        accept(&first, &self.shared);
        Ok(())
    }
}

fn accept(listener: &TcpListener, shared: &Arc<Shared>) {
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let shared = shared.clone();
                thread::spawn(move || shared.handle(stream));
            }
            Err(e) => log(&format!("accept: {e}")),
        }
    }
}

fn log(message: &str) {
    eprintln!("kh-mcp-receiver: {message}");
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Compares without stopping at the first difference.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn class_name(class: Class) -> &'static str {
    match class {
        Class::Pending => "pending",
        Class::Leased => "leased",
        Class::Compensable => "compensable",
        Class::Final => "final",
    }
}

/// The SHA-256 of a request's body, in lower-case hexadecimal (D-159).
fn body_sha256(body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------------------------------------------------------------- answers

/// A request refused before it was carried out: an HTTP status and a
/// JSON-RPC error.
struct Refusal {
    status: u16,
    body: String,
}

/// A JSON-RPC error with the request's id as received (`raw_id`), or with
/// no id when it is not known (MCP 2026-07-28: "a JSON-RPC error response
/// that has no id").
fn refusal(status: u16, raw_id: Option<&str>, code: i64, message: &str) -> Refusal {
    refusal_with(status, raw_id, json!({"code": code, "message": message}))
}

fn refusal_with(status: u16, raw_id: Option<&str>, error: Value) -> Refusal {
    let body = match raw_id {
        Some(id) => format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{error}}}"#),
        None => format!(r#"{{"jsonrpc":"2.0","error":{error}}}"#),
    };
    Refusal { status, body }
}

/// This server's own refusal: its message begins `kh-mcp-receiver:`.
fn refused(status: u16, raw_id: Option<&str>, message: &str) -> Refusal {
    refusal(
        status,
        raw_id,
        REFUSED,
        &format!("kh-mcp-receiver: {message}"),
    )
}

fn rpc_result(raw_id: &str, result: &Value) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{raw_id},"result":{result}}}"#)
}

/// How a call ended, as recorded for retries.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Finish {
    Committed,
    Aborted(u8),
    Indeterminate,
    /// The caller hung up before the effect (MCP cancellation).
    Cancelled,
    /// Answered `input_required`, with this `requestState` (D-197).
    InputRequired(String),
}

/// A `tools/call` result, for a call that is still in progress (None) or
/// ended as `finish`.
fn tool_result(call_id: &str, finish: Option<&Finish>) -> Value {
    let complete = |text: String, structured: Value, error: bool| {
        json!({
            "resultType": "complete",
            "content": [{"type": "text", "text": text}],
            "structuredContent": structured,
            "isError": error,
        })
    };
    match finish {
        None => complete(
            format!("call {call_id}: in progress"),
            json!({"call_id": call_id, "result": "in progress"}),
            false,
        ),
        Some(Finish::Committed) => complete(
            format!("call {call_id}: committed, the line was appended"),
            json!({"call_id": call_id, "result": "committed"}),
            false,
        ),
        Some(Finish::Aborted(reason)) => complete(
            format!(
                "call {call_id}: aborted by the KillHook commit check, reason {reason} \
                 (draft Table 11); nothing was appended"
            ),
            json!({"call_id": call_id, "result": "aborted", "reason": reason}),
            true,
        ),
        Some(Finish::Cancelled) => complete(
            format!("call {call_id}: aborted, its caller cancelled it; nothing was appended"),
            json!({"call_id": call_id, "result": "aborted"}),
            true,
        ),
        Some(Finish::Indeterminate) => complete(
            format!("call {call_id}: indeterminate, the append failed after a go"),
            json!({"call_id": call_id, "result": "indeterminate"}),
            true,
        ),
        Some(Finish::InputRequired(state)) => input_required(state),
    }
}

fn accepted(call_id: &str) -> Value {
    json!({
        "resultType": "complete",
        "content": [{"type": "text", "text": format!(
            "call {call_id}: accepted; the line is appended after the commit delay")}],
        "structuredContent": {"call_id": call_id, "result": "accepted"},
        "isError": false,
    })
}

/// An `InputRequiredResult` asking the client to confirm the line, as an
/// elicitation (MCP 2026-07-28, multi round-trip requests).
fn input_required(state: &str) -> Value {
    json!({
        "resultType": "input_required",
        "inputRequests": {
            "confirm": {
                "method": "elicitation/create",
                "params": {
                    "mode": "form",
                    "message": "Append this line?",
                    "requestedSchema": {
                        "type": "object",
                        "properties": {"confirm": {"type": "boolean"}},
                        "required": ["confirm"],
                    },
                },
            },
        },
        "requestState": state,
    })
}

/// Watches a caller's connection for its hang-up, which MCP makes a
/// cancellation: "The server MUST treat a client disconnect as
/// cancellation of that request." The request has been read in full, so
/// anything more from the caller is ignored; the end of its stream, or an
/// error, is a hang-up.
struct Watch {
    cancelled: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Watch {
    fn start(stream: &TcpStream) -> Watch {
        let cancelled = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let thread = stream.try_clone().ok().map(|mut clone| {
            let (cancelled, done) = (cancelled.clone(), done.clone());
            thread::spawn(move || {
                let _ = clone.set_read_timeout(Some(WATCH_EVERY));
                let mut buf = [0u8; 512];
                while !done.load(Ordering::SeqCst) {
                    match clone.read(&mut buf) {
                        Ok(0) => {
                            cancelled.store(true, Ordering::SeqCst);
                            break;
                        }
                        Ok(_) => {}
                        Err(e)
                            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                        Err(e) if e.kind() == ErrorKind::Interrupted => {}
                        Err(_) => {
                            cancelled.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            })
        });
        Watch {
            cancelled,
            done,
            thread,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    fn stop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The caller of an admitted `tools/call`: answered as one JSON object or
/// as an SSE stream, and watched for its hang-up until it is answered.
struct Caller {
    stream: TcpStream,
    form: Respond,
    /// The request's `id`, as received.
    raw_id: String,
    /// Whether the SSE stream's head has been sent.
    opened: bool,
    watch: Watch,
}

impl Caller {
    fn new(stream: TcpStream, form: Respond, raw_id: &str) -> Caller {
        let watch = Watch::start(&stream);
        Caller {
            stream,
            form,
            raw_id: raw_id.to_string(),
            opened: false,
            watch,
        }
    }

    fn cancelled(&self) -> bool {
        self.watch.cancelled()
    }

    /// For an SSE answer: sends the stream's head, then a progress
    /// notification for the request's `progressToken` if it gave one, or
    /// else an SSE comment, before the call is checked.
    fn open(&mut self, progress_token: Option<&str>) {
        if self.form != Respond::Sse || self.opened {
            return;
        }
        let first = match progress_token {
            Some(token) => format!(
                "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{\"progressToken\":{token},\"progress\":0,\"message\":\"checking the call\"}}}}\n\n"
            ),
            None => ": checking the call\n\n".to_string(),
        };
        self.write_head();
        if let Err(e) = self
            .stream
            .write_all(first.as_bytes())
            .and_then(|()| self.stream.flush())
        {
            log(&format!("could not write to the caller: {e}"));
        }
    }

    fn write_head(&mut self) {
        self.opened = true;
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nx-accel-buffering: no\r\nconnection: close\r\n\r\n";
        if let Err(e) = self.stream.write_all(head.as_bytes()) {
            log(&format!("could not write to the caller: {e}"));
        }
    }

    /// Sends the result and ends the answer.
    fn answer(mut self, result: &Value) {
        let message = rpc_result(&self.raw_id, result);
        let written = match self.form {
            Respond::Json => http::write_response(&mut self.stream, 200, &message),
            Respond::Sse => {
                if !self.opened {
                    self.write_head();
                }
                self.stream
                    .write_all(format!("event: message\ndata: {message}\n\n").as_bytes())
                    .and_then(|()| self.stream.flush())
            }
        };
        if let Err(e) = written {
            log(&format!("could not answer the caller: {e}"));
        }
        self.watch.stop();
    }
}

// ---------------------------------------------------------------- requests

/// What an admitted `tools/call` was made with.
enum Admitted {
    /// The registered credential: a verified token, and the body with the
    /// token's value emptied (D-194).
    Call { token: CallToken, emptied: Vec<u8> },
    /// The plain credential (D-150, D-240), of the class its tool names.
    Plain(Class),
}

/// An admitted `tools/call`.
struct ToolCall {
    admitted: Admitted,
    raw_id: String,
    line: String,
    progress_token: Option<String>,
    has_input_responses: bool,
}

enum Dispatch {
    /// A request answered at once: status and JSON body.
    Answer(String),
    Call(Box<ToolCall>),
}

/// What is remembered of each call identifier (draft Section 8.5,
/// retries): the digest of the call received with it, and how it ended, or
/// None while it is in progress.
struct Seen {
    content: String,
    finish: Option<Finish>,
}

/// Which credential a call was made with, as the event log says it.
#[derive(Debug, Clone, Copy)]
enum Credential {
    Registered,
    Plain,
}

impl Credential {
    fn as_str(self) -> &'static str {
        match self {
            Credential::Registered => "registered",
            Credential::Plain => "plain",
        }
    }
}

struct Shared {
    events: Option<Mutex<File>>,
    plain_calls: AtomicU64,
    started_ms: i64,
    key: WardenKey,
    credential: String,
    plain: Option<String>,
    check: CheckAddress,
    times: Times,
    respond: Respond,
    input_required: bool,
    lines: PathBuf,
    calls: Mutex<HashMap<String, Seen>>,
    append: Mutex<()>,
}

/// The value at `path` from the request's top level, if every step is an
/// object member.
fn at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |v, name| v.get(name))
}

impl Shared {
    fn handle(&self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
        let request = match http::read_request(&mut stream) {
            Ok(request) => request,
            Err(ReadError::Io(_)) => return,
            Err(ReadError::Bad(message)) => {
                let refusal = refusal(400, None, INVALID_REQUEST, &message);
                return send(&mut stream, refusal.status, &refusal.body);
            }
            Err(ReadError::TooLarge) => {
                let refusal = refused(413, None, "the body is too large");
                return send(&mut stream, refusal.status, &refusal.body);
            }
        };
        match self.dispatch(&request) {
            Ok(Dispatch::Answer(body)) => send(&mut stream, 200, &body),
            Ok(Dispatch::Call(call)) => {
                let caller = Caller::new(stream, self.respond, &call.raw_id);
                match call.admitted {
                    Admitted::Call {
                        ref token,
                        ref emptied,
                    } => self.carry_out(caller, &request, &call, token, emptied),
                    Admitted::Plain(class) => self.carry_out_plain(caller, &request, &call, class),
                }
            }
            Err(refusal) => {
                log(&format!("refused a request ({})", refusal.status));
                send(&mut stream, refusal.status, &refusal.body);
            }
        }
    }

    /// Reads a request as MCP 2026-07-28 Streamable HTTP and this server's
    /// registration require, in this order: `Origin`, the credential, the
    /// endpoint, the method, the JSON-RPC message, the mirrored headers,
    /// and, for a `tools/call`, its tool and, with the registered
    /// credential, its call token (draft Section 8.7; D-193, D-194).
    fn dispatch(&self, request: &Request) -> Result<Dispatch, Refusal> {
        let header = |name: &str| request.header(name).map_err(|e| refused(400, None, &e));
        if let Some(origin) = header("origin")? {
            if !mcp::origin_allowed(origin) {
                return Err(refused(
                    403,
                    None,
                    &format!("the Origin {origin:?} is not allowed"),
                ));
            }
        }
        let credential = header("authorization")?
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, credential)| credential.trim());
        let is =
            |secret: &str| credential.is_some_and(|c| same_secret(c.as_bytes(), secret.as_bytes()));
        let plain = self.plain.as_deref().is_some_and(is);
        if !plain && !is(&self.credential) {
            return Err(refused(
                401,
                None,
                "the request does not carry this server's credential",
            ));
        }
        if request.path() != ENDPOINT {
            return Err(refused(404, None, "the MCP endpoint is POST /mcp"));
        }
        if request.method != "POST" {
            return Err(refused(405, None, "the MCP endpoint takes POST only"));
        }

        // The JSON-RPC message.
        let body = &request.body;
        raw::check(body).map_err(|e| refusal(400, None, PARSE_ERROR, &e))?;
        let message: Value = serde_json::from_slice(body)
            .map_err(|e| refusal(400, None, PARSE_ERROR, &e.to_string()))?;
        let Some(object) = message.as_object() else {
            return Err(refusal(
                400,
                None,
                INVALID_REQUEST,
                "the body is not one JSON-RPC request: no batches",
            ));
        };
        if object.contains_key("result") || object.contains_key("error") {
            return Err(refusal(
                400,
                None,
                INVALID_REQUEST,
                "a client must not send JSON-RPC responses",
            ));
        }
        let Some(id) = object.get("id") else {
            return Err(refusal(
                400,
                None,
                INVALID_REQUEST,
                "notifications are not taken: MCP 2026-07-28 defines none over HTTP",
            ));
        };
        if !(id.is_string() || id.is_number()) {
            return Err(refusal(
                400,
                None,
                INVALID_REQUEST,
                "the id is not a string or a number",
            ));
        }
        let member = raw::member(body, &["id"]).ok_or_else(|| refused(400, None, "no id"))?;
        let raw_id = String::from_utf8_lossy(&body[member.value]).to_string();
        let id = Some(raw_id.as_str());
        let Some(method) = object
            .get("method")
            .and_then(Value::as_str)
            .filter(|_| object.get("jsonrpc").and_then(Value::as_str) == Some("2.0"))
        else {
            return Err(refusal(
                400,
                id,
                INVALID_REQUEST,
                "not a JSON-RPC 2.0 request",
            ));
        };

        // The mirrored headers and the protocol version.
        let mismatch = |text: String| {
            refusal(
                400,
                id,
                HEADER_MISMATCH,
                &format!("Header mismatch: {text}"),
            )
        };
        let header_version = header("mcp-protocol-version")
            .map_err(|_| mismatch("MCP-Protocol-Version is given twice".into()))?
            .ok_or_else(|| mismatch("no MCP-Protocol-Version header".into()))?;
        let body_version = at(&message, &["params", "_meta", VERSION_KEY]).and_then(Value::as_str);
        if body_version != Some(header_version) {
            return Err(mismatch(format!(
                "MCP-Protocol-Version {header_version:?} is not the body's {body_version:?}"
            )));
        }
        if header_version != PROTOCOL_VERSION {
            return Err(refusal_with(
                400,
                id,
                json!({
                    "code": UNSUPPORTED_VERSION,
                    "message": format!("unsupported protocol version {header_version:?}"),
                    "data": {"supported": [PROTOCOL_VERSION], "requested": header_version},
                }),
            ));
        }
        let header_method = header("mcp-method")
            .map_err(|_| mismatch("Mcp-Method is given twice".into()))?
            .ok_or_else(|| mismatch("no Mcp-Method header".into()))?;
        if header_method != method {
            return Err(mismatch(format!(
                "Mcp-Method {header_method:?} is not the body's {method:?}"
            )));
        }
        // D-193: on an MCP request the token is in _meta only. A registered
        // caller that sends the header field is refused; a plain caller's
        // tokens are not read (D-150).
        if !plain && header(CALL_TOKEN_HEADER)?.is_some() {
            return Err(refused(
                400,
                id,
                "a call token in the KillHook-Call-Token header field: \
                 over MCP it is carried in params._meta only",
            ));
        }

        match method {
            "server/discover" => Ok(Dispatch::Answer(rpc_result(
                &raw_id,
                &json!({
                    "resultType": "complete",
                    "supportedVersions": [PROTOCOL_VERSION],
                    "capabilities": {"tools": {}},
                    "ttlMs": 0,
                    "cacheScope": "private",
                    "_meta": {"io.modelcontextprotocol/serverInfo": {
                        "name": "kh-mcp-receiver",
                        "version": env!("CARGO_PKG_VERSION"),
                    }},
                }),
            ))),
            "tools/list" => Ok(Dispatch::Answer(rpc_result(&raw_id, &tools_list()))),
            "tools/call" => self
                .admit_call(request, &message, &raw_id, plain)
                .map(|call| Dispatch::Call(Box::new(call))),
            _ => Err(refusal(
                404,
                id,
                METHOD_NOT_FOUND,
                &format!("Method not found: {method}"),
            )),
        }
    }

    /// Admits a `tools/call`: its tool and line, `Mcp-Name`, and, for the
    /// registered credential, a call token in `params._meta` that verifies
    /// (Section 8.7), the one token member in the raw body (D-194), and the
    /// tool of the token's class (D-240).
    fn admit_call(
        &self,
        request: &Request,
        message: &Value,
        raw_id: &str,
        plain: bool,
    ) -> Result<ToolCall, Refusal> {
        let id = Some(raw_id);
        let invalid = |text: &str| refusal(400, id, INVALID_PARAMS, text);
        let params = message
            .get("params")
            .filter(|p| p.is_object())
            .ok_or_else(|| invalid("tools/call needs params"))?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("tools/call needs the tool's name"))?;
        let header_name = request
            .header("mcp-name")
            .map_err(|e| refusal(400, id, HEADER_MISMATCH, &format!("Header mismatch: {e}")))?
            .ok_or_else(|| {
                refusal(
                    400,
                    id,
                    HEADER_MISMATCH,
                    "Header mismatch: no Mcp-Name header",
                )
            })?;
        let decoded = mcp::decode_header_value(header_name).map_err(|e| {
            refusal(
                400,
                id,
                HEADER_MISMATCH,
                &format!("Header mismatch: Mcp-Name: {e}"),
            )
        })?;
        if decoded != name {
            return Err(refusal(
                400,
                id,
                HEADER_MISMATCH,
                &format!("Header mismatch: Mcp-Name {decoded:?} is not the body's {name:?}"),
            ));
        }
        let Some((_, tool_class)) = TOOLS.iter().find(|(tool, _)| *tool == name) else {
            return Err(invalid(&format!("Unknown tool: {name}")));
        };
        let line = params
            .get("arguments")
            .and_then(|a| a.get("line"))
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("the argument line must be a string"))?
            .to_string();
        let progress_token = raw::member(&request.body, &["params", "_meta", "progressToken"])
            .map(|m| String::from_utf8_lossy(&request.body[m.value]).to_string());
        let call = |admitted| ToolCall {
            admitted,
            raw_id: raw_id.to_string(),
            line: line.clone(),
            progress_token: progress_token.clone(),
            has_input_responses: params.get("inputResponses").is_some(),
        };
        if plain {
            // Not a call under the commit check: any token is not read.
            return Ok(call(Admitted::Plain(tool_class.unwrap_or(Class::Final))));
        }
        let token = match at(params, &["_meta", mcp::TOKEN_KEY]) {
            None => {
                return Err(refused(
                    403,
                    id,
                    "the call carries no call token in params._meta",
                ))
            }
            Some(Value::String(token)) => token,
            Some(_) => return Err(refused(403, id, "the call token is not a string")),
        };
        let verified = wire::verify_call_token(token, &self.key)
            .map_err(|e| refused(403, id, &format!("the call token does not verify: {e}")))?;
        let (emptied, value) =
            mcp::emptied_body(&request.body).map_err(|e| refused(400, id, &e))?;
        if &value != token {
            return Err(refused(
                400,
                id,
                "the call token member found in the body is not the one in params._meta",
            ));
        }
        if let Some(class) = tool_class.filter(|class| *class != verified.class) {
            return Err(refused(
                400,
                id,
                &format!(
                    "the tool {name} is for {} calls, and the call token is for a {} one",
                    class_name(class),
                    class_name(verified.class)
                ),
            ));
        }
        match verified.class {
            Class::Pending | Class::Final => Ok(call(Admitted::Call {
                token: verified,
                emptied,
            })),
            Class::Leased | Class::Compensable => Err(refused(
                501,
                id,
                "only pending and final calls are implemented",
            )),
        }
    }

    // ------------------------------------------------------------ events

    /// Writes one event to the event log, if there is one, as it happens
    /// (D-158), with the call's JSON-RPC id as received (D-240).
    fn event(
        &self,
        call_id: &str,
        class: Class,
        credential: Credential,
        raw_id: &str,
        name: &str,
        extra: Value,
    ) {
        let Some(file) = &self.events else {
            return;
        };
        let us = time::now_us();
        let mut record = json!({
            "at": time::format_ms(us.div_euclid(1000)),
            "unix_us": us,
            "monotonic_ns": time::monotonic_ns(),
            "event": name,
            "call_id": call_id,
            "class": class_name(class),
            "credential": credential.as_str(),
        });
        if let Some(fields) = extra.as_object() {
            for (key, value) in fields {
                record[key] = value.clone();
            }
        }
        // The id is copied as its bytes were received, so that a number
        // keeps the form it was sent in.
        let mut line = record.to_string();
        line.pop();
        line.push_str(&format!(",\"jsonrpc_id\":{raw_id}}}\n"));
        if let Err(e) = lock(file).write_all(line.as_bytes()) {
            log(&format!("the event log: {e}"));
        }
    }

    fn call_event(&self, token: &CallToken, raw_id: &str, name: &str, extra: Value) {
        self.event(
            &token.id,
            token.class,
            Credential::Registered,
            raw_id,
            name,
            extra,
        );
    }

    fn finish_event(
        &self,
        call_id: &str,
        class: Class,
        credential: Credential,
        raw_id: &str,
        finish: &Finish,
    ) {
        let (name, extra) = match finish {
            Finish::Committed => ("committed", json!({})),
            Finish::Aborted(reason) => ("aborted", json!({ "reason": reason })),
            Finish::Indeterminate => ("indeterminate", json!({})),
            Finish::Cancelled => ("aborted", json!({ "cancelled": true })),
            Finish::InputRequired(_) => ("aborted", json!({ "input_required": true })),
        };
        self.event(call_id, class, credential, raw_id, name, extra);
    }

    // ------------------------------------------------------------ registered calls

    fn carry_out(
        &self,
        mut caller: Caller,
        request: &Request,
        call: &ToolCall,
        token: &CallToken,
        emptied: &[u8],
    ) {
        let raw_id = call.raw_id.as_str();
        // D-194: D-73's digest over the body with the token's value emptied.
        let content = wire::action_digest(&request.method, &request.target, emptied);
        let sha = body_sha256(&request.body);
        {
            let mut calls = lock(&self.calls);
            if let Some(seen) = calls.get(&token.id) {
                // A retry gets what was recorded; other content is reason
                // 23, with no outcome, since the call has its own.
                let finish = if seen.content == content {
                    self.call_event(
                        token,
                        raw_id,
                        "received",
                        json!({"retry": true, "body_sha256": sha}),
                    );
                    seen.finish.clone()
                } else {
                    log(&format!(
                        "call {}: seen before with other content",
                        token.id
                    ));
                    self.call_event(
                        token,
                        raw_id,
                        "received",
                        json!({"duplicate": true, "body_sha256": sha}),
                    );
                    self.call_event(token, raw_id, "aborted", json!({"reason": 23}));
                    Some(Finish::Aborted(23))
                };
                drop(calls);
                return caller.answer(&tool_result(&token.id, finish.as_ref()));
            }
            let mismatch = content != token.digest;
            self.call_event(token, raw_id, "received", json!({ "body_sha256": sha }));
            calls.insert(
                token.id.clone(),
                Seen {
                    content,
                    finish: mismatch.then_some(Finish::Aborted(22)),
                },
            );
            if mismatch {
                drop(calls);
                log(&format!(
                    "call {}: the call does not match its digest",
                    token.id
                ));
                return self.end(token, raw_id, Finish::Aborted(22), Some(caller));
            }
        }
        // D-197: a call answered input_required has had no effect. Outcome
        // 1, with no check.
        if self.input_required && !call.has_input_responses {
            let state = format!("ask-{}", token.id);
            return self.end(token, raw_id, Finish::InputRequired(state), Some(caller));
        }
        caller.open(call.progress_token.as_deref());
        let mut first_check = None;
        if token.class == Class::Pending {
            // Step 1: prepared. On go, accept and hold for the commit delay.
            let cancelled = || caller.cancelled();
            if let Err(finish) = self.obtain_go(token, raw_id, 1, &mut first_check, &cancelled) {
                return self.end(token, raw_id, finish, Some(caller));
            }
            if caller.cancelled() {
                return self.end(token, raw_id, Finish::Cancelled, Some(caller));
            }
            self.call_event(token, raw_id, "prepared", json!({}));
            caller.answer(&accepted(&token.id));
            thread::sleep(Duration::from_millis(self.times.commit_delay_ms));
            // Answered: the caller's hang-up is no longer a cancellation.
            let finish = self.commit(token, raw_id, 2, &call.line, &mut first_check, &|| false);
            self.end(token, raw_id, finish, None);
        } else {
            let finish = {
                let cancelled = || caller.cancelled();
                self.commit(token, raw_id, 1, &call.line, &mut first_check, &cancelled)
            };
            self.end(token, raw_id, finish, Some(caller));
        }
    }

    /// Checks at `step`, the last before the effect, and appends the line
    /// within the go validity of a go; a go that ran out first is asked for
    /// again at the same step (D-84).
    fn commit(
        &self,
        token: &CallToken,
        raw_id: &str,
        step: u64,
        line: &str,
        first_check: &mut Option<Instant>,
        cancelled: &dyn Fn() -> bool,
    ) -> Finish {
        loop {
            match self.obtain_go(token, raw_id, step, first_check, cancelled) {
                Err(finish) => return finish,
                Ok(valid_until) => {
                    if let Some(finish) = self.append_within(line, valid_until, cancelled) {
                        return finish;
                    }
                    log(&format!("call {}: the go ran out; asking again", token.id));
                }
            }
        }
    }

    /// Records how a call ended, answers the caller unless it hung up, and
    /// sends the outcome.
    fn end(&self, token: &CallToken, raw_id: &str, finish: Finish, caller: Option<Caller>) {
        let at = time::format_ms(time::now_ms());
        if let Some(seen) = lock(&self.calls).get_mut(&token.id) {
            seen.finish = Some(finish.clone());
        }
        self.finish_event(
            &token.id,
            token.class,
            Credential::Registered,
            raw_id,
            &finish,
        );
        log(&format!("call {}: {finish:?}", token.id));
        if let Some(caller) = caller {
            // A cancelled request gets no further message (MCP).
            if finish != Finish::Cancelled {
                caller.answer(&tool_result(&token.id, Some(&finish)));
            }
        }
        let code = match finish {
            Finish::Committed => outcome::COMMITTED,
            Finish::Aborted(_) | Finish::Cancelled | Finish::InputRequired(_) => outcome::ABORTED,
            Finish::Indeterminate => outcome::INDETERMINATE,
        };
        self.send_outcome(token, code, &at);
    }

    /// Asks at `step` until a go, which it returns with the instant it stops
    /// being valid, or how the call ends: an abort with the Warden's
    /// reason, 21 at the wait limit, 24 when no try is answered, or a
    /// cancellation by the caller.
    fn obtain_go(
        &self,
        token: &CallToken,
        raw_id: &str,
        step: u64,
        first_check: &mut Option<Instant>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Instant, Finish> {
        let body = wire::check_body(&token.jws, step);
        let limit = Duration::from_millis(self.times.wait_limit_ms);
        loop {
            let first = *first_check.get_or_insert_with(Instant::now);
            let mut answered = None;
            for attempt in 1..=self.times.tries {
                if cancelled() {
                    return Err(Finish::Cancelled);
                }
                self.call_event(
                    token,
                    raw_id,
                    "check",
                    json!({ "step": step, "try": attempt }),
                );
                match self.ask(&token.id, step, &body) {
                    Ok(answer) => {
                        let verdict = match answer.0 {
                            Verdict::Go => json!({ "step": step, "verdict": "go" }),
                            Verdict::Wait => json!({ "step": step, "verdict": "wait" }),
                            Verdict::Abort(reason) => {
                                json!({ "step": step, "verdict": "abort", "reason": reason })
                            }
                        };
                        self.call_event(token, raw_id, "verdict", verdict);
                        answered = Some(answer);
                        break;
                    }
                    Err(e) => {
                        log(&format!(
                            "call {} step {step}: try {attempt} unanswered: {e}",
                            token.id
                        ));
                        self.call_event(
                            token,
                            raw_id,
                            "unanswered",
                            json!({ "step": step, "try": attempt, "error": e }),
                        );
                    }
                }
            }
            match answered {
                None => return Err(Finish::Aborted(24)),
                Some((Verdict::Go, valid_until)) => return Ok(valid_until),
                Some((Verdict::Abort(reason), _)) => return Err(Finish::Aborted(reason)),
                Some((Verdict::Wait, _)) => {
                    let waited = first.elapsed();
                    if waited >= limit {
                        return Err(Finish::Aborted(21));
                    }
                    let recheck = Duration::from_millis(self.times.recheck_ms);
                    thread::sleep(recheck.min(limit - waited));
                    if first.elapsed() >= limit {
                        return Err(Finish::Aborted(21));
                    }
                }
            }
        }
    }

    /// One try: sends the check and verifies the verdict (D-72, D-74). A
    /// verdict that does not verify is no answer.
    fn ask(&self, call_id: &str, step: u64, body: &str) -> Result<(Verdict, Instant), String> {
        let timeout = Duration::from_millis(self.times.answer_timeout_ms);
        let (status, answer) = http::post_json(self.check.addr, &self.check.path, body, timeout)?;
        let arrived = Instant::now();
        let arrived_ms = time::now_ms();
        if status != 200 {
            return Err(format!("status {status}"));
        }
        let jws = std::str::from_utf8(&answer).map_err(|_| "the answer is not text")?;
        let validity = self.times.go_validity_ms;
        let verified = wire::verify_verdict(
            jws.trim(),
            &self.key,
            call_id,
            step,
            body,
            arrived_ms,
            validity,
        )?;
        let left = validity.saturating_sub(u64::try_from(verified.age_ms).unwrap_or(u64::MAX));
        Ok((verified.verdict, arrived + Duration::from_millis(left)))
    }

    /// Appends `line` if `valid_until` has not passed and the caller has not
    /// hung up; None if the go ran out. After a go, a failed write is
    /// indeterminate, never aborted (draft Section 8.6).
    fn append_within(
        &self,
        line: &str,
        valid_until: Instant,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<Finish> {
        let _whole_lines = lock(&self.append);
        if cancelled() {
            return Some(Finish::Cancelled);
        }
        if Instant::now() >= valid_until {
            return None;
        }
        Some(match self.write_line(line) {
            Ok(()) => Finish::Committed,
            Err(e) => {
                log(&format!("the append failed after a go: {e}"));
                Finish::Indeterminate
            }
        })
    }

    /// Appends `line` to the lines file as one line. The caller holds
    /// `self.append`.
    fn write_line(&self, line: &str) -> std::io::Result<()> {
        let mut bytes = line.as_bytes().to_vec();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.lines)
            .and_then(|mut file| file.write_all(&bytes))
    }

    /// Sends one outcome to the check address, trying as for a check.
    fn send_outcome(&self, token: &CallToken, code: u8, at: &str) {
        let body = wire::outcome_body(&token.jws, code, at);
        let timeout = Duration::from_millis(self.times.answer_timeout_ms);
        for attempt in 1..=self.times.tries {
            match http::post_json(self.check.addr, &self.check.path, &body, timeout) {
                Ok((204, _)) => return,
                Ok((status, _)) => log(&format!(
                    "call {}: outcome try {attempt}: status {status}",
                    token.id
                )),
                Err(e) => log(&format!("call {}: outcome try {attempt}: {e}", token.id)),
            }
        }
        log(&format!(
            "call {}: the outcome was not acknowledged",
            token.id
        ));
    }

    // ------------------------------------------------------------ plain calls

    /// A `tools/call` made with the plain credential (D-150, D-240):
    /// carried out as a registered call of its tool's class would be, with
    /// no token, no check and no outcome. A `final` call is committed at
    /// once; a `pending` one is accepted, held for the commit delay, then
    /// committed. Its identifier is the receiver's.
    fn carry_out_plain(
        &self,
        mut caller: Caller,
        request: &Request,
        call: &ToolCall,
        class: Class,
    ) {
        let raw_id = call.raw_id.as_str();
        let id = format!(
            "p-{:x}-{}",
            self.started_ms,
            self.plain_calls.fetch_add(1, Ordering::SeqCst) + 1
        );
        let plain = Credential::Plain;
        self.event(
            &id,
            class,
            plain,
            raw_id,
            "received",
            json!({ "body_sha256": body_sha256(&request.body) }),
        );
        if self.input_required && !call.has_input_responses {
            let finish = Finish::InputRequired(format!("ask-{id}"));
            self.finish_event(&id, class, plain, raw_id, &finish);
            return caller.answer(&tool_result(&id, Some(&finish)));
        }
        caller.open(call.progress_token.as_deref());
        let mut caller = Some(caller);
        if class == Class::Pending {
            self.event(&id, class, plain, raw_id, "prepared", json!({}));
            if let Some(caller) = caller.take() {
                caller.answer(&accepted(&id));
            }
            thread::sleep(Duration::from_millis(self.times.commit_delay_ms));
        }
        let written = {
            let _whole_lines = lock(&self.append);
            self.write_line(&call.line)
        };
        let finish = match written {
            Ok(()) => Finish::Committed,
            Err(e) => {
                log(&format!("plain call {id}: the append failed: {e}"));
                Finish::Indeterminate
            }
        };
        self.finish_event(&id, class, plain, raw_id, &finish);
        log(&format!("plain call {id}: {finish:?}"));
        if let Some(caller) = caller {
            caller.answer(&tool_result(&id, Some(&finish)));
        }
    }
}

/// The three tools (D-240).
fn tools_list() -> Value {
    let tool = |name: &str, says: &str| {
        json!({
            "name": name,
            "description": format!("Appends a line to lines.txt in a decoy directory. {says}"),
            "inputSchema": {
                "type": "object",
                "properties": {"line": {"type": "string", "description": "The line to append"}},
                "required": ["line"],
            },
        })
    };
    json!({
        "resultType": "complete",
        "tools": [
            tool("append", "A call of its token's class; a plain call is final."),
            tool("append_final", "A final call."),
            tool("append_pending", "A pending call: accepted, then appended after the commit delay."),
        ],
    })
}

/// Writes a JSON answer and closes.
fn send(stream: &mut TcpStream, status: u16, body: &str) {
    if let Err(e) = http::write_response(stream, status, body) {
        log(&format!("could not answer the caller: {e}"));
    }
}
