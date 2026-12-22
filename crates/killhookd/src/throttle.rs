//! Records of throttle orders, kept until each order's `expires_at` (item
//! X2, `docs/THROTTLE.md` part 4, D-188).
//!
//! A throttle is not latched (draft Section 4.1), so it is never kept in
//! `latches/`: a latch would read as held to the gate and the check service,
//! and would stop runs from starting. But an order on a name applies to
//! every name beneath it (Section 4), and may be applied until its
//! `expires_at` (Table 3). So `vf killhook throttle` keeps one record per
//! order here, and a run that starts beneath its target before then is
//! applied the order at its start. The record carries the signed order, which
//! the run's supervisor verifies as it verifies any order it receives.

use crate::paths::Paths;
use killhook_proto::covers;
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// One throttle order, as `vf` recorded it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub target: String,
    pub order: String,
    pub reason: String,
    pub issued_at: String,
    pub expires_at: String,
    pub expires_ms: u64,
    /// The order as signed, a compact JWS.
    pub jws: String,
}

impl Record {
    pub fn to_json(&self) -> Value {
        json!({
            "target": self.target,
            "order": self.order,
            "reason": self.reason,
            "issued_at": self.issued_at,
            "expires_at": self.expires_at,
        })
    }
}

/// A record's file: one per order. Record ids are letters, digits and
/// hyphens, so the id is safe as a file name; any other is refused.
fn file_for(paths: &Paths, order: &str) -> io::Result<PathBuf> {
    let safe = !order.is_empty()
        && order
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !safe {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a throttle order's id is not a usable file name",
        ));
    }
    Ok(paths.throttles().join(format!("{order}.json")))
}

/// Writes the record of a throttle order. Written to a temporary file and
/// renamed, so a reader never sees a partial record.
pub fn set(paths: &Paths, record: &Record) -> io::Result<()> {
    let dir = paths.throttles();
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    let target = file_for(paths, &record.order)?;
    let tmp = target.with_extension(format!("{}.tmp", std::process::id()));
    let mut value = record.to_json();
    value["expires_ms"] = json!(record.expires_ms);
    value["jws"] = json!(record.jws);
    if let Err(e) = fs::write(&tmp, serde_json::to_vec(&value)?) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, target).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn from_json(value: &Value) -> Option<Record> {
    let text = |key: &str| Some(value.get(key)?.as_str()?.to_string());
    Some(Record {
        target: text("target")?,
        order: text("order")?,
        reason: text("reason")?,
        issued_at: text("issued_at")?,
        expires_at: text("expires_at")?,
        expires_ms: value.get("expires_ms")?.as_u64()?,
        jws: text("jws")?,
    })
}

/// The records whose order may still be applied at `now`. A record past its
/// `expires_at` is ignored and removed (D-188); one that cannot be read is
/// ignored: it can throttle nothing, since its order cannot be verified.
pub fn list(paths: &Paths, now: u64) -> io::Result<Vec<Record>> {
    let mut records = Vec::new();
    let entries = match fs::read_dir(paths.throttles()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(records),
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
            .and_then(|value| from_json(&value))
        else {
            continue;
        };
        if record.expires_ms <= now {
            let _ = fs::remove_file(&path);
            continue;
        }
        records.push(record);
    }
    records.sort_by(|a, b| (&a.target, &a.order).cmp(&(&b.target, &b.order)));
    Ok(records)
}

/// The records at `now` whose target is `name` or above it: the throttle
/// orders a run named `name` that starts now is applied (D-188).
pub fn covering(paths: &Paths, name: &str, now: u64) -> io::Result<Vec<Record>> {
    Ok(list(paths, now)?
        .into_iter()
        .filter(|record| covers(&record.target, name))
        .collect())
}

/// The records a reset of `target` removes: those at or beneath it.
pub fn covered(paths: &Paths, target: &str, now: u64) -> io::Result<Vec<Record>> {
    Ok(list(paths, now)?
        .into_iter()
        .filter(|record| covers(target, &record.target))
        .collect())
}

/// Removes the record of `order`, if it is still there.
pub fn remove(paths: &Paths, order: &str) -> io::Result<()> {
    match fs::remove_file(file_for(paths, order)?) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-throttle-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn record(target: &str, order: &str, expires_ms: u64) -> Record {
        Record {
            target: target.to_string(),
            order: order.to_string(),
            reason: "test".to_string(),
            issued_at: "2026-12-21T00:00:00Z".to_string(),
            expires_at: "2026-12-21T00:05:00Z".to_string(),
            expires_ms,
            jws: "a.b.c".to_string(),
        }
    }

    #[test]
    fn records_cover_names_beneath_them_until_they_expire() {
        let paths = temp_paths("cover");
        set(&paths, &record("anl://alex/coder", "o-1", 1_000)).unwrap();
        set(&paths, &record("anl://alex/other", "o-2", 2_000)).unwrap();
        let names = |found: Vec<Record>| found.into_iter().map(|r| r.order).collect::<Vec<_>>();
        assert_eq!(
            names(covering(&paths, "anl://alex/coder/r-1", 500).unwrap()),
            ["o-1"]
        );
        assert!(covering(&paths, "anl://alex/coderx/r-1", 500)
            .unwrap()
            .is_empty());
        assert_eq!(
            names(covered(&paths, "anl://alex", 500).unwrap()),
            ["o-1", "o-2"]
        );
        // Past its expires_at, a record is ignored and removed.
        assert_eq!(names(list(&paths, 1_000).unwrap()), ["o-2"]);
        assert!(!paths.throttles().join("o-1.json").exists());
        remove(&paths, "o-2").unwrap();
        remove(&paths, "o-2").unwrap();
        assert!(list(&paths, 0).unwrap().is_empty());
        assert!(set(&paths, &record("anl://alex/coder", "../x", 1)).is_err());
        let _ = fs::remove_dir_all(&paths.state);
    }
}
