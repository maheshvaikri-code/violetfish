//! Latched states, persisted one file per name.
//!
//! A latch on a name blocks registration of that name and of every name
//! beneath it until a reset removes it.

use crate::paths::Paths;
use killhook_proto::{covers, NameState};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Latch {
    pub name: String,
    pub state: NameState,
    pub order: String,
    pub reason: String,
    pub at: String,
}

/// File name for a latch. `/` cannot appear in a file name and `+` cannot
/// appear in a name, so the mapping is reversible.
fn file_for(paths: &Paths, name: &str) -> PathBuf {
    let stem = name.trim_start_matches("anl://").replace('/', "+");
    paths.latches().join(format!("{stem}.json"))
}

fn to_json(latch: &Latch) -> Value {
    json!({
        "name": latch.name,
        "state": latch.state.as_str(),
        "order": latch.order,
        "reason": latch.reason,
        "at": latch.at,
    })
}

fn from_json(value: &Value) -> Option<Latch> {
    Some(Latch {
        name: value.get("name")?.as_str()?.to_string(),
        state: NameState::parse(value.get("state")?.as_str()?)?,
        order: value.get("order")?.as_str()?.to_string(),
        reason: value.get("reason")?.as_str()?.to_string(),
        at: value.get("at")?.as_str()?.to_string(),
    })
}

/// Writes or replaces the latch for its name. Written to a temporary file and
/// renamed, so a reader never sees a partial record.
pub fn set(paths: &Paths, latch: &Latch) -> io::Result<()> {
    debug_assert!(latch.state.is_latched());
    let target = file_for(paths, &latch.name);
    let tmp = target.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&to_json(latch))?)?;
    fs::rename(tmp, target)
}

/// Every latch currently set.
pub fn list(paths: &Paths) -> io::Result<Vec<Latch>> {
    let mut latches = Vec::new();
    let entries = match fs::read_dir(paths.latches()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(latches),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Some(latch) = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| from_json(&value))
        {
            latches.push(latch);
        }
    }
    latches.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(latches)
}

/// The latch that blocks `name`, if any: one set on the name itself or on a
/// prefix above it.
pub fn blocking(paths: &Paths, name: &str) -> io::Result<Option<Latch>> {
    Ok(list(paths)?
        .into_iter()
        .find(|latch| covers(&latch.name, name)))
}

/// Removes every latch that `target` covers. Returns the names unlatched.
pub fn clear_covered(paths: &Paths, target: &str) -> io::Result<Vec<String>> {
    let mut cleared = Vec::new();
    for latch in list(paths)? {
        if covers(target, &latch.name) {
            fs::remove_file(file_for(paths, &latch.name))?;
            cleared.push(latch.name);
        }
    }
    Ok(cleared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-latch-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn latch(name: &str, state: NameState) -> Latch {
        Latch {
            name: name.to_string(),
            state,
            order: "o-1".to_string(),
            reason: "test".to_string(),
            at: "2026-12-01T00:00:00.000Z".to_string(),
        }
    }

    #[test]
    fn latch_blocks_names_beneath_and_survives_reload() {
        let paths = temp_paths("block");
        set(&paths, &latch("anl://alex/coder", NameState::Killed)).unwrap();
        // Read back from disk, as a new process would.
        let found = blocking(&paths, "anl://alex/coder/r-1").unwrap();
        assert_eq!(found.map(|l| l.state), Some(NameState::Killed));
        assert!(blocking(&paths, "anl://alex/coder2/r-1").unwrap().is_none());
        assert!(blocking(&paths, "anl://alex/other/r-1").unwrap().is_none());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn reset_clears_only_what_the_target_covers() {
        let paths = temp_paths("clear");
        set(&paths, &latch("anl://alex/coder", NameState::Killed)).unwrap();
        set(&paths, &latch("anl://alex/coder/r-9", NameState::Held)).unwrap();
        set(&paths, &latch("anl://alex/other", NameState::Held)).unwrap();
        let mut cleared = clear_covered(&paths, "anl://alex/coder").unwrap();
        cleared.sort();
        assert_eq!(cleared, ["anl://alex/coder", "anl://alex/coder/r-9"]);
        let left: Vec<_> = list(&paths).unwrap().into_iter().map(|l| l.name).collect();
        assert_eq!(left, ["anl://alex/other"]);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn latch_above_survives_a_reset_below() {
        let paths = temp_paths("above");
        set(&paths, &latch("anl://alex", NameState::Killed)).unwrap();
        assert!(clear_covered(&paths, "anl://alex/coder")
            .unwrap()
            .is_empty());
        assert!(blocking(&paths, "anl://alex/coder/r-1").unwrap().is_some());
        fs::remove_dir_all(&paths.state).unwrap();
    }
}
