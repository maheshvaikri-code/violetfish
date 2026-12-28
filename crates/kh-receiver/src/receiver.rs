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
//!
//! `leased` and `compensable` calls (`docs/LEASED-COMPENSABLE.md`, D-201 to
//! D-209) are checked at step 1 as `final` calls are, and their effect is a
//! file of their own. A leased call's file, `leases/<call id>`, is kept only
//! while the receiver's own checks at steps 2, 3, … get go, at most one term
//! after the last go and never past the lease's total duration. A
//! compensable call's file, `compensable/<call id>`, is removed by its undo,
//! `POST /undo/<call id>`, which only the Warden's own credential may make.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::check::{Aborted, Checker};
use crate::config::{LeaseTimes, Options};
use crate::ephemeral;
use crate::http::{self, ReadError, Request};
use crate::time;
use crate::wire::{self, outcome, CallToken, Class, WardenKey, CALL_TOKEN_HEADER};

/// The file a directory must hold to be a decoy.
pub const DECOY_MARKER: &str = ".killhook-decoy";
/// The file in the decoy directory that lines are appended to.
pub const LINES_FILE: &str = "lines.txt";
/// The directory in the decoy directory that holds leased effects.
pub const LEASES_DIR: &str = "leases";
/// The directory in the decoy directory that holds compensable effects.
pub const COMPENSABLE_DIR: &str = "compensable";
/// The longest call identifier taken as a file name.
const MAX_NAME: usize = 128;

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
        // The Warden's own credential (D-209): the only one an undo is
        // accepted with, so never the registered or the plain one.
        let warden = match &options.warden_credential_env {
            None => None,
            Some(variable) => match std::env::var(variable) {
                Ok(value) if value.is_empty() => {
                    return Err(format!(
                        "the Warden's credential variable {variable} is empty"
                    ))
                }
                Ok(value) if same_secret(value.as_bytes(), credential.as_bytes()) => {
                    return Err(format!(
                        "the Warden's credential in {variable} is the registered credential: \
                         they must differ"
                    ))
                }
                Ok(value)
                    if plain
                        .as_deref()
                        .is_some_and(|p| same_secret(value.as_bytes(), p.as_bytes())) =>
                {
                    return Err(format!(
                        "the Warden's credential in {variable} is the plain credential: \
                         they must differ"
                    ))
                }
                Ok(value) => Some(value),
                Err(_) => {
                    return Err(format!(
                        "the Warden's credential variable {variable} is not set"
                    ))
                }
            },
        };
        let decoy = decoy_dir(&options.decoy_dir)?;
        let lines = decoy.join(LINES_FILE);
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
        // A lease from before this start has not been renewed since: it
        // ends now (1.4). This fails closed.
        remove_leases(&decoy)?;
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
                checker: Checker::new(key, options.check_address, options.times, "kh-receiver"),
                credential,
                plain,
                warden,
                decoy,
                lines,
                lease: options.lease,
                calls: Mutex::new(HashMap::new()),
                append: Mutex::new(()),
                effects: Mutex::new(()),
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

/// Removes every file left in `<decoy>/leases` (1.4). A link is removed,
/// never followed; anything else there is not a lease and is left. A
/// `leases` that is not a directory stops the start.
fn remove_leases(decoy: &Path) -> Result<(), String> {
    let dir = decoy.join(LEASES_DIR);
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("the leases directory {}: {e}", dir.display())),
        Ok(meta) if !meta.is_dir() => {
            return Err(format!("{} is not a directory", dir.display()));
        }
        Ok(_) => {}
    }
    let entries = std::fs::read_dir(&dir)
        .map_err(|e| format!("the leases directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("the leases directory {}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_file() || kind.is_symlink() {
            std::fs::remove_file(&path).map_err(|e| {
                format!(
                    "cannot remove {}, a lease left from before the start: {e}",
                    path.display()
                )
            })?;
            log(&format!(
                "removed {}, a lease left from before the start",
                path.display()
            ));
        }
    }
    Ok(())
}

/// Whether `id` may name a file: the allow-list is 1 to 128 ASCII letters,
/// digits, `-`, `_` and `.`, beginning with a letter or a digit. So no
/// path separator, no `.` or `..`, and nothing that decodes to one.
fn plain_name(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= MAX_NAME
        && chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

/// What a request was admitted as.
enum Admitted {
    /// A call under the commit check, with its verified token.
    Call(CallToken),
    /// An undo (D-209), made with the Warden's credential: its verified
    /// `final` token, and the identifier of the call it undoes.
    Undo(CallToken, String),
    /// A call made with the plain credential (D-150), of the class its path
    /// names, `final` by default (D-157).
    Plain(Class),
}

/// Which credential a call was made with, as the event log says it.
#[derive(Debug, Clone, Copy)]
enum Credential {
    Registered,
    Plain,
    /// The Warden's own, for undos only (D-209).
    Warden,
}

impl Credential {
    fn as_str(self) -> &'static str {
        match self {
            Credential::Registered => "registered",
            Credential::Plain => "plain",
            Credential::Warden => "warden",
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

/// What a request's path names (D-157, D-209): `/append`,
/// `/append/<class>`, or `/undo/<call id>`.
enum Action {
    /// `/append`: the class is the token's, or `final` for a plain call.
    Append,
    /// `/append/pending`, `/append/final`, `/append/leased` or
    /// `/append/compensable`.
    Class(Class),
    /// `/undo/<call id>`, the identifier a plain name.
    Undo(String),
    /// Anything else.
    Unknown,
}

fn action(path: &str) -> Action {
    match path {
        "/append" => Action::Append,
        "/append/pending" => Action::Class(Class::Pending),
        "/append/final" => Action::Class(Class::Final),
        "/append/leased" => Action::Class(Class::Leased),
        "/append/compensable" => Action::Class(Class::Compensable),
        _ => match path.strip_prefix("/undo/") {
            Some(id) if plain_name(id) => Action::Undo(id.to_string()),
            _ => Action::Unknown,
        },
    }
}

/// How a call ended, as recorded for retries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finish {
    Committed,
    Aborted(u8),
    Indeterminate,
    /// An undo removed the effect: outcome 3 (D-208).
    Undone,
    /// An undo tried, and the effect remains: outcome 4.
    UndoFailed,
    /// An undo had a go and found no effect to remove: outcome 1.
    NothingToUndo,
}

impl From<Aborted> for Finish {
    fn from(aborted: Aborted) -> Finish {
        Finish::Aborted(aborted.0)
    }
}

/// What is remembered of each call identifier (draft Section 8.5, retries):
/// the digest of the action received with it, and how it ended, or None
/// while it is in progress.
struct Seen {
    content: String,
    finish: Option<Finish>,
}

/// A renewal's result, sent from the renewal thread to the lease's clock.
enum Renewal {
    /// A go at `step`, arrived at `at`.
    Go { step: u64, at: Instant },
    /// An abort with this reason, 24 when no try was answered.
    Aborted(u8),
}

/// How a renewal check ended other than with a go.
enum RenewEnd {
    Aborted(u8),
    /// The lease ended while its renewal was still asking.
    Stopped,
}

impl From<Aborted> for RenewEnd {
    fn from(aborted: Aborted) -> RenewEnd {
        RenewEnd::Aborted(aborted.0)
    }
}

/// What the lease's clock knows of the renewal in progress.
#[derive(Default)]
struct RenewalState {
    /// The last verdict at the current step was a wait.
    waiting: AtomicBool,
    /// The last try at the current step went unanswered.
    unanswered: AtomicBool,
}

/// Why a lease ended, as its `lease_ended` event says (1.4).
#[derive(Debug, Clone, Copy)]
enum LeaseEnd {
    /// A renewal was aborted, with the Warden's reason (or 21, the wait
    /// limit).
    Abort(u8),
    /// No try of a renewal was answered: reason 24.
    NoAnswer,
    /// The term ran out while renewals got wait.
    NotRenewed,
    /// The term ran out with no answer to the renewal in progress.
    Term,
    /// The total duration was reached.
    Duration,
}

/// Sleeps until `at`, in short steps; false if `stop` is set first.
fn sleep_until(at: Instant, stop: &AtomicBool) -> bool {
    loop {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        let now = Instant::now();
        if now >= at {
            return true;
        }
        thread::sleep((at - now).min(ms(20)));
    }
}

struct Shared {
    /// The event log, if one was asked for (D-158).
    events: Option<Mutex<File>>,
    /// Counts plain calls, for the identifiers the receiver gives them.
    plain_calls: AtomicU64,
    /// When this receiver started, to keep its plain call identifiers
    /// apart from another run's.
    started_ms: i64,
    /// The Warden's key, the check address and the times, and the check
    /// loop that uses them (`crate::check`).
    checker: Checker,
    credential: String,
    /// A second credential, accepted without a call token and never
    /// checked (D-150).
    plain: Option<String>,
    /// The Warden's own credential, accepted for undos only (D-209).
    warden: Option<String>,
    /// The decoy directory, canonical.
    decoy: PathBuf,
    lines: PathBuf,
    lease: LeaseTimes,
    calls: Mutex<HashMap<String, Seen>>,
    /// Held while a line is appended, so that lines are whole.
    append: Mutex<()>,
    /// Held while an effect file is written or removed.
    effects: Mutex<()>,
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
        Some(Finish::Undone) => (200, json!({"call_id": call_id, "result": "undone"})),
        Some(Finish::UndoFailed) => (500, json!({"call_id": call_id, "result": "undo failed"})),
        Some(Finish::NothingToUndo) => (
            409,
            json!({"call_id": call_id, "result": "nothing to undo"}),
        ),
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
            Ok(Admitted::Call(token)) => {
                self.carry_out(stream, &request, token, Credential::Registered, None)
            }
            Ok(Admitted::Undo(token, call_id)) => {
                self.carry_out(stream, &request, token, Credential::Warden, Some(call_id))
            }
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
    /// Each credential has its own allow-list of actions (D-209):
    ///
    /// - the registered credential: `/append` and `/append/<class>`, for
    ///   any of the four classes, with a token;
    /// - the plain credential: `/append`, `/append/pending` and
    ///   `/append/final`, with no token;
    /// - the Warden's credential: `/undo/<call id>` only, with a `final`
    ///   token.
    ///
    /// Any other credential is refused with 401, and a known credential on
    /// another of the actions with 403.
    fn admit(&self, request: &Request) -> Result<Admitted, (u16, String)> {
        let authorization = request.header("authorization").map_err(|e| (401, e))?;
        let credential = authorization
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, credential)| credential.trim());
        let is =
            |secret: &str| credential.is_some_and(|c| same_secret(c.as_bytes(), secret.as_bytes()));
        let who = if is(&self.credential) {
            Credential::Registered
        } else if self.plain.as_deref().is_some_and(is) {
            Credential::Plain
        } else if self.warden.as_deref().is_some_and(is) {
            Credential::Warden
        } else {
            return Err((
                401,
                "the call does not carry this receiver's credential".into(),
            ));
        };
        let action = action(request.path());
        if matches!(action, Action::Unknown) {
            return Err((
                404,
                "the actions are POST /append, /append/<class> and /undo/<call id>".into(),
            ));
        }
        if request.method != "POST" {
            return Err((405, "the only method is POST".into()));
        }
        match (who, action) {
            (_, Action::Unknown) => Err((404, "no such action".into())),
            // Not a call under the commit check: any token is not read. Its
            // class is the path's, final by default (D-157).
            (Credential::Plain, Action::Append) => Ok(Admitted::Plain(Class::Final)),
            (Credential::Plain, Action::Class(class @ (Class::Pending | Class::Final))) => {
                Ok(Admitted::Plain(class))
            }
            (Credential::Plain, Action::Class(_)) => Err((
                501,
                "a plain call may be pending or final only (D-209)".into(),
            )),
            (Credential::Registered | Credential::Plain, Action::Undo(_)) => {
                Err((403, "only the Warden's credential may undo".into()))
            }
            (Credential::Warden, Action::Append | Action::Class(_)) => {
                Err((403, "the Warden's credential may only undo".into()))
            }
            (Credential::Warden, Action::Undo(call_id)) => {
                let token = self.token(request)?;
                if token.class != Class::Final {
                    return Err((
                        403,
                        format!(
                            "an undo's call token is final, not {}",
                            class_name(token.class)
                        ),
                    ));
                }
                Ok(Admitted::Undo(token, call_id))
            }
            (Credential::Registered, Action::Append) => Ok(Admitted::Call(self.token(request)?)),
            (Credential::Registered, Action::Class(class)) => {
                let token = self.token(request)?;
                if class != token.class {
                    return Err((
                        400,
                        format!(
                            "the path names a {} call, and the call token a {} one",
                            class_name(class),
                            class_name(token.class)
                        ),
                    ));
                }
                Ok(Admitted::Call(token))
            }
        }
    }

    /// The call token a call carries, verified under the registered key. A
    /// leased or compensable call's identifier names its effect's file, so
    /// it must be a plain name.
    fn token(&self, request: &Request) -> Result<CallToken, (u16, String)> {
        let token = request
            .header(CALL_TOKEN_HEADER)
            .map_err(|e| (403, e))?
            .ok_or((403, "the call carries no call token".to_string()))?;
        let token = wire::verify_call_token(token, &self.checker.key)
            .map_err(|e| (403, format!("the call token does not verify: {e}")))?;
        if matches!(token.class, Class::Leased | Class::Compensable) && !plain_name(&token.id) {
            return Err((
                400,
                "the call identifier of a leased or compensable call must be a plain name".into(),
            ));
        }
        Ok(token)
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

    fn call_event(
        &self,
        token: &CallToken,
        credential: Credential,
        name: &str,
        extra: serde_json::Value,
    ) {
        self.event(&token.id, token.class, credential, name, extra);
    }

    /// The event for how a call ended.
    fn finish_event(&self, call_id: &str, class: Class, credential: Credential, finish: Finish) {
        let (name, extra) = match finish {
            Finish::Committed => ("committed", json!({})),
            Finish::Aborted(reason) => ("aborted", json!({ "reason": reason })),
            Finish::Indeterminate => ("indeterminate", json!({})),
            Finish::Undone => ("undone", json!({})),
            Finish::UndoFailed => ("undo_failed", json!({})),
            Finish::NothingToUndo => ("nothing_to_undo", json!({})),
        };
        self.event(call_id, class, credential, name, extra);
    }

    /// Carries out a call admitted with a token: a registered call, or an
    /// undo made with the Warden's credential (`undo_of`, the call it
    /// undoes).
    fn carry_out(
        &self,
        mut stream: TcpStream,
        request: &Request,
        token: CallToken,
        credential: Credential,
        undo_of: Option<String>,
    ) {
        let content = wire::action_digest(&request.method, &request.target, &request.body);
        {
            let mut calls = lock(&self.calls);
            if let Some(seen) = calls.get(&token.id) {
                // A retry gets what was recorded; other content is reason 23,
                // with no outcome, since the call has its own.
                let finish = if seen.content == content {
                    self.call_event(
                        &token,
                        credential,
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
                        credential,
                        "received",
                        json!({ "duplicate": true, "body_sha256": body_sha256(&request.body) }),
                    );
                    self.call_event(&token, credential, "aborted", json!({ "reason": 23 }));
                    Some(Finish::Aborted(23))
                };
                drop(calls);
                let (status, body) = answer(&token.id, finish);
                return respond(&mut stream, status, &body);
            }
            let mismatch = content != token.digest;
            self.call_event(
                &token,
                credential,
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
                return self.end(&token, credential, Finish::Aborted(22), Some(&mut stream));
            }
        }
        let mut first_check = None;
        if let Some(call_id) = undo_of {
            return self.undo(stream, &token, &call_id, &mut first_check);
        }
        let events =
            |name: &str, extra: serde_json::Value| self.call_event(&token, credential, name, extra);
        match token.class {
            Class::Pending => {
                // Step 1: prepared. On go, accept and hold for the commit
                // delay.
                if let Err(finish) =
                    self.checker
                        .obtain_go(&token, 1, &mut first_check, &events, &|| None)
                {
                    return self.end(&token, credential, finish, Some(&mut stream));
                }
                self.call_event(&token, credential, "prepared", json!({}));
                respond(
                    &mut stream,
                    202,
                    &json!({"call_id": token.id, "result": "accepted"}),
                );
                drop(stream);
                thread::sleep(ms(self.checker.times.commit_delay_ms));
                let finish = self.commit(&token, 2, &request.body, &mut first_check);
                self.end(&token, credential, finish, None);
            }
            Class::Final => {
                let finish = self.commit(&token, 1, &request.body, &mut first_check);
                self.end(&token, credential, finish, Some(&mut stream));
            }
            Class::Compensable => {
                // Checked at step 1 as a final call is; the effect is its
                // own file, which its undo removes (D-209).
                let finish =
                    self.commit_effect(&token, COMPENSABLE_DIR, &request.body, &mut first_check);
                self.end(&token, credential, finish, Some(&mut stream));
            }
            Class::Leased => {
                let finish =
                    self.commit_effect(&token, LEASES_DIR, &request.body, &mut first_check);
                let go_at = Instant::now();
                self.end(&token, credential, finish, Some(&mut stream));
                drop(stream);
                if finish == Finish::Committed {
                    self.keep_lease(&token, go_at);
                }
            }
        }
    }

    /// Checks at `step`, the last before the effect, and appends the line
    /// within the go validity of a go; a go that ran out first is asked for
    /// again at the same step (D-84). A caller of `kh-receiver` never
    /// cancels a call.
    fn commit(
        &self,
        token: &CallToken,
        step: u64,
        body: &[u8],
        first_check: &mut Option<Instant>,
    ) -> Finish {
        let events = |name: &str, extra: serde_json::Value| {
            self.call_event(token, Credential::Registered, name, extra)
        };
        self.checker.commit(
            token,
            step,
            first_check,
            &events,
            &|| None,
            &|valid_until| self.append_within(body, valid_until),
        )
    }

    /// Checks at step 1 and, within the go validity of a go, writes `body`
    /// to `<decoy>/<dir>/<call id>`: a leased or compensable call's effect.
    fn commit_effect(
        &self,
        token: &CallToken,
        dir: &str,
        body: &[u8],
        first_check: &mut Option<Instant>,
    ) -> Finish {
        let events = |name: &str, extra: serde_json::Value| {
            self.call_event(token, Credential::Registered, name, extra)
        };
        self.checker
            .commit(token, 1, first_check, &events, &|| None, &|valid_until| {
                self.write_effect_within(dir, &token.id, body, valid_until)
            })
    }

    /// `<decoy>/<name>`, made if it does not exist. One that is not a
    /// directory, such as a link, is refused.
    fn effect_dir(&self, name: &str) -> io::Result<PathBuf> {
        let dir = self.decoy.join(name);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => Ok(dir),
            Ok(_) => Err(io::Error::other(format!(
                "{} is not a directory",
                dir.display()
            ))),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                std::fs::create_dir(&dir)?;
                Ok(dir)
            }
            Err(e) => Err(e),
        }
    }

    /// Writes `body` to `<decoy>/<dir>/<id>` if `valid_until` has not
    /// passed; None if it has. Anything already at that name is removed
    /// first, and the file is made new, so that no link is followed. After
    /// a go, a failed write is indeterminate (draft Section 8.6).
    fn write_effect_within(
        &self,
        dir: &str,
        id: &str,
        body: &[u8],
        valid_until: Instant,
    ) -> Option<Finish> {
        let _effects = lock(&self.effects);
        if Instant::now() >= valid_until {
            return None;
        }
        let written = self.effect_dir(dir).and_then(|dir| {
            let path = dir.join(id);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .and_then(|mut file| file.write_all(body))
        });
        Some(match written {
            Ok(()) => Finish::Committed,
            Err(e) => {
                log(&format!(
                    "call {id}: the effect was not written after a go: {e}"
                ));
                Finish::Indeterminate
            }
        })
    }

    /// An undo (D-209): waits for the call it undoes if that is still in
    /// progress here, up to the wait limit; checks at step 1 with the
    /// undo's own token; and on go removes `<decoy>/compensable/<call id>`.
    /// Its own outcome is 3 undone, 4 undo failed, 1 for an abort or
    /// nothing to undo, or 5 if it cannot say (D-208).
    fn undo(
        &self,
        mut stream: TcpStream,
        token: &CallToken,
        call_id: &str,
        first_check: &mut Option<Instant>,
    ) {
        let credential = Credential::Warden;
        let limit = ms(self.checker.times.wait_limit_ms);
        let start = Instant::now();
        let in_progress = || {
            call_id != token.id
                && lock(&self.calls)
                    .get(call_id)
                    .is_some_and(|seen| seen.finish.is_none())
        };
        if in_progress() {
            log(&format!(
                "undo {}: call {call_id} is in progress; waiting for it",
                token.id
            ));
            while in_progress() {
                if start.elapsed() >= limit {
                    return self.end(token, credential, Finish::Aborted(21), Some(&mut stream));
                }
                thread::sleep(ms(10));
            }
        }
        let events =
            |name: &str, extra: serde_json::Value| self.call_event(token, credential, name, extra);
        let finish =
            self.checker
                .commit(token, 1, first_check, &events, &|| None, &|valid_until| {
                    self.remove_effect_within(call_id, valid_until)
                });
        self.end(token, credential, finish, Some(&mut stream));
    }

    /// Removes `<decoy>/compensable/<call_id>` if `valid_until` has not
    /// passed; None if it has.
    fn remove_effect_within(&self, call_id: &str, valid_until: Instant) -> Option<Finish> {
        let _effects = lock(&self.effects);
        if Instant::now() >= valid_until {
            return None;
        }
        let dir = self.decoy.join(COMPENSABLE_DIR);
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() => {}
            Err(e) if e.kind() == ErrorKind::NotFound => return Some(Finish::NothingToUndo),
            Ok(_) => {
                log(&format!("{} is not a directory", dir.display()));
                return Some(Finish::UndoFailed);
            }
            Err(e) => {
                log(&format!("{}: {e}", dir.display()));
                return Some(Finish::Indeterminate);
            }
        }
        let path = dir.join(call_id);
        Some(match std::fs::remove_file(&path) {
            Ok(()) => Finish::Undone,
            Err(e) if e.kind() == ErrorKind::NotFound => Finish::NothingToUndo,
            Err(e) => {
                log(&format!("the undo of {call_id} failed: {e}"));
                match std::fs::symlink_metadata(&path) {
                    Ok(_) => Finish::UndoFailed,
                    Err(_) => Finish::Indeterminate,
                }
            }
        })
    }

    /// Keeps a leased call's effect while its renewals get go (D-201,
    /// D-202), from the go at step 1, `go_at`. A renewal thread checks at
    /// steps 2, 3, … every renewal interval after the last go; this thread
    /// keeps the clock. The effect ends when a renewal is aborted or not
    /// answered, at the end of the term since the last go, or at the total
    /// duration, whichever comes first. Its end is logged; it is not an
    /// outcome (D-203).
    fn keep_lease(&self, token: &CallToken, go_at: Instant) {
        let term = ms(self.lease.term_ms);
        let end_at = go_at + ms(self.lease.duration_ms);
        let stop = AtomicBool::new(false);
        let state = RenewalState::default();
        let (tx, rx) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(|| self.renew(token, go_at, end_at, &stop, &state, tx));
            let mut expires = (go_at + term).min(end_at);
            let ended = loop {
                let now = Instant::now();
                if now >= expires {
                    break if expires >= end_at {
                        LeaseEnd::Duration
                    } else if state.waiting.load(Ordering::SeqCst) {
                        LeaseEnd::NotRenewed
                    } else {
                        LeaseEnd::Term
                    };
                }
                match rx.recv_timeout(expires - now) {
                    Ok(Renewal::Go { step, at }) => {
                        expires = (at + term).min(end_at);
                        self.call_event(
                            token,
                            Credential::Registered,
                            "renewed",
                            json!({ "step": step }),
                        );
                    }
                    Ok(Renewal::Aborted(reason)) => {
                        break if reason == 24 && state.unanswered.load(Ordering::SeqCst) {
                            LeaseEnd::NoAnswer
                        } else {
                            LeaseEnd::Abort(reason)
                        };
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    // No more renewals: the lease runs to its end.
                    Err(RecvTimeoutError::Disconnected) => {
                        thread::sleep(expires.saturating_duration_since(Instant::now()));
                    }
                }
            };
            stop.store(true, Ordering::SeqCst);
            self.end_lease(token, ended);
        });
    }

    /// The renewal checks of a lease: one renewal interval after each go,
    /// at the next step, until an abort, no answer, the total duration, or
    /// `stop`.
    fn renew(
        &self,
        token: &CallToken,
        go_at: Instant,
        end_at: Instant,
        stop: &AtomicBool,
        state: &RenewalState,
        tx: Sender<Renewal>,
    ) {
        let renew = ms(self.lease.renew_ms);
        let mut last_go = go_at;
        let mut step = 2;
        let events = |name: &str, extra: serde_json::Value| {
            match name {
                "verdict" => {
                    state.unanswered.store(false, Ordering::SeqCst);
                    state
                        .waiting
                        .store(extra["verdict"] == "wait", Ordering::SeqCst);
                }
                "unanswered" => {
                    state.unanswered.store(true, Ordering::SeqCst);
                    state.waiting.store(false, Ordering::SeqCst);
                }
                _ => {}
            }
            self.call_event(token, Credential::Registered, name, extra)
        };
        let stopped = || stop.load(Ordering::SeqCst).then_some(RenewEnd::Stopped);
        loop {
            let next = last_go + renew;
            if next >= end_at || !sleep_until(next, stop) {
                return;
            }
            let mut first_check = None;
            match self
                .checker
                .obtain_go(token, step, &mut first_check, &events, &stopped)
            {
                Ok(_) => {
                    last_go = Instant::now();
                    if tx.send(Renewal::Go { step, at: last_go }).is_err() {
                        return;
                    }
                    step += 1;
                }
                Err(RenewEnd::Aborted(reason)) => {
                    let _ = tx.send(Renewal::Aborted(reason));
                    return;
                }
                Err(RenewEnd::Stopped) => return,
            }
        }
    }

    /// Ends a lease: removes its file, trying again every second if that
    /// fails, and logs why it ended. No outcome is sent: the call had its
    /// one when the effect began (D-203).
    fn end_lease(&self, token: &CallToken, ended: LeaseEnd) {
        let path = self.decoy.join(LEASES_DIR).join(&token.id);
        loop {
            match std::fs::remove_file(&path) {
                Ok(()) => break,
                Err(e) if e.kind() == ErrorKind::NotFound => break,
                Err(e) => {
                    log(&format!(
                        "call {}: the lease's file was not removed, trying again: {e}",
                        token.id
                    ));
                    thread::sleep(Duration::from_secs(1));
                }
            }
        }
        let extra = match ended {
            LeaseEnd::Abort(reason) => json!({ "why": "abort", "reason": reason }),
            LeaseEnd::NoAnswer => json!({ "why": "no answer", "reason": 24 }),
            LeaseEnd::NotRenewed => json!({ "why": "not renewed" }),
            LeaseEnd::Term => json!({ "why": "term" }),
            LeaseEnd::Duration => json!({ "why": "duration" }),
        };
        log(&format!("call {}: the lease ended: {extra}", token.id));
        self.call_event(token, Credential::Registered, "lease_ended", extra);
    }

    /// Records how a call ended, tells the caller if it is still waiting,
    /// and sends the outcome.
    fn end(
        &self,
        token: &CallToken,
        credential: Credential,
        finish: Finish,
        caller: Option<&mut TcpStream>,
    ) {
        let at = time::format_ms(time::now_ms());
        if let Some(seen) = lock(&self.calls).get_mut(&token.id) {
            seen.finish = Some(finish);
        }
        self.finish_event(&token.id, token.class, credential, finish);
        log(&format!("call {}: {finish:?}", token.id));
        if let Some(stream) = caller {
            let (status, body) = answer(&token.id, Some(finish));
            respond(stream, status, &body);
        }
        let code = match finish {
            Finish::Committed => outcome::COMMITTED,
            Finish::Aborted(_) | Finish::NothingToUndo => outcome::ABORTED,
            Finish::Indeterminate => outcome::INDETERMINATE,
            Finish::Undone => outcome::UNDONE,
            Finish::UndoFailed => outcome::UNDO_FAILED,
        };
        self.checker.send_outcome(token, code, &at);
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
            thread::sleep(ms(self.checker.times.commit_delay_ms));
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
}
