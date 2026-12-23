//! Append-only audit log: one JSON object per line.
//!
//! An entry's sequence number is the byte position at which its line
//! starts (D-261): each is written with one append, so the positions give
//! the one order every reader sees. Nothing is written for it.

use crate::clock;
use crate::paths::Paths;
use serde_json::{json, Map, Value};
use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;

/// The record types the draft defines: the `type` constants of the
/// schema's records. They are logged with only the members the draft
/// defines, an order or a reset as it was signed (D-90), so nothing is
/// added to them. VioletFish logs orders, resets and reports; the others
/// are here so that none is ever changed if it is logged.
pub const DRAFT_RECORDS: [&str; 10] = [
    "call",
    "check",
    "grant",
    "grant_request",
    "name",
    "order",
    "outcome",
    "report",
    "reset",
    "verdict",
];

/// Appends one record. The whole of what is written goes in a single call
/// so that concurrent writers do not interleave.
///
/// An entry of VioletFish's own gains `mono_ns`, the machine's monotonic
/// clock, and `boot`, unless it has them (D-261). A record of the draft is
/// written as given, and right after it, in the same write, a `logged`
/// entry that names it and carries its time.
pub fn append(paths: &Paths, record: &Value) -> io::Result<()> {
    let mut text = match record {
        Value::Object(members) => {
            let kind = members.get("type").and_then(Value::as_str);
            match kind.filter(|kind| DRAFT_RECORDS.contains(kind)) {
                Some(kind) => {
                    let mut logged = json!({
                        "type": "logged",
                        "record": members.get("id").cloned().unwrap_or(Value::Null),
                        "record_type": kind,
                    });
                    if let Value::Object(logged) = &mut logged {
                        stamp(logged);
                    }
                    format!(
                        "{}\n{}",
                        serde_json::to_string(record)?,
                        serde_json::to_string(&logged)?
                    )
                }
                None => {
                    let mut own = members.clone();
                    stamp(&mut own);
                    serde_json::to_string(&own)?
                }
            }
        }
        _ => serde_json::to_string(record)?,
    };
    text.push('\n');
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(paths.audit())?;
    file.write_all(text.as_bytes())
}

/// Adds the time and the boot to an entry, where the caller did not set
/// them. Without a clock reading, no `mono_ns`; without a boot, no `boot`.
fn stamp(entry: &mut Map<String, Value>) {
    if !entry.contains_key("mono_ns") {
        if let Some(ns) = clock::monotonic_ns() {
            entry.insert("mono_ns".to_string(), json!(ns));
        }
    }
    if !entry.contains_key("boot") {
        if let Some(boot) = clock::boot() {
            entry.insert("boot".to_string(), json!(boot));
        }
    }
}

/// Every entry with the position at which its line starts (D-261), up to
/// the last complete line. A line that is not JSON is left out; its bytes
/// still count.
pub fn read_positioned(paths: &Paths) -> io::Result<Vec<(u64, Value)>> {
    let mut bytes = Vec::new();
    match std::fs::File::open(paths.audit()) {
        Ok(mut file) => file.read_to_end(&mut bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let complete = bytes
        .iter()
        .rposition(|b| *b == b'\n')
        .map_or(0, |at| at + 1);
    let mut entries = Vec::new();
    let mut start = 0u64;
    for line in bytes[..complete].split_inclusive(|b| *b == b'\n') {
        if let Ok(entry) = serde_json::from_slice::<Value>(line) {
            entries.push((start, entry));
        }
        start += line.len() as u64;
    }
    Ok(entries)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-audit-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn lines(paths: &Paths) -> Vec<String> {
        fs::read_to_string(paths.audit())
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// CLOCK_MONOTONIC, read by the test itself: the clock `kh-receiver`
    /// stamps its events with (D-159).
    fn monotonic_ns() -> i64 {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: clock_gettime writes the timespec given.
        let read = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        assert_eq!(read, 0);
        #[allow(clippy::useless_conversion)]
        let ns = i64::from(now.tv_sec) * 1_000_000_000 + i64::from(now.tv_nsec);
        ns
    }

    /// The boot an entry must name: Linux's boot id. Elsewhere only that
    /// it is a non-empty string if present.
    fn check_boot(entry: &Value) {
        #[cfg(target_os = "linux")]
        {
            let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
            assert_eq!(entry["boot"], boot.trim(), "{entry}");
        }
        #[cfg(not(target_os = "linux"))]
        if let Some(boot) = entry.get("boot") {
            assert!(boot.as_str().is_some_and(|b| !b.is_empty()), "{entry}");
        }
    }

    /// AS1 (D-261): every entry of VioletFish's own gains `mono_ns`, by the
    /// clock of `kh-receiver`'s events, read as it is written, and `boot`;
    /// nothing else of it changes.
    #[test]
    fn violetfishs_own_entries_gain_the_monotonic_time_and_the_boot() {
        let paths = temp_paths("own");
        let kinds = [
            "call_released",
            "call_checked",
            "call_outcome",
            "run_started",
            "jws",
            "halt_escalated",
            "refused",
        ];
        let mut times = vec![monotonic_ns()];
        for kind in kinds {
            append(&paths, &json!({ "type": kind, "call_id": "c-1", "n": 1 })).unwrap();
            times.push(monotonic_ns());
        }
        let written = lines(&paths);
        assert_eq!(written.len(), kinds.len(), "{written:?}");
        for (i, (line, kind)) in written.iter().zip(kinds).enumerate() {
            let mut entry: Value = serde_json::from_str(line).unwrap();
            let stamp = entry["mono_ns"]
                .as_i64()
                .unwrap_or_else(|| panic!("no mono_ns: {line}"));
            assert!(
                times[i] <= stamp && stamp <= times[i + 1],
                "{line}: not between {} and {}",
                times[i],
                times[i + 1]
            );
            check_boot(&entry);
            let object = entry.as_object_mut().unwrap();
            object.remove("mono_ns");
            object.remove("boot");
            assert_eq!(entry, json!({ "type": kind, "call_id": "c-1", "n": 1 }));
        }
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// AS1 (D-261): a member a caller set is never overwritten.
    #[test]
    fn a_time_or_boot_the_caller_set_is_kept() {
        let paths = temp_paths("kept");
        let entry = json!({ "type": "call_checked", "mono_ns": 7, "boot": "given" });
        append(&paths, &entry).unwrap();
        let written: Vec<Value> = lines(&paths)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(written, [entry]);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// AS2 (D-90, D-261): a draft record is written byte for byte as given,
    /// and right after it a `logged` entry names it and gives its time.
    #[test]
    fn a_draft_record_is_written_as_given_and_a_logged_entry_follows_it() {
        let paths = temp_paths("draft");
        let records: Vec<Value> = ["order", "reset", "report"]
            .iter()
            .map(|kind| {
                json!({ "type": kind, "v": "0.1", "id": format!("{kind}-1"),
                        "target": "anl://a/b", "reason": "test" })
            })
            .collect();
        let mut times = vec![monotonic_ns()];
        for record in &records {
            append(&paths, record).unwrap();
            times.push(monotonic_ns());
        }
        let written = lines(&paths);
        assert_eq!(written.len(), 2 * records.len(), "{written:?}");
        for (i, record) in records.iter().enumerate() {
            assert_eq!(written[2 * i], serde_json::to_string(record).unwrap());
            let logged: Value = serde_json::from_str(&written[2 * i + 1]).unwrap();
            let mut keys: Vec<&str> = logged
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort();
            let mut expected = vec!["mono_ns", "record", "record_type", "type"];
            if logged.get("boot").is_some() {
                expected.insert(0, "boot");
            }
            assert_eq!(keys, expected, "{logged}");
            assert_eq!(logged["type"], "logged");
            assert_eq!(logged["record"], record["id"]);
            assert_eq!(logged["record_type"], record["type"]);
            let stamp = logged["mono_ns"].as_i64().unwrap();
            assert!(times[i] <= stamp && stamp <= times[i + 1], "{logged}");
            check_boot(&logged);
        }
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// AS2: with writers at once, each record's `logged` entry is the line
    /// right after it: the two go in one write.
    #[test]
    fn with_writers_at_once_each_records_logged_entry_is_the_next_line() {
        let paths = temp_paths("together");
        let threads: Vec<_> = (0..8)
            .map(|t| {
                let paths = paths.clone();
                std::thread::spawn(move || {
                    for i in 0..50 {
                        append(
                            &paths,
                            &json!({ "type": "order", "v": "0.1", "id": format!("o-{t}-{i}"),
                                     "target": "anl://a/b", "level": "hold" }),
                        )
                        .unwrap();
                        append(&paths, &json!({ "type": "call_checked", "call_id": "c" })).unwrap();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        let written: Vec<Value> = lines(&paths)
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let orders = written.iter().filter(|e| e["type"] == "order").count();
        assert_eq!(orders, 400);
        for (i, entry) in written.iter().enumerate() {
            if entry["type"] == "order" {
                let next = written.get(i + 1).cloned().unwrap_or(Value::Null);
                assert_eq!(next["type"], "logged", "after {entry}: {next}");
                assert_eq!(next["record"], entry["id"], "after {entry}: {next}");
            }
        }
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// An entry that is not an object is written as given, alone.
    #[test]
    fn an_entry_that_is_not_an_object_is_written_as_given() {
        let paths = temp_paths("text");
        append(&paths, &json!("not an object")).unwrap();
        assert_eq!(lines(&paths), ["\"not an object\""]);
        fs::remove_dir_all(&paths.state).unwrap();
    }
}
