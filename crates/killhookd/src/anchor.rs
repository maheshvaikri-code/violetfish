//! The anchor: `vf killhook run` stays above the supervisor instead of
//! replacing itself with it, so that a run fails closed if its supervisor
//! dies (D-59).
//!
//! The anchor starts the supervisor with one end of a pipe. While the run
//! lasts the supervisor writes, in observed tracking, the processes it is
//! tracking, each with its start time. Before it exits, however the run
//! ends, it writes `finished`. If the pipe closes without `finished`, the
//! supervisor died: the anchor kills what it can find of the run, latches the
//! name as killed, and writes a report with result `severed`, because it
//! cannot confirm a stop as a supervisor can.
//!
//! On Linux both processes hold the subreaper role. The supervisor's comes
//! first, so orphans go to it while it lives; they fall to the anchor only
//! when the supervisor is gone. Elsewhere the anchor relies on the tracked
//! list, and kills a process only if its start time still matches, so a
//! reused process id is never killed.
//!
//! The supervisor is not restarted: a new one could not recover the agent's
//! processes.

use crate::audit;
use crate::latch::{self, Latch};
use crate::names;
use crate::paths::Paths;
use crate::procs::{self, Proc};
use crate::util::{now_ms, now_rfc3339, rfc3339};
use killhook_proto::{NameState, PROTOCOL_VERSION};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// The variable that gives the supervisor its end of the anchor's pipe.
pub const FD_VARIABLE: &str = "KILLHOOK_ANCHOR_FD";

/// The rule named in the order and report the anchor writes.
pub const RULE: &str = "supervisor-lost";

/// The signals a supervisor ignores, and so the anchor too: the operator's
/// terminal signals reach the agent, not the processes standing above it.
const IGNORED: [i32; 4] = [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM];

/// How long the anchor keeps killing what it finds of a lost run.
const KILL_WINDOW: Duration = Duration::from_secs(5);

// ---- The supervisor's side ----

static PIPE: OnceLock<Mutex<Option<File>>> = OnceLock::new();

fn pipe() -> &'static Mutex<Option<File>> {
    PIPE.get_or_init(|| Mutex::new(None))
}

/// Takes the supervisor's end of the pipe from the environment, if it was
/// started by an anchor, and keeps it from any process the supervisor
/// starts. Call once, first thing.
pub fn attach() {
    let Some(fd) = std::env::var(FD_VARIABLE)
        .ok()
        .and_then(|value| value.parse::<i32>().ok())
    else {
        return;
    };
    // SAFETY: F_GETFD on any integer is harmless; an invalid one fails.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } < 0 {
        return;
    }
    // SAFETY: the anchor passed this descriptor for this process alone, and
    // nothing else here owns it.
    let file = unsafe { File::from_raw_fd(fd) };
    // SAFETY: setting close-on-exec on a descriptor this process owns.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    *pipe().lock().unwrap() = Some(file);
}

fn send(message: &Value) {
    if let Some(file) = pipe().lock().unwrap().as_mut() {
        let _ = writeln!(file, "{message}");
        let _ = file.flush();
    }
}

/// Tells the anchor which processes the run has, by id and start time.
pub fn report_members(members: &[(i32, String)]) {
    send(&json!({ "members": members }));
}

/// Tells the anchor the run ended as the supervisor meant it to.
pub fn finished() {
    send(&json!({ "finished": true }));
    *pipe().lock().unwrap() = None;
}

// ---- The anchor's side ----

/// What the anchor heard from the supervisor.
#[derive(Default)]
struct Heard {
    finished: bool,
    /// Process id to start time, as last reported.
    members: BTreeMap<i32, String>,
}

/// The run the anchor stands above.
pub struct Run<'a> {
    pub paths: &'a Paths,
    pub name: &'a str,
    pub run_id: &'a str,
}

fn become_subreaper() {
    #[cfg(target_os = "linux")]
    // SAFETY: prctl with these arguments only sets a flag on this process.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
}

/// Starts the supervisor with `command` beneath this process, waits for it,
/// and returns its exit status in shell convention. If it dies without
/// finishing the run, fails the run closed first and returns 5.
pub fn run(mut command: Command, run: &Run) -> io::Result<i32> {
    become_subreaper();
    for signal in IGNORED {
        // SAFETY: setting a signal to SIG_IGN is always safe.
        unsafe { libc::signal(signal, libc::SIG_IGN) };
    }
    let mut ends = [0i32; 2];
    // SAFETY: `ends` has room for the two descriptors.
    if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: pipe() just returned these two descriptors, owned here.
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
    for fd in [&read, &write] {
        // SAFETY: setting close-on-exec on descriptors this process owns.
        unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    let write_fd = write.as_raw_fd();
    command.env(FD_VARIABLE, write_fd.to_string());
    // SAFETY: the closure only clears close-on-exec on one descriptor, which
    // is async-signal-safe, so that the supervisor alone inherits it.
    unsafe {
        command.pre_exec(move || {
            libc::fcntl(write_fd, libc::F_SETFD, 0);
            Ok(())
        });
    }
    let mut child = command.spawn()?;
    let supervisor = child.id() as i32;
    drop(write);

    let heard = Arc::new(Mutex::new(Heard::default()));
    let listener = {
        let heard = Arc::clone(&heard);
        thread::spawn(move || {
            for line in BufReader::new(File::from(read)).lines() {
                let Ok(line) = line else { break };
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let mut heard = heard.lock().unwrap();
                if message["finished"] == true {
                    heard.finished = true;
                } else if let Some(members) = message["members"].as_array() {
                    heard.members = members
                        .iter()
                        .filter_map(|m| Some((m[0].as_i64()? as i32, m[1].as_str()?.to_string())))
                        .collect();
                }
            }
        })
    };

    // Wait for the supervisor, collecting any orphan handed to this process
    // on the way (in observed tracking the supervisor does not adopt them).
    let status = loop {
        let mut status = 0;
        // SAFETY: status points to a valid integer.
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid == supervisor {
            break status;
        }
        if pid < 0 {
            let _ = child.wait();
            break 0;
        }
    };
    let _ = listener.join();
    let heard = heard.lock().unwrap();
    if heard.finished {
        return Ok(if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else if libc::WIFSIGNALED(status) {
            128 + libc::WTERMSIG(status)
        } else {
            1
        });
    }
    let why = if libc::WIFSIGNALED(status) {
        format!(
            "the supervisor was killed by signal {} before the run ended",
            libc::WTERMSIG(status)
        )
    } else {
        "the supervisor exited without ending the run".to_string()
    };
    fail_closed(run, &heard.members, &why);
    Ok(5)
}

/// The processes still to be stopped: everything beneath this process
/// (on Linux, where they come to it), and every tracked process whose start
/// time still matches.
fn remaining(members: &BTreeMap<i32, String>) -> Vec<Proc> {
    let me = std::process::id() as i32;
    let mut found: Vec<Proc> = procs::descendants_in(&procs::snapshot(), me)
        .into_iter()
        .filter(Proc::is_live)
        .collect();
    if !members.is_empty() {
        for (proc, start) in procs::snapshot_with_start() {
            let tracked = members.get(&proc.pid) == Some(&start);
            if tracked && proc.is_live() && !found.iter().any(|p| p.pid == proc.pid) {
                found.push(proc);
            }
        }
    }
    found
}

fn reap() {
    loop {
        let mut status = 0;
        // SAFETY: status points to a valid integer.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid <= 0 {
            break;
        }
    }
}

fn fail_closed(run: &Run, members: &BTreeMap<i32, String>, why: &str) {
    let issued_ms = now_ms();
    let id = names::new_record_id("o");
    let reason = format!("{why}; the anchor stopped what it could find");
    // Latched first, so nothing starts under the name again unseen.
    let _ = latch::set(
        run.paths,
        &Latch {
            name: run.name.to_string(),
            state: NameState::Killed,
            order: id.clone(),
            reason: reason.clone(),
            at: rfc3339(issued_ms),
        },
    );
    let _ = audit::append(
        run.paths,
        &json!({
            "type": "order",
            "v": PROTOCOL_VERSION,
            "id": id,
            "target": run.name,
            "level": "kill",
            "reason": reason,
            "issued_by": { "type": "rule", "id": RULE },
            "issued_at": rfc3339(issued_ms),
            "expires_at": rfc3339(issued_ms + 300_000),
            "epoch": issued_ms,
            "require": "confirmed",
        }),
    );
    let mut stopped: Vec<i32> = Vec::new();
    let deadline = Instant::now() + KILL_WINDOW;
    let left = loop {
        let live = remaining(members);
        if live.is_empty() || Instant::now() >= deadline {
            break live;
        }
        for proc in &live {
            procs::signal(proc.pid, libc::SIGSTOP);
        }
        for proc in &live {
            procs::signal(proc.pid, libc::SIGKILL);
            if !stopped.contains(&proc.pid) {
                stopped.push(proc.pid);
            }
        }
        thread::sleep(Duration::from_millis(25));
        reap();
    };
    reap();
    let item = |pid: i32, stage: &str| {
        json!({
            "item": "location",
            "ref": format!("pid:{pid}"),
            "kind": "process",
            "stage": stage,
            "at": now_rfc3339(),
        })
    };
    let mut items: Vec<Value> = stopped
        .iter()
        .filter(|pid| !left.iter().any(|p| p.pid == **pid))
        .map(|pid| item(*pid, "terminated"))
        .collect();
    items.extend(left.iter().map(|p| item(p.pid, "residual")));
    let _ = audit::append(
        run.paths,
        &json!({
            "type": "report",
            "v": PROTOCOL_VERSION,
            "order": id,
            "name": run.name,
            "issued_by": { "type": "rule", "id": RULE },
            "items": items,
            "residual": left.iter().map(|p| item(p.pid, "residual")).collect::<Vec<_>>(),
            // Never "killed": without the supervisor nothing can confirm it.
            "result": "severed",
            "reported_by": format!("anchor@pid:{}", std::process::id()),
            "reported_at": now_rfc3339(),
        }),
    );
    // The run's record and socket belong to a supervisor that is gone.
    let _ = std::fs::remove_file(run.paths.run_record(run.run_id));
    let _ = std::fs::remove_file(run.paths.run_socket(run.run_id));
    eprintln!(
        "killhook: {} lost its supervisor: {why}. {} process(es) stopped, {} left; the name is latched as killed (order {id}). Reset it with: violetfish killhook reset {} --reason <text>",
        run.name,
        stopped.len(),
        left.len(),
        run.name
    );
}
