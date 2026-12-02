//! File and signal scope for a run.
//!
//! On Linux this uses Landlock, a kernel feature that lets an unprivileged
//! process restrict itself and everything it later starts. The restriction
//! cannot be lifted from inside. Three things are enforced together:
//!
//! - files: only the listed paths can be read, and only some written;
//! - signals: processes outside the run cannot be signalled from inside it,
//!   so the agent cannot kill or resume against its supervisor;
//! - abstract Unix sockets created outside the run cannot be reached.
//!
//! Network access is not restricted.

use std::io;
use std::path::{Path, PathBuf};

/// What a contained run may touch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileScope {
    /// Readable and executable, not writable.
    pub read_only: Vec<PathBuf>,
    /// Fully usable.
    pub read_write: Vec<PathBuf>,
    /// Never readable or writable, wherever they are: the supervisor's own
    /// state and sockets. Used where reading is allowed by default (macOS).
    pub protected: Vec<PathBuf>,
}

/// System locations every program needs to read in order to run at all.
pub const SYSTEM_READ_ONLY: [&str; 12] = [
    "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/etc", "/opt", "/proc",
    "/sys", "/dev",
];

/// Device files programs routinely write to.
pub const DEVICES_READ_WRITE: [&str; 8] = [
    "/dev/null",
    "/dev/zero",
    "/dev/full",
    "/dev/random",
    "/dev/urandom",
    "/dev/tty",
    "/dev/ptmx",
    "/dev/pts",
];

impl FileScope {
    /// The base scope: system locations read-only, standard devices writable.
    pub fn system() -> FileScope {
        FileScope {
            read_only: SYSTEM_READ_ONLY.iter().map(PathBuf::from).collect(),
            read_write: DEVICES_READ_WRITE.iter().map(PathBuf::from).collect(),
            protected: Vec::new(),
        }
    }

    /// The first allowed path that would expose `protected`, if any. A path
    /// exposes it when it is the protected path, contains it, or lies inside it.
    pub fn exposes(&self, protected: &Path) -> Option<&Path> {
        self.read_only
            .iter()
            .chain(&self.read_write)
            .map(PathBuf::as_path)
            .find(|allowed| protected.starts_with(allowed) || allowed.starts_with(protected))
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::FileScope;
    use landlock::{
        path_beneath_rules, Access, AccessFs, CompatLevel, Compatible, Ruleset, RulesetAttr,
        RulesetCreated, RulesetCreatedAttr, RulesetStatus, Scope, ABI,
    };
    use std::io;
    use std::path::PathBuf;

    /// The Landlock version this build requires. Version 6 is the first with
    /// signal scoping, which protects the supervisor from the agent.
    const REQUIRED: ABI = ABI::V6;

    /// A ruleset built in the supervisor and enforced in the child just
    /// before the agent starts.
    pub struct Prepared(Option<RulesetCreated>);

    fn existing(paths: &[PathBuf]) -> Vec<&PathBuf> {
        paths.iter().filter(|p| p.exists()).collect()
    }

    pub fn prepare(scope: &FileScope) -> Result<Prepared, String> {
        let build = || -> Result<RulesetCreated, landlock::RulesetError> {
            Ruleset::default()
                // Fail instead of silently enforcing less on an older kernel.
                .set_compatibility(CompatLevel::HardRequirement)
                .handle_access(AccessFs::from_all(REQUIRED))?
                .scope(Scope::Signal | Scope::AbstractUnixSocket)?
                .create()?
                .add_rules(path_beneath_rules(
                    existing(&scope.read_only),
                    AccessFs::from_read(REQUIRED),
                ))?
                .add_rules(path_beneath_rules(
                    existing(&scope.read_write),
                    AccessFs::from_all(REQUIRED),
                ))
        };
        build()
            .map(|ruleset| Prepared(Some(ruleset)))
            .map_err(|e| format!("this kernel cannot enforce file scope: {e}"))
    }

    impl Prepared {
        /// Applies the restriction to the calling process. Irreversible.
        pub fn enforce(&mut self) -> io::Result<()> {
            let ruleset = self
                .0
                .take()
                .ok_or_else(|| io::Error::other("scope was already enforced"))?;
            let status = ruleset.restrict_self().map_err(io::Error::other)?;
            if status.ruleset != RulesetStatus::FullyEnforced || !status.no_new_privs {
                return Err(io::Error::other("file scope was not fully enforced"));
            }
            Ok(())
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use super::FileScope;
    use std::io;

    /// On macOS the scope is enforced by starting the agent through
    /// `sandbox-exec` (see `wrap`), so there is nothing to do in the child.
    pub struct Prepared;

    pub fn prepare(_scope: &FileScope) -> Result<Prepared, String> {
        if !cfg!(target_os = "macos") {
            return Err("file scope is implemented on Linux and macOS only".to_string());
        }
        if !std::path::Path::new(super::SANDBOX_EXEC).exists() {
            return Err(format!("{} is missing", super::SANDBOX_EXEC));
        }
        Ok(Prepared)
    }

    impl Prepared {
        pub fn enforce(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

pub use imp::Prepared;

/// Builds the restriction for a scope. Fails if this system cannot enforce
/// all of it; nothing is ever enforced partially.
pub fn prepare(scope: &FileScope) -> Result<Prepared, String> {
    imp::prepare(scope)
}

/// The macOS tool that starts a program inside a sandbox profile.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Locations on macOS that hold users' own files and temporary files.
/// Reading is denied beneath them unless the scope allows the path.
const MACOS_PRIVATE_ROOTS: [&str; 4] =
    ["/Users", "/Volumes", "/private/tmp", "/private/var/folders"];

fn sbpl_string(path: &Path) -> String {
    // Seatbelt matches the real path, so links are resolved where possible.
    let real = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let text = real.to_string_lossy();
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The sandbox profile for a scope on macOS.
///
/// Everything is allowed except: writing outside the writable paths, reading
/// file contents beneath users' locations or the protected paths unless the
/// scope allows the path, and signalling processes outside the sandbox.
/// File metadata stays readable everywhere, because programs need it to
/// resolve their own working directory. Each file rule is a single rule that
/// names its own exceptions, so it does not depend on rule order.
pub fn macos_profile(scope: &FileScope) -> String {
    let not = |path: &PathBuf| format!("(require-not (subpath {}))", sbpl_string(path));
    let mut writable: Vec<String> = scope.read_write.iter().map(not).collect();
    writable.push("(require-not (subpath \"/dev\"))".to_string());
    let readable: Vec<String> = scope
        .read_only
        .iter()
        .chain(&scope.read_write)
        .map(not)
        .collect();
    let private: Vec<String> = MACOS_PRIVATE_ROOTS
        .iter()
        .map(PathBuf::from)
        .chain(scope.protected.iter().cloned())
        .map(|path| format!("(subpath {})", sbpl_string(&path)))
        .collect();
    format!(
        "(version 1)\n\
         (allow default)\n\
         (deny file-write* (require-all {}))\n\
         (deny file-read-data (require-all (require-any {}) {}))\n\
         (deny signal)\n\
         (allow signal (target same-sandbox))\n",
        writable.join(" "),
        private.join(" "),
        readable.join(" "),
    )
}

/// The command that starts `command` inside the scope, where the scope is
/// enforced by a system tool. Elsewhere the command is returned unchanged
/// and the scope is enforced by `enforce` in the child.
pub fn wrap(scope: &FileScope, command: &[String]) -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return command.to_vec();
    }
    let mut argv = vec![
        SANDBOX_EXEC.to_string(),
        "-p".to_string(),
        macos_profile(scope),
    ];
    argv.extend_from_slice(command);
    argv
}

/// Enforces a prepared scope on the calling process.
pub fn enforce(prepared: &mut Prepared) -> io::Result<()> {
    prepared.enforce()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_profile_names_every_path_and_escapes_them() {
        let scope = FileScope {
            read_only: vec![PathBuf::from("/nonexistent/tools")],
            read_write: vec![PathBuf::from("/nonexistent/my \"work\"")],
            protected: vec![PathBuf::from("/nonexistent/state")],
        };
        let profile = macos_profile(&scope);
        assert!(profile.starts_with("(version 1)\n(allow default)\n"));
        assert!(profile.contains(
            r#"(deny file-write* (require-all (require-not (subpath "/nonexistent/my \"work\"")) (require-not (subpath "/dev"))))"#
        ), "{profile}");
        assert!(profile.contains(
            r#"(deny file-read-data (require-all (require-any (subpath "/Users") (subpath "/Volumes") (subpath "/private/tmp") (subpath "/private/var/folders") (subpath "/nonexistent/state")) (require-not (subpath "/nonexistent/tools")) (require-not (subpath "/nonexistent/my \"work\""))))"#
        ), "{profile}");
        assert!(profile.ends_with("(deny signal)\n(allow signal (target same-sandbox))\n"));
        // Balanced, so the profile at least parses as a list of forms.
        let depth = profile.chars().fold(0i32, |depth, c| match c {
            '(' => depth + 1,
            ')' => depth - 1,
            _ => depth,
        });
        assert_eq!(depth, 0);
        // Off macOS the command is left alone.
        let command = vec!["sh".to_string()];
        if !cfg!(target_os = "macos") {
            assert_eq!(wrap(&scope, &command), command);
        }
    }

    #[test]
    fn detects_paths_that_would_expose_protected_state() {
        let mut scope = FileScope::system();
        let state = Path::new("/home/alex/.local/state/killhook");
        assert_eq!(scope.exposes(state), None);

        scope.read_write.push(PathBuf::from("/home/alex/project"));
        assert_eq!(scope.exposes(state), None);

        // An ancestor of the state directory exposes it.
        scope.read_only.push(PathBuf::from("/home/alex"));
        assert_eq!(scope.exposes(state), Some(Path::new("/home/alex")));

        // So does a path inside it.
        let inside = FileScope {
            read_only: vec![],
            read_write: vec![PathBuf::from("/home/alex/.local/state/killhook/latches")],
            protected: vec![],
        };
        assert!(inside.exposes(state).is_some());

        // A sibling with a longer name does not.
        let sibling = FileScope {
            read_only: vec![PathBuf::from("/home/alex/.local/state/killhook2")],
            read_write: vec![],
            protected: vec![],
        };
        assert_eq!(sibling.exposes(state), None);
    }
}
