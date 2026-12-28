//! Where state, sockets and the audit log live.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Resolved locations for one user.
#[derive(Debug, Clone)]
pub struct Paths {
    pub state: PathBuf,
    pub sock: PathBuf,
}

impl Paths {
    /// Resolves from the environment.
    ///
    /// `KILLHOOK_STATE_DIR` overrides everything and also holds the sockets,
    /// which is what tests use.
    pub fn resolve() -> io::Result<Paths> {
        if let Some(dir) = std::env::var_os("KILLHOOK_STATE_DIR") {
            let state = PathBuf::from(dir);
            let sock = state.join("sock");
            return Ok(Paths { state, sock });
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        let state = if cfg!(target_os = "macos") {
            home.join("Library/Application Support/killhook")
        } else if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
            PathBuf::from(xdg).join("killhook")
        } else {
            home.join(".local/state/killhook")
        };
        let sock = match std::env::var_os("XDG_RUNTIME_DIR") {
            Some(runtime) if !cfg!(target_os = "macos") => PathBuf::from(runtime).join("killhook"),
            _ => state.join("sock"),
        };
        Ok(Paths { state, sock })
    }

    /// Builds from explicit directories, as the supervisor does.
    pub fn from_dirs(state: &Path, sock: &Path) -> Paths {
        Paths {
            state: state.to_path_buf(),
            sock: sock.to_path_buf(),
        }
    }

    pub fn runs(&self) -> PathBuf {
        self.state.join("runs")
    }

    pub fn latches(&self) -> PathBuf {
        self.state.join("latches")
    }

    /// Records of throttle orders, which are not latches (item X2, D-188).
    pub fn throttles(&self) -> PathBuf {
        self.state.join("throttles")
    }

    pub fn audit(&self) -> PathBuf {
        self.state.join("audit.jsonl")
    }

    pub fn run_record(&self, run_id: &str) -> PathBuf {
        self.runs().join(format!("{run_id}.json"))
    }

    pub fn run_socket(&self, run_id: &str) -> PathBuf {
        self.sock.join(format!("{run_id}.sock"))
    }

    /// Creates the directories with owner-only permissions.
    pub fn ensure(&self) -> io::Result<()> {
        for dir in [&self.state, &self.sock, &self.runs(), &self.latches()] {
            fs::create_dir_all(dir)?;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}
