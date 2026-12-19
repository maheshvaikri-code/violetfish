//! The commit check for released calls (`docs/COMMIT-CHECK.md`, draft
//! Section 8): the Warden's key, the index of the audit log, the check
//! service, the gate and the reference receiving system.
#![cfg(unix)]

mod common;

use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

struct Env {
    root: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("vf-cc-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Env { root }
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn vf(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_violetfish"));
        command
            .env("KILLHOOK_STATE_DIR", self.state())
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", "tester");
        command
    }

    fn keys(&self, args: &[&str]) -> Output {
        self.vf().arg("keys").args(args).output().unwrap()
    }

    fn killhook(&self, args: &[&str]) -> Output {
        self.vf().arg("killhook").args(args).output().unwrap()
    }

    /// Appends entries to the audit log, as the gate, the check service and
    /// the issuers of orders write them.
    fn log(&self, entries: &[Value]) {
        use std::io::Write;
        fs::create_dir_all(self.state()).unwrap();
        let mut log = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.state().join("audit.jsonl"))
            .unwrap();
        for entry in entries {
            writeln!(log, "{entry}").unwrap();
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        common::check_records(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// D-77: one Warden key per machine, apart from the operator's, whose public
/// part is shown to be registered at a receiving system.
#[test]
fn keys_show_warden_prints_the_wardens_public_key_and_no_secret() {
    let env = Env::new("warden");
    let shown = env.keys(&["show", "--warden"]);
    assert!(
        shown.status.success(),
        "{}",
        String::from_utf8_lossy(&shown.stderr)
    );
    let warden: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(warden["alg"], "Ed25519", "{warden}");
    assert!(
        warden["kid"].is_string() && warden["public"].is_string(),
        "{warden}"
    );
    assert!(
        warden.get("seed").is_none(),
        "the public record holds no secret"
    );
    let again: Value = serde_json::from_slice(&env.keys(&["show", "--warden"]).stdout).unwrap();
    assert_eq!(warden, again, "one key per machine");

    let file = env.state().join("warden/key");
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    assert!(env.keys(&["init"]).status.success());
    let operator: Value = serde_json::from_slice(&env.keys(&["show"]).stdout).unwrap();
    assert_ne!(
        operator["kid"], warden["kid"],
        "apart from the operator's key"
    );
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// D-100: a name's released calls, each with its class, when it was
/// released, its last verdict and its outcome, read from the audit log.
#[test]
fn calls_lists_each_released_call_with_its_last_verdict_and_outcome() {
    let env = Env::new("calls");
    let at = "2026-12-19T10:00:00.000Z";
    env.log(&[
        json!({ "type": "call_released", "call_id": "c-aaa", "name": "anl://tester/agent/r-1",
                "class": "pending", "digest": "d1", "at": at }),
        json!({ "type": "call_checked", "call_id": "c-aaa", "step": 1, "verdict": 0, "at": at }),
        json!({ "type": "call_released", "call_id": "c-bbb", "name": "anl://tester/agent/r-1",
                "class": "final", "digest": "d2", "at": at }),
        json!({ "type": "call_checked", "call_id": "c-aaa", "step": 2, "verdict": 2,
                "reason": 20, "at": at }),
        json!({ "type": "call_outcome", "call_id": "c-aaa", "outcome": 1, "at": at,
                "received_at": at }),
        json!({ "type": "call_released", "call_id": "c-ccc", "name": "anl://tester/other/r-2",
                "class": "pending", "digest": "d3", "at": at }),
    ]);

    let shown = env.killhook(&["calls", "anl://tester/agent"]);
    assert!(shown.status.success(), "{}", text(&shown));
    let out = String::from_utf8_lossy(&shown.stdout).to_string();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 2, "{out}");
    for (line, words) in lines.iter().zip([
        [
            "c-aaa",
            "pending",
            at,
            "abort, reason 20 (killed), step 2",
            "aborted",
        ],
        ["c-bbb", "final", at, "none", "unknown"],
    ]) {
        for word in words {
            assert!(line.contains(word), "{word:?} not in {line:?}");
        }
    }
    assert!(!out.contains("c-ccc"), "{out}");

    let json_out = env.killhook(&["calls", "anl://tester/agent", "--json"]);
    assert!(json_out.status.success(), "{}", text(&json_out));
    let listing: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    let calls = listing["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2, "{listing}");
    assert_eq!(calls[0]["call_id"], "c-aaa");
    assert_eq!(calls[0]["outcome"], 1);
    assert_eq!(calls[0]["released_at"], at);
    assert_eq!(
        calls[0]["last_verdict"],
        json!({ "verdict": 2, "step": 2, "reason": 20, "at": at })
    );
    assert_eq!(calls[1]["last_verdict"], Value::Null);
    assert_eq!(calls[1]["outcome"], "unknown");
    for call in calls {
        // The schema's own members of a released call.
        let member = json!({ "call_id": call["call_id"], "class": call["class"],
                             "outcome": call["outcome"] });
        let problems = common::problems_as("releasedCall", &member);
        assert!(problems.is_empty(), "{member}: {problems:?}");
    }
}

#[test]
fn calls_with_nothing_released_says_so() {
    let env = Env::new("calls-none");
    let shown = env.killhook(&["calls", "anl://tester/agent"]);
    assert_eq!(shown.status.code(), Some(0), "{}", text(&shown));
    assert!(
        text(&shown).contains("no call released at or beneath anl://tester/agent"),
        "{}",
        text(&shown)
    );
    let json_out = env.killhook(&["calls", "anl://tester/agent", "--json"]);
    assert_eq!(json_out.status.code(), Some(0), "{}", text(&json_out));
    assert_eq!(
        serde_json::from_slice::<Value>(&json_out.stdout).unwrap(),
        json!({ "calls": [] })
    );
    assert_eq!(env.killhook(&["calls"]).status.code(), Some(2));
    assert_eq!(
        env.killhook(&["calls", "not a name"]).status.code(),
        Some(2)
    );
}
