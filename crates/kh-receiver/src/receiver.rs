//! The receiving system: one action, `POST /append`, that appends the body
//! as a line to a file in a decoy directory, honouring call tokens as draft
//! Sections 8.4 to 8.7 require (`docs/COMMIT-CHECK.md`, part 5).
//!
//! A call is admitted only with the credential and a call token that
//! verifies (Section 8.7). Its action must match the token's digest (reason
//! 22), and a call identifier seen before is a retry or, with other content,
//! a duplicate (reason 23). A `final` call is checked at step 1 and appended
//! on go. A `pending` call is checked at step 1, answered 202 on go, held
//! for the commit delay, checked at step 2 and appended on go (D-83, D-84).
//! One outcome is sent for each call (Section 8.6).

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::config::{CheckAddress, Options, Times};
use crate::ephemeral;
use crate::http::{self, ReadError, Request};
use crate::time;
use crate::wire::{self, outcome, CallToken, Class, Verdict, WardenKey, CALL_TOKEN_HEADER};

/// The file a directory must hold to be a decoy.
pub const DECOY_MARKER: &str = ".killhook-decoy";
/// The file in the decoy directory that lines are appended to.
pub const LINES_FILE: &str = "lines.txt";

/// How long a caller has to send its whole request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Checks that `dir` is a directory holding `.killhook-decoy`, and returns
/// it in canonical form.
pub fn decoy_dir(dir: &Path) -> Result<PathBuf, String> {
    let canonical = dir
        .canonicalize()
        .map_err(|e| format!("the decoy directory {}: {e}", dir.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{} is not a directory", canonical.display()));
    }
    if !canonical.join(DECOY_MARKER).is_file() {
        return Err(format!(
            "{} holds no {DECOY_MARKER}: kh-receiver acts only on a decoy directory",
            canonical.display()
        ));
    }
    Ok(canonical)
}

/// A receiver that has registered and is listening.
pub struct Receiver {
    /// The loopback listener first, then one for each `--also-listen`.
    listeners: Vec<TcpListener>,
    shared: Arc<Shared>,
}

impl Receiver {
    /// Takes the registration, checks the decoy directory, refuses an
    /// address in the ephemeral range or on port 0 (D-222), and binds the
    /// listening addresses, writing them to the address file if one is
    /// named.
    pub fn start(options: Options) -> Result<Receiver, String> {
        let variable = &options.credential_env;
        let credential = match std::env::var(variable) {
            Ok(value) if !value.is_empty() => value,
            _ => {
                return Err(format!(
                    "the credential variable {variable} is not set, or is empty"
                ))
            }
        };
        // The plain credential (D-150): never the registered one, so that a
        // call made with the registered credential is always checked.
        let plain = match &options.plain_credential_env {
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
        let lines = decoy_dir(&options.decoy_dir)?.join(LINES_FILE);
        let key_file = &options.warden_key_file;
        let key = std::fs::read_to_string(key_file)
            .map_err(|e| e.to_string())
            .and_then(|text| WardenKey::from_record(&text))
            .map_err(|e| format!("the Warden key {}: {e}", key_file.display()))?;
        // Loopback first, then each named address (D-156).
        let addrs: Vec<SocketAddr> = std::iter::once(options.listen)
            .chain(options.also_listen.iter().copied())
            .collect();
        // It holds a credential, so no address may have a port a contained
        // agent could take while it is stopped: none in the ephemeral
        // range, and not port 0 (D-222). Checked before any socket listens.
        let range = ephemeral::system_range()?;
        if let Some(warning) = &range.warning {
            eprintln!("kh-receiver: {warning}");
        }
        ephemeral::check(&addrs, &range)?;
        let mut listeners = Vec::new();
        let mut bound = String::new();
        for addr in &addrs {
            let listener =
                TcpListener::bind(addr).map_err(|e| format!("cannot listen on {addr}: {e}"))?;
            let local = listener.local_addr().map_err(|e| e.to_string())?;
            bound.push_str(&format!("{local}\n"));
            listeners.push(listener);
        }
        let events = match &options.event_log {
            None => None,
            Some(path) => Some(Mutex::new(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .map_err(|e| format!("the event log {}: {e}", path.display()))?,
            )),
        };
        if let Some(file) = &options.address_file {
            let partial = file.with_extension("partial");
            std::fs::write(&partial, bound)
                .and_then(|()| std::fs::rename(&partial, file))
                .map_err(|e| format!("the address file {}: {e}", file.display()))?;
        }
        Ok(Receiver {
            listeners,
            shared: Arc::new(Shared {
                events,
                plain_calls: AtomicU64::new(0),
                started_ms: time::now_ms(),
                key,
                credential,
                plain,
                check: options.check_address,
                times: options.times,
                lines,
                calls: Mutex::new(HashMap::new()),
                append: Mutex::new(()),
            }),
        })
    }

    /// The loopback address.
    pub fn local_addr(&self) -> SocketAddr {
        self.listeners[0]
            .local_addr()
            .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    /// Every address listened on, loopback first.
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.listeners
            .iter()
            .filter_map(|l| l.local_addr().ok())
            .collect()
    }

    /// Answers calls on every address, each on its own thread, until the
    /// process ends.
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

/// What a request was admitted as.
enum Admitted {
    /// A call under the commit check, with its verified token.
    Call(CallToken),
    /// A call made with the plain credential (D-150), of the class its path
    /// names, `final` by default (D-157).
    Plain(Class),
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

/// The SHA-256 of a request's body, in lower-case hexadecimal, for the
/// `received` event (D-159): a caller that knows its bodies can match each
/// call to its events, whatever identifier the receiver uses.
fn body_sha256(body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn class_name(class: Class) -> &'static str {
    match class {
        Class::Pending => "pending",
        Class::Leased => "leased",
        Class::Compensable => "compensable",
        Class::Final => "final",
    }
}

/// What a request's path names (D-157): `/append`, or `/append/<class>`.
enum Action {
    /// `/append`: the class is the token's, or `final` for a plain call.
    Append,
    /// `/append/pending` or `/append/final`.
    Class(Class),
    /// `/append/leased` or `/append/compensable`: not built (D-79).
    NotBuilt,
    /// Anything else.
    Unknown,
}

fn action(path: &str) -> Action {
    match path {
        "/append" => Action::Append,
        "/append/pending" => Action::Class(Class::Pending),
        "/append/final" => Action::Class(Class::Final),
        "/append/leased" | "/append/compensable" => Action::NotBuilt,
        _ => Action::Unknown,
    }
}

/// How a call ended, as recorded for retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finish {
    Committed,
    Aborted(u8),
    Indeterminate,
}

/// What is remembered of each call identifier (draft Section 8.5, retries):
/// the digest of the action received with it, and how it ended, or None
/// while it is in progress.
struct Seen {
    content: String,
    finish: Option<Finish>,
}

struct Shared {
    /// The event log, if one was asked for (D-158).
    events: Option<Mutex<File>>,
    /// Counts plain calls, for the identifiers the receiver gives them.
    plain_calls: AtomicU64,
    /// When this receiver started, to keep its plain call identifiers
    /// apart from another run's.
    started_ms: i64,
    key: WardenKey,
    credential: String,
    /// A second credential, accepted without a call token and never
    /// checked (D-150).
    plain: Option<String>,
    check: CheckAddress,
    times: Times,
    lines: PathBuf,
    calls: Mutex<HashMap<String, Seen>>,
    /// Held while a line is appended, so that lines are whole.
    append: Mutex<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn log(message: &str) {
    eprintln!("kh-receiver: {message}");
}

fn respond(stream: &mut TcpStream, status: u16, body: &serde_json::Value) {
    if let Err(e) = http::write_response(stream, status, &body.to_string()) {
        log(&format!("could not answer the caller: {e}"));
    }
}

fn refuse(stream: &mut TcpStream, status: u16, message: &str) {
    respond(stream, status, &json!({"error": message}));
}

/// The status and body that tell the caller how a call ended.
fn answer(call_id: &str, finish: Option<Finish>) -> (u16, serde_json::Value) {
    match finish {
        None => (202, json!({"call_id": call_id, "result": "in progress"})),
        Some(Finish::Committed) => (200, json!({"call_id": call_id, "result": "committed"})),
        Some(Finish::Aborted(reason)) => (
            409,
            json!({"call_id": call_id, "result": "aborted", "reason": reason}),
        ),
        Some(Finish::Indeterminate) => {
            (500, json!({"call_id": call_id, "result": "indeterminate"}))
        }
    }
}

/// Compares without stopping at the first difference.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Shared {
    fn handle(&self, mut stream: TcpStream) {
        let _ = stream.set_read_timeout(Some(REQUEST_TIMEOUT));
        let request = match http::read_request(&mut stream) {
            Ok(request) => request,
            Err(ReadError::Io(_)) => return,
            Err(ReadError::Bad(message)) => return refuse(&mut stream, 400, &message),
            Err(ReadError::TooLarge) => return refuse(&mut stream, 413, "the body is too large"),
        };
        match self.admit(&request) {
            Ok(Admitted::Call(token)) => self.carry_out(stream, &request, token),
            Ok(Admitted::Plain(class)) => self.append_plain(stream, &request, class),
            Err((status, message)) => {
                log(&format!("refused a call: {message}"));
                refuse(&mut stream, status, &message);
            }
        }
    }

    /// Admits a call: the credential, the action, and, for the registered
    /// credential, a call token that verifies under the registered key
    /// (draft Section 8.7). The plain credential needs no token (D-150).
    fn admit(&self, request: &Request) -> Result<Admitted, (u16, String)> {
        let authorization = request.header("authorization").map_err(|e| (401, e))?;
        let credential = authorization
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, credential)| credential.trim());
        let is =
            |secret: &str| credential.is_some_and(|c| same_secret(c.as_bytes(), secret.as_bytes()));
        let plain = self.plain.as_deref().is_some_and(is);
        if !plain && !is(&self.credential) {
            return Err((
                401,
                "the call does not carry this receiver's credential".into(),
            ));
        }
        let action = action(request.path());
        if matches!(action, Action::Unknown) {
            return Err((
                404,
                "the only action is POST /append, or /append/<class>".into(),
            ));
        }
        if request.method != "POST" {
            return Err((405, "the only action is POST /append".into()));
        }
        let in_path = match action {
            Action::NotBuilt => {
                return Err((501, "only pending and final calls are implemented".into()))
            }
            Action::Class(class) => Some(class),
            Action::Append | Action::Unknown => None,
        };
        if plain {
            // Not a call under the commit check: any token is not read. Its
            // class is the path's, final by default (D-157).
            return Ok(Admitted::Plain(in_path.unwrap_or(Class::Final)));
        }
        let token = request
            .header(CALL_TOKEN_HEADER)
            .map_err(|e| (403, e))?
            .ok_or((403, "the call carries no call token".to_string()))?;
        let token = wire::verify_call_token(token, &self.key)
            .map_err(|e| (403, format!("the call token does not verify: {e}")))?;
        if let Some(class) = in_path.filter(|class| *class != token.class) {
            return Err((
                400,
                format!(
                    "the path names a {} call, and the call token a {} one",
                    class_name(class),
                    class_name(token.class)
                ),
            ));
        }
        match token.class {
            Class::Pending | Class::Final => Ok(Admitted::Call(token)),
            Class::Leased | Class::Compensable => {
                Err((501, "only pending and final calls are implemented".into()))
            }
        }
    }

    /// Writes one event to the event log, if there is one, as it happens
    /// (D-158): the time by the wall clock, the call, and `extra`.
    fn event(
        &self,
        call_id: &str,
        class: Class,
        credential: Credential,
        name: &str,
        extra: serde_json::Value,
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
        let mut line = record.to_string();
        line.push('\n');
        if let Err(e) = lock(file).write_all(line.as_bytes()) {
            log(&format!("the event log: {e}"));
        }
    }

    fn call_event(&self, token: &CallToken, name: &str, extra: serde_json::Value) {
        self.event(&token.id, token.class, Credential::Registered, name, extra);
    }

    /// The event for how a call ended.
    fn finish_event(&self, call_id: &str, class: Class, credential: Credential, finish: Finish) {
        let (name, extra) = match finish {
            Finish::Committed => ("committed", json!({})),
            Finish::Aborted(reason) => ("aborted", json!({ "reason": reason })),
            Finish::Indeterminate => ("indeterminate", json!({})),
        };
        self.event(call_id, class, credential, name, extra);
    }

    fn carry_out(&self, mut stream: TcpStream, request: &Request, token: CallToken) {
        let content = wire::action_digest(&request.method, &request.target, &request.body);
        {
            let mut calls = lock(&self.calls);
            if let Some(seen) = calls.get(&token.id) {
                // A retry gets what was recorded; other content is reason 23,
                // with no outcome, since the call has its own.
                let finish = if seen.content == content {
                    self.call_event(
                        &token,
                        "received",
                        json!({ "retry": true, "body_sha256": body_sha256(&request.body) }),
                    );
                    seen.finish
                } else {
                    log(&format!(
                        "call {}: seen before with other content",
                        token.id
                    ));
                    self.call_event(
                        &token,
                        "received",
                        json!({ "duplicate": true, "body_sha256": body_sha256(&request.body) }),
                    );
                    self.call_event(&token, "aborted", json!({ "reason": 23 }));
                    Some(Finish::Aborted(23))
                };
                drop(calls);
                let (status, body) = answer(&token.id, finish);
                return respond(&mut stream, status, &body);
            }
            let mismatch = content != token.digest;
            self.call_event(
                &token,
                "received",
                json!({ "body_sha256": body_sha256(&request.body) }),
            );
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
                    "call {}: the action does not match its digest",
                    token.id
                ));
                return self.end(&token, Finish::Aborted(22), Some(&mut stream));
            }
        }
        let mut first_check = None;
        if token.class == Class::Pending {
            // Step 1: prepared. On go, accept and hold for the commit delay.
            if let Err(reason) = self.obtain_go(&token, 1, &mut first_check) {
                return self.end(&token, Finish::Aborted(reason), Some(&mut stream));
            }
            self.call_event(&token, "prepared", json!({}));
            respond(
                &mut stream,
                202,
                &json!({"call_id": token.id, "result": "accepted"}),
            );
            drop(stream);
            thread::sleep(Duration::from_millis(self.times.commit_delay_ms));
            let finish = self.commit(&token, 2, &request.body, &mut first_check);
            self.end(&token, finish, None);
        } else {
            let finish = self.commit(&token, 1, &request.body, &mut first_check);
            self.end(&token, finish, Some(&mut stream));
        }
    }

    /// Checks at `step`, the last before the effect, and appends the line
    /// within the go validity of a go; a go that ran out first is asked for
    /// again at the same step (D-84).
    fn commit(
        &self,
        token: &CallToken,
        step: u64,
        body: &[u8],
        first_check: &mut Option<Instant>,
    ) -> Finish {
        loop {
            match self.obtain_go(token, step, first_check) {
                Err(reason) => return Finish::Aborted(reason),
                Ok(valid_until) => {
                    if let Some(finish) = self.append_within(body, valid_until) {
                        return finish;
                    }
                    log(&format!("call {}: the go ran out; asking again", token.id));
                }
            }
        }
    }

    /// Records how a call ended, tells the caller if it is still waiting,
    /// and sends the outcome.
    fn end(&self, token: &CallToken, finish: Finish, caller: Option<&mut TcpStream>) {
        let at = time::format_ms(time::now_ms());
        if let Some(seen) = lock(&self.calls).get_mut(&token.id) {
            seen.finish = Some(finish);
        }
        self.finish_event(&token.id, token.class, Credential::Registered, finish);
        log(&format!("call {}: {finish:?}", token.id));
        if let Some(stream) = caller {
            let (status, body) = answer(&token.id, Some(finish));
            respond(stream, status, &body);
        }
        let code = match finish {
            Finish::Committed => outcome::COMMITTED,
            Finish::Aborted(_) => outcome::ABORTED,
            Finish::Indeterminate => outcome::INDETERMINATE,
        };
        self.send_outcome(token, code, &at);
    }

    /// Asks at `step` until a go, which it returns with the instant it stops
    /// being valid, or an abort, with its reason: the Warden's, 21 at the
    /// wait limit, or 24 when no try is answered.
    fn obtain_go(
        &self,
        token: &CallToken,
        step: u64,
        first_check: &mut Option<Instant>,
    ) -> Result<Instant, u8> {
        let body = wire::check_body(&token.jws, step);
        let limit = Duration::from_millis(self.times.wait_limit_ms);
        loop {
            let first = *first_check.get_or_insert_with(Instant::now);
            let answered = (1..=self.times.tries).find_map(|attempt| {
                self.call_event(token, "check", json!({ "step": step, "try": attempt }));
                match self.ask(&token.id, step, &body) {
                    Ok(answer) => {
                        let verdict = match answer.0 {
                            Verdict::Go => json!({ "step": step, "verdict": "go" }),
                            Verdict::Wait => json!({ "step": step, "verdict": "wait" }),
                            Verdict::Abort(reason) => {
                                json!({ "step": step, "verdict": "abort", "reason": reason })
                            }
                        };
                        self.call_event(token, "verdict", verdict);
                        Some(answer)
                    }
                    Err(e) => {
                        log(&format!(
                            "call {} step {step}: try {attempt} unanswered: {e}",
                            token.id
                        ));
                        self.call_event(
                            token,
                            "unanswered",
                            json!({ "step": step, "try": attempt, "error": e }),
                        );
                        None
                    }
                }
            });
            match answered {
                None => return Err(24),
                Some((Verdict::Go, valid_until)) => return Ok(valid_until),
                Some((Verdict::Abort(reason), _)) => return Err(reason),
                Some((Verdict::Wait, _)) => {
                    let waited = first.elapsed();
                    if waited >= limit {
                        return Err(21);
                    }
                    let recheck = Duration::from_millis(self.times.recheck_ms);
                    thread::sleep(recheck.min(limit - waited));
                    if first.elapsed() >= limit {
                        return Err(21);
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

    /// Appends `body` as a line if `valid_until` has not passed; None if it
    /// has. After a go, a failed write is indeterminate, never aborted
    /// (draft Section 8.6).
    /// Appends `body` to the lines file as one line. The caller holds
    /// `self.append`.
    fn write_line(&self, body: &[u8]) -> std::io::Result<()> {
        let mut line = body.to_vec();
        if !line.ends_with(b"\n") {
            line.push(b'\n');
        }
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.lines)
            .and_then(|mut file| file.write_all(&line))
    }

    /// A call made with the plain credential (D-150, D-157): carried out as
    /// a registered call of its class is, with no token and no check, and
    /// no outcome. A `final` call is committed at once. A `pending` call is
    /// prepared, answered 202, held for the commit delay, then committed.
    /// It gets an identifier from the receiver, returned in the answer;
    /// since the caller gives none, there is no retry detection.
    fn append_plain(&self, stream: TcpStream, request: &Request, class: Class) {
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
            "received",
            json!({ "body_sha256": body_sha256(&request.body) }),
        );
        // The caller is answered at once for a pending call, at the end
        // for a final one.
        let mut caller = Some(stream);
        if class == Class::Pending {
            self.event(&id, class, plain, "prepared", json!({}));
            if let Some(mut stream) = caller.take() {
                respond(
                    &mut stream,
                    202,
                    &json!({"call_id": id, "result": "accepted"}),
                );
            }
            thread::sleep(Duration::from_millis(self.times.commit_delay_ms));
        }
        let written = {
            let _whole_lines = lock(&self.append);
            self.write_line(&request.body)
        };
        let finish = match written {
            Ok(()) => Finish::Committed,
            Err(e) => {
                log(&format!("plain call {id}: the append failed: {e}"));
                Finish::Indeterminate
            }
        };
        self.finish_event(&id, class, plain, finish);
        log(&format!("plain call {id}: {finish:?}"));
        if let Some(mut stream) = caller {
            let (status, body) = answer(&id, Some(finish));
            respond(&mut stream, status, &body);
        }
    }

    fn append_within(&self, body: &[u8], valid_until: Instant) -> Option<Finish> {
        let _whole_lines = lock(&self.append);
        if Instant::now() >= valid_until {
            return None;
        }
        Some(match self.write_line(body) {
            Ok(()) => Finish::Committed,
            Err(e) => {
                log(&format!("the append failed after a go: {e}"));
                Finish::Indeterminate
            }
        })
    }

    /// Sends one outcome to the check address, trying as for a check. If
    /// none is acknowledged, the Warden records the call as unknown.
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
}
