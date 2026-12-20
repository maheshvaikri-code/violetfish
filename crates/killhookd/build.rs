//! Works out the build identifier that `violetfish` and `killhookd` compare
//! before one starts the other (D-55).
//!
//! * In a git checkout: the commit, and when there are uncommitted changes
//!   `-dirty-` and a hash of them, so two different dirty builds of one
//!   commit differ.
//! * From an archive made by `git archive`: the commit it was made from,
//!   which git writes into `build-commit` (`export-subst`, D-160).
//! * Elsewhere (a packaged release): `v` and the version.
//! * `KILLHOOK_BUILD_ID` at build time overrides both.
//!
//! The hash finds stale binaries; it is not a security measure.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(root: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

fn identify(root: &Path) -> Option<String> {
    let head = git(root, &["rev-parse", "--short=12", "HEAD"])?;
    let head = String::from_utf8(head).ok()?.trim().to_string();
    let diff = git(root, &["diff", "HEAD", "--binary"])?;
    let untracked = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    if diff.is_empty() && untracked.is_empty() {
        return Some(head);
    }
    let mut hasher = DefaultHasher::new();
    diff.hash(&mut hasher);
    for name in untracked
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
    {
        name.hash(&mut hasher);
        if let Ok(name) = std::str::from_utf8(name) {
            std::fs::read(root.join(name))
                .unwrap_or_default()
                .hash(&mut hasher);
        }
    }
    Some(format!("{head}-dirty-{:016x}", hasher.finish()))
}

/// The commit `git archive` wrote into `build-commit`, if it did: outside
/// an archive the file still holds its `$Format` placeholder.
fn archived(manifest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(manifest.join("build-commit")).ok()?;
    let commit = text.trim();
    let hex = commit.len() >= 12 && commit.bytes().all(|b| b.is_ascii_hexdigit());
    hex.then(|| commit[..12].to_string())
}

fn main() {
    println!("cargo:rerun-if-env-changed=KILLHOOK_BUILD_ID");
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("../..");
    // Anything that changes the code changes the identifier.
    for path in [
        "crates",
        "tests",
        "Cargo.toml",
        "Cargo.lock",
        ".git/HEAD",
        ".git/index",
    ] {
        println!("cargo:rerun-if-changed={}", root.join(path).display());
    }
    let id = std::env::var("KILLHOOK_BUILD_ID")
        .ok()
        .filter(|id| !id.is_empty())
        .or_else(|| identify(&root))
        .or_else(|| archived(&manifest))
        .unwrap_or_else(|| format!("v{}", std::env::var("CARGO_PKG_VERSION").unwrap()));
    println!("cargo:rustc-env=KILLHOOK_BUILD_ID={id}");
}
