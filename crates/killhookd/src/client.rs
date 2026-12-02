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

/// Sends one request to the supervisor listening at `socket`.
pub fn request_at(socket: &Path, request: &Value, timeout: Duration) -> io::Result<Value> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    writeln!(stream, "{request}")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    serde_json::from_str(&line).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
