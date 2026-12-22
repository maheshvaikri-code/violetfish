//! Checks the records a test wrote against the KillHook schema (item S3).
//!
//! The schema is the upstream one, `schema/killhook.schema.json` from
//! github.com/killhook/killhook; no copy is kept in this repository.
//! `KILLHOOK_SCHEMA` gives its path. When it is not set nothing is checked,
//! and each test binary says so once.

use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The records this suite writes that the schema defines.
const CHECKED: [&str; 3] = ["order", "report", "reset"];

/// One validator for each checked type, or none when no schema is given.
fn validators() -> Option<&'static Vec<(&'static str, jsonschema::Validator)>> {
    static VALIDATORS: OnceLock<Option<Vec<(&'static str, jsonschema::Validator)>>> =
        OnceLock::new();
    VALIDATORS
        .get_or_init(|| {
            let Some(path) = std::env::var_os("KILLHOOK_SCHEMA") else {
                // Straight to stderr, so the test harness does not hide it.
                let _ = writeln!(
                    std::io::stderr(),
                    "note: KILLHOOK_SCHEMA is not set, so orders, reports and resets are not \
                     checked against the KillHook schema (item S3)"
                );
                return None;
            };
            let text = std::fs::read_to_string(&path).unwrap_or_else(|error| {
                panic!("KILLHOOK_SCHEMA={}: {error}", Path::new(&path).display())
            });
            let schema: Value = serde_json::from_str(&text).unwrap_or_else(|error| {
                panic!("KILLHOOK_SCHEMA={}: {error}", Path::new(&path).display())
            });
            Some(
                CHECKED
                    .iter()
                    .map(|kind| {
                        // The whole schema, with its root choice replaced by
                        // the one definition, so a failure names what is wrong
                        // with that record and not why it is no other record.
                        let mut one = schema.clone();
                        let object = one.as_object_mut().expect("the schema is an object");
                        object.remove("oneOf");
                        object.insert("$ref".into(), format!("#/$defs/{kind}").into());
                        let validator = jsonschema::options()
                            .should_validate_formats(true)
                            .build(&one)
                            .unwrap_or_else(|error| panic!("the schema for {kind}: {error}"));
                        (*kind, validator)
                    })
                    .collect(),
            )
        })
        .as_ref()
}

/// Whether a schema was given, so that records are checked at all.
#[allow(dead_code)]
pub fn schema_given() -> bool {
    validators().is_some()
}

/// What the schema finds wrong with `record`: nothing for a record of a type
/// it does not check, or when no schema is given.
pub fn problems(record: &Value) -> Vec<String> {
    let Some(validators) = validators() else {
        return Vec::new();
    };
    let Some((_, validator)) = validators
        .iter()
        .find(|(kind, _)| record["type"].as_str() == Some(kind))
    else {
        return Vec::new();
    };
    validator
        .iter_errors(record)
        .map(|error| format!("at '{}': {error}", error.instance_path()))
        .collect()
}

/// What the schema finds wrong with `value` read as its definition `kind`,
/// such as `releasedCall`, which carries no `type` of its own. Nothing when
/// no schema is given.
#[allow(dead_code)]
pub fn problems_as(kind: &str, value: &Value) -> Vec<String> {
    let Some(path) = std::env::var_os("KILLHOOK_SCHEMA") else {
        return Vec::new();
    };
    let text = std::fs::read_to_string(&path).expect("KILLHOOK_SCHEMA is readable");
    let mut schema: Value = serde_json::from_str(&text).expect("KILLHOOK_SCHEMA is JSON");
    let object = schema.as_object_mut().expect("the schema is an object");
    object.remove("oneOf");
    object.insert("$ref".into(), format!("#/$defs/{kind}").into());
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap_or_else(|error| panic!("the schema for {kind}: {error}"));
    validator
        .iter_errors(value)
        .map(|error| format!("at '{}': {error}", error.instance_path()))
        .collect()
}

/// Checks every order, report and reset in every audit log beneath `root`,
/// and fails the test, naming each, if the schema does not allow them.
/// Called as a test's files are removed, after its cleanup kill, so the
/// cleanup's own records are checked too.
pub fn check_records(root: &Path) {
    // A test that has already failed says why; do not add to it.
    if std::thread::panicking() || validators().is_none() {
        return;
    }
    let mut found = Vec::new();
    for log in audit_logs(root) {
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        for (number, line) in text.lines().enumerate() {
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            for problem in problems(&record) {
                found.push(format!(
                    "{}:{}: {} {}: {problem}",
                    log.display(),
                    number + 1,
                    record["type"].as_str().unwrap_or("?"),
                    record["id"].as_str().unwrap_or("?"),
                ));
            }
        }
    }
    assert!(
        found.is_empty(),
        "records the KillHook schema does not allow:\n{}",
        found.join("\n")
    );
}

/// Every `audit.jsonl` beneath `dir`, not following links.
fn audit_logs(dir: &Path) -> Vec<PathBuf> {
    let mut logs = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return logs;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            logs.extend(audit_logs(&path));
        } else if kind.is_file() && entry.file_name() == "audit.jsonl" {
            logs.push(path);
        }
    }
    logs
}

/// The lowest port of this system's ephemeral range. `run --check` refuses
/// a check service or a receiving system whose port is in that range
/// (D-222), so tests that start a checked run put them below it. 32768
/// where the range cannot be read (macOS's starts higher).
#[allow(dead_code)]
pub fn ephemeral_low() -> u16 {
    std::fs::read_to_string("/proc/sys/net/ipv4/ip_local_port_range")
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse().ok())
        .unwrap_or(32768)
}

/// A loopback listener on a free port from 10000 to just below the
/// ephemeral range, chosen at random so that tests running at once seldom
/// try the same one.
#[allow(dead_code)]
pub fn listener_below_ephemeral_range() -> std::net::TcpListener {
    use std::hash::{BuildHasher, Hasher};
    let low = ephemeral_low();
    assert!(low > 10_000, "the ephemeral range starts at {low}");
    for _ in 0..1000 {
        let random = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        let port = 10_000 + (random % u64::from(low - 10_000)) as u16;
        if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
            return listener;
        }
    }
    panic!("no free port below {low}");
}

/// A free loopback port below the ephemeral range, for a service the test
/// starts in another process. Another process may take it first, so the
/// caller tries again if the service does not start.
#[allow(dead_code)]
pub fn free_port_below_ephemeral_range() -> u16 {
    listener_below_ephemeral_range()
        .local_addr()
        .expect("the listener's address")
        .port()
}
