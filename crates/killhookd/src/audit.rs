//! Append-only audit log: one JSON object per line.

use crate::paths::Paths;
use serde_json::Value;
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;

/// Appends one record. The whole line is written with a single call so that
/// concurrent writers do not interleave.
pub fn append(paths: &Paths, record: &Value) -> io::Result<()> {
    let mut line = serde_json::to_string(record)?;
    line.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(paths.audit())?;
    file.write_all(line.as_bytes())
}

/// Reads every record. Lines that are not valid JSON are skipped.
pub fn read_all(paths: &Paths) -> io::Result<Vec<Value>> {
    let file = match std::fs::File::open(paths.audit()) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut records = Vec::new();
    for line in BufReader::new(file).lines() {
        if let Ok(value) = serde_json::from_str::<Value>(&line?) {
            records.push(value);
        }
    }
    Ok(records)
}
