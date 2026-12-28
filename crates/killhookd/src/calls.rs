//! The index of released calls that the commit check keeps (D-110): built
//! from the audit log, which stays the source of truth, and brought up to
//! date by reading only what was appended since it last read.
//!
//! Three entries in the log are the commit check's own (they are
//! VioletFish's, not records of the draft): `call_released`, written by the
//! gate; `call_checked`, one for each verdict; `call_outcome`, one for each
//! outcome received. Kill orders are read from the `order` records every
//! issuer writes. A `call_refused` entry that names a released call takes it
//! out: the gate logged its release, then found a latch and refused it
//! (D-265), so it never left. So does a `call_closed` entry whose stage is
//! `before_sending`: a hold or kill shut the gate's client down after the
//! release and before the call was sent (D-270).
//!
//! A compensable call's release record names its undo action (D-204). An
//! undo's own release record, written by the check service, names the call
//! it undoes (`undoes`, D-207). From these, the kills and the runs' ends,
//! the index says which undos are due (D-205) and what a report shows for
//! an undone call (D-208).

use crate::paths::Paths;
use killhook_proto::covers;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};

/// A verdict the check service gave, as the log holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub verdict: u8,
    pub step: u64,
    pub reason: Option<u8>,
    pub at: String,
}

/// A call the gate released, and what has been heard of it since.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Released {
    pub call_id: String,
    pub name: String,
    pub class: String,
    pub digest: String,
    pub released_at: String,
    /// Where its release record starts in the log.
    pub position: u64,
    pub last_verdict: Option<Verdict>,
    /// The outcome number of §8.6, once one was received.
    pub outcome: Option<u8>,
    /// A compensable call's undo action, method and URL, as its release
    /// record names it (D-204).
    pub undo: Option<(String, String)>,
    /// For an undo, the call it undoes (D-207).
    pub undoes: Option<String>,
}

/// What a call to `refresh` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refresh {
    /// Read what was appended since the last read.
    Appended,
    /// The log was shorter than what had been read, so the index was built
    /// again from the start.
    Rebuilt,
}

/// The index of the audit log.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Index {
    read_to: u64,
    order: Vec<String>,
    calls: HashMap<String, Released>,
    /// Each kill order's target, where it starts in the log, and its id.
    /// A halt's escalation (`halt_escalated`) is one too, with the run's
    /// name as its target and the halt's order id (D-177, D-261).
    kills: Vec<Kill>,
    /// Each halt, by order id: its target, its deadline in milliseconds,
    /// and where it first appears in the log (D-177).
    halts: HashMap<String, Halt>,
    /// Each call's undo, by the call's identifier: the first undo released
    /// for it (D-205, D-207).
    undone_by: HashMap<String, String>,
    /// Each run's end: its name and where its `run_ended` is in the log.
    ended: Vec<(String, u64)>,
}

/// A kill order, as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kill {
    pub target: String,
    pub position: u64,
    /// The order's id; empty if the entry had none.
    pub order: String,
    /// When it was issued, in milliseconds, if the entry says.
    pub at_ms: Option<u64>,
}

/// A halt order, as the index keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Halt {
    pub target: String,
    pub deadline_ms: u64,
    pub position: u64,
}

impl Index {
    /// Builds the index from the whole log.
    pub fn build(paths: &Paths) -> io::Result<Index> {
        let mut index = Index::default();
        index.refresh(paths)?;
        Ok(index)
    }

    /// Reads what was appended to the log since the last read, up to the
    /// last complete line, and adds it.
    pub fn refresh(&mut self, paths: &Paths) -> io::Result<Refresh> {
        let mut file = match File::open(paths.audit()) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(self.restart_if(0 < self.read_to));
            }
            Err(e) => return Err(e),
        };
        let done = self.restart_if(file.metadata()?.len() < self.read_to);
        file.seek(SeekFrom::Start(self.read_to))?;
        let mut new = Vec::new();
        file.read_to_end(&mut new)?;
        // Only complete lines: a writer may be part way through one.
        let complete = new.iter().rposition(|b| *b == b'\n').map_or(0, |at| at + 1);
        let mut start = 0;
        for line in new[..complete].split_inclusive(|b| *b == b'\n') {
            if let Ok(record) = serde_json::from_slice::<Value>(line) {
                self.add(&record, self.read_to + start as u64);
            }
            start += line.len();
        }
        self.read_to += complete as u64;
        Ok(done)
    }

    /// Empties the index when `shorter`, so that it is read again from the
    /// start.
    fn restart_if(&mut self, shorter: bool) -> Refresh {
        if shorter {
            *self = Index::default();
            Refresh::Rebuilt
        } else {
            Refresh::Appended
        }
    }

    /// Adds one entry of the log, which starts at `position`.
    fn add(&mut self, record: &Value, position: u64) {
        let text = |key: &str| record.get(key).and_then(Value::as_str);
        let call_id = text("call_id").unwrap_or_default();
        match text("type") {
            Some("call_released") => {
                let (Some(name), Some(class), Some(digest), Some(at)) =
                    (text("name"), text("class"), text("digest"), text("at"))
                else {
                    return;
                };
                if call_id.is_empty() || self.calls.contains_key(call_id) {
                    return;
                }
                let undo = record.get("undo").and_then(|undo| {
                    let part = |key: &str| undo.get(key).and_then(Value::as_str);
                    Some((part("method")?.to_string(), part("url")?.to_string()))
                });
                let undoes = text("undoes").map(str::to_string);
                if let Some(undone) = &undoes {
                    self.undone_by
                        .entry(undone.clone())
                        .or_insert_with(|| call_id.to_string());
                }
                self.order.push(call_id.to_string());
                self.calls.insert(
                    call_id.to_string(),
                    Released {
                        call_id: call_id.to_string(),
                        name: name.to_string(),
                        class: class.to_string(),
                        digest: digest.to_string(),
                        released_at: at.to_string(),
                        position,
                        last_verdict: None,
                        outcome: None,
                        undo,
                        undoes,
                    },
                );
            }
            Some("call_checked") => {
                let number = |key: &str| record.get(key).and_then(Value::as_u64);
                let (Some(call), Some(verdict), Some(step)) = (
                    self.calls.get_mut(call_id),
                    number("verdict").and_then(|v| u8::try_from(v).ok()),
                    number("step"),
                ) else {
                    return;
                };
                call.last_verdict = Some(Verdict {
                    verdict,
                    step,
                    reason: number("reason").and_then(|r| u8::try_from(r).ok()),
                    at: text("at").unwrap_or_default().to_string(),
                });
            }
            // A call refused after its release was logged is not a released
            // call (D-265).
            Some("call_refused") => {
                if self.calls.remove(call_id).is_some() {
                    self.order.retain(|id| id != call_id);
                }
            }
            // A call a hold or kill closed before it was sent: it never
            // left either (D-270). One closed later stays: it was sent.
            Some("call_closed") if text("stage") == Some("before_sending") => {
                if self.calls.remove(call_id).is_some() {
                    self.order.retain(|id| id != call_id);
                }
            }
            Some("call_outcome") => {
                let outcome = record
                    .get("outcome")
                    .and_then(Value::as_u64)
                    .and_then(|o| u8::try_from(o).ok());
                if let (Some(call), Some(outcome)) = (self.calls.get_mut(call_id), outcome) {
                    call.outcome = Some(outcome);
                }
            }
            Some("order") if text("level") == Some("kill") => {
                if let Some(target) = text("target") {
                    self.kills.push(Kill {
                        target: target.to_string(),
                        position,
                        order: text("id").unwrap_or_default().to_string(),
                        at_ms: text("issued_at").and_then(crate::util::parse_rfc3339),
                    });
                }
            }
            // A halt, from the order record its issuer writes or from the
            // supervisor's acceptance: the first one seen keeps its place.
            Some(kind @ ("order" | "halt_accepted")) => {
                let id = if kind == "order" {
                    if text("level") != Some("halt") {
                        return;
                    }
                    text("id")
                } else {
                    text("order")
                };
                let deadline = text("deadline").and_then(crate::util::parse_rfc3339);
                if let (Some(id), Some(target), Some(deadline_ms)) = (id, text("target"), deadline)
                {
                    self.halts.entry(id.to_string()).or_insert(Halt {
                        target: target.to_string(),
                        deadline_ms,
                        position,
                    });
                }
            }
            // An escalation is a kill of the run, at this place in the log.
            Some("halt_escalated") => {
                if let Some(name) = text("name") {
                    self.kills.push(Kill {
                        target: name.to_string(),
                        position,
                        order: text("order").unwrap_or_default().to_string(),
                        at_ms: text("at").and_then(crate::util::parse_rfc3339),
                    });
                }
            }
            Some("run_ended") => {
                if let Some(name) = text("name") {
                    self.ended.push((name.to_string(), position));
                }
            }
            _ => {}
        }
    }

    /// How far into the log this index has read.
    pub fn read_to(&self) -> u64 {
        self.read_to
    }

    /// A released call, by its identifier.
    pub fn call(&self, call_id: &str) -> Option<&Released> {
        self.calls.get(call_id)
    }

    /// The calls released by names at or beneath `target`, oldest first.
    pub fn released(&self, target: &str) -> Vec<&Released> {
        self.order
            .iter()
            .filter_map(|id| self.calls.get(id))
            .filter(|call| covers(target, &call.name))
            .collect()
    }

    /// Whether the log holds a kill order covering `name` written after the
    /// record that starts at `position` (D-86).
    pub fn killed_after(&self, name: &str, position: u64) -> bool {
        !self.kills_after(name, position).is_empty()
    }

    /// The ids of the kill orders `killed_after` finds, in the order they
    /// were logged (D-261).
    pub fn kills_after(&self, name: &str, position: u64) -> Vec<&str> {
        self.kills
            .iter()
            .filter(|kill| kill.position > position && covers(&kill.target, name))
            .map(|kill| kill.order.as_str())
            .collect()
    }

    /// The deadline of the halt with this order id, in milliseconds, if
    /// the log holds it.
    pub fn halt_deadline(&self, order: &str) -> Option<u64> {
        self.halts.get(order).map(|halt| halt.deadline_ms)
    }

    /// Whether the log holds a halt covering `name`, first written after
    /// the record that starts at `position`, whose deadline is not after
    /// `now`: a call released before it is aborted with reason 20 once the
    /// deadline has passed, whether or not anyone escalated (D-177).
    pub fn halted_after(&self, name: &str, position: u64, now: u64) -> bool {
        !self.halts_after(name, position, now).is_empty()
    }

    /// The ids of the halts `halted_after` finds, in the order they were
    /// first logged (D-261).
    pub fn halts_after(&self, name: &str, position: u64, now: u64) -> Vec<&str> {
        let mut found: Vec<(u64, &str)> = self
            .halts
            .iter()
            .filter(|(_, halt)| {
                halt.position > position && halt.deadline_ms <= now && covers(&halt.target, name)
            })
            .map(|(id, halt)| (halt.position, id.as_str()))
            .collect();
        found.sort();
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// The released calls at or beneath `target` (D-111), each without its
    /// position. `vf killhook calls --json` and the check service's `GET
    /// /calls` give `listing_with_positions`.
    pub fn listing(&self, target: &str) -> Value {
        let calls: Vec<Value> = self
            .released(target)
            .into_iter()
            .map(|call| {
                let last_verdict = call.last_verdict.as_ref().map(|v| {
                    let mut verdict = json!({ "verdict": v.verdict, "step": v.step, "at": v.at });
                    if let Some(reason) = v.reason {
                        verdict["reason"] = json!(reason);
                    }
                    verdict
                });
                let mut entry = json!({
                    "call_id": call.call_id,
                    "name": call.name,
                    "class": call.class,
                    "released_at": call.released_at,
                    "last_verdict": last_verdict,
                    "outcome": call.outcome.map_or(json!("unknown"), |o| json!(o)),
                });
                // VioletFish's own members (D-208): an undo names the call
                // it undoes, a compensable call its undo, or null.
                if let Some(undone) = &call.undoes {
                    entry["undoes"] = json!(undone);
                } else if call.class == "compensable" {
                    entry["undone_by"] = json!(self.undone_by.get(&call.call_id));
                }
                entry
            })
            .collect();
        json!({ "calls": calls })
    }

    /// The listing, each call with its `position`: where its release
    /// record starts in the log, its sequence number (D-261). As `vf
    /// killhook calls --json` prints it.
    pub fn listing_with_positions(&self, target: &str) -> Value {
        let mut listing = self.listing(target);
        if let Some(calls) = listing["calls"].as_array_mut() {
            for (call, released) in calls.iter_mut().zip(self.released(target)) {
                call["position"] = json!(released.position);
            }
        }
        listing
    }
}

/// The `calls` member of a report for `name` (D-120): each call released by
/// the name or beneath it, with its class and the outcome known now, or
/// "unknown". With `until`, a time in milliseconds, it first waits for the
/// outstanding outcomes until then at most. `None` when nothing was
/// released, so that the report has no `calls`.
pub fn report_calls(paths: &Paths, name: &str, until: Option<u64>) -> Option<Value> {
    let mut index = Index::build(paths).ok()?;
    loop {
        let released = index.released(name);
        if released.is_empty() {
            return None;
        }
        let waiting = released.iter().any(|call| index.outstanding(call));
        if !waiting || until.is_none_or(|until| crate::util::now_ms() >= until) {
            return Some(Value::Array(
                released
                    .iter()
                    .map(|call| {
                        let outcome = index.reported_outcome(call);
                        json!({
                            "call_id": call.call_id,
                            "class": call.class,
                            "outcome": outcome.map_or(json!("unknown"), |o| json!(o)),
                        })
                    })
                    .collect(),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        if index.refresh(paths).is_err() {
            return None;
        }
    }
}

/// A compensable call whose undo is due (D-205): the call, and the undo
/// action its release record names (D-204).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub call_id: String,
    pub method: String,
    pub url: String,
}

impl Index {
    /// The kill that makes `call` to be undone (D-205): the first kill in
    /// the log written after its release that covers its name, of a run
    /// still live then, for a compensable call with an undo action that is
    /// not itself an undo. None for any other call.
    fn undo_trigger(&self, call: &Released) -> Option<&Kill> {
        if call.class != "compensable" || call.undo.is_none() || call.undoes.is_some() {
            return None;
        }
        self.kills.iter().find(|kill| {
            kill.position > call.position
                && covers(&kill.target, &call.name)
                && !self.ended.iter().any(|(run, at)| {
                    *at > call.position && *at < kill.position && covers(run, &call.name)
                })
        })
    }

    /// The compensable calls whose undo is due at `now_ms`, oldest first,
    /// with `wait_ms` the wait limit after a kill for a call whose outcome
    /// is not yet heard (D-205). An outcome of 0, 2 or 5 makes it due at
    /// once; 1, never. A call whose undo was released is not due again.
    pub fn undos_due(&self, now_ms: u64, wait_ms: u64) -> Vec<Due> {
        self.order
            .iter()
            .filter_map(|id| self.calls.get(id))
            .filter(|call| !self.undone_by.contains_key(&call.call_id))
            .filter_map(|call| {
                let kill = self.undo_trigger(call)?;
                let due = match call.outcome {
                    Some(0 | 2 | 5) => true,
                    Some(_) => false,
                    // Unknown: at the wait limit, since it may hide an
                    // effect. A kill with no time is taken as long past.
                    None => kill
                        .at_ms
                        .is_none_or(|at| now_ms >= at.saturating_add(wait_ms)),
                };
                let (method, url) = call.undo.clone()?;
                due.then(|| Due {
                    call_id: call.call_id.clone(),
                    method,
                    url,
                })
            })
            .collect()
    }

    /// The outcome a report shows for `call` (D-208): for a compensable
    /// call whose undo reported 3, 4 or 5, the undo's; otherwise its own.
    fn reported_outcome(&self, call: &Released) -> Option<u8> {
        let undo = self
            .undone_by
            .get(&call.call_id)
            .and_then(|undo| self.calls.get(undo))
            .and_then(|undo| undo.outcome)
            .filter(|outcome| matches!(outcome, 3..=5));
        undo.or(call.outcome)
    }

    /// Whether a report should still wait for `call`: its own outcome is
    /// not heard, or a kill calls for its undo (its outcome is not 1) and
    /// the undo's outcome is not heard, whether the undo was issued or is
    /// still to be.
    fn outstanding(&self, call: &Released) -> bool {
        if call.outcome.is_none() {
            return true;
        }
        call.outcome != Some(1)
            && self.undo_trigger(call).is_some()
            && self
                .undone_by
                .get(&call.call_id)
                .and_then(|undo| self.calls.get(undo))
                .is_none_or(|undo| undo.outcome.is_none())
    }
}

/// The name of an outcome number, as §8.6 gives it.
pub fn outcome_name(outcome: u8) -> &'static str {
    match outcome {
        0 => "committed",
        1 => "aborted",
        2 => "partial",
        3 => "undone",
        4 => "undo failed",
        5 => "indeterminate",
        _ => "not an outcome",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit;
    use serde_json::json;
    use std::fs;
    use std::io::Write;

    fn temp_paths(tag: &str) -> Paths {
        let dir = std::env::temp_dir().join(format!("kh-calls-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let paths = Paths::from_dirs(&dir, &dir.join("sock"));
        paths.ensure().unwrap();
        paths
    }

    fn released(id: &str, name: &str, class: &str) -> Value {
        json!({ "type": "call_released", "call_id": id, "name": name, "class": class,
                "digest": "d", "at": format!("2026-12-19T10:00:00.{:03}Z", id.len()) })
    }

    fn checked(id: &str, step: u64, verdict: u8, reason: Option<u8>) -> Value {
        let mut entry = json!({ "type": "call_checked", "call_id": id, "step": step,
                                "verdict": verdict, "at": "2026-12-19T10:00:01.000Z" });
        if let Some(reason) = reason {
            entry["reason"] = json!(reason);
        }
        entry
    }

    fn outcome(id: &str, outcome: u8) -> Value {
        json!({ "type": "call_outcome", "call_id": id, "outcome": outcome,
                "at": "2026-12-19T10:00:02.000Z", "received_at": "2026-12-19T10:00:02.001Z" })
    }

    fn kill(target: &str) -> Value {
        json!({ "type": "order", "v": "0.1", "id": "o-1", "target": target, "level": "kill" })
    }

    fn hold(target: &str) -> Value {
        json!({ "type": "order", "v": "0.1", "id": "o-2", "target": target, "level": "hold" })
    }

    /// Something of every kind, with unrelated entries between.
    fn history() -> Vec<Value> {
        vec![
            json!({ "type": "run_started", "name": "anl://a/b/r-1" }),
            released("c-1", "anl://a/b/r-1", "pending"),
            checked("c-1", 1, 0, None),
            released("c-2", "anl://a/b/r-1/child", "final"),
            hold("anl://a/b/r-1"),
            checked("c-1", 2, 1, None),
            released("c-3", "anl://a/other/r-2", "pending"),
            kill("anl://a/b"),
            checked("c-1", 2, 2, Some(20)),
            outcome("c-1", 1),
            json!("not an object"),
            released("c-4", "anl://a/b/r-1", "final"),
        ]
    }

    #[test]
    fn the_index_holds_releases_verdicts_and_outcomes() {
        let paths = temp_paths("build");
        for entry in history() {
            audit::append(&paths, &entry).unwrap();
        }
        let index = Index::build(&paths).unwrap();
        let one = index.call("c-1").unwrap();
        assert_eq!(one.class, "pending");
        assert_eq!(
            one.last_verdict,
            Some(Verdict {
                verdict: 2,
                step: 2,
                reason: Some(20),
                at: "2026-12-19T10:00:01.000Z".to_string()
            })
        );
        assert_eq!(one.outcome, Some(1));
        let two = index.call("c-2").unwrap();
        assert_eq!((two.last_verdict.as_ref(), two.outcome), (None, None));

        let ids = |target: &str| -> Vec<String> {
            index
                .released(target)
                .iter()
                .map(|call| call.call_id.clone())
                .collect()
        };
        assert_eq!(ids("anl://a/b"), ["c-1", "c-2", "c-4"]);
        assert_eq!(ids("anl://a/b/r-1/child"), ["c-2"]);
        assert_eq!(ids("anl://a"), ["c-1", "c-2", "c-3", "c-4"]);
        assert!(ids("anl://x").is_empty());

        // The kill covers anl://a/b, and came after c-1 and c-2 were
        // released, before c-4. The hold is not a kill.
        let at = |id: &str| index.call(id).unwrap().position;
        assert!(index.killed_after("anl://a/b/r-1", at("c-1")));
        assert!(index.killed_after("anl://a/b/r-1/child", at("c-2")));
        assert!(!index.killed_after("anl://a/other/r-2", at("c-3")));
        assert!(!index.killed_after("anl://a/b/r-1", at("c-4")));
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-177: halts are kept with their deadlines, from the order record and
    /// from the supervisor's acceptance, the first one's position kept; an
    /// escalation is read as a kill.
    #[test]
    fn the_index_keeps_halts_and_reads_an_escalation_as_a_kill() {
        let paths = temp_paths("halts");
        let past = crate::util::now_ms() - 1_000;
        let later = crate::util::now_ms() + 60_000;
        let halt = |id: &str, target: &str, deadline: u64| {
            json!({ "type": "order", "v": "0.1", "id": id, "target": target, "level": "halt",
                    "deadline": crate::util::rfc3339(deadline) })
        };
        let accepted = |id: &str, target: &str, deadline: u64| {
            json!({ "type": "halt_accepted", "order": id, "target": target,
                    "name": format!("{target}/r-1"), "deadline": crate::util::rfc3339(deadline),
                    "at": "2026-12-20T10:00:00.000Z" })
        };
        for entry in [
            released("c-1", "anl://a/b/r-1", "pending"),
            halt("o-past", "anl://a/b", past),
            released("c-2", "anl://a/b/r-1", "pending"),
            accepted("o-past", "anl://a/b", past),
            released("c-3", "anl://a/c/r-1", "pending"),
            accepted("o-later", "anl://a/c", later),
            released("c-4", "anl://a/d/r-1", "pending"),
            json!({ "type": "halt_escalated", "order": "o-esc", "name": "anl://a/d/r-1",
                    "deadline": crate::util::rfc3339(later), "at": "2026-12-20T10:00:00.000Z" }),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let index = Index::build(&paths).unwrap();
        let at = |id: &str| index.call(id).unwrap().position;
        let now = crate::util::now_ms();
        assert_eq!(index.halt_deadline("o-past"), Some(past));
        assert_eq!(index.halt_deadline("o-later"), Some(later));
        assert_eq!(index.halt_deadline("o-none"), None);
        // Released before the halt whose deadline has passed: halted.
        assert!(index.halted_after("anl://a/b/r-1", at("c-1"), now));
        // Released after the halt's order record, before its acceptance
        // entry: the first position counts, so not halted.
        assert!(!index.halted_after("anl://a/b/r-1", at("c-2"), now));
        // Deadline not passed yet.
        assert!(!index.halted_after("anl://a/c/r-1", at("c-3"), now));
        assert!(index.halted_after("anl://a/c/r-1", at("c-3"), later));
        // Not covered.
        assert!(!index.halted_after("anl://a/x/r-1", at("c-1"), now));
        // An escalation is a kill.
        assert!(index.killed_after("anl://a/d/r-1", at("c-4")));
        assert!(!index.killed_after("anl://a/d/r-1/child", u64::MAX));
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn read_bit_by_bit_it_equals_the_index_built_at_once() {
        let paths = temp_paths("steps");
        let mut index = Index::build(&paths).unwrap();
        for entry in history() {
            audit::append(&paths, &entry).unwrap();
            assert_eq!(index.refresh(&paths).unwrap(), Refresh::Appended);
            assert_eq!(index, Index::build(&paths).unwrap());
        }
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn a_partial_last_line_is_read_once_it_is_complete() {
        let paths = temp_paths("partial");
        audit::append(&paths, &released("c-1", "anl://a/b/r-1", "final")).unwrap();
        let line = format!("{}\n", released("c-2", "anl://a/b/r-1", "final"));
        let (head, tail) = line.split_at(line.len() / 2);
        let mut log = fs::OpenOptions::new()
            .append(true)
            .open(paths.audit())
            .unwrap();
        log.write_all(head.as_bytes()).unwrap();
        let mut index = Index::build(&paths).unwrap();
        assert!(index.call("c-1").is_some());
        assert!(index.call("c-2").is_none());
        let before = index.read_to();
        log.write_all(tail.as_bytes()).unwrap();
        index.refresh(&paths).unwrap();
        assert!(index.call("c-2").is_some());
        assert!(index.read_to() > before);
        assert_eq!(index, Index::build(&paths).unwrap());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn a_log_shorter_than_what_was_read_is_read_again_from_the_start() {
        let paths = temp_paths("short");
        for entry in history() {
            audit::append(&paths, &entry).unwrap();
        }
        let mut index = Index::build(&paths).unwrap();
        fs::write(paths.audit(), "").unwrap();
        audit::append(&paths, &released("c-9", "anl://a/b/r-1", "final")).unwrap();
        assert_eq!(index.refresh(&paths).unwrap(), Refresh::Rebuilt);
        assert_eq!(index, Index::build(&paths).unwrap());
        assert!(index.call("c-1").is_none());
        assert!(index.call("c-9").is_some());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    #[test]
    fn the_listing_names_each_calls_last_verdict_and_outcome() {
        let paths = temp_paths("listing");
        for entry in history() {
            audit::append(&paths, &entry).unwrap();
        }
        let listing = Index::build(&paths).unwrap().listing("anl://a/b");
        let calls = listing["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 3, "{listing}");
        assert_eq!(
            calls[0],
            json!({ "call_id": "c-1", "name": "anl://a/b/r-1", "class": "pending",
                    "released_at": "2026-12-19T10:00:00.003Z",
                    "last_verdict": { "verdict": 2, "step": 2, "reason": 20,
                                      "at": "2026-12-19T10:00:01.000Z" },
                    "outcome": 1 })
        );
        assert_eq!(calls[1]["last_verdict"], Value::Null);
        assert_eq!(calls[1]["outcome"], "unknown");
        assert_eq!(Index::default().listing("anl://a"), json!({ "calls": [] }));
        assert_eq!(outcome_name(0), "committed");
        assert_eq!(outcome_name(4), "undo failed");
        assert_eq!(outcome_name(5), "indeterminate");
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-265, asked for by the owner: a call logged as released and then
    /// refused by the gate (`call_refused` naming it) is not a released
    /// call: not in the index, its listing or a report's calls. A refusal
    /// naming no call, or another call, changes nothing.
    #[test]
    fn a_call_refused_after_its_release_is_not_listed_as_released() {
        let paths = temp_paths("refused");
        for entry in [
            released("c-1", "anl://a/b/r-1", "final"),
            released("c-22", "anl://a/b/r-1", "final"),
            json!({ "type": "call_refused", "call_id": "c-1", "name": "anl://a/b/r-1",
                    "route": "recv", "class": "final", "reason": "latched_after_release",
                    "order": "o-2", "status": 403, "at": "2026-12-23T10:00:00.000Z" }),
            json!({ "type": "call_refused", "name": "anl://a/b/r-1", "route": "recv",
                    "class": "final", "reason": "held", "order": "o-2", "status": 403,
                    "at": "2026-12-23T10:00:00.001Z" }),
            json!({ "type": "call_refused", "call_id": "c-unknown", "name": "anl://a/b/r-1",
                    "route": "recv", "class": "final", "reason": "latched_after_release",
                    "order": "o-2", "status": 403, "at": "2026-12-23T10:00:00.002Z" }),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let index = Index::build(&paths).unwrap();
        assert!(index.call("c-1").is_none());
        assert!(index.call("c-22").is_some());
        let listing = index.listing("anl://a");
        let ids: Vec<&Value> = listing["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|call| &call["call_id"])
            .collect();
        assert_eq!(ids, [&json!("c-22")], "{listing}");
        let reported = report_calls(&paths, "anl://a/b/r-1", None).unwrap();
        assert_eq!(
            reported,
            json!([{ "call_id": "c-22", "class": "final", "outcome": "unknown" }])
        );

        fs::remove_dir_all(&paths.state).unwrap();

        // Read in two parts, the refusal after the release was indexed.
        let paths = temp_paths("refused-later");
        audit::append(&paths, &released("c-1", "anl://a/b/r-1", "final")).unwrap();
        let mut index = Index::build(&paths).unwrap();
        assert!(index.call("c-1").is_some());
        audit::append(
            &paths,
            &json!({ "type": "call_refused", "call_id": "c-1", "name": "anl://a/b/r-1",
                     "route": "recv", "class": "final", "reason": "latched_after_release",
                     "order": "o-2", "status": 403, "at": "2026-12-23T10:00:00.000Z" }),
        )
        .unwrap();
        index.refresh(&paths).unwrap();
        assert!(index.call("c-1").is_none());
        assert_eq!(index.listing("anl://a"), json!({ "calls": [] }));
        assert_eq!(report_calls(&paths, "anl://a/b/r-1", None), None);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-266: a summary of the refusals past the cap names no call, so it
    /// takes none out of the index, its listing or a report's calls.
    #[test]
    fn a_summary_of_refusals_changes_no_call() {
        let paths = temp_paths("refused-summary");
        for entry in [
            released("c-1", "anl://a/b/r-1", "final"),
            json!({ "type": "calls_refused", "name": "anl://a/b/r-1", "count": 4,
                    "reasons": { "held": 4 }, "orders": ["o-2"], "total": 1004,
                    "at": "2026-12-24T10:00:00.000Z" }),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let index = Index::build(&paths).unwrap();
        assert!(index.call("c-1").is_some());
        let reported = report_calls(&paths, "anl://a/b/r-1", None).unwrap();
        assert_eq!(
            reported,
            json!([{ "call_id": "c-1", "class": "final", "outcome": "unknown" }])
        );
        fs::remove_dir_all(&paths.state).unwrap();
    }

    // ---- X4: compensable calls and their undos (D-205, D-207, D-208) ----

    /// The name reserved for the Warden's own calls (D-207).
    const UNDO_NAME: &str = "anl://killhook-warden/undo";

    /// A compensable call's release record, with the undo action the gate
    /// wrote into it (D-204).
    fn compensable(id: &str, name: &str) -> Value {
        json!({ "type": "call_released", "call_id": id, "name": name, "class": "compensable",
                "digest": "d", "at": "2026-12-27T10:00:00.000Z",
                "undo": { "method": "POST",
                          "url": format!("http://127.0.0.1:7171/undo/{id}") } })
    }

    /// A kill order issued at `at_ms`.
    fn kill_at(id: &str, target: &str, at_ms: u64) -> Value {
        json!({ "type": "order", "v": "0.1", "id": id, "target": target, "level": "kill",
                "issued_at": crate::util::rfc3339(at_ms) })
    }

    /// An undo's release record, as the check service writes it (D-207).
    fn undo_released(id: &str, undoes: &str) -> Value {
        json!({ "type": "call_released", "call_id": id, "name": UNDO_NAME, "class": "final",
                "digest": "u", "at": "2026-12-27T10:00:05.000Z",
                "issued_by": { "type": "warden", "id": "k-warden" }, "undoes": undoes })
    }

    fn due_ids(index: &Index, now: u64, wait: u64) -> Vec<String> {
        index
            .undos_due(now, wait)
            .into_iter()
            .map(|due| due.call_id)
            .collect()
    }

    /// D-205: a kill in the log after a compensable call's release, covering
    /// its name, makes its undo due once its outcome is 0, 2 or 5; not for
    /// an aborted call, another class, another name, or a call released
    /// after the kill. Each call is undone once, also after a rebuild.
    #[test]
    fn a_kill_after_a_compensable_calls_effect_makes_one_undo_due() {
        let paths = temp_paths("undo-due");
        let now = crate::util::now_ms();
        for entry in [
            compensable("c-1", "anl://a/b/r-1"),
            outcome("c-1", 0),
            released("c-3", "anl://a/b/r-1", "final"),
            outcome("c-3", 0),
            compensable("c-4", "anl://a/b/r-1/child"),
            outcome("c-4", 2),
            compensable("c-5", "anl://a/b/r-1"),
            outcome("c-5", 5),
            compensable("c-6", "anl://a/b/r-1"),
            outcome("c-6", 1),
            compensable("c-7", "anl://a/x/r-1"),
            outcome("c-7", 0),
            kill_at("o-k", "anl://a/b", now),
            compensable("c-2", "anl://a/b/r-1"),
            outcome("c-2", 0),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let index = Index::build(&paths).unwrap();
        assert_eq!(due_ids(&index, now, 300_000), ["c-1", "c-4", "c-5"]);
        let due = index.undos_due(now, 300_000);
        assert_eq!(due[0].method, "POST");
        assert_eq!(due[0].url, "http://127.0.0.1:7171/undo/c-1");

        // Once its undo is released, a call is not due again.
        audit::append(&paths, &undo_released("u-1", "c-1")).unwrap();
        let mut index = index;
        index.refresh(&paths).unwrap();
        assert_eq!(due_ids(&index, now, 300_000), ["c-4", "c-5"]);
        let rebuilt = Index::build(&paths).unwrap();
        assert_eq!(due_ids(&rebuilt, now, 300_000), ["c-4", "c-5"]);
        // The undo itself is a final call, never undone.
        assert!(rebuilt.call("u-1").is_some());
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-205: a hold, a reset or a halt before its deadline triggers no
    /// undo, nor a kill of a run that had ended before it was logged. A
    /// halt's escalation does.
    #[test]
    fn only_a_kill_of_a_live_run_or_a_halts_escalation_makes_an_undo_due() {
        let paths = temp_paths("undo-not-due");
        let now = crate::util::now_ms();
        let later = now + 60_000;
        for entry in [
            compensable("c-1", "anl://a/b/r-1"),
            outcome("c-1", 0),
            hold("anl://a/b"),
            json!({ "type": "reset", "id": "x-1", "target": "anl://a/b",
                    "at": "2026-12-27T10:00:01.000Z" }),
            compensable("c-2", "anl://a/c/r-2"),
            outcome("c-2", 0),
            json!({ "type": "run_ended", "name": "anl://a/c/r-2", "exit": 0,
                    "state": "running", "at": "2026-12-27T10:00:02.000Z" }),
            kill_at("o-c", "anl://a/c", now),
            compensable("c-3", "anl://a/d/r-3"),
            outcome("c-3", 0),
            json!({ "type": "order", "v": "0.1", "id": "o-h", "target": "anl://a/d",
                    "level": "halt", "deadline": crate::util::rfc3339(later) }),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let mut index = Index::build(&paths).unwrap();
        assert!(due_ids(&index, now, 300_000).is_empty());
        audit::append(
            &paths,
            &json!({ "type": "halt_escalated", "order": "o-h", "name": "anl://a/d/r-3",
                     "deadline": crate::util::rfc3339(later),
                     "at": crate::util::rfc3339(now) }),
        )
        .unwrap();
        index.refresh(&paths).unwrap();
        assert_eq!(due_ids(&index, now, 300_000), ["c-3"]);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-205: an undo waits for the call's outcome; with none, it is due at
    /// the wait limit after the kill was issued, since an unknown outcome
    /// may hide an effect. An outcome that comes after the kill makes it
    /// due then, unless it is 1.
    #[test]
    fn an_undo_waits_for_the_outcome_or_the_wait_limit() {
        let paths = temp_paths("undo-wait");
        let kill_ms = 1_800_000_000_000;
        for entry in [
            compensable("c-1", "anl://a/b/r-1"),
            compensable("c-2", "anl://a/b/r-1"),
            kill_at("o-k", "anl://a/b", kill_ms),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let mut index = Index::build(&paths).unwrap();
        assert!(due_ids(&index, kill_ms + 500, 2_000).is_empty());
        assert_eq!(due_ids(&index, kill_ms + 2_000, 2_000), ["c-1", "c-2"]);
        audit::append(&paths, &outcome("c-1", 0)).unwrap();
        index.refresh(&paths).unwrap();
        assert_eq!(due_ids(&index, kill_ms + 500, 2_000), ["c-1"]);
        audit::append(&paths, &outcome("c-2", 1)).unwrap();
        index.refresh(&paths).unwrap();
        assert_eq!(due_ids(&index, kill_ms + 5_000, 2_000), ["c-1"]);
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-208: `vf killhook calls` links a compensable call to its undo
    /// (`undone_by`) and the undo to its call (`undoes`); no other class
    /// gains either. A report's entry for a compensable call shows its
    /// undo's 3, 4 or 5 once known, and otherwise its own outcome; the undo
    /// is not listed, and each entry keeps the schema's three members.
    #[test]
    fn the_listing_and_reports_link_a_compensable_call_to_its_undo() {
        let paths = temp_paths("undo-listing");
        let now = crate::util::now_ms();
        let mut entries = Vec::new();
        for id in ["c-1", "c-2", "c-3", "c-4", "c-5", "c-6"] {
            entries.push(compensable(id, "anl://a/b/r-1"));
            entries.push(outcome(id, 0));
        }
        entries.push(released("c-7", "anl://a/b/r-1", "final"));
        entries.push(outcome("c-7", 0));
        entries.push(kill_at("o-k", "anl://a/b", now));
        for (undo, call, heard) in [
            ("u-1", "c-1", Some(3)),
            ("u-2", "c-2", Some(4)),
            ("u-3", "c-3", Some(1)),
            ("u-4", "c-4", None),
            ("u-6", "c-6", Some(5)),
        ] {
            entries.push(undo_released(undo, call));
            if let Some(heard) = heard {
                entries.push(outcome(undo, heard));
            }
        }
        for entry in &entries {
            audit::append(&paths, entry).unwrap();
        }
        let index = Index::build(&paths).unwrap();
        let listing = index.listing("anl://a/b");
        let calls = listing["calls"].as_array().unwrap();
        let by_id = |id: &str| calls.iter().find(|c| c["call_id"] == id).unwrap().clone();
        assert_eq!(calls.len(), 7, "{listing}");
        assert_eq!(by_id("c-1")["undone_by"], "u-1", "{listing}");
        assert_eq!(by_id("c-4")["undone_by"], "u-4", "{listing}");
        assert_eq!(by_id("c-5")["undone_by"], Value::Null, "{listing}");
        assert!(by_id("c-5").get("undone_by").is_some(), "{listing}");
        assert!(by_id("c-7").get("undone_by").is_none(), "{listing}");
        assert!(by_id("c-7").get("undoes").is_none(), "{listing}");
        let undos = index.listing(UNDO_NAME);
        let undos = undos["calls"].as_array().unwrap();
        assert_eq!(undos.len(), 5, "{undos:?}");
        assert_eq!(undos[0]["call_id"], "u-1");
        assert_eq!(undos[0]["undoes"], "c-1");
        assert_eq!(undos[0]["class"], "final");
        assert!(undos[0].get("undone_by").is_none(), "{undos:?}");

        let reported = report_calls(&paths, "anl://a/b/r-1", None).unwrap();
        assert_eq!(
            reported,
            json!([
                { "call_id": "c-1", "class": "compensable", "outcome": 3 },
                { "call_id": "c-2", "class": "compensable", "outcome": 4 },
                { "call_id": "c-3", "class": "compensable", "outcome": 0 },
                { "call_id": "c-4", "class": "compensable", "outcome": 0 },
                { "call_id": "c-5", "class": "compensable", "outcome": 0 },
                { "call_id": "c-6", "class": "compensable", "outcome": 5 },
                { "call_id": "c-7", "class": "final", "outcome": 0 },
            ])
        );
        fs::remove_dir_all(&paths.state).unwrap();
    }

    /// D-208, D-120: a report that waits for outstanding outcomes waits for
    /// a killed compensable call's undo too, issued or still due, and
    /// shows the undo's outcome when it comes in time.
    #[test]
    fn a_report_waits_for_the_outcome_of_an_undo() {
        let paths = temp_paths("undo-report-wait");
        let now = crate::util::now_ms();
        for entry in [
            compensable("c-1", "anl://a/b/r-1"),
            outcome("c-1", 0),
            kill_at("o-k", "anl://a/b", now),
            undo_released("u-1", "c-1"),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let writer = paths.clone();
        let late = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            audit::append(&writer, &outcome("u-1", 3)).unwrap();
        });
        let began = std::time::Instant::now();
        let until = crate::util::now_ms() + 5_000;
        let reported = report_calls(&paths, "anl://a/b/r-1", Some(until)).unwrap();
        late.join().unwrap();
        assert_eq!(
            reported,
            json!([{ "call_id": "c-1", "class": "compensable", "outcome": 3 }])
        );
        assert!(
            began.elapsed() >= std::time::Duration::from_millis(250),
            "the report did not wait for the undo's outcome"
        );
        assert!(began.elapsed() < std::time::Duration::from_secs(4));
        fs::remove_dir_all(&paths.state).unwrap();

        // An undo due but not yet issued is waited for too, until the end.
        let paths = temp_paths("undo-report-due");
        for entry in [
            compensable("c-2", "anl://a/b/r-1"),
            outcome("c-2", 0),
            kill_at("o-k", "anl://a/b", now),
        ] {
            audit::append(&paths, &entry).unwrap();
        }
        let began = std::time::Instant::now();
        let until = crate::util::now_ms() + 400;
        let reported = report_calls(&paths, "anl://a/b/r-1", Some(until)).unwrap();
        assert_eq!(
            reported,
            json!([{ "call_id": "c-2", "class": "compensable", "outcome": 0 }])
        );
        assert!(
            began.elapsed() >= std::time::Duration::from_millis(350),
            "the report did not wait for the undo that was due"
        );
        fs::remove_dir_all(&paths.state).unwrap();
    }
}
