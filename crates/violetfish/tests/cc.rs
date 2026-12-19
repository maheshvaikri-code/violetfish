//! The commit check for released calls (`docs/COMMIT-CHECK.md`, draft
//! Section 8): the Warden's key, the index of the audit log, the check
//! service, the gate and the reference receiving system.
#![cfg(unix)]

mod common;

use serde_json::Value;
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
