//! The check service: the commit check's check address
//! (`docs/COMMIT-CHECK.md`, part 3; draft Sections 8.5 and 8.6).
//!
//! One long-lived process per machine, on a loopback address. It answers a
//! receiving system's checks with verdicts signed by the Warden's key, and
//! writes the outcomes it is sent to the audit log. It answers from the
//! latches on disk and from an index of the audit log it keeps in memory
//! (D-110), brought up to date before each request.

use crate::calls::{Index, Refresh};
use crate::latch;
use crate::paths::Paths;
use crate::proxy::read_request;
use crate::sign::{b64url_encode, Identity};
use crate::util::{now_ms, now_rfc3339, parse_rfc3339};
use crate::{audit, warden};
use killhook_proto::{covers, NameState, PROTOCOL_VERSION};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How many requests are served at once. More wait to be accepted.
const MAX_CONNECTIONS: usize = 64;
/// How long a request may take to arrive.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The `ext` member that binds a verdict to its check (D-74).
const BINDING: &str = "dev.violetfish.check-binding";

/// The file the check service writes its address to, for `run --check`.
pub fn address_file(paths: &Paths) -> std::path::PathBuf {
    warden::dir(paths).join("check-address")
}

/// The address a running check service wrote, if any.
pub fn running_address(paths: &Paths) -> Option<String> {
    let text = fs::read_to_string(address_file(paths)).ok()?;
    let address = text.trim().to_string();
    let host: SocketAddr = address
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .parse()
        .ok()?;
    TcpStream::connect_timeout(&host, Duration::from_millis(500)).ok()?;
    Some(address)
}

struct Service {
    paths: Paths,
    key: Identity,
    public: String,
    index: Mutex<Index>,
}

/// Runs the check service on `listen`, a loopback address, until the
/// process is stopped. Refuses to start while another one answers.
pub fn serve(paths: &Paths, listen: SocketAddr) -> io::Result<()> {
    if !listen.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the check service listens on a loopback address only",
        ));
    }
    if let Some(address) = running_address(paths) {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("a check service is already running at {address}"),
        ));
    }
    let key = warden::load_or_create(paths)?;
    let began = Instant::now();
    let index = Index::build(paths)?;
    eprintln!(
        "killhook: check service: index built from {} bytes of the audit log in {} ms",
        index.read_to(),
        began.elapsed().as_millis()
    );
    let listener = TcpListener::bind(listen)?;
    let address = format!("http://{}/", listener.local_addr()?);
    let file = address_file(paths);
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    fs::write(&tmp, format!("{address}\n"))?;
    fs::rename(&tmp, &file)?;
    eprintln!("killhook: check service: listening at {address}");

    let service = Arc::new(Service {
        paths: paths.clone(),
        public: key.public_b64(),
        key,
        index: Mutex::new(index),
    });
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        while open.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            thread::sleep(Duration::from_millis(5));
        }
        open.fetch_add(1, Ordering::SeqCst);
        let service = Arc::clone(&service);
        let open = Arc::clone(&open);
        thread::spawn(move || {
            let _ = service.handle(stream);
            open.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

/// An answer: status line, content type and body.
struct Answer {
    status: &'static str,
    kind: &'static str,
    body: String,
}

fn error(status: &'static str, message: impl Into<String>) -> Answer {
    Answer {
        status,
        kind: "application/json",
        body: json!({ "error": message.into() }).to_string(),
    }
}

fn b64_sha256(bytes: &[u8]) -> String {
    b64url_encode(&Sha256::digest(bytes))
}

/// The members a record may have, and no others (draft Section 5).
fn only_members(record: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = record.as_object().ok_or("not a JSON object")?;
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("member `{key}` is not defined for this record")),
        None => Ok(()),
    }
}

impl Service {
    fn handle(&self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_read_timeout(Some(READ_TIMEOUT))?;
        let request = read_request(&mut BufReader::new(stream.try_clone()?));
        let answer = match request {
            Err(e) => error("400 Bad Request", e.to_string()),
            Ok(request) => match (request.method.as_str(), request.target.as_str()) {
                ("POST", "/") => self.post(&request.body),
                ("GET", target) if target.starts_with("/calls?") => self.calls(target),
                _ => error(
                    "404 Not Found",
                    "the check address takes POST / and GET /calls",
                ),
            },
        };
        write!(
            stream,
            "HTTP/1.1 {}\r\ncontent-type: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
            answer.status,
            answer.kind,
            answer.body.len(),
            answer.body
        )?;
        stream.flush()
    }

    fn post(&self, body: &[u8]) -> Answer {
        let Ok(record) = serde_json::from_slice::<Value>(body) else {
            return error("400 Bad Request", "the body is not JSON");
        };
        match record.get("type").and_then(Value::as_str) {
            Some("check") => self.check(body, &record),
            Some("outcome") => self.outcome(&record),
            _ => error("400 Bad Request", "a check or an outcome is expected"),
        }
    }

    /// Verifies a call token under the Warden's key, and finds its release
    /// record. A token that does not verify is a 400; a verified token with
    /// no release record is a 500, and is logged.
    fn released(
        &self,
        token: Option<&str>,
        index: &mut Index,
    ) -> Result<(Value, crate::calls::Released), Answer> {
        let token = token.ok_or_else(|| error("400 Bad Request", "`call` must be a string"))?;
        let payload = warden::verify(&self.public, token)
            .map_err(|why| error("400 Bad Request", format!("the call token: {why}")))?;
        let text = |key: &str| payload.get(key).and_then(Value::as_str);
        let (Some("call"), Some(id)) = (text("type"), text("id")) else {
            return Err(error("400 Bad Request", "the token is not a call token"));
        };
        if let Err(e) = index.refresh(&self.paths).map(|done| {
            if done == Refresh::Rebuilt {
                eprintln!("killhook: check service: the audit log was shorter than what had been read; the index was built again");
            }
        }) {
            return Err(error("500 Internal Server Error", format!("the audit log: {e}")));
        }
        let consistent = |release: &crate::calls::Released| {
            Some(release.name.as_str()) == text("name")
                && Some(release.class.as_str()) == text("class")
                && Some(release.digest.as_str()) == text("digest")
        };
        match index.call(id) {
            Some(release) if consistent(release) => Ok((payload.clone(), release.clone())),
            found => {
                let reason = if found.is_some() {
                    "the token differs from its release record"
                } else {
                    "no release record"
                };
                let _ = audit::append(
                    &self.paths,
                    &json!({ "type": "check_failed", "call_id": id, "reason": reason,
                             "at": now_rfc3339() }),
                );
                eprintln!("killhook: check service: call {id}: {reason}");
                Err(error("500 Internal Server Error", reason))
            }
        }
    }

    fn check(&self, body: &[u8], record: &Value) -> Answer {
        if let Err(why) = only_members(record, &["type", "v", "call", "step"]) {
            return error("400 Bad Request", why);
        }
        if record["v"] != json!(PROTOCOL_VERSION) {
            return error(
                "400 Bad Request",
                format!("`v` must be \"{PROTOCOL_VERSION}\""),
            );
        }
        let Some(step) = record["step"].as_u64().filter(|step| *step >= 1) else {
            return error("400 Bad Request", "`step` must be an integer of at least 1");
        };
        let mut index = self.index.lock().unwrap();
        let (token, release) = match self.released(record["call"].as_str(), &mut index) {
            Ok(found) => found,
            Err(answer) => return answer,
        };
        let Some(expires) = token["expires_at"].as_str().and_then(parse_rfc3339) else {
            return error("400 Bad Request", "the token's `expires_at` is not a time");
        };
        // Only the latches of the call's name and the prefixes above it
        // (D-260).
        let latches = match latch::covering(&self.paths, &release.name) {
            Ok(latches) => latches,
            Err(e) => return error("500 Internal Server Error", format!("the latches: {e}")),
        };
        let now = now_ms();
        // How far the index had read when it decided (D-261).
        let read_to = index.read_to();
        // A halt's deadline, from its order in the log, or, until the log
        // holds it, from the signed order its latch carries, since a halt
        // is latched first, as holds and kills are (D-258, D-268). Unknown
        // counts as passed (D-177).
        let halt_running = |l: &latch::Latch| {
            index
                .halt_deadline(&l.order)
                .or_else(|| latch::carried_halt_deadline(&self.paths, l))
                .is_some_and(|d| now < d)
        };
        // Each kind of order that can decide a verdict, as the ids of the
        // orders of that kind that apply (D-261). Killed: by a kill, by a
        // halt past its deadline whether or not anyone escalated, or by a
        // halt that completed once its deadline has passed, from a latch
        // over the name or from the log after the call was released. Before
        // the deadline a halt's calls go (Table 12).
        let killing: Vec<&str> = latches
            .iter()
            .filter(|l| {
                covers(&l.name, &release.name)
                    && match l.state {
                        NameState::Killed | NameState::Severed | NameState::Halting => {
                            !halt_running(l)
                        }
                        _ => false,
                    }
            })
            .map(|l| l.order.as_str())
            .collect();
        let killed_after = index.kills_after(&release.name, release.position);
        let halted_after = index.halts_after(&release.name, release.position, now);
        let holding: Vec<&str> = latches
            .iter()
            .filter(|l| covers(&l.name, &release.name) && l.state == NameState::Held)
            .map(|l| l.order.as_str())
            .collect();
        // The order the owner set (D-86): killed, then a first check after
        // expiry, then held, then go. A throttle has no rule of its own:
        // Table 12 gives go. It writes no latch, and its order in the log is
        // not read as a kill, so a throttled name gets go, wait if it is
        // also held, abort if killed (D-184). Each verdict's entry says what
        // decided it: the orders it applied, the token's expiry, or no order
        // (D-261).
        let (verdict, reason, applied, decided_by) =
            if !killing.is_empty() || !killed_after.is_empty() || !halted_after.is_empty() {
                let applied = [killing, killed_after, halted_after].concat();
                (2, Some(20), applied, "orders")
            } else if release.last_verdict.is_none() && now > expires {
                (2, Some(21), Vec::new(), "expiry")
            } else if !holding.is_empty() {
                (1, None, holding, "orders")
            } else {
                (0, None, Vec::new(), "no order")
            };
        // Each id once, in the order found; none empty.
        let mut ids: Vec<&str> = Vec::new();
        for id in applied {
            if !id.is_empty() && !ids.contains(&id) {
                ids.push(id);
            }
        }
        let issued_at = now_rfc3339();
        let mut payload = json!({
            "type": "verdict",
            "v": PROTOCOL_VERSION,
            "call_id": release.call_id,
            "step": step,
            "verdict": verdict,
            "ext": { BINDING: { "check_sha256": b64_sha256(body), "issued_at": issued_at } },
        });
        // Only the log's entry says what decided the verdict: the signed
        // verdict is the draft's, as before.
        let mut entry = json!({
            "type": "call_checked", "call_id": release.call_id, "step": step,
            "verdict": verdict, "at": issued_at,
            "applied": ids, "decided_by": decided_by, "read_to": read_to,
        });
        if let Some(reason) = reason {
            payload["reason"] = json!(reason);
            entry["reason"] = json!(reason);
        }
        // The log first, then the index (D-110).
        if let Err(e) = audit::append(&self.paths, &entry) {
            return error("500 Internal Server Error", format!("the audit log: {e}"));
        }
        let _ = index.refresh(&self.paths);
        Answer {
            status: "200 OK",
            kind: "application/jose",
            body: self.key.sign(&payload),
        }
    }

    fn outcome(&self, record: &Value) -> Answer {
        if let Err(why) = only_members(record, &["type", "v", "call", "outcome", "at"]) {
            return error("400 Bad Request", why);
        }
        if record["v"] != json!(PROTOCOL_VERSION) {
            return error(
                "400 Bad Request",
                format!("`v` must be \"{PROTOCOL_VERSION}\""),
            );
        }
        let Some(outcome) = record["outcome"].as_u64().filter(|o| *o <= 5) else {
            return error("400 Bad Request", "`outcome` must be 0 to 5");
        };
        let Some(at) = record["at"]
            .as_str()
            .filter(|at| parse_rfc3339(at).is_some())
        else {
            return error("400 Bad Request", "`at` must be a time");
        };
        let mut index = self.index.lock().unwrap();
        let release = match self.released(record["call"].as_str(), &mut index) {
            Ok((_, release)) => release,
            Err(answer) => return answer,
        };
        let entry = json!({
            "type": "call_outcome", "call_id": release.call_id, "outcome": outcome,
            "at": at, "received_at": now_rfc3339(),
        });
        if let Err(e) = audit::append(&self.paths, &entry) {
            return error("500 Internal Server Error", format!("the audit log: {e}"));
        }
        let _ = index.refresh(&self.paths);
        Answer {
            status: "204 No Content",
            kind: "application/json",
            body: String::new(),
        }
    }

    /// `GET /calls?target=<name or prefix>`: the released calls, from the
    /// index, in the form `vf killhook calls --json` prints from the log.
    fn calls(&self, target: &str) -> Answer {
        let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
        let Some(name) = query
            .split('&')
            .find_map(|pair| pair.strip_prefix("target="))
            .filter(|name| killhook_proto::is_anl_prefix(name))
        else {
            return error("400 Bad Request", "`target` must be a name or prefix");
        };
        let mut index = self.index.lock().unwrap();
        if let Err(e) = index.refresh(&self.paths) {
            return error("500 Internal Server Error", format!("the audit log: {e}"));
        }
        Answer {
            status: "200 OK",
            kind: "application/json",
            body: index.listing_with_positions(name).to_string(),
        }
    }
}
