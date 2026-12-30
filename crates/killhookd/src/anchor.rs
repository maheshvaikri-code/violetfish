//! The anchor: `vf killhook run` stays above the supervisor instead of
//! replacing itself with it, so that a run fails closed if its supervisor
//! dies (D-59).
//!
//! The anchor starts the supervisor with one end of a pipe. While the run
//! lasts the supervisor writes, in observed tracking, the processes it is
//! tracking, each with its start time. Before it exits, however the run
//! ends, it writes `finished`. If the pipe closes without `finished`, the
//! supervisor died: the anchor kills what it can find of the run, latches the
//! name as severed, and writes a report with result `severed`, because it
//! cannot confirm a stop as a supervisor can (D-99).
//!
//! On Linux both processes hold the subreaper role. The supervisor's comes
//! first, so orphans go to it while it lives; they fall to the anchor only
//! when the supervisor is gone. Elsewhere the anchor uses the tracked list,
//! and kills a listed process only if its start time still matches, so a
//! reused process id is never killed; and, at the moment it acts, it finds
//! every process whose environment holds the run's marker, which finds a
//! process started after the last list (D-71).
//!
//! The supervisor is not restarted: a new one could not recover the agent's
//! processes.
//!
//! With `KILLHOOK_SYSTEMD=1` (D-60) the supervisor is instead the main
//! process of a systemd user service of its own, and the user manager kills
//! the service's control group when it exits, even if the anchor died too.
//! The anchor then holds a socket rather than a pipe: the service does not
//! inherit the anchor's descriptors. Over it go the run's environment, the
//! `finished` marker, and the terminal signals the anchor receives. The
//! service's stop command, not the anchor, records a lost supervisor.
//!
//! With level `kill` the service also has systemd's own watchdog (D-239),
//! fed by the supervisor's beats, so that a supervisor that stops beating
//! is killed with its control group even when the anchor is gone too. The
//! stop command then records the watchdog's kill.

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
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

/// The variable that gives the supervisor its end of the anchor's pipe.
pub const FD_VARIABLE: &str = "KILLHOOK_ANCHOR_FD";

/// Under systemd (D-60): the anchor's socket, the one variable passed into
/// the service.
pub const SOCKET_VARIABLE: &str = "KILLHOOK_ANCHOR_SOCKET";

/// Set to 1 to run the supervisor as a systemd user service (D-60).
pub const SYSTEMD_VARIABLE: &str = "KILLHOOK_SYSTEMD";

/// The rule named in the order and report the anchor writes.
pub const RULE: &str = "supervisor-lost";

/// The signals a supervisor ignores, and so the anchor too: the operator's
/// terminal signals reach the agent, not the processes standing above it.
const IGNORED: [i32; 4] = [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM];

/// How long the anchor keeps killing what it finds of a lost run.
const KILL_WINDOW: Duration = Duration::from_secs(5);

/// How much longer than the interval systemd's own watchdog waits (D-239):
/// the anchor's kill window, so that an anchor that lives acts first.
pub const BACKSTOP_MARGIN: Duration = KILL_WINDOW;

/// The interval of systemd's own watchdog over the run's service (D-239):
/// for level `kill` only. A hold has no backstop, since systemd's watchdog
/// can only end a service, not freeze part of it.
#[cfg(target_os = "linux")]
fn backstop_interval(run: &Run) -> Option<Duration> {
    run.watchdog
        .as_ref()
        .filter(|config| config.level == killhook_proto::Level::Kill)
        .map(|config| config.interval)
}

// ---- The supervisor's side ----

static PIPE: OnceLock<Mutex<Option<File>>> = OnceLock::new();
static ATTACHED: std::sync::Once = std::sync::Once::new();
static IN_SERVICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this supervisor runs in a systemd service under an anchor (D-60).
pub fn in_service() -> bool {
    IN_SERVICE.load(std::sync::atomic::Ordering::Relaxed)
}

/// Present while a supervisor in a service is supervising its run, and
/// removed on every way it ends the run as meant. The service's stop
/// command finds it only after a lost supervisor. Not the run's record:
/// `status` removes a record whose supervisor is gone.
pub fn live_marker(paths: &Paths, run_id: &str) -> std::path::PathBuf {
    paths.runs().join(format!("{run_id}.live"))
}

fn pipe() -> &'static Mutex<Option<File>> {
    PIPE.get_or_init(|| Mutex::new(None))
}

/// Takes the supervisor's end of the pipe from the environment, if it was
/// started by an anchor, and keeps it from any process the supervisor
/// starts. Under systemd (D-60) connects to the anchor's socket instead and
/// takes the whole environment from it. Call first thing, before anything
/// reads the environment; later calls do nothing.
pub fn attach() {
    ATTACHED.call_once(|| {
        if let Some(path) = std::env::var_os(SOCKET_VARIABLE) {
            if let Err(e) = attach_socket(Path::new(&path)) {
                eprintln!(
                    "killhookd: cannot reach the anchor at {}: {e}",
                    path.to_string_lossy()
                );
                std::process::exit(1);
            }
        } else {
            attach_pipe();
        }
    });
}

/// The signals an anchor may ask the supervisor to pass on to the run, as a
/// terminal would have: to the supervisor's process group, which the
/// supervisor itself ignores them in.
const FORWARDED: [i32; 3] = [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP];

fn attach_socket(path: &Path) -> io::Result<()> {
    let stream = UnixStream::connect(path)?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let message: Value =
        serde_json::from_str(&first).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let env = message["env"]
        .as_object()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no environment"))?;
    // systemd's own watchdog (D-239), when the anchor set it: its socket is
    // taken from the service's environment now, before the run's replaces
    // it, so the agent never has it.
    if message["backstop"] == true {
        #[cfg(target_os = "linux")]
        {
            let notify = backstop::Notify::from_service_environment().map_err(|why| {
                io::Error::other(format!("the service's watchdog (D-239): {why}"))
            })?;
            notify.feed();
            *backstop::NOTIFY.lock().unwrap() = Some(notify);
        }
        #[cfg(not(target_os = "linux"))]
        return Err(io::Error::other(
            "the service's watchdog (D-239) is for Linux only",
        ));
    }
    // The service's own environment is the user manager's, not the run's:
    // the run's comes whole from the anchor, as it would through exec.
    for (name, _) in std::env::vars_os() {
        std::env::remove_var(name);
    }
    for (name, value) in env {
        if let Some(value) = value.as_str() {
            std::env::set_var(name, value);
        }
    }
    *pipe().lock().unwrap() = Some(File::from(OwnedFd::from(stream)));
    IN_SERVICE.store(true, std::sync::atomic::Ordering::Relaxed);
    thread::spawn(move || {
        for line in reader.lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(signal) = message["signal"].as_i64().map(|s| s as i32) {
                if FORWARDED.contains(&signal) {
                    // SAFETY: kill(2) on this process's own group.
                    unsafe { libc::kill(0, signal) };
                }
            }
        }
    });
    Ok(())
}

/// The anchor's process ID, when the supervisor was started by one through a
/// pipe; not under systemd, where the anchor is not the supervisor's parent.
static ANCHOR_PID: OnceLock<i32> = OnceLock::new();

/// The process ID of the anchor this supervisor is attached to by a pipe.
pub fn anchor_pid() -> Option<i32> {
    ANCHOR_PID.get().copied()
}

fn attach_pipe() {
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
    // SAFETY: getppid has no preconditions.
    let _ = ANCHOR_PID.set(unsafe { libc::getppid() });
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

/// Tells the anchor the supervisor runs and could start an order now: a
/// beat of the watchdog (D-232). Nothing else restarts its timer.
pub fn beat() {
    send(&json!({ "alive": true }));
    // And to systemd's watchdog, in systemd mode with level `kill`
    // (D-239), whether or not the anchor still listens.
    #[cfg(target_os = "linux")]
    if let Some(notify) = backstop::NOTIFY.lock().unwrap().as_ref() {
        notify.feed();
    }
}

/// systemd's own watchdog over the service (D-239): the supervisor, the
/// service's main process, sends `WATCHDOG=1` to the user manager's
/// `NOTIFY_SOCKET` with each beat. One datagram on a UNIX socket.
#[cfg(target_os = "linux")]
mod backstop {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    pub static NOTIFY: Mutex<Option<Notify>> = Mutex::new(None);

    pub struct Notify {
        socket: UnixDatagram,
        to: SocketAddr,
        warned: AtomicBool,
    }

    impl Notify {
        /// From the service's own environment, before it is replaced: the
        /// socket only if systemd names this process as the one it watches
        /// (`WATCHDOG_PID`), since with `NotifyAccess=main` it takes beats
        /// from the main process alone. The socket's address is a path or,
        /// starting with `@`, an abstract name.
        pub fn from_service_environment() -> Result<Notify, String> {
            let me = std::process::id().to_string();
            match std::env::var("WATCHDOG_PID") {
                Ok(pid) if pid == me => {}
                Ok(_) => {
                    return Err(
                        "systemd watches another process of the service, not this supervisor"
                            .to_string(),
                    )
                }
                Err(_) => return Err("systemd gave the service no watchdog".to_string()),
            }
            let path = std::env::var("NOTIFY_SOCKET")
                .map_err(|_| "systemd gave the service no NOTIFY_SOCKET".to_string())?;
            let to = if let Some(name) = path.strip_prefix('@') {
                SocketAddr::from_abstract_name(name.as_bytes())
            } else if path.starts_with('/') {
                SocketAddr::from_pathname(&path)
            } else {
                return Err("NOTIFY_SOCKET is neither a path nor an abstract name".to_string());
            }
            .map_err(|e| format!("NOTIFY_SOCKET cannot be used ({e})"))?;
            let socket = UnixDatagram::unbound()
                .map_err(|e| format!("no socket for NOTIFY_SOCKET ({e})"))?;
            Ok(Notify {
                socket,
                to,
                warned: AtomicBool::new(false),
            })
        }

        /// One beat to systemd's watchdog. A beat that cannot be sent is
        /// said once: the user manager kills the run if they stop.
        pub fn feed(&self) {
            if let Err(e) = self.socket.send_to_addr(b"WATCHDOG=1", &self.to) {
                if !self.warned.swap(true, Ordering::Relaxed) {
                    eprintln!(
                        "killhookd: warning: a beat to systemd's watchdog could not be sent ({e}); the user manager kills the run if none reaches it (D-239)"
                    );
                }
            }
        }
    }
}

/// Tells the anchor the run ended as the supervisor meant it to, and with
/// which exit status.
pub fn finished(exit: i32) {
    send(&json!({ "finished": true, "exit": exit }));
    *pipe().lock().unwrap() = None;
}

// ---- The anchor's side ----

/// What the anchor heard from the supervisor.
#[derive(Default)]
struct Heard {
    finished: bool,
    /// The run's exit status, as the supervisor gave it.
    exit: Option<i32>,
    /// Process id to start time, as last reported.
    members: BTreeMap<i32, String>,
}

/// The run the anchor stands above.
pub struct Run<'a> {
    pub paths: &'a Paths,
    pub name: &'a str,
    pub run_id: &'a str,
    /// Whether the agent has a file scope (Landlock), which keeps it from
    /// leaving its control group (D-60).
    pub contained: bool,
    /// The run's watchdog (D-230 to D-239), whose timer this anchor runs.
    /// None for the service's stop command.
    pub watchdog: Option<Arc<crate::watchdog::Config>>,
}

fn become_subreaper() {
    #[cfg(target_os = "linux")]
    // SAFETY: prctl with these arguments only sets a flag on this process.
    unsafe {
        libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    }
}

/// Starts the supervisor with `command` and waits for the run, returning
/// its exit status in shell convention. With `KILLHOOK_SYSTEMD=1` and a
/// reachable systemd user manager, the supervisor is the main process of a
/// user service of its own (D-60); otherwise it runs beneath this process
/// (D-59). Either way a supervisor that dies leaves the run failed closed,
/// and this returns 5.
pub fn run(command: Command, run: &Run) -> io::Result<i32> {
    if std::env::var(SYSTEMD_VARIABLE).as_deref() == Ok("1") {
        #[cfg(target_os = "linux")]
        match service::user_manager() {
            Ok(()) => {
                if !run.contained {
                    eprintln!(
                        "violetfish: warning: an uncontained agent can leave the service's control group, and then outlives the run if the anchor and the supervisor die together (D-60)"
                    );
                }
                return service::run(command, run);
            }
            Err(why) => eprintln!(
                "violetfish: warning: {SYSTEMD_VARIABLE} is set, but {why}; this run uses the anchor (D-59) instead"
            ),
        }
        #[cfg(not(target_os = "linux"))]
        eprintln!(
            "violetfish: warning: {SYSTEMD_VARIABLE} is set, but runs use systemd on Linux only; this run uses the anchor (D-59) instead"
        );
    }
    run_beneath(command, run)
}

/// Starts the supervisor beneath this process, waits for it, and returns
/// its exit status in shell convention. If it dies without finishing the
/// run, fails the run closed first and returns 5.
fn run_beneath(mut command: Command, run: &Run) -> io::Result<i32> {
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
    let watch = run.watchdog.as_ref().map(|config| {
        crate::watchdog::start(run.paths, run.name, run.run_id, None, Arc::clone(config))
    });
    let listener = {
        let heard = Arc::clone(&heard);
        let watch = watch.clone();
        thread::spawn(move || {
            for line in BufReader::new(File::from(read)).lines() {
                let Ok(line) = line else { break };
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                // Only a beat restarts the watchdog's timer (D-232).
                if message["alive"] == true {
                    if let Some(watch) = &watch {
                        watch.beat();
                    }
                    continue;
                }
                let mut heard = heard.lock().unwrap();
                if message["finished"] == true {
                    heard.finished = true;
                    heard.exit = message["exit"].as_i64().map(|exit| exit as i32);
                    if let Some(watch) = &watch {
                        watch.end();
                    }
                } else if let Some(members) = message["members"].as_array() {
                    heard.members = members
                        .iter()
                        .filter_map(|m| Some((m[0].as_i64()? as i32, m[1].as_str()?.to_string())))
                        .collect();
                }
            }
            // The channel closed: the supervisor finished or is gone, and is
            // not the watchdog's (D-231).
            if let Some(watch) = &watch {
                watch.end();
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
    // The watchdog ended the run itself (D-235): one order and one report,
    // which it writes; the run is not failed closed again.
    if let Some(watch) = watch.as_ref().filter(|watch| watch.killing()) {
        watch.wait_done();
        reap();
        return Ok(5);
    }
    let heard = heard.lock().unwrap();
    if heard.finished {
        // The status the supervisor gave, which is the one it exits with.
        return Ok(heard.exit.unwrap_or(if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else if libc::WIFSIGNALED(status) {
            128 + libc::WTERMSIG(status)
        } else {
            1
        }));
    }
    let why = if libc::WIFSIGNALED(status) {
        format!(
            "the supervisor was killed by signal {} before the run ended",
            libc::WTERMSIG(status)
        )
    } else {
        "the supervisor exited without ending the run".to_string()
    };
    fail_closed(run, &heard.members, &why, true);
    Ok(5)
}

/// The processes still to be stopped (D-71): every tracked process whose
/// start time still matches, and
///
/// * on Linux, everything beneath this process, where the run's processes
///   come when the supervisor is gone, because this process holds the
///   subreaper role;
/// * elsewhere, every process whose environment holds this run's marker,
///   found at the moment the anchor acts, so that a process started after
///   the supervisor's last list is found too. Orphans go to the system
///   there, so what is beneath this process is only its own helpers, such
///   as the `ps` that read the table, and is never counted.
///
/// The marker is matched in the environment only, never in arguments, and
/// never on this process or its parents.
fn remaining(members: &BTreeMap<i32, String>, run_id: &str) -> Vec<Proc> {
    let me = std::process::id() as i32;
    let table = procs::snapshot();
    let mut found: Vec<Proc> = if cfg!(target_os = "linux") {
        procs::descendants_in(&table, me)
            .into_iter()
            .filter(Proc::is_live)
            .collect()
    } else {
        let above = procs::ancestors_in(&table, me);
        procs::marked_in_environment(&table, crate::track::MARKER, run_id)
            .into_iter()
            .filter(|proc| proc.pid != me && proc.ppid != me && !above.contains(&proc.pid))
            .collect()
    };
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

/// Latches the name, writes an order and a `severed` report issued by rule,
/// and removes the lost supervisor's record and socket. With `stop`, the
/// anchor first stops what it can find of the run, and tells the user;
/// without, this is the service's stop command, and the run's processes are
/// already gone (systemd killed its control group).
fn fail_closed(run: &Run, members: &BTreeMap<i32, String>, why: &str, stop: bool) {
    let issued_ms = now_ms();
    let id = names::new_record_id("o");
    let reason = if stop {
        format!("{why}; the anchor stopped what it could find")
    } else {
        format!("{why}; systemd killed the run's control group")
    };
    // Latched first, so nothing starts under the name again unseen.
    // Severed, as the report says: without the supervisor nothing can
    // confirm the stop. `vf kill` on the other route latches the same name
    // severed (D-92), so whichever of the two writes last, the state is the
    // same (D-99).
    let order = json!({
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
    });
    // Carrying its order, unsigned, as a rule's are (D-259). A latch there
    // whose order the log lacks has it logged first (D-281); if the log
    // will not take it, that latch is set aside for `repair`, and the run
    // is latched severed all the same: the log does not stop a kill
    // (D-283).
    match latch::replace_setting_aside(
        run.paths,
        &Latch {
            name: run.name.to_string(),
            state: NameState::Severed,
            order: id.clone(),
            reason: reason.clone(),
            at: rfc3339(issued_ms),
        },
        Some(&latch::Carried::Record(order.clone())),
    ) {
        Ok(latch::Replaced::Written | latch::Replaced::SetAside(_)) => {
            if let Err(e) = latch::log_once(run.paths, run.name, &id, std::slice::from_ref(&order))
            {
                eprintln!(
                    "killhook: {}: latched severed, but the order {id} could not be written to the audit log ({e}); `vf killhook repair {}` writes it there from the latch",
                    run.name, run.name
                );
            }
        }
        Ok(latch::Replaced::Kept(_) | latch::Replaced::Busy) => {}
        Err(e) => {
            let logged = latch::log_once(run.paths, run.name, &id, std::slice::from_ref(&order));
            eprintln!(
                "killhook: {}: not latched severed ({e}); the order {id} {}",
                run.name,
                match logged {
                    Ok(_) => "was written to the audit log".to_string(),
                    Err(e) => format!("could not be written to the audit log either ({e})"),
                }
            );
        }
    }
    let mut stopped: Vec<i32> = Vec::new();
    let deadline = Instant::now() + KILL_WINDOW;
    let left = loop {
        if !stop {
            break Vec::new();
        }
        let live = remaining(members, run.run_id);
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
    // Each item is the anchor's own observation, "direct" (draft Section
    // 7.2), made within its kill window.
    let item = |pid: i32, stage: &str| {
        json!({
            "item": "location",
            "ref": format!("pid:{pid}"),
            "kind": "process",
            "stage": stage,
            "at": now_rfc3339(),
            "basis": "direct",
            "window_ms": KILL_WINDOW.as_millis() as u64,
        })
    };
    // A process signalled and then seen gone is confirmed. One still there
    // when the window ended is residual: "applied" if it was signalled, and
    // "delivered" if it was first seen in the last look, too late to signal.
    let mut items: Vec<Value> = stopped
        .iter()
        .filter(|pid| !left.iter().any(|p| p.pid == **pid))
        .map(|pid| item(*pid, "confirmed"))
        .collect();
    items.extend(left.iter().map(|p| {
        let stage = if stopped.contains(&p.pid) {
            "applied"
        } else {
            "delivered"
        };
        item(p.pid, stage)
    }));
    let mut report = json!({
            "type": "report",
            "v": PROTOCOL_VERSION,
            "id": names::new_report_id(),
            "order": id,
            "name": run.name,
            // No `issued_by`: a report has none (draft Section 7.4). The
            // order it names says it was issued by rule.
            "items": items,
            "residual": left
                .iter()
                .map(|p| {
                    json!({
                        "item": "location",
                        "ref": format!("pid:{}", p.pid),
                        "kind": "process",
                        "last_state": p.state.to_string(),
                        "why": "window-elapsed",
                    })
                })
                .collect::<Vec<_>>(),
            // Never "killed": without the supervisor nothing can confirm it.
            "result": "severed",
            "reported_by": format!(
                "{}@pid:{}",
                if stop { "anchor" } else { "stop-command" },
                std::process::id()
            ),
            "reported_at": now_rfc3339(),
    });
    // The calls the run had released, with the outcomes heard so far, and
    // no wait (D-120).
    if let Some(calls) = crate::calls::report_calls(run.paths, run.name, None) {
        report["calls"] = calls;
    }
    let _ = audit::append(run.paths, &report);
    // The run's record and socket belong to a supervisor that is gone.
    let _ = std::fs::remove_file(run.paths.run_record(run.run_id));
    let _ = std::fs::remove_file(run.paths.run_socket(run.run_id));
    if !stop {
        // The anchor, if it lives, tells the user.
        return;
    }
    eprintln!(
        "killhook: {} lost its supervisor: {why}. {} process(es) stopped, {} left; the name is latched as severed (order {id}). Reset it with: violetfish killhook reset {} --reason <text>",
        run.name,
        stopped.len(),
        left.len(),
        run.name
    );
}

/// The watchdog's count of the supervisor's silence (D-232,
/// `docs/WATCHDOG.md` part 3.4): the time since the supervisor's last
/// beat, less the time in which the anchor itself did not run. The timer
/// thread wakes every `period`; a wake more than 1 s late adds only
/// `period`, and a beat sets the count to zero.
///
/// The lateness taken to be time the anchor did not run: the job stopped,
/// the machine suspended, or the anchor not scheduled.
const LATE: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub struct Silence {
    period: Duration,
    counted: Duration,
}

impl Silence {
    /// A count for a timer thread that wakes every `period`.
    pub fn new(period: Duration) -> Silence {
        Silence {
            period,
            counted: Duration::ZERO,
        }
    }

    /// A wake of the timer thread, `since` after its last wake. A late
    /// wake never restarts the count: it adds the period, and leaves out
    /// only its lateness.
    pub fn wake(&mut self, since: Duration) {
        self.counted += if since > self.period + LATE {
            self.period
        } else {
            since
        };
    }

    /// A beat from the supervisor.
    pub fn beat(&mut self) {
        self.counted = Duration::ZERO;
    }

    /// The silence counted so far.
    pub fn counted(&self) -> Duration {
        self.counted
    }
}

/// The service's stop command under systemd (D-60), run by the user manager
/// after the supervisor's process has exited and its control group has been
/// killed. A supervisor that ended the run as meant removed its live marker
/// first, so a marker still present means the supervisor was lost: the name
/// is latched as severed and the loss recorded, here, by whoever removes the
/// marker, so once. This holds even if the anchor died with the supervisor.
///
/// `watchdog` is the run's interval when the service has systemd's own
/// watchdog (D-239). If that is what stopped it, as the user manager says
/// in `SERVICE_RESULT`, the loss is recorded as the watchdog's kill, an
/// order the Warden key signs, in place of `supervisor-lost`. If the Warden
/// key cannot be read, it is recorded by rule as before, and the reason
/// says why.
pub fn lost(paths: &Paths, name: &str, run_id: &str, watchdog: Option<Duration>) {
    if std::fs::remove_file(live_marker(paths, run_id)).is_err() {
        return;
    }
    let by_watchdog = std::env::var("SERVICE_RESULT").as_deref() == Ok("watchdog");
    let mut why = "the supervisor's service stopped before the run ended".to_string();
    if let Some(interval) = watchdog.filter(|_| by_watchdog) {
        match crate::warden::existing(paths) {
            Ok(Some(key)) => {
                crate::watchdog::backstop(paths, name, run_id, interval, &key);
                return;
            }
            Ok(None) => {
                why = format!(
                    "{}; the Warden key is gone, so this order is by rule",
                    backstop_why(interval)
                )
            }
            Err(e) => {
                why = format!(
                    "{}; the Warden key cannot be read ({e}), so this order is by rule",
                    backstop_why(interval)
                )
            }
        }
    }
    let run = Run {
        paths,
        name,
        run_id,
        contained: true,
        watchdog: None,
    };
    fail_closed(&run, &BTreeMap::new(), &why, false);
}

/// Why systemd's watchdog stopped the service (D-239).
fn backstop_why(interval: Duration) -> String {
    format!(
        "systemd's watchdog had no word from the supervisor for {} ms",
        (interval + BACKSTOP_MARGIN).as_millis()
    )
}

/// The supervisor as the main process of a systemd user service of its
/// own (D-60), with `KillMode=control-group` and `Restart=no`: when it
/// exits, however it exits, the user manager kills every process left in
/// the service's control group.
#[cfg(target_os = "linux")]
mod service {
    use super::*;
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicI32, Ordering};

    /// How long the supervisor has to reach the anchor once its service
    /// starts.
    const CONNECT_WITHIN: Duration = Duration::from_secs(30);

    /// Whether a user manager can take a service now.
    pub fn user_manager() -> Result<(), String> {
        let output = Command::new("systemctl")
            .args(["--user", "is-system-running"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|e| format!("systemctl cannot be run ({e})"))?;
        match String::from_utf8_lossy(&output.stdout).trim() {
            "running" | "degraded" => Ok(()),
            "" => Err("no systemd user manager is reachable".to_string()),
            state => Err(format!("the systemd user manager is {state}")),
        }
    }

    /// One argument of a command line in a unit property, quoted as systemd
    /// reads it.
    fn quoted(arg: &str) -> String {
        if !arg.is_empty()
            && arg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-=:,+@".contains(c))
        {
            return arg.to_string();
        }
        format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
    }

    static SIGNALS: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn on_signal(signal: libc::c_int) {
        let fd = SIGNALS.load(Ordering::Relaxed);
        if fd >= 0 {
            let byte = signal as u8;
            // SAFETY: write(2) is async-signal-safe; one byte from a local.
            unsafe { libc::write(fd, (&raw const byte).cast(), 1) };
        }
    }

    /// Whether the process at the other end of `stream` is this user's and
    /// runs in `unit`: only the run's own supervisor is given its
    /// environment.
    fn in_unit(stream: &UnixStream, unit: &str) -> bool {
        // SAFETY: getsockopt fills a ucred of the size given.
        let peer = unsafe {
            let mut cred: libc::ucred = std::mem::zeroed();
            let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            let got = libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&raw mut cred).cast(),
                &mut len,
            );
            (got == 0 && cred.uid == libc::getuid()).then_some(cred.pid)
        };
        let suffix = format!("/{unit}");
        peer.and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok())
            .is_some_and(|cgroup| cgroup.lines().any(|line| line.ends_with(&suffix)))
    }

    fn stop(unit: &str) {
        let _ = Command::new("systemctl")
            .args(["--user", "kill", "--signal=SIGKILL", unit])
            .stderr(Stdio::null())
            .status();
    }

    /// Waits until the user manager has finished with `unit`, its stop
    /// command included.
    fn settled(unit: &str) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            let state = Command::new("systemctl")
                .args(["--user", "is-active", unit])
                .stderr(Stdio::null())
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .unwrap_or_default();
            if !matches!(
                state.as_str(),
                "active" | "activating" | "deactivating" | "reloading"
            ) {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn run(command: Command, run: &Run) -> io::Result<i32> {
        let unit = format!("killhook-{}.service", run.run_id);
        let path = run.paths.sock.join(format!("{}.anchor", run.run_id));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        let result = serve(command, run, &unit, &path, &listener);
        let _ = std::fs::remove_file(&path);
        result
    }

    fn serve(
        command: Command,
        run: &Run,
        unit: &str,
        path: &Path,
        listener: &UnixListener,
    ) -> io::Result<i32> {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        // The run's whole environment goes over the socket, never into the
        // service's definition, which the user manager writes to disk and
        // shows to any process of the user.
        let env: serde_json::Map<String, Value> = command
            .get_envs()
            .filter_map(|(name, value)| {
                Some((name.to_str()?.to_string(), Value::from(value?.to_str()?)))
            })
            .collect();
        let me = std::env::current_exe()?;
        // systemd's own watchdog, for level `kill` only (D-239): the
        // interval, which the stop command names in its order.
        let backstop = backstop_interval(run);
        let mut hook: Vec<String> = [
            me.to_string_lossy().as_ref(),
            "__lost",
            "--state-dir",
            run.paths.state.to_string_lossy().as_ref(),
            "--sock-dir",
            run.paths.sock.to_string_lossy().as_ref(),
            "--name",
            run.name,
            "--run-id",
            run.run_id,
        ]
        .iter()
        .map(|arg| quoted(arg))
        .collect();
        if let Some(interval) = backstop {
            hook.push("--watchdog".to_string());
            hook.push(interval.as_millis().to_string());
        }
        let mut service = Command::new("systemd-run");
        service
            .args(["--user", "--quiet", "--wait", "--collect"])
            // A terminal of its own, relayed, when this one has a terminal;
            // the same descriptors otherwise.
            .args(["--pty", "--pipe"])
            .arg("--expand-environment=no")
            // This directory, if it still exists when a command starts: the
            // stop command must run even after the workspace is removed.
            .arg("-p")
            .arg(format!(
                "WorkingDirectory=-{}",
                std::env::current_dir()?.display()
            ))
            .arg(format!("--unit={unit}"))
            .args(["-p", "KillMode=control-group", "-p", "Restart=no"])
            .arg("-p")
            .arg(format!("ExecStopPost=:{}", hook.join(" ")));
        if let Some(interval) = backstop {
            // Fed by the supervisor's beats; 5 s longer than the anchor's
            // timer, its kill window, so that a living anchor acts first.
            service.args([
                "-p",
                &format!("WatchdogSec={}ms", (interval + BACKSTOP_MARGIN).as_millis()),
                "-p",
                "NotifyAccess=main",
                "-p",
                "WatchdogSignal=SIGKILL",
            ]);
        }
        service
            .arg("-E")
            .arg(format!("{SOCKET_VARIABLE}={}", path.display()))
            .arg("--")
            .arg(command.get_program())
            .args(command.get_args());

        // The terminal's signals reach this process, not the service: they
        // are passed on to the supervisor, which gives them to the run as
        // the terminal would have. SIGTERM to this process stays ignored.
        let mut ends = [0i32; 2];
        // SAFETY: `ends` has room for the two descriptors.
        if unsafe { libc::pipe2(ends.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: pipe2() just returned these two descriptors, owned here.
        let (signals_in, signals_out) =
            unsafe { (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1])) };
        // Kept open for the life of this process, so the handler never
        // writes to a descriptor reused for something else.
        SIGNALS.store(signals_out.into_raw_fd(), Ordering::Relaxed);
        // SAFETY: setting dispositions; the handler only writes one byte.
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
            for signal in FORWARDED {
                libc::signal(signal, on_signal as *const () as libc::sighandler_t);
            }
        }

        let mut child = service.spawn()?;
        let deadline = Instant::now() + CONNECT_WITHIN;
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) if in_unit(&stream, unit) => break stream,
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            // The service ended before its supervisor reached this point: the
            // agent never started, and systemd-run has said why.
            if let Some(status) = child.try_wait()? {
                return Ok(status.code().unwrap_or(1));
            }
            if Instant::now() >= deadline {
                stop(unit);
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("the supervisor did not start in {unit}"),
                ));
            }
            thread::sleep(Duration::from_millis(10));
        };
        stream.set_nonblocking(false)?;
        let writer = Arc::new(Mutex::new(stream.try_clone()?));
        writeln!(
            writer.lock().unwrap(),
            "{}",
            json!({ "env": env, "backstop": backstop.is_some() })
        )?;

        {
            let writer = Arc::clone(&writer);
            thread::spawn(move || {
                let mut signals = File::from(signals_in);
                let mut byte = [0u8; 1];
                while let Ok(1) = io::Read::read(&mut signals, &mut byte) {
                    let _ = writeln!(writer.lock().unwrap(), "{}", json!({ "signal": byte[0] }));
                }
            });
        }

        // The run lasts as long as the supervisor holds its end. The
        // watchdog's timer counts from its first beat on.
        let watch = run.watchdog.as_ref().map(|config| {
            crate::watchdog::start(
                run.paths,
                run.name,
                run.run_id,
                Some(unit.to_string()),
                Arc::clone(config),
            )
        });
        let mut heard = Heard::default();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if message["alive"] == true {
                if let Some(watch) = &watch {
                    watch.beat();
                }
            } else if message["finished"] == true {
                heard.finished = true;
                heard.exit = message["exit"].as_i64().map(|exit| exit as i32);
            }
        }
        if let Some(watch) = &watch {
            watch.end();
        }
        let status = child.wait()?;
        settled(unit);
        if heard.finished {
            return Ok(heard.exit.or(status.code()).unwrap_or(1));
        }
        if let Some(watch) = watch.as_ref().filter(|watch| watch.killing()) {
            watch.wait_done();
            return Ok(5);
        }
        // The supervisor was lost. The user manager has killed the service's
        // control group, and its stop command has latched the name.
        eprintln!(
            "killhook: {} lost its supervisor; systemd killed its service {unit}, and the name is latched as severed. Reset it with: violetfish killhook reset {} --reason <text>",
            run.name, run.name
        );
        Ok(5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests' timer: 2 000 ms, so the timer thread wakes every 200 ms,
    /// a tenth of it (`docs/WATCHDOG.md` part 3.4).
    const PERIOD: Duration = Duration::from_millis(200);
    const INTERVAL: Duration = Duration::from_millis(2000);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// W25 (D-232): a wake on time, or less than 1 s late, adds the time
    /// since the last wake.
    #[test]
    fn w25_a_wake_on_time_or_less_than_1_s_late_counts_in_full() {
        let mut silence = Silence::new(PERIOD);
        silence.wake(PERIOD);
        assert_eq!(silence.counted(), PERIOD);
        silence.wake(PERIOD + ms(900));
        assert_eq!(silence.counted(), PERIOD * 2 + ms(900));
    }

    /// W25 (D-232, the owner's change of 28 December): a wake more than
    /// 1 s late adds only the wake period, and keeps what was counted
    /// before it: it never restarts the timer.
    #[test]
    fn w25_a_wake_more_than_1_s_late_adds_only_the_period_and_keeps_the_count() {
        let mut silence = Silence::new(PERIOD);
        silence.wake(PERIOD);
        silence.wake(PERIOD);
        silence.wake(PERIOD + ms(1500));
        assert_eq!(silence.counted(), PERIOD * 3);
        silence.wake(PERIOD + ms(31_000));
        assert_eq!(silence.counted(), PERIOD * 4);
    }

    /// W25: a beat sets the count to zero.
    #[test]
    fn w25_a_beat_sets_the_silence_to_zero() {
        let mut silence = Silence::new(PERIOD);
        silence.wake(PERIOD);
        silence.wake(PERIOD);
        assert_eq!(silence.counted(), PERIOD * 2);
        silence.beat();
        assert_eq!(silence.counted(), Duration::ZERO);
        silence.wake(PERIOD);
        assert_eq!(silence.counted(), PERIOD);
    }

    /// W25: with every wake late, the count still reaches the interval,
    /// after the interval divided by the period: 10 wakes here.
    #[test]
    fn w25_with_every_wake_late_the_count_reaches_the_interval_after_ten_wakes() {
        let mut silence = Silence::new(PERIOD);
        for _ in 0..9 {
            silence.wake(PERIOD + ms(1500));
        }
        assert!(silence.counted() < INTERVAL, "{:?}", silence.counted());
        silence.wake(PERIOD + ms(1500));
        assert!(silence.counted() >= INTERVAL, "{:?}", silence.counted());
    }
}
