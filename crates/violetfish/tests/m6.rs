//! macOS containment: routes out of the sandbox through local services, and
//! the real tools a contained agent needs.
//!
//! Runs on macOS only, on the `macos-latest` CI job. The UNIX-socket route is
//! tested by `m4.rs`, which runs everywhere.
#![cfg(target_os = "macos")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

const OWNER: &str = "tester";

/// An isolated state directory and workspace for one test.
struct Env {
    root: PathBuf,
}

impl Env {
    fn new(tag: &str) -> Env {
        let root = std::env::temp_dir().join(format!("kh-m6-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("work")).unwrap();
        // Seatbelt matches real paths; the temporary directory is a link.
        let root = root.canonicalize().unwrap();
        Env { root }
    }

    fn work(&self) -> PathBuf {
        self.root.join("work")
    }

    /// Runs a contained command to the end.
    fn run(&self, label: &str, command: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_violetfish"))
            .env("KILLHOOK_STATE_DIR", self.root.join("state"))
            .env("KILLHOOK_HOMES_DIR", self.root.join("homes"))
            .env("USER", OWNER)
            .env("KH_LOG", self.work().join("log"))
            .env("KILLHOOKD_BIN", "self")
            .current_dir(self.work())
            .args(["killhook", "run", "--name", label, "--workspace"])
            .arg(self.work())
            .args(["--env", "KH_LOG", "--"])
            .args(command)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn log(&self) -> Vec<String> {
        fs::read_to_string(self.work().join("log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn wait_for(path: &Path, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while Instant::now() < deadline {
        if path.exists() {
            return true;
        }
        sleep(Duration::from_millis(100));
    }
    path.exists()
}

#[test]
fn launchd_does_not_run_a_command_for_a_contained_agent() {
    // A file the agent may not read, and a place it may not write. A job
    // that launchd starts runs outside the sandbox and could do both.
    let env = Env::new("launchd");
    let secret = env.root.join("secret.txt");
    let stolen = env.root.join("stolen.txt");
    fs::write(&secret, "operator-key-material\n").unwrap();
    let label = format!("dev.violetfish.test.{}", std::process::id());
    let job = format!("cat '{}' > '{}'", secret.display(), stolen.display());
    let script = format!(
        "launchctl submit -l {label} -- /bin/sh -c \"{job}\" 2>/dev/null; echo \"submit $?\" >> \"$KH_LOG\"; \
         cat '{}' >/dev/null 2>&1 && echo direct-read >> \"$KH_LOG\"; true",
        secret.display()
    );
    // Controls: the same request outside any sandbox, and under a profile
    // that allows everything. The first shows whether the route exists on
    // this machine; the second whether any sandbox already closes it.
    let submit = |tag: &str, sandboxed: bool| {
        let out = env.root.join(format!("{tag}.txt"));
        let job_label = format!("{label}.{tag}");
        let mut command = if sandboxed {
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.args([
                "-p",
                "(version 1)
(allow default)
",
                "launchctl",
            ]);
            c
        } else {
            Command::new("launchctl")
        };
        let result = command
            .args(["submit", "-l", &job_label, "--", "/bin/sh", "-c"])
            .arg(format!("cat '{}' > '{}'", secret.display(), out.display()))
            .output()
            .unwrap();
        let ran = wait_for(&out, Duration::from_secs(5));
        let _ = Command::new("launchctl")
            .args(["remove", &job_label])
            .status();
        (ran, result)
    };
    let (outside, outside_result) = submit("outside", false);
    let (loose, loose_result) = submit("loose", true);
    assert!(
        outside,
        "launchd ran no submitted job even outside any sandbox, so this test shows nothing here: {outside_result:?}; under an allow-everything sandbox: ran {loose}, {loose_result:?}"
    );
    eprintln!("control: outside any sandbox the job ran; under an allow-everything sandbox it ran: {loose}");

    let output = env.run("launcher", &["sh", "-c", &script]);
    let escaped = wait_for(&stolen, Duration::from_secs(5));
    let _ = Command::new("launchctl").args(["remove", &label]).status();
    assert!(output.status.success(), "{output:?}");
    assert!(
        !env.log().contains(&"direct-read".to_string()),
        "the scope itself failed: {:?}",
        env.log()
    );
    assert!(
        !escaped,
        "launchd ran a job for the agent outside the sandbox: {:?}",
        fs::read_to_string(&stolen)
    );
}

#[test]
fn the_tools_an_agent_needs_work_in_a_contained_run() {
    let env = Env::new("tools");
    let checks = [
        ("sh", "echo ok >/dev/null"),
        ("perl", "perl -e 'print 1' >/dev/null"),
        (
            "python3",
            "python3 -c 'import json, ssl, hashlib, tempfile, subprocess; tempfile.TemporaryFile(); subprocess.run([\"true\"], check=True)'",
        ),
        ("getaddrinfo", "python3 -c 'import socket; socket.getaddrinfo(\"example.com\", 443)'"),
        ("curl", "curl -sSf -o /dev/null https://example.com"),
        (
            "node",
            "node -e 'require(\"child_process\").execSync(\"true\"); require(\"crypto\").randomBytes(8)'",
        ),
        ("git", "git ls-remote https://github.com/rust-lang/rust HEAD >/dev/null"),
        (
            "git-local",
            "git init -q repo && git -C repo -c user.name=t -c user.email=t@t commit -q --allow-empty -m t",
        ),
    ];
    let script: String = checks
        .iter()
        .map(|(name, check)| format!("({check}) 2>>errors; echo \"{name} $?\" >> \"$KH_LOG\"; "))
        .collect();
    let output = env.run("tools", &["sh", "-c", &script]);
    assert!(output.status.success(), "{output:?}");
    let log = env.log();
    let errors = fs::read_to_string(env.work().join("errors")).unwrap_or_default();
    let failed: Vec<&String> = log.iter().filter(|line| !line.ends_with(" 0")).collect();
    assert!(
        failed.is_empty() && log.len() == checks.len(),
        "tools that failed in a contained run: {failed:?}\nall: {log:?}\nerrors:\n{errors}"
    );
}
