//! Operator-side access to running supervisors.

use crate::paths::Paths;
use crate::procs;
use serde_json::Value;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A run as recorded on disk by its supervisor.
#[derive(Debug, Clone)]
pub struct Run {
    pub name: String,
    pub run_id: String,
    pub state: String,
    pub started_at: String,
    pub socket: PathBuf,
    pub record: Value,
}

/// Lists runs whose supervisor is still alive. Records left behind by a
/// supervisor that died are removed.
pub fn list_runs(paths: &Paths) -> io::Result<Vec<Run>> {
    let mut runs = Vec::new();
    let entries = match fs::read_dir(paths.runs()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(runs),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(record) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            continue;
        };
        let text = |key: &str| {
            record
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let supervisor = record
            .get("supervisor_pid")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        if supervisor <= 0 || !procs::exists(supervisor) {
            let _ = fs::remove_file(&path);
            continue;
        }
        runs.push(Run {
            name: text("name"),
            run_id: text("run_id"),
            state: text("state"),
            started_at: text("started_at"),
            socket: PathBuf::from(text("socket")),
            record,
        });
    }
    runs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(runs)
}

/// Sends one request to a supervisor and returns its reply.
pub fn request(run: &Run, request: &Value, timeout: Duration) -> io::Result<Value> {
    request_at(&run.socket, request, timeout)
}

/// Sends one request to the supervisor listening at `socket`, and returns
/// its reply. A received line before it (D-97) is skipped.
pub fn request_at(socket: &Path, request: &Value, timeout: Duration) -> io::Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    writeln!(stream, "{request}")?;
    let mut reader = BufReader::new(stream);
    loop {
        let reply = read_reply(&mut reader)?;
        if !is_received(&reply) {
            return Ok(reply);
        }
    }
}

fn read_reply(reader: &mut BufReader<UnixStream>) -> io::Result<Value> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "the supervisor closed the connection",
        ));
    }
    serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn is_received(reply: &Value) -> bool {
    reply.get("received") == Some(&Value::Bool(true))
}

/// What became of an order or reset sent to a supervisor (D-97).
#[derive(Debug)]
pub enum Delivery {
    /// The supervisor answered.
    Answered(Value),
    /// No received line in time: the supervisor did not read the record.
    NotReceived(String),
    /// Received, but no answer in time.
    NoAnswer(String),
}

/// Sends an order or reset. Waits `received` for the supervisor to say it
/// has read it, then `answer` for its reply. Closes the connection on
/// return, so a supervisor that reads the record later sees that its sender
/// has gone (D-94).
pub fn deliver(run: &Run, request: &Value, received: Duration, answer: Duration) -> Delivery {
    let attempt = || -> Result<Value, (bool, String)> {
        let mut stream = UnixStream::connect(&run.socket).map_err(|e| (false, e.to_string()))?;
        stream
            .set_read_timeout(Some(received))
            .and_then(|()| writeln!(stream, "{request}"))
            .map_err(|e| (false, e.to_string()))?;
        let writer = stream.try_clone().map_err(|e| (false, e.to_string()))?;
        let mut reader = BufReader::new(stream);
        let first = read_reply(&mut reader).map_err(|e| (false, e.to_string()))?;
        if !is_received(&first) {
            return Ok(first);
        }
        // macOS refuses a new timeout with EINVAL once the supervisor has
        // replied and closed the connection; its reply is still there to
        // read, so the error is not an answer.
        let _ = writer.set_read_timeout(Some(answer));
        read_reply(&mut reader).map_err(|e| (true, e.to_string()))
    };
    match attempt() {
        // A supervisor whose slots for callers outside its run are all
        // taken has not read the record (D-280).
        Ok(reply) if reply["busy"] == Value::Bool(true) => Delivery::NotReceived(
            reply["error"]
                .as_str()
                .unwrap_or("the supervisor is busy")
                .to_string(),
        ),
        Ok(reply) => Delivery::Answered(reply),
        Err((false, why)) => Delivery::NotReceived(why),
        Err((true, why)) => Delivery::NoAnswer(why),
    }
}
