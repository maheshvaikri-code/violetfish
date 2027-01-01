//! The per-run supervisor.
//!
//! One supervisor process owns one run. It starts the agent, keeps every
//! descendant beneath itself, accepts orders on a private socket, and reports
//! what it observed. The agent is never asked to stop.

use crate::audit;
use crate::latch::{self, Latch};
use crate::names;
use crate::paths::Paths;
use crate::procs::{self, Proc};
use crate::proxy::{self, Proxy, Trip};
use crate::scope::{self, FileScope};
use crate::sign::{self, Role};
use crate::track::{self, Mode, Tracker};
use crate::util::{now_ms, now_rfc3339, parse_rfc3339, rfc3339};
use killhook_proto::{covers, is_anl_prefix, Level, NameState, PROTOCOL_VERSION};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long a kill may take before anything still alive is reported as residual.
pub(crate) const KILL_WINDOW: Duration = Duration::from_secs(5);
/// How long a hold may take to bring every process to a stop.
pub(crate) const HOLD_WINDOW: Duration = Duration::from_secs(2);
pub(crate) const POLL: Duration = Duration::from_millis(10);
/// How often the processes of registered children are re-read.
const MEMBERSHIP_POLL: Duration = Duration::from_millis(25);
/// How often the process table is re-read where the supervisor has to watch
/// for processes that detach. Each reading starts a `ps`.
const OBSERVED_POLL: Duration = Duration::from_millis(50);
/// Most children one run may register.
const MAX_CHILDREN: usize = 1024;
/// Most connections from outside any run served at once.
const MAX_OUTSIDERS: usize = 64;
/// Most connections from inside the run served at once.
const MAX_INSIDERS: usize = 8;

/// Everything the supervisor needs to start a run.
#[derive(Debug, Clone)]
pub struct RunSpec {
    pub name: String,
    pub run_id: String,
    pub workspace: PathBuf,
    pub command: Vec<String>,
    /// File scope for a contained run. `None` runs in Observed mode.
    pub scope: Option<FileScope>,
    /// Model proxy settings. `None` runs without a proxy.
    pub proxy: Option<proxy::Config>,
    /// Track processes by watching the process table even where the kernel
    /// could keep them beneath the supervisor. For testing that path.
    pub observe_processes: bool,
    /// A directory the agent can write to, in which to make the pipe that
    /// child agents register through. Used for contained runs on Linux,
    /// where the agent cannot reach the control socket.
    pub register_dir: Option<PathBuf>,
    /// The watchdog's interval (D-233): this supervisor beats to its anchor
    /// every third of it (D-232).
    pub watchdog_ms: u64,
    /// The level the anchor applies when the beats stop (D-234), recorded
    /// with the run.
    pub on_daemon_loss: Level,
}

/// The watchdog's interval when none is given (D-233, draft Section 6.4).
pub const DEFAULT_WATCHDOG_MS: u64 = 30_000;
/// The least interval `run --watchdog` takes (D-233).
pub const LEAST_WATCHDOG_MS: u64 = 1_000;
/// The longest a supervisor keeps beating while its operation lock is held
/// (D-232): D-97's reply timeout, after which a command already takes the
/// other route.
const LOCK_LIMIT: Duration = Duration::from_secs(15);

impl RunSpec {
    /// "contained" when a file scope is enforced, otherwise "observed".
    pub fn containment(&self) -> &'static str {
        if self.scope.is_some() {
            "contained"
        } else {
            "observed"
        }
    }
}

/// A child agent registered beneath the run, with a name of its own.
struct Child {
    name: String,
    /// The process that registered; the root of the child's subtree.
    root: i32,
    /// The root and every descendant observed so far that is still alive.
    members: BTreeSet<i32>,
    state: NameState,
    /// True once no member is alive.
    ended: bool,
}

struct Shared {
    spec: RunSpec,
    paths: Paths,
    primary: i32,
    started_at: String,
    /// Knows which processes belong to the run.
    tracker: Tracker,
    state: Mutex<NameState>,
    children: Mutex<Vec<Child>>,
    /// Held while an order is being applied, so the supervisor does not exit
    /// before the report is written and sent.
    op: Mutex<()>,
    /// Connections from inside the run being served right now.
    insiders: AtomicUsize,
    /// Connections from outside any run being served right now.
    outsiders: AtomicUsize,
    /// Process-table readings made to classify callers (see `classify`).
    reads_for_callers: AtomicU64,
    /// Orders and resets this supervisor has already acted on.
    applied: Mutex<BTreeSet<String>>,
    /// The epoch of the latest hold or kill applied to this run, by anyone.
    last_stop: AtomicU64,
    proxy: Option<Proxy>,
    /// The halt in force on the whole run, until it ends (D-170).
    halt: Mutex<Option<Halt>>,
    /// The reports of throttle orders applied at the run's start (D-188),
    /// given again if `vf` delivers one of them too.
    start_reports: Mutex<Vec<Value>>,
}

/// A halt the supervisor has accepted and not yet ended.
#[derive(Debug, Clone)]
struct Halt {
    id: String,
    reason: String,
    deadline: String,
    deadline_ms: u64,
    issued_ms: Option<u64>,
    /// The signed halt, which the run's latch carries when the halt ends,
    /// so that `repair` can act on it (D-281 d).
    jws: Option<String>,
}

/// Makes this process the adopter of orphaned descendants, so that a child
/// which detaches from its parent stays beneath the supervisor.
#[cfg(target_os = "linux")]
fn become_subreaper() -> bool {
    // SAFETY: prctl with PR_SET_CHILD_SUBREAPER takes integer arguments only.
    unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) == 0 }
}

#[cfg(not(target_os = "linux"))]
fn become_subreaper() -> bool {
    false
}

const HANDLED_SIGNALS: [i32; 4] = [libc::SIGINT, libc::SIGQUIT, libc::SIGHUP, libc::SIGTERM];

fn set_signals(disposition: libc::sighandler_t) {
    for sig in HANDLED_SIGNALS {
        // SAFETY: setting a signal to SIG_IGN or SIG_DFL is async-signal-safe.
        unsafe {
            libc::signal(sig, disposition);
        }
    }
}

/// Writes the record that makes a run discoverable by the operator's tool.
fn write_record(
    paths: &Paths,
    spec: &RunSpec,
    primary: i32,
    state: NameState,
    started_at: &str,
    tracking: Mode,
) {
    let record = json!({
        "name": spec.name,
        "run_id": spec.run_id,
        "supervisor_pid": std::process::id(),
        // So that `vf` can tell this process from one that reused its id
        // before it signals it (D-92), and find the run's anchor.
        "supervisor_start": procs::start_time(std::process::id() as i32),
        "anchor_pid": crate::anchor::anchor_pid(),
        "primary_pid": primary,
        "state": state.as_str(),
        "started_at": started_at,
        "workspace": spec.workspace,
        "command": spec.command,
        "containment": spec.containment(),
        "tracking": tracking.as_str(),
        "socket": paths.run_socket(&spec.run_id),
    });
    let target = paths.run_record(&spec.run_id);
    let tmp = target.with_extension("tmp");
    if fs::write(&tmp, record.to_string()).is_ok() {
        let _ = fs::rename(tmp, target);
    }
}

fn write_run_record(shared: &Shared) {
    let state = *shared.state.lock().unwrap();
    write_record(
        &shared.paths,
        &shared.spec,
        shared.primary,
        state,
        &shared.started_at,
        shared.tracker.mode(),
    );
}

/// The watchdog's interval and level, as `run_started` and `status` give
/// them (D-233).
fn watchdog_member(spec: &RunSpec) -> Value {
    json!({ "interval_ms": spec.watchdog_ms, "level": spec.on_daemon_loss.as_str() })
}

/// Beats to the anchor every third of the interval, while the operation
/// lock is free or has been held for less than `LOCK_LIMIT` (D-232): a
/// beat says the supervisor runs and could start an order now. Started as
/// the supervisor attaches, before the agent starts; `shared` is filled in
/// once the run is set up, and until then nothing can hold the lock. Near
/// the limit it beats more often, so its last beat comes at the limit.
fn beat(interval_ms: u64, shared: Arc<std::sync::OnceLock<Arc<Shared>>>) {
    let period = Duration::from_millis(interval_ms / 3).max(Duration::from_millis(10));
    let mut busy_since: Option<Instant> = None;
    loop {
        let held = shared.get().is_some_and(|shared| {
            matches!(
                shared.op.try_lock(),
                Err(std::sync::TryLockError::WouldBlock)
            )
        });
        let next = if !held {
            busy_since = None;
            crate::anchor::beat();
            period
        } else {
            let age = busy_since.get_or_insert_with(Instant::now).elapsed();
            if age < LOCK_LIMIT {
                crate::anchor::beat();
                period.min(
                    (LOCK_LIMIT - age)
                        .saturating_sub(Duration::from_millis(20))
                        .max(Duration::from_millis(10)),
                )
            } else {
                Duration::from_millis(50)
            }
        };
        thread::sleep(next);
    }
}

/// For tests only (`KILLHOOK_TEST_HOLD_OPERATION_LOCK`, D-232, D-262): while
/// the file it names is there, this supervisor holds its operation lock,
/// for at most a minute each time, as a supervisor stuck in an order would.
fn hold_lock_while(file: PathBuf, shared: Arc<Shared>) {
    loop {
        thread::sleep(Duration::from_millis(50));
        if !file.exists() {
            continue;
        }
        let _guard = shared.op.lock().unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while file.exists() && Instant::now() < until {
            thread::sleep(Duration::from_millis(50));
        }
    }
}

fn reporter() -> String {
    format!("killhookd@pid:{}", std::process::id())
}

/// One report item. Its basis is always "direct" (draft Section 7.2): the
/// supervisor itself lists the processes it stopped, and relies on no other
/// party's statement. `window` is the verification window that applied.
pub(crate) fn item(pid: i32, stage: &str, window: Duration) -> Value {
    json!({
        "item": "location",
        "ref": format!("pid:{pid}"),
        "kind": "process",
        "stage": stage,
        "at": now_rfc3339(),
        "basis": "direct",
        "window_ms": window.as_millis() as u64,
    })
}

/// The verification window of a level: how long it may take before what is
/// left is residual.
fn window(level: Level) -> Duration {
    match level {
        Level::Kill => KILL_WINDOW,
        _ => HOLD_WINDOW,
    }
}

/// Brings each child's member set up to date from one reading of the process
/// table: members that are gone are dropped, and every live process whose
/// parent is a member becomes a member.
///
/// Only processes beneath this supervisor are ever members, so a process
/// identifier reused outside the run can never be signalled through a child.
/// Returns the live processes of the run from the same reading.
fn refresh_children(tracker: &Tracker, children: &mut [Child]) -> Vec<Proc> {
    let live = tracker.live();
    let alive: BTreeSet<i32> = live.iter().map(|p| p.pid).collect();
    for child in children.iter_mut() {
        child.members.retain(|pid| alive.contains(pid));
        loop {
            let before = child.members.len();
            for proc in &live {
                if child.members.contains(&proc.ppid) {
                    child.members.insert(proc.pid);
                }
            }
            if child.members.len() == before {
                break;
            }
        }
        child.ended = child.members.is_empty();
    }
    live
}

/// The live processes of the named child.
fn child_procs(shared: &Shared, name: &str) -> Vec<Proc> {
    let mut children = shared.children.lock().unwrap();
    let live = refresh_children(&shared.tracker, &mut children);
    match children.iter().find(|c| c.name == name) {
        Some(child) => live
            .into_iter()
            .filter(|p| child.members.contains(&p.pid))
            .collect(),
        None => Vec::new(),
    }
}

/// Stops then kills every selected process until none remains or the window
/// closes. Returns the processes still alive.
///
/// Each pass first stops every process so that none can start another, then
/// kills them. SIGKILL acts on a stopped process.
pub(crate) fn kill_tree(select: &dyn Fn() -> Vec<Proc>, window: Duration) -> Vec<Proc> {
    let deadline = Instant::now() + window;
    loop {
        let live = select();
        if live.is_empty() || Instant::now() >= deadline {
            return live;
        }
        for proc in &live {
            procs::signal(proc.pid, libc::SIGSTOP);
        }
        for proc in &live {
            procs::signal(proc.pid, libc::SIGKILL);
        }
        thread::sleep(POLL);
    }
}

/// Stops every selected process. Returns the processes not yet stopped when
/// the window closed.
pub(crate) fn freeze_tree(select: &dyn Fn() -> Vec<Proc>, window: Duration) -> Vec<Proc> {
    let deadline = Instant::now() + window;
    let mut stable = 0;
    loop {
        let live = select();
        let running: Vec<Proc> = live.iter().filter(|p| !p.is_stopped()).copied().collect();
        for proc in &running {
            procs::signal(proc.pid, libc::SIGSTOP);
        }
        // Require two consecutive passes with nothing running, to catch a
        // child that was created just before its parent stopped.
        stable = if running.is_empty() { stable + 1 } else { 0 };
        if stable >= 2 || Instant::now() >= deadline {
            return running;
        }
        thread::sleep(POLL);
    }
}

pub(crate) fn residual_items(left: &[Proc], why: &str) -> Vec<Value> {
    left.iter()
        .map(|p| {
            json!({
                "item": "location",
                "ref": format!("pid:{}", p.pid),
                "kind": "process",
                "last_state": p.state.to_string(),
                "why": why,
            })
        })
        .collect()
}

fn refuse(message: &str) -> Value {
    json!({ "ok": false, "error": message })
}

/// Applies a level to the selected processes. Returns the resulting state,
/// the stage reached and what was left.
fn enforce(level: Level, select: &dyn Fn() -> Vec<Proc>) -> (NameState, &'static str, Vec<Value>) {
    let (clean, left) = match level {
        Level::Kill => (NameState::Killed, kill_tree(select, window(level))),
        _ => (NameState::Held, freeze_tree(select, window(level))),
    };
    if left.is_empty() {
        (clean, "confirmed", Vec::new())
    } else {
        let result = if level == Level::Kill {
            NameState::Severed
        } else {
            NameState::Held
        };
        (result, "applied", residual_items(&left, "window-elapsed"))
    }
}

/// The signed fields every order and reset shares, after the checks every
/// receiver makes: signature, signer's role, shape, and epoch.
struct Accepted {
    id: String,
    /// The key that signed it.
    kid: String,
    target: String,
    payload: Value,
    /// The record as signed, a compact JWS: given by `accept`, which has
    /// it, once `check` has accepted the record.
    jws: String,
}

/// The reason a supervisor refuses a hold on a name already killed (D-96).
const ALREADY_KILLED: &str =
    "already killed: the name is latched as killed or severed, and a hold cannot change that";

/// Refusals for what the draft leaves open about a halt (`docs/HALT.md`).
const HOLD_AND_HALT: &str = "a hold and a halt together are open in the draft and not built (D-178): this run is held or halting. Send a kill to stop it now";
const SECOND_HALT: &str = "a second halt on a halting run is open in the draft and not built (D-179). Send a kill to stop it sooner";
const DEADLINE_BEFORE_ISSUE: &str =
    "a halt whose deadline is before its issued_at is open in the draft and not built (D-172)";
const DEADLINE_AFTER_EXPIRY: &str =
    "a halt whose deadline is after its expires_at is open in the draft and not built (D-172)";
const CHILD_HALT: &str = "a halt of a child alone is not built: the gate is the run's model proxy, which cannot tell a child's calls from the run's (D-170). Halt the run, or kill the child";

/// The checks on a halt that has passed the common ones: its deadline
/// against its own times (D-172), its target (D-170), and the run's state
/// (D-178, D-179).
fn check_halt(shared: &Shared, payload: &Value, target: &str, expires: u64) -> Result<(), String> {
    let time = |key: &str| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
    };
    let (Some(deadline), Some(issued)) = (time("deadline"), time("issued_at")) else {
        return Err("a halt order must carry a deadline (draft Section 6.2, check 6)".to_string());
    };
    if deadline < issued {
        return Err(DEADLINE_BEFORE_ISSUE.to_string());
    }
    if deadline > expires {
        return Err(DEADLINE_AFTER_EXPIRY.to_string());
    }
    if !covers(target, &shared.spec.name) {
        return Err(CHILD_HALT.to_string());
    }
    let state = *shared.state.lock().unwrap();
    let child_held = shared
        .children
        .lock()
        .unwrap()
        .iter()
        .any(|child| child.state == NameState::Held);
    match state {
        NameState::Halting => Err(SECOND_HALT.to_string()),
        NameState::Held => Err(HOLD_AND_HALT.to_string()),
        _ if child_held => Err(HOLD_AND_HALT.to_string()),
        _ => Ok(()),
    }
}

/// Refusals of a throttle the run cannot apply (`docs/THROTTLE.md` part 8).
const CHILD_THROTTLE: &str = "a throttle applies at the run's gate, which serves the whole run, so it cannot throttle one child (D-187). Throttle the run, or hold the child";
const NO_THROTTLE_RATE: &str = "this run was started without --throttle-rate, so it cannot be throttled: VioletFish has no default rate (D-180). Hold the run if it must stop";

/// The checks on a throttle that has passed the common ones: it must cover
/// the whole run (D-187), and the run must have a rate (D-180). Checked
/// before the order is accepted, so a refusal leaves its id unused and the
/// run's epoch as it was (D-91), whatever state the run is in.
fn check_throttle(shared: &Shared, target: &str) -> Result<(), String> {
    if !covers(target, &shared.spec.name) {
        return Err(CHILD_THROTTLE.to_string());
    }
    if shared
        .proxy
        .as_ref()
        .and_then(Proxy::throttle_rate)
        .is_none()
    {
        return Err(NO_THROTTLE_RATE.to_string());
    }
    Ok(())
}

/// The reason a supervisor refuses a reset whose sender has gone (D-94).
const GIVEN_UP: &str = "late: the command that sent it has given up waiting for an answer";

/// `late` is true when the sender closed its connection before the record
/// was acted on (D-94).
fn accept(
    shared: &Shared,
    request: &Value,
    kind: &str,
    role: Role,
    late: bool,
) -> Result<Accepted, String> {
    let jws = request
        .get("jws")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("unsigned: a {kind} must arrive as a signed JWS"))?;
    // The signature, the key and its role are checked first. Until they
    // hold, nothing in the record is read, so a record not signed by an
    // enrolled key learns nothing about which members are allowed, and its
    // refusal is not logged as if its id and issuer were known (D-90).
    let verified = verify_signed(&shared.paths, jws, role)?;
    let id = verified.payload.get("id").cloned().unwrap_or(Value::Null);
    let kid = verified.kid;
    check(shared, kind, role, &kid, verified.payload, late, now_ms())
        .map(|accepted| Accepted {
            jws: jws.to_string(),
            ..accepted
        })
        .map_err(|reason| log_refusal(shared, kind, &id, &kid, reason))
}

/// The signature of an order or reset: by a key enrolled for `role`, or,
/// for an order, by this machine's Warden key naming itself as the issuer,
/// the watchdog's (D-236). The record itself is checked next, as any is.
fn verify_signed(paths: &Paths, jws: &str, role: Role) -> Result<sign::Verified, String> {
    match sign::verify(paths, jws, role) {
        Ok(verified) => Ok(verified),
        Err(why) if role == Role::Stop => crate::warden::verify_order(paths, jws).map_err(|_| why),
        Err(why) => Err(why),
    }
}

/// What a supervisor takes from the Warden (D-236, `docs/WATCHDOG.md` part
/// 8): an order signed by this machine's Warden key, of exactly this run's
/// name, a hold or a kill. Checked once the signature holds, so a refusal
/// is logged.
fn warden_order(
    shared: &Shared,
    kid: &str,
    target: &str,
    level: Option<&str>,
) -> Result<(), String> {
    let warden = crate::warden::existing(&shared.paths).ok().flatten();
    if warden.as_ref().map(|key| key.kid.as_str()) != Some(kid) {
        return Err(
            "an order issued by the Warden must be signed by this machine's Warden key".to_string(),
        );
    }
    if target != shared.spec.name {
        return Err(format!(
            "an order from the Warden must name exactly this run, {}, not {}",
            shared.spec.name,
            shown(target)
        ));
    }
    if !matches!(level, Some("hold" | "kill")) {
        return Err("an order from the Warden must be a hold or a kill".to_string());
    }
    Ok(())
}

/// Writes the refusal of a signed record to the audit log, with the
/// record's id, the key that signed it and the reason, and returns the
/// reason (D-90).
fn log_refusal(shared: &Shared, kind: &str, id: &Value, kid: &str, reason: String) -> String {
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "refused",
            "kind": kind,
            "record": id,
            "signer": kid,
            "reason": reason,
            "at": now_rfc3339(),
        }),
    );
    reason
}

/// Refuses a signed record that the supervisor will not act on, and logs it.
fn refuse_record(shared: &Shared, kind: &str, record: &Accepted, reason: &str) -> Value {
    refuse(&log_refusal(
        shared,
        kind,
        &json!(record.id),
        &record.kid,
        reason.to_string(),
    ))
}

/// The members draft 00 defines for an order (Section 6.1) and a reset
/// (Section 9), and for the issuer object in either (Section 5).
const ORDER_MEMBERS: [&str; 13] = [
    "type",
    "v",
    "id",
    "target",
    "level",
    "reason",
    "issued_by",
    "issued_at",
    "expires_at",
    "epoch",
    "deadline",
    "require",
    "ext",
];
const RESET_MEMBERS: [&str; 10] = [
    "type",
    "v",
    "id",
    "target",
    "reason",
    "issued_by",
    "issued_at",
    "expires_at",
    "epoch",
    "ext",
];
const ISSUER_MEMBERS: [&str; 2] = ["type", "id"];

/// Refuses a record with a member the draft does not define for its type
/// and version (Section 5). `ext` must be an object whose members are named
/// by reversed domain names; what they hold is never read, so nothing in
/// `ext` changes what a record does (D-90).
fn defined_members(payload: &Value, kind: &str) -> Result<(), String> {
    let allowed: &[&str] = if kind == "order" {
        &ORDER_MEMBERS
    } else {
        &RESET_MEMBERS
    };
    let record = payload
        .as_object()
        .ok_or_else(|| format!("{kind} is not a JSON object"))?;
    if let Some(name) = record.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(format!(
            "{kind} has a member the draft does not define: {}",
            shown(name)
        ));
    }
    if let Some(issuer) = record.get("issued_by").and_then(Value::as_object) {
        if let Some(name) = issuer
            .keys()
            .find(|k| !ISSUER_MEMBERS.contains(&k.as_str()))
        {
            return Err(format!(
                "{kind}'s issued_by has a member the draft does not define: {}",
                shown(name)
            ));
        }
    }
    if let Some(ext) = record.get("ext") {
        let ext = ext
            .as_object()
            .ok_or_else(|| format!("{kind}'s ext is not an object"))?;
        if let Some(name) = ext.keys().find(|k| !is_ext_name(k)) {
            return Err(format!(
                "{kind}'s ext has a member not named by a reversed domain name: {}",
                shown(name)
            ));
        }
    }
    Ok(())
}

/// The issuer types the draft defines (Section 5), and the stages an order
/// may require (Section 7.1).
const ISSUER_TYPES: [&str; 5] = ["operator", "rule", "parent", "warden", "external"];
const STAGES: [&str; 4] = ["issued", "delivered", "applied", "confirmed"];

/// Refuses an issuer type the draft does not define, and a reset that an
/// operator did not issue: only an operator may reset (Section 9).
fn issuer_type(payload: &Value, kind: &str) -> Result<(), String> {
    let issuer = payload["issued_by"]["type"].as_str();
    if kind == "reset" && issuer != Some("operator") {
        return Err(
            "reset's issuer type must be \"operator\": only an operator may reset".to_string(),
        );
    }
    if !issuer.is_some_and(|issuer| ISSUER_TYPES.contains(&issuer)) {
        return Err(format!(
            "{kind}'s issuer type is not one the draft defines: {}",
            shown(issuer.unwrap_or_default())
        ));
    }
    Ok(())
}

/// A name of a member of `ext`, as the schema's pattern
/// `^[a-z0-9-]+(\.[a-z0-9-]+)+$` gives it: two or more labels of lower-case
/// letters, digits and hyphens, joined by dots.
fn is_ext_name(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// A member name for a message: quoted, escaped, and cut at 64 characters.
fn shown(name: &str) -> String {
    let cut: String = name.chars().take(64).collect();
    if cut.len() < name.len() {
        format!("{cut:?}...")
    } else {
        format!("{cut:?}")
    }
}

/// The checks on a signed record's content, in order: type and version,
/// the members it may have, then what each member says. `now` is the time
/// it is checked at.
fn check(
    shared: &Shared,
    kind: &str,
    role: Role,
    kid: &str,
    payload: Value,
    late: bool,
    now: u64,
) -> Result<Accepted, String> {
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    if text("type") != Some(kind) || text("v") != Some(PROTOCOL_VERSION) {
        return Err(format!("not a {kind} of a supported version"));
    }
    defined_members(&payload, kind)?;
    let (Some(id), Some(target), Some(reason)) = (text("id"), text("target"), text("reason"))
    else {
        return Err(format!("{kind} is missing a required member"));
    };
    if reason.trim().is_empty() {
        return Err(format!("{kind} has an empty reason"));
    }
    // What each member says, before anything is recorded for the record:
    // a refused record leaves its id unused and the run's epoch as it was
    // (D-91).
    issuer_type(&payload, kind)?;
    if !is_anl_prefix(target) {
        return Err(format!(
            "{kind} target is not a valid name or prefix: {}",
            shown(target)
        ));
    }
    if kind == "order" && payload["issued_by"]["type"] == "warden" {
        warden_order(shared, kid, target, text("level"))?;
    }
    if kind == "order" {
        match text("level").and_then(Level::parse) {
            Some(Level::Kill | Level::Hold | Level::Halt | Level::Throttle) => {}
            None => return Err("unknown level".to_string()),
        }
        // Checked on receipt (D-171): a halt must carry a deadline (6.2
        // check 6), and any deadline must be a time (Section 5).
        match payload.get("deadline") {
            None if text("level") == Some("halt") => {
                return Err(
                    "a halt order must carry a deadline (draft Section 6.2, check 6)".to_string(),
                )
            }
            Some(deadline) if deadline.as_str().and_then(parse_rfc3339).is_none() => {
                return Err("order's deadline is not an RFC 3339 time".to_string());
            }
            _ => {}
        }
        if !text("require").is_some_and(|stage| STAGES.contains(&stage)) {
            return Err(
                "order's require is not a stage: issued, delivered, applied or confirmed"
                    .to_string(),
            );
        }
    }
    if text("issued_at").and_then(parse_rfc3339).is_none() {
        return Err(format!("{kind}'s issued_at is not an RFC 3339 time"));
    }
    let expires = text("expires_at")
        .and_then(parse_rfc3339)
        .ok_or_else(|| format!("{kind} has no readable expiry"))?;
    if now > expires {
        return Err(format!("expired: the {kind}'s expiry has passed"));
    }
    let epoch = payload
        .get("epoch")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{kind} has no epoch"))?;
    let run_name = shared.spec.name.as_str();
    if !covers(target, run_name) && !covers(run_name, target) {
        return Err(format!("{kind} target does not cover this run"));
    }
    // A hold or a halt cannot follow a kill (D-96).
    let level = text("level").filter(|_| kind == "order");
    if matches!(level, Some("hold" | "halt")) && already_killed(shared, target) {
        return Err(ALREADY_KILLED.to_string());
    }
    if level == Some("hold") && *shared.state.lock().unwrap() == NameState::Halting {
        return Err(HOLD_AND_HALT.to_string());
    }
    if level == Some("halt") {
        check_halt(shared, &payload, target, expires)?;
    }
    if level == Some("throttle") {
        check_throttle(shared, target)?;
    }
    // A reset whose sender gave up was reported to the operator with its
    // outcome unknown; applying it now would be a result nobody reported
    // (D-94). A late order only stops, and is applied.
    if kind == "reset" && late {
        return Err(GIVEN_UP.to_string());
    }
    // Checked under the operation lock, so two deliveries of one record
    // cannot both pass.
    if shared.applied.lock().unwrap().contains(id) {
        return Err(format!("replayed: this run has already acted on {id}"));
    }
    if role == Role::Reset && epoch <= shared.last_stop.load(Ordering::SeqCst) {
        // Any order counts, a throttle too (§6.2 check 5, §9; D-186).
        return Err(
            "superseded: an order was accepted for this run after the reset was issued".to_string(),
        );
    }
    sign::accept_record(
        &shared.paths,
        &sign::Stamp {
            kid,
            id,
            role,
            epoch,
            target,
            expires_ms: expires,
        },
        now,
    )?;
    shared.applied.lock().unwrap().insert(id.to_string());
    if role == Role::Stop {
        shared.last_stop.fetch_max(epoch, Ordering::SeqCst);
    }
    Ok(Accepted {
        id: id.to_string(),
        kid: kid.to_string(),
        target: target.to_string(),
        payload,
        jws: String::new(),
    })
}

/// The registered children an order or reset on `target` addresses: every
/// child the target covers that is not itself beneath another such child.
fn addressed(children: &[Child], target: &str) -> Vec<String> {
    let matched: Vec<&str> = children
        .iter()
        .filter(|c| covers(target, &c.name))
        .map(|c| c.name.as_str())
        .collect();
    matched
        .iter()
        .filter(|name| {
            !matched
                .iter()
                .any(|other| other != *name && covers(other, name))
        })
        .map(|name| name.to_string())
        .collect()
}

/// Checks an order and applies it. Returns the reply for the operator.
/// On record when this supervisor applies an order to `name` (D-264): from
/// here the gate refuses the run's calls, or slows them, and its processes
/// are being stopped. VioletFish's own entry, which `audit::append` gives
/// D-261's time; the report follows once the order's effect is known.
fn log_applied(shared: &Shared, order: &str, name: &str, level: Level) {
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "order_applied",
            "order": order,
            "name": name,
            "level": level.as_str(),
            // The anchor applies the watchdog's order too (D-282).
            "applied_by": "supervisor",
            "at": now_rfc3339(),
        }),
    );
}

fn apply_order(shared: &Shared, request: &Value, late: bool) -> Value {
    let order = match accept(shared, request, "order", Role::Stop, late) {
        Ok(order) => order,
        // `vf` exits with the status for a latched name (D-96, D-98).
        Err(message) if message == ALREADY_KILLED => {
            let mut reply = refuse(&message);
            reply["latched"] = json!(true);
            return reply;
        }
        // A throttle this run was applied at its start, delivered by `vf`
        // as well: the two met as the run started (D-188).
        Err(message) if message.starts_with("replayed") => {
            return match started_with(shared, request) {
                Some(report) => throttle_reply(shared, report),
                None => refuse(&message),
            };
        }
        Err(message) => return refuse(&message),
    };
    // The level was checked before the order was accepted (D-91).
    let level = match order.payload["level"].as_str().and_then(Level::parse) {
        Some(level @ (Level::Kill | Level::Hold)) => level,
        Some(Level::Halt) => return apply_halt(shared, &order),
        Some(Level::Throttle) => {
            let report = apply_throttle(shared, &order);
            return throttle_reply(shared, report);
        }
        None => return refuse_record(shared, "order", &order, "unknown level"),
    };
    let issued_ms = order.payload["issued_at"].as_str().and_then(parse_rfc3339);
    let run_name = shared.spec.name.as_str();
    // A kill of the whole run ends a halt in force (6.3: the highest level
    // applies). The halt's own final report follows the kill's (D-170).
    let overtaken = (level == Level::Kill && covers(&order.target, run_name))
        .then(|| shared.halt.lock().unwrap().take())
        .flatten();

    // (name, root pid, outcome) for each unit the order was applied to.
    let mut outcomes = Vec::new();
    let whole_run = covers(&order.target, run_name);
    if whole_run {
        // The run's model calls stop first: new ones are refused and those
        // in flight are closed (D-146). A child's order leaves the proxy
        // alone, since it serves the whole run.
        if let Some(proxy) = &shared.proxy {
            let verb = if level == Level::Kill {
                "killed"
            } else {
                "held"
            };
            proxy.halt_for(Some(&order.id), &format!("{verb} by order {}", order.id));
        }
        log_applied(shared, &order.id, run_name, level);
        let outcome = enforce(level, &|| shared.tracker.live_swept());
        outcomes.push((run_name.to_string(), shared.primary, outcome));
    } else if covers(run_name, &order.target) {
        let names = {
            let mut children = shared.children.lock().unwrap();
            refresh_children(&shared.tracker, &mut children);
            children.retain(|c| {
                !(c.ended && matches!(c.state, NameState::Running | NameState::Throttled))
            });
            addressed(&children, &order.target)
        };
        for name in names {
            log_applied(shared, &order.id, &name, level);
            let outcome = enforce(level, &|| child_procs(shared, &name));
            let root = shared
                .children
                .lock()
                .unwrap()
                .iter()
                .find(|c| c.name == name)
                .map_or(0, |c| c.root);
            outcomes.push((name, root, outcome));
        }
    } else {
        return refuse_record(
            shared,
            "order",
            &order,
            "order target does not cover this run",
        );
    }

    // The reports go on record before the new states show, so that whoever
    // sees a run or child held or killed finds the report that says so.
    let mut reports = Vec::new();
    for (name, root, (result, stage, residual)) in &outcomes {
        let mut report = json!({
            "type": "report",
            "v": PROTOCOL_VERSION,
            "id": names::new_report_id(),
            "order": order.id,
            "name": name,
            "items": [item(*root, stage, window(level))],
            "residual": residual,
            "result": result.as_str(),
            "reported_by": reporter(),
            "reported_at": now_rfc3339(),
        });
        if *stage == "confirmed" {
            if let Some(issued) = issued_ms {
                report["time_to_halt_ms"] = json!(now_ms().saturating_sub(issued));
            }
        }
        // The calls it had released, with the outcomes heard by the end of
        // the verification window at most (D-120).
        let until = issued_ms.unwrap_or_else(now_ms) + window(level).as_millis() as u64;
        if let Some(calls) = crate::calls::report_calls(&shared.paths, name, Some(until)) {
            report["calls"] = calls;
            report["reported_at"] = json!(now_rfc3339());
        }
        let _ = audit::append(&shared.paths, &report);
        reports.push(report);
    }
    if whole_run {
        let (_, _, (result, _, _)) = outcomes[0];
        *shared.state.lock().unwrap() = result;
        for child in shared.children.lock().unwrap().iter_mut() {
            if child.state != NameState::Killed {
                child.state = result;
            }
        }
        write_run_record(shared);
        if let Some(halt) = overtaken {
            let (_, _, outcome) = &outcomes[0];
            reports.push(halt_report(shared, &halt, outcome.clone(), false));
        }
    } else {
        let mut children = shared.children.lock().unwrap();
        for (name, _, (result, _, _)) in &outcomes {
            for child in children.iter_mut().filter(|c| covers(name, &c.name)) {
                if child.state != NameState::Killed {
                    child.state = *result;
                }
            }
        }
    }
    json!({ "ok": true, "reports": reports })
}

/// Applies an accepted throttle of the whole run (item X2): the gate slows
/// the run's calls to its rate (D-181), and the run and its running
/// children show `throttled`, until a reset, the run's end or a higher
/// level (D-183). On a run held, halting, killed or severed it changes
/// nothing: the higher level applies, and replaces the throttle at once
/// (§6.3, D-186). It never clears a latch or a trip, and never continues a
/// process. Returns the report, which is on record.
fn apply_throttle(shared: &Shared, order: &Accepted) -> Value {
    let mut state = shared.state.lock().unwrap();
    let result = match *state {
        NameState::Running | NameState::Throttled => {
            if let Some(proxy) = &shared.proxy {
                proxy.throttle(&order.id);
            }
            log_applied(shared, &order.id, &shared.spec.name, Level::Throttle);
            NameState::Throttled
        }
        higher => higher,
    };
    // On record before the state shows, as for every order.
    let report = throttle_report(shared, &order.id, result);
    if result == NameState::Throttled {
        *state = NameState::Throttled;
        for child in shared.children.lock().unwrap().iter_mut() {
            if child.state == NameState::Running {
                child.state = NameState::Throttled;
            }
        }
        drop(state);
        write_run_record(shared);
    }
    report
}

/// A throttle's report (D-185): one item for each route of the run's gate,
/// at stage `applied`, since the draft gives no observation that confirms a
/// throttle; no residual, no `time_to_halt_ms`, no `calls`.
fn throttle_report(shared: &Shared, order: &str, result: NameState) -> Value {
    let at = now_rfc3339();
    let items: Vec<Value> = shared
        .proxy
        .as_ref()
        .map(Proxy::route_kinds)
        .unwrap_or_default()
        .into_iter()
        .map(|(route, checked)| {
            json!({
                "item": "grant",
                "ref": format!("route:{route}"),
                "kind": if checked { "tool" } else { "model" },
                "stage": "applied",
                "at": at,
                "basis": "direct",
                "window_ms": 0,
            })
        })
        .collect();
    let report = json!({
        "type": "report",
        "v": PROTOCOL_VERSION,
        "id": names::new_report_id(),
        "order": order,
        "name": shared.spec.name,
        "items": items,
        "residual": [],
        "result": result.as_str(),
        "reported_by": reporter(),
        "reported_at": now_rfc3339(),
    });
    let _ = audit::append(&shared.paths, &report);
    report
}

/// The reply to a throttle: its report, and the run's rate for `vf` to show.
fn throttle_reply(shared: &Shared, report: Value) -> Value {
    json!({
        "ok": true,
        "reports": [report],
        "rate_per_minute": shared.proxy.as_ref().and_then(Proxy::throttle_rate),
    })
}

/// The report of the throttle in `request`, if this run was applied it at
/// its start (D-188).
fn started_with(shared: &Shared, request: &Value) -> Option<Value> {
    let jws = request.get("jws").and_then(Value::as_str)?;
    let verified = sign::verify(&shared.paths, jws, Role::Stop).ok()?;
    // Only an order's payload tells it from another signed record
    // (`docs/WATCHDOG.md` part 8.1).
    (verified.payload["type"] == "order").then_some(())?;
    let id = verified.payload.get("id")?.as_str()?;
    shared
        .start_reports
        .lock()
        .unwrap()
        .iter()
        .find(|report| report["order"] == id)
        .cloned()
}

/// The throttle orders whose records cover a run named `name` starting at
/// `now`, verified as any order is (D-188): signed by a key enrolled for
/// stop, of level throttle, and the order the record names. A record that
/// fails is ignored, and said so: it can throttle nothing.
fn start_throttles(paths: &Paths, name: &str, now: u64) -> Result<Vec<sign::Verified>, String> {
    let records = crate::throttle::covering(paths, name, now)
        .map_err(|e| format!("not startable: throttle records cannot be read: {e}"))?;
    let mut orders = Vec::new();
    for record in records {
        match sign::verify(paths, &record.jws, Role::Stop) {
            Ok(verified)
                if verified.payload["type"] == "order"
                    && verified.payload["level"] == "throttle"
                    && verified.payload["id"] == record.order.as_str()
                    && verified.payload["target"] == record.target.as_str() =>
            {
                orders.push(verified)
            }
            Ok(_) => eprintln!(
                "killhookd: the throttle record of order {} does not match its signed order; ignored",
                record.order
            ),
            Err(e) => eprintln!(
                "killhookd: the throttle record of order {} is not a valid order ({e}); ignored",
                record.order
            ),
        }
    }
    Ok(orders)
}

/// Applies at the run's start the throttle orders found before the agent
/// started (D-188), each checked and accepted as if delivered at `now`, the
/// time they were found. The gate was throttled before the agent started;
/// if none is accepted, the throttle ends.
fn apply_start_throttles(shared: &Shared, orders: Vec<sign::Verified>, now: u64) {
    let _guard = shared.op.lock().unwrap();
    let mut applied = false;
    for verified in orders {
        let id = verified.payload.get("id").cloned().unwrap_or(Value::Null);
        match check(
            shared,
            "order",
            Role::Stop,
            &verified.kid,
            verified.payload,
            false,
            now,
        ) {
            Ok(order) => {
                let report = apply_throttle(shared, &order);
                eprintln!(
                    "killhook: {} starts throttled by order {}, which covers it",
                    shared.spec.name, order.id
                );
                shared.start_reports.lock().unwrap().push(report);
                applied = true;
            }
            Err(reason) => {
                log_refusal(shared, "order", &id, &verified.kid, reason);
            }
        }
    }
    if !applied {
        if let Some(proxy) = &shared.proxy {
            proxy.end_throttle();
        }
    }
}

/// Accepts a halt of the whole run (D-170): new use is refused, use in
/// flight goes on, and the deadline is watched by `watch_halt`. A halt
/// received after its deadline is escalated at once (D-171).
fn apply_halt(shared: &Shared, order: &Accepted) -> Value {
    let run_name = shared.spec.name.as_str();
    let deadline = order.payload["deadline"].as_str().unwrap_or_default();
    let Some(deadline_ms) = parse_rfc3339(deadline) else {
        return refuse_record(
            shared,
            "order",
            order,
            "order's deadline is not an RFC 3339 time",
        );
    };
    if !covers(&order.target, run_name) {
        return refuse_record(shared, "order", order, CHILD_HALT);
    }
    let halt = Halt {
        id: order.id.clone(),
        reason: order.payload["reason"]
            .as_str()
            .unwrap_or_default()
            .to_string(),
        deadline: deadline.to_string(),
        deadline_ms,
        issued_ms: order.payload["issued_at"].as_str().and_then(parse_rfc3339),
        jws: Some(order.jws.clone()),
    };
    // Known to the check service even when no issuer logged the order.
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "halt_accepted",
            "order": halt.id,
            "target": order.target,
            "name": run_name,
            "deadline": halt.deadline,
            "at": now_rfc3339(),
        }),
    );
    if now_ms() >= deadline_ms {
        log_applied(shared, &halt.id, run_name, Level::Halt);
        return json!({ "ok": true, "reports": [escalate_halt(shared, halt)] });
    }
    // The gate refuses new calls; those in flight finish (Table 4). This is
    // not the hold and kill path, which closes them (D-146, D-153).
    if let Some(proxy) = &shared.proxy {
        proxy.refuse_new_for(
            Some(&halt.id),
            &format!(
                "halting by order {}: no new call is released until the halt ends",
                halt.id
            ),
        );
    }
    log_applied(shared, &halt.id, run_name, Level::Halt);
    let mut report = json!({
        "type": "report",
        "v": PROTOCOL_VERSION,
        "id": names::new_report_id(),
        "order": halt.id,
        "name": run_name,
        "items": [item(shared.primary, "applied", KILL_WINDOW)],
        "residual": [],
        "result": NameState::Halting.as_str(),
        "reported_by": reporter(),
        "reported_at": now_rfc3339(),
    });
    if let Some(calls) = crate::calls::report_calls(&shared.paths, run_name, None) {
        report["calls"] = calls;
    }
    let _ = audit::append(&shared.paths, &report);
    *shared.state.lock().unwrap() = NameState::Halting;
    for child in shared.children.lock().unwrap().iter_mut() {
        if !matches!(child.state, NameState::Killed | NameState::Severed) {
            child.state = NameState::Halting;
        }
    }
    *shared.halt.lock().unwrap() = Some(halt);
    write_run_record(shared);
    json!({ "ok": true, "reports": [report] })
}

/// Escalates a halt to a kill at its deadline, without a further order
/// (6.3). The escalation goes on record first, as one `halt_escalated`
/// entry, which the check service's index reads as a kill (D-177). Called
/// with the operation lock held.
fn escalate_halt(shared: &Shared, halt: Halt) -> Value {
    let run_name = shared.spec.name.as_str();
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "halt_escalated",
            "order": halt.id,
            "name": run_name,
            "deadline": halt.deadline,
            "at": now_rfc3339(),
        }),
    );
    if let Some(proxy) = &shared.proxy {
        proxy.halt_for(
            Some(&halt.id),
            &format!("killed by order {}: its halt reached its deadline", halt.id),
        );
    }
    let outcome = enforce(Level::Kill, &|| shared.tracker.live_swept());
    halt_report(shared, &halt, outcome, true)
}

/// The final report of a halt (D-175). With `finish`, the run's name is
/// latched with the result, by the halt's order, and the run shows it; a
/// kill that overtook the halt has done that already.
///
/// The latch comes first, then the report (D-267), as for a hold or a kill
/// (D-257): a report in the log never proves a stop that the latch does not
/// claim yet. A supervisor lost in between leaves the latch without its
/// report: the anchor (D-59), or under systemd the service's stop command
/// (D-60), then latches the name severed by an order of its own and reports
/// that; with neither, `vf killhook status` shows the latch as claimed and
/// not reported.
fn halt_report(
    shared: &Shared,
    halt: &Halt,
    (result, stage, residual): (NameState, &'static str, Vec<Value>),
    finish: bool,
) -> Value {
    let run_name = shared.spec.name.as_str();
    if finish {
        // A latch there whose order the log lacks, such as a kill of the
        // run's own name under a halt of a prefix above it, has its order
        // logged first (D-281). `killed` and `severed` are the highest
        // states, so no latch there is kept for being higher.
        let carried = halt.jws.clone().map(latch::Carried::Signed);
        let _ = latch::replace(
            &shared.paths,
            &Latch {
                name: run_name.to_string(),
                state: result,
                order: halt.id.clone(),
                reason: halt.reason.clone(),
                at: now_rfc3339(),
            },
            carried.as_ref(),
            latch::Over::NotLower,
        );
        *shared.state.lock().unwrap() = result;
        for child in shared.children.lock().unwrap().iter_mut() {
            if child.state != NameState::Killed {
                child.state = result;
            }
        }
        write_run_record(shared);
    }
    let mut report = json!({
        "type": "report",
        "v": PROTOCOL_VERSION,
        "id": names::new_report_id(),
        "order": halt.id,
        "name": run_name,
        "items": [item(shared.primary, stage, KILL_WINDOW)],
        "residual": residual,
        "result": result.as_str(),
        "reported_by": reporter(),
        "reported_at": now_rfc3339(),
    });
    if stage == "confirmed" {
        if let Some(issued) = halt.issued_ms {
            report["time_to_halt_ms"] = json!(now_ms().saturating_sub(issued));
        }
    }
    let until = now_ms() + KILL_WINDOW.as_millis() as u64;
    if let Some(calls) = crate::calls::report_calls(&shared.paths, run_name, Some(until)) {
        report["calls"] = calls;
        report["reported_at"] = json!(now_rfc3339());
    }
    if finish {
        // For tests only, between the two writes (D-267).
        crate::pause::between_halt_writes();
    }
    let _ = audit::append(&shared.paths, &report);
    report
}

/// Watches the deadline of the halt in force, and escalates it when it
/// comes (6.3).
fn watch_halt(shared: &Shared) {
    loop {
        thread::sleep(Duration::from_millis(20));
        let due = |halt: &Option<Halt>| {
            halt.as_ref()
                .is_some_and(|halt| now_ms() >= halt.deadline_ms)
        };
        if !due(&shared.halt.lock().unwrap()) {
            continue;
        }
        let _guard = shared.op.lock().unwrap();
        let halt = {
            let mut halt = shared.halt.lock().unwrap();
            if !due(&halt) {
                continue;
            }
            halt.take()
        };
        if let Some(halt) = halt {
            if *shared.state.lock().unwrap() == NameState::Halting {
                escalate_halt(shared, halt);
            }
        }
    }
}

/// Holds the run because one of the supervisor's own rules tripped. The
/// order is the supervisor's own, so it is logged but carries no signature:
/// nothing accepts it over a socket.
fn breaker_hold(shared: &Shared, trip: &Trip) {
    let _guard = shared.op.lock().unwrap();
    // A throttled run is held as any run is; the hold replaces the throttle
    // (D-183, D-186).
    if !matches!(
        *shared.state.lock().unwrap(),
        NameState::Running | NameState::Throttled
    ) {
        return;
    }
    let issued_ms = now_ms();
    let id = names::new_record_id("o");
    let run_name = shared.spec.name.as_str();
    shared.last_stop.fetch_max(issued_ms, Ordering::SeqCst);
    let order = json!({
        "type": "order",
        "v": PROTOCOL_VERSION,
        "id": id,
        "target": run_name,
        "level": "hold",
        "reason": trip.reason,
        "issued_by": { "type": "rule", "id": trip.rule },
        "issued_at": rfc3339(issued_ms),
        "expires_at": rfc3339(issued_ms + 300_000),
        "epoch": issued_ms,
        "require": "confirmed",
    });
    // Latched first, so the name stays held even if this process is lost,
    // and so that the gate and the check service, which read the latch,
    // already treat the name as held once the order is in the audit log
    // (D-258). The latch carries the order, unsigned, as a rule's are
    // (D-259). A latch there that is higher stays: a kill or a halt `vf`
    // latched and has not yet delivered, of which this supervisor has not
    // heard. The hold is still logged and applied, under that latch
    // (D-281 b). A latch there whose order the log lacks has it logged
    // first (D-281 a). With the lock on the name held elsewhere for longer
    // than a writer waits, no latch is written, and the hold is logged and
    // applied all the same (D-284).
    let _ = latch::replace(
        &shared.paths,
        &Latch {
            name: run_name.to_string(),
            state: NameState::Held,
            order: id.clone(),
            reason: trip.reason.clone(),
            at: rfc3339(issued_ms),
        },
        Some(&latch::Carried::Record(order.clone())),
        latch::Over::NotLower,
    );
    crate::pause::between_writes();
    let _ = latch::log_once(&shared.paths, run_name, &id, std::slice::from_ref(&order));
    // The proxy already refuses new calls; this closes those in flight
    // (D-146).
    if let Some(proxy) = &shared.proxy {
        proxy.halt_for(Some(&id), &trip.reason);
    }
    log_applied(shared, &id, run_name, Level::Hold);
    let (result, stage, residual) = enforce(Level::Hold, &|| shared.tracker.live_swept());
    let mut report = json!({
        "type": "report",
        "v": PROTOCOL_VERSION,
        "id": names::new_report_id(),
        "order": id,
        "name": run_name,
        "items": [item(shared.primary, stage, window(Level::Hold))],
        "residual": residual,
        "result": result.as_str(),
        "reported_by": reporter(),
        "reported_at": now_rfc3339(),
    });
    if stage == "confirmed" {
        report["time_to_halt_ms"] = json!(now_ms().saturating_sub(issued_ms));
    }
    let until = issued_ms + window(Level::Hold).as_millis() as u64;
    if let Some(calls) = crate::calls::report_calls(&shared.paths, run_name, Some(until)) {
        report["calls"] = calls;
        report["reported_at"] = json!(now_rfc3339());
    }
    let _ = audit::append(&shared.paths, &report);
    // Shown only now, so that whoever sees the run held finds the report.
    *shared.state.lock().unwrap() = result;
    for child in shared.children.lock().unwrap().iter_mut() {
        if child.state != NameState::Killed {
            child.state = result;
        }
    }
    write_run_record(shared);
    eprintln!(
        "killhook: {run_name} is held: {} (order {id}). Reset it with: violetfish killhook reset {run_name} --reason <text>",
        trip.reason
    );
}

/// Whether the run, or a child the target is at or beneath, is killed or
/// severed. Lock order: state before children.
fn already_killed(shared: &Shared, target: &str) -> bool {
    let killed = |state: NameState| matches!(state, NameState::Killed | NameState::Severed);
    let state = *shared.state.lock().unwrap();
    if covers(target, &shared.spec.name) {
        return killed(state);
    }
    let children = shared.children.lock().unwrap();
    children
        .iter()
        .any(|child| covers(&child.name, target) && killed(child.state))
}

/// Whether a reset on `target` removes a `held` or `severed` latch on `name`
/// or above it.
fn unlatches_a_hold(shared: &Shared, name: &str, target: &str) -> bool {
    latch::list(&shared.paths).is_ok_and(|latches| {
        latches.iter().any(|latch| {
            covers(&latch.name, name)
                && covers(target, &latch.name)
                && matches!(latch.state, NameState::Held | NameState::Severed)
        })
    })
}

/// Whether `name` is still latched by a latch that `target` does not cover:
/// one above the target. A reset is asked before `vf` removes the latches
/// it covers, so only those above keep work held (D-95).
fn latched_above(shared: &Shared, name: &str, target: &str) -> bool {
    match latch::list(&shared.paths) {
        Ok(latches) => latches
            .iter()
            .any(|latch| covers(&latch.name, name) && !covers(target, &latch.name)),
        // If the latches cannot be read, nothing resumes.
        Err(_) => true,
    }
}

/// Whether the other end of the connection has closed it: a read that would
/// not block finds the end of the stream (D-94).
fn peer_gone(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut byte = [0u8; 1];
    // SAFETY: reads at most one byte into a buffer this function owns, and
    // only peeks, so nothing is taken from the stream.
    let read = unsafe {
        libc::recv(
            stream.as_raw_fd(),
            byte.as_mut_ptr().cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    read == 0
}

/// Checks a reset and lets held work it covers continue, unless a latch
/// still covers that work. Starts nothing.
fn apply_reset(shared: &Shared, request: &Value, late: bool) -> Value {
    let reset = match accept(shared, request, "reset", Role::Reset, late) {
        Ok(reset) => reset,
        Err(message) => return refuse(&message),
    };
    let run_name = shared.spec.name.as_str();
    let mut resumed = Vec::new();
    // Runs whose throttle the reset ended (D-183).
    let mut unthrottled = Vec::new();
    let mut state = shared.state.lock().unwrap();
    let mut children = shared.children.lock().unwrap();
    let live = refresh_children(&shared.tracker, &mut children);

    if covers(&reset.target, run_name) {
        // A run `vf` stopped itself when this supervisor did not answer
        // (D-93) may show here as running: the hold may never have reached
        // this supervisor, and on macOS a record whose sender gave up before
        // it was accepted is lost. The latch this reset removes says it is
        // held, so it is continued too.
        let held = *state == NameState::Held
            || (*state == NameState::Running && unlatches_a_hold(shared, run_name, &reset.target));
        if held && !latched_above(shared, run_name, &reset.target) {
            for proc in &live {
                procs::signal(proc.pid, libc::SIGCONT);
            }
            *state = NameState::Running;
            for child in children.iter_mut().filter(|c| c.state == NameState::Held) {
                child.state = NameState::Running;
            }
            if let Some(proxy) = &shared.proxy {
                proxy.clear();
            }
            resumed.push(run_name.to_string());
        } else if *state == NameState::Throttled {
            // A reset that covers the run ends its throttle, whether or not
            // it clears a latch (D-183). Nothing else changes.
            if let Some(proxy) = &shared.proxy {
                proxy.end_throttle();
            }
            *state = NameState::Running;
            for child in children
                .iter_mut()
                .filter(|c| c.state == NameState::Throttled)
            {
                child.state = NameState::Running;
            }
            unthrottled.push(run_name.to_string());
        }
    } else if covers(run_name, &reset.target) {
        // A held run keeps its children held whatever is reset beneath it.
        // A child of a throttled run goes back to being throttled with it.
        if matches!(*state, NameState::Running | NameState::Throttled) {
            let back = *state;
            for name in addressed(&children, &reset.target) {
                if latched_above(shared, &name, &reset.target) {
                    continue;
                }
                let mut woke = false;
                let mut members = BTreeSet::new();
                for child in children.iter_mut().filter(|c| covers(&name, &c.name)) {
                    if child.state == NameState::Held {
                        child.state = back;
                        woke = true;
                    }
                    members.extend(child.members.iter().copied());
                }
                if woke {
                    for pid in members {
                        procs::signal(pid, libc::SIGCONT);
                    }
                    resumed.push(name);
                }
            }
        }
    } else {
        return refuse_record(
            shared,
            "reset",
            &reset,
            "reset target does not cover this run",
        );
    }
    drop(children);
    drop(state);
    write_run_record(shared);
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "resumed",
            "reset": reset.id,
            "names": resumed,
            "unthrottled": unthrottled,
            "at": now_rfc3339(),
        }),
    );
    json!({ "ok": true, "resumed": resumed, "unthrottled": unthrottled })
}

/// Gives the calling process a name beneath the run, or beneath the child it
/// already belongs to. The caller is identified by the kernel, not by what it
/// says, so a process can only ever register itself.
fn register_child(shared: &Shared, peer: i32, request: &Value) -> Value {
    let Some(label) = request.get("label").and_then(Value::as_str) else {
        return refuse("register_child needs a label");
    };
    // A throttled run still runs: a child registered beneath it is
    // throttled with it, since its calls pass the run's gate (D-188).
    let run_state = *shared.state.lock().unwrap();
    if !matches!(run_state, NameState::Running | NameState::Throttled) {
        return refuse("the run is not running");
    }
    let mut children = shared.children.lock().unwrap();
    let live = refresh_children(&shared.tracker, &mut children);
    if !live.iter().any(|p| p.pid == peer) {
        return refuse("caller is not a live process of this run");
    }
    // The parent is the deepest child the caller already belongs to.
    let parent = children
        .iter()
        .filter(|c| c.members.contains(&peer))
        .max_by_key(|c| c.name.len());
    let parent_name = match parent {
        Some(parent) if !matches!(parent.state, NameState::Running | NameState::Throttled) => {
            return refuse("the parent agent is not running")
        }
        Some(parent) => parent.name.clone(),
        None => shared.spec.name.clone(),
    };
    let name = format!("{parent_name}/{label}");
    if !killhook_proto::is_anl_name(&name) {
        return refuse("label is not a valid name segment");
    }
    match latch::blocking(&shared.paths, &name) {
        Ok(None) => {}
        Ok(Some(latch)) => {
            return json!({
                "ok": false,
                "latched": true,
                "error": format!(
                    "{} is {} (order {}, reason: {})",
                    latch.name, latch.state.as_str(), latch.order, latch.reason
                ),
            })
        }
        Err(_) => return refuse("latches cannot be read"),
    }
    if let Some(existing) = children.iter().position(|c| c.name == name) {
        if !children[existing].ended {
            return refuse("that name is in use by a live child");
        }
        children.remove(existing);
    }
    if children.len() >= MAX_CHILDREN {
        return refuse("too many children registered");
    }
    children.push(Child {
        name: name.clone(),
        root: peer,
        members: BTreeSet::from([peer]),
        state: run_state,
        ended: false,
    });
    drop(children);
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "child_registered",
            "name": name,
            "parent": parent_name,
            "pid": peer,
            "at": now_rfc3339(),
        }),
    );
    json!({ "ok": true, "name": name })
}

/// Serves registration requests that arrive through the pipe. Each line
/// names a process and a label. The process must be in the run and must be
/// the one holding the pipe open, so a process can only register itself.
#[cfg(target_os = "linux")]
fn serve_register_pipe(shared: &Shared, pipe: crate::register::Pipe) {
    use crate::register;
    let mut lines = BufReader::new(&pipe.file).take(u64::MAX).lines();
    while let Some(Ok(line)) = lines.next() {
        if line.len() > 1024 {
            continue;
        }
        let Ok(request) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(pid) = request["pid"].as_i64().map(|pid| pid as i32) else {
            continue;
        };
        // Nothing is sent to a process outside the run, whatever the line says.
        if !shared.tracker.live().iter().any(|p| p.pid == pid) || !pipe.held_by(pid) {
            continue;
        }
        let reply = {
            let _guard = shared.op.lock().unwrap();
            register_child(shared, pid, &request)
        };
        let error = reply["error"].as_str().unwrap_or("");
        let code = if reply["ok"] == json!(true) {
            register::OK
        } else if reply["latched"] == json!(true) {
            register::LATCHED
        } else if error.contains("in use") {
            register::IN_USE
        } else if error.contains("not running") {
            register::NOT_RUNNING
        } else if error.contains("label") {
            register::BAD_LABEL
        } else {
            register::REFUSED
        };
        register::answer(pid, code);
    }
}

fn status(shared: &Shared) -> Value {
    // Lock order everywhere: state before children.
    let state = *shared.state.lock().unwrap();
    let mut children = shared.children.lock().unwrap();
    let live = refresh_children(&shared.tracker, &mut children);
    let pids: Vec<i32> = live.iter().map(|p| p.pid).collect();
    let children: Vec<Value> = children
        .iter()
        .map(|c| {
            json!({
                "name": c.name,
                "state": if c.ended && matches!(c.state, NameState::Running | NameState::Throttled) { "ended" } else { c.state.as_str() },
                "root_pid": c.root,
                "pids": c.members,
            })
        })
        .collect();
    json!({
        "ok": true,
        "status": {
            "name": shared.spec.name,
            "run_id": shared.spec.run_id,
            "state": state.as_str(),
            "halt": shared.halt.lock().unwrap().as_ref().map(|halt| json!({
                "order": halt.id,
                "deadline": halt.deadline,
            })),
            "primary_pid": shared.primary,
            "pids": pids,
            "children": children,
            "model": shared.proxy.as_ref().map(Proxy::stats),
            "started_at": shared.started_at,
            "containment": shared.spec.containment(),
            "tracking": shared.tracker.mode().as_str(),
            "watchdog": watchdog_member(&shared.spec),
            // Readings of the process table: in all, and those made to tell
            // who a caller is. The second must not grow with connections.
            "process_table_reads": procs::table_reads(),
            "process_table_reads_for_callers": shared.reads_for_callers.load(Ordering::Relaxed),
        }
    })
}

/// The process at the other end of the connection, as the kernel reports it.
#[cfg(target_os = "linux")]
fn peer_pid(stream: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: cred and len describe a valid buffer of the size passed.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    (rc == 0 && cred.pid > 0).then_some(cred.pid)
}

#[cfg(target_os = "macos")]
fn peer_pid(stream: &UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
    // SAFETY: pid and len describe a valid buffer of the size passed.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    (rc == 0 && pid > 0).then_some(pid)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn peer_pid(_stream: &UnixStream) -> Option<i32> {
    None
}

/// Where a connection comes from.
enum Peer {
    /// A process outside the run: the operator's tool.
    Operator,
    /// A process of the run. It may register itself as a child, nothing else.
    Inside(i32),
    /// A process of some other run. It is given nothing.
    OtherRun,
    /// Could not be identified, so it is given nothing.
    Unknown,
}

/// True if the process belongs to a run other than this one. It does if it
/// carries another run's marker, or if any process above it is the
/// supervisor of a registered run. Either sign is enough, because an agent
/// can drop the marker but cannot change who started it.
/// Whether a registered supervisor other than this one is above `pid`.
fn below_another_supervisor(shared: &Shared, pid: i32) -> bool {
    let me = std::process::id() as i32;
    let supervisors: Vec<i32> = crate::client::list_runs(&shared.paths)
        .unwrap_or_default()
        .iter()
        .filter_map(|run| run.record["supervisor_pid"].as_i64())
        .map(|pid| pid as i32)
        .filter(|pid| *pid != me)
        .collect();
    procs::ancestors(pid)
        .iter()
        .any(|ancestor| supervisors.contains(ancestor))
}

/// What a supervisor reads of a process above a caller, or of the caller
/// itself, to tell whether it belongs to another run (D-162).
#[derive(Debug, Clone, Default)]
struct Above {
    pid: i32,
    /// Its arguments, if they could be read.
    argv: Vec<String>,
    /// Its control group, as `/proc/<pid>/cgroup` gives it, if read.
    cgroup: Option<String>,
}

/// Whether `caller`, or a process in `above` (its parents, nearest first),
/// marks it as a process of another run: a supervisor other than `me`
/// above it, a `killhook run` anchor other than `my_anchor` above it, or
/// its own control group a `killhook-<id>.service` unit of a run other
/// than `my_run_id` (D-162).
fn another_run_above(
    caller: &Above,
    above: &[Above],
    me: i32,
    my_anchor: i32,
    my_run_id: &str,
) -> bool {
    let program = |argv: &[String]| {
        argv.first()
            .map(|first| first.rsplit('/').next().unwrap_or(first).to_string())
    };
    // A supervisor: `<violetfish> __supervise`, or `killhookd supervise`.
    let supervisor = |argv: &[String]| {
        argv.get(1).is_some_and(|a| a == "__supervise")
            || (program(argv).as_deref() == Some("killhookd")
                && argv.get(1).is_some_and(|a| a == "supervise"))
    };
    // An anchor: `<vf> killhook run`, whatever the program is called.
    let anchor = |argv: &[String]| {
        argv.get(1).is_some_and(|a| a == "killhook") && argv.get(2).is_some_and(|a| a == "run")
    };
    let other_unit = caller.cgroup.as_deref().is_some_and(|cgroup| {
        cgroup
            .lines()
            .flat_map(|line| line.trim().split('/'))
            .filter_map(|part| part.strip_prefix("killhook-")?.strip_suffix(".service"))
            .any(|id| !id.is_empty() && id != my_run_id)
    });
    other_unit
        || above.iter().any(|process| {
            (process.pid != me && supervisor(&process.argv))
                || (process.pid != my_anchor && anchor(&process.argv))
        })
}

/// Whether what can be read of `pid` and its parents marks it as a process
/// of another run (D-162): on Linux only, where they can be read.
fn another_run_by_ancestry(shared: &Shared, pid: i32) -> bool {
    // Arguments and control groups are read on Linux only, so elsewhere
    // nothing here can find another run, and its ancestors would cost a
    // reading of the process table, a `ps`, for every caller (#62).
    if !cfg!(target_os = "linux") {
        return false;
    }
    let me = std::process::id() as i32;
    // SAFETY: getppid takes no arguments and cannot fail.
    let my_anchor = unsafe { libc::getppid() };
    let caller = Above {
        pid,
        argv: Vec::new(),
        cgroup: procs::cgroup(pid),
    };
    let above: Vec<Above> = procs::ancestors(pid)
        .into_iter()
        .map(|pid| Above {
            pid,
            argv: procs::argv(pid).unwrap_or_default(),
            cgroup: None,
        })
        .collect();
    another_run_above(&caller, &above, me, my_anchor, shared.tracker.run_id())
}

/// Classifies a caller and counts the process-table readings that took.
fn classify(shared: &Shared, stream: &UnixStream) -> Peer {
    let before = procs::table_reads_here();
    let peer = classify_caller(shared, stream);
    shared
        .reads_for_callers
        .fetch_add(procs::table_reads_here() - before, Ordering::Relaxed);
    peer
}

/// Who a caller is, without a fresh reading of the process table for the
/// run's own members: a connection must not cost a reading, or many of them
/// delay the operator's (D-57).
///
/// * A process of the run, as the tracker already knows it, is inside.
/// * Otherwise the run marker decides: this run's marker is inside in
///   observed mode, where the tracker counts marked processes as members
///   anyway; any other marker, or this run's marker on a process that is not
///   beneath this supervisor in subreaper mode, is another run.
/// * Without a marker, a registered supervisor above the caller makes it
///   another run; so does, on Linux, any other run's supervisor or anchor
///   above it, whatever state directory it uses, or another run's systemd
///   unit as its control group (D-162). Anything else is the operator.
fn classify_caller(shared: &Shared, stream: &UnixStream) -> Peer {
    let Some(pid) = peer_pid(stream) else {
        return Peer::Unknown;
    };
    if shared.tracker.is_member(pid) {
        return Peer::Inside(pid);
    }
    match procs::env_value(pid, track::MARKER) {
        Some(id) if id == shared.tracker.run_id() && shared.tracker.mode() == Mode::Observed => {
            Peer::Inside(pid)
        }
        Some(_) => Peer::OtherRun,
        None if below_another_supervisor(shared, pid) => Peer::OtherRun,
        None if another_run_by_ancestry(shared, pid) => Peer::OtherRun,
        None => Peer::Operator,
    }
}

fn read_request(stream: UnixStream, timeout: Duration) -> Option<Result<Value, ()>> {
    let _ = stream.set_read_timeout(Some(timeout));
    let mut line = String::new();
    // A request is one short line. Refuse to buffer more than that.
    let mut reader = BufReader::new(stream.take(64 * 1024));
    reader.read_line(&mut line).ok()?;
    Some(serde_json::from_str::<Value>(&line).map_err(|_| ()))
}

fn handle(shared: &Shared, stream: UnixStream) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    // To see whether the sender has gone, apart from the writer.
    let probe = stream.try_clone().ok();
    let mut send = |reply: Value| {
        let _ = writeln!(writer, "{reply}");
        let _ = writer.flush();
    };
    match classify(shared, &stream) {
        Peer::Unknown => send(refuse("the caller could not be identified")),
        // Answered and dropped at once: an agent learns nothing about a run
        // it is not part of, and cannot tie up its supervisor.
        Peer::OtherRun => send(refuse("requests from inside another run are refused")),
        Peer::Inside(pid) => {
            // The agent gets little time and few connections, so it cannot
            // keep the supervisor busy.
            if shared.insiders.fetch_add(1, Ordering::SeqCst) < MAX_INSIDERS {
                match read_request(stream, Duration::from_secs(1)) {
                    Some(Ok(request)) => {
                        let reply = match request.get("op").and_then(Value::as_str) {
                            Some("register_child") => {
                                let _guard = shared.op.lock().unwrap();
                                register_child(shared, pid, &request)
                            }
                            _ => refuse("requests from inside the run are refused"),
                        };
                        send(reply);
                    }
                    Some(Err(())) => send(refuse("request is not valid JSON")),
                    None => {}
                }
            }
            shared.insiders.fetch_sub(1, Ordering::SeqCst);
        }
        Peer::Operator => {
            // A bound on idle connections, so that whatever opens them
            // cannot use up the supervisor's threads.
            struct Slot<'a>(&'a AtomicUsize);
            impl Drop for Slot<'_> {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let taken = shared.outsiders.fetch_add(1, Ordering::SeqCst);
            let _slot = Slot(&shared.outsiders);
            if taken >= MAX_OUTSIDERS {
                // Marked, so that `vf` takes the other route for an order,
                // as for a supervisor that does not answer (D-280).
                let mut busy = refuse("the supervisor is busy; try again");
                busy["busy"] = json!(true);
                return send(busy);
            }
            let request = match read_request(stream, Duration::from_secs(2)) {
                Some(Ok(request)) => request,
                Some(Err(())) => return send(refuse("request is not valid JSON")),
                None => return,
            };
            let op = request.get("op").and_then(Value::as_str);
            let record = matches!(op, Some("order" | "reset"));
            // Said at once, before waiting for the lock, so that `vf` can
            // tell a supervisor that does not answer within 2 s (D-97).
            if record {
                send(json!({ "received": true }));
                // The signature, the key and its role are checked before the
                // lock is taken, so that records no enrolled key signed are
                // refused at once and cannot queue ahead of the operator's
                // (#62). They are checked again under the lock.
                let role = if op == Some("reset") {
                    Role::Reset
                } else {
                    Role::Stop
                };
                let kind = op.unwrap_or("order");
                let signed = match request.get("jws").and_then(Value::as_str) {
                    Some(jws) => verify_signed(&shared.paths, jws, role).map(|_| ()),
                    None => Err(format!("unsigned: a {kind} must arrive as a signed JWS")),
                };
                if let Err(reason) = signed {
                    return send(refuse(&reason));
                }
            }
            // Orders and resets hold the lock until the reply has been sent,
            // so the supervisor cannot exit between applying and reporting.
            let _guard = record.then(|| shared.op.lock().unwrap());
            // Looked at with the lock held, just before acting (D-94).
            let late = record && probe.as_ref().is_some_and(peer_gone);
            send(match op {
                Some("order") => apply_order(shared, &request, late),
                Some("reset") => apply_reset(shared, &request, late),
                Some("status") => status(shared),
                _ => refuse("unknown operation"),
            });
        }
    }
}

/// Milliseconds for a time option, at least `least`.
fn parse_ms(option: &str, value: &str, least: u64) -> Result<u64, String> {
    value
        .parse::<u64>()
        .ok()
        .filter(|ms| *ms >= least)
        .ok_or_else(|| format!("{option} needs a number of milliseconds, at least {least}"))
}

/// Waits for the primary process, reaping every other child on the way.
/// Returns the primary's exit status in shell convention.
fn wait_for_primary(primary: i32, adopting: bool) -> i32 {
    // An adopting supervisor collects every orphan handed to it. Otherwise
    // it waits for the agent alone, and leaves its own helper processes to
    // the code that started them.
    let which = if adopting { -1 } else { primary };
    loop {
        let mut status = 0;
        // SAFETY: status points to a valid integer.
        let pid = unsafe { libc::waitpid(which, &mut status, libc::WNOHANG) };
        if pid == primary {
            return if libc::WIFEXITED(status) {
                libc::WEXITSTATUS(status)
            } else if libc::WIFSIGNALED(status) {
                128 + libc::WTERMSIG(status)
            } else {
                1
            };
        }
        if pid <= 0 {
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Collects the exit status of every remaining child so that none is left as
/// a zombie when the supervisor exits. Stops when there are no children or
/// the window closes.
fn reap_children(window: Duration) {
    let deadline = Instant::now() + window;
    loop {
        let mut status = 0;
        // SAFETY: status points to a valid integer.
        let pid = unsafe { libc::waitpid(-1, &mut status, libc::WNOHANG) };
        if pid < 0 || Instant::now() >= deadline {
            return;
        }
        if pid == 0 {
            thread::sleep(POLL);
        }
    }
}

/// Supervises one run and returns the agent's exit status. When started by
/// an anchor (D-59), tells it on every way out that the run ended as meant;
/// only a supervisor that dies leaves it untold. In a systemd service
/// (D-60) a live marker stands for the run until then, which is how the
/// service's stop command tells a lost supervisor from a finished run.
pub fn supervise(paths: Paths, spec: RunSpec) -> i32 {
    crate::anchor::attach();
    // For tests only, and read before anything else (D-257).
    crate::pause::read_at_start("killhookd");
    crate::pause::read_release_at_start("killhookd");
    crate::pause::read_halt_report_at_start("killhookd");
    let hold_lock = crate::pause::test_switch(
        "killhookd",
        crate::pause::HOLD_LOCK_SWITCH,
        "the supervisor holds its operation lock while the file it names is there, at most 60 seconds, and stops beating to the watchdog once it has held it 15 seconds (D-232)",
    )
    .map(PathBuf::from);
    let _ = crate::pause::test_switch(
        "killhookd",
        "KILLHOOK_TEST_START_DELAY_MS",
        "the supervisor waits before it checks the latches at start, at most 10 seconds (D-56)",
    );
    let live = crate::anchor::live_marker(&paths, &spec.run_id);
    let marked = !crate::anchor::in_service()
        || paths
            .ensure()
            .and_then(|()| fs::write(&live, b""))
            .map_err(|e| eprintln!("killhookd: cannot mark the run as live: {e}"))
            .is_ok();
    let record = paths.run_record(&spec.run_id);
    let exit = if marked {
        supervise_run(paths, spec, hold_lock)
    } else {
        1
    };
    let _ = fs::remove_file(record);
    let _ = fs::remove_file(&live);
    crate::anchor::finished(exit);
    exit
}

fn supervise_run(paths: Paths, spec: RunSpec, hold_lock: Option<PathBuf>) -> i32 {
    if let Err(e) = paths.ensure() {
        eprintln!("killhookd: cannot prepare state directory: {e}");
        return 1;
    }
    // The beats start before the agent does (D-232).
    let beating = Arc::new(std::sync::OnceLock::new());
    {
        let beating = Arc::clone(&beating);
        let interval = spec.watchdog_ms;
        thread::spawn(move || beat(interval, beating));
    }
    let socket = paths.run_socket(&spec.run_id);
    let _ = fs::remove_file(&socket);
    let listener = match UnixListener::bind(&socket) {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!(
                "killhookd: cannot open control socket {}: {e}",
                socket.display()
            );
            return 1;
        }
    };
    let _ = fs::set_permissions(&socket, fs::Permissions::from_mode(0o600));

    let mode = if !spec.observe_processes && become_subreaper() {
        Mode::Subreaper
    } else {
        Mode::Observed
    };
    let tracker = Tracker::new(mode, &spec.run_id);

    // Make the run discoverable, and only then check the latch. An order
    // latches the name before it looks for runs, so one of the two always
    // sees the other: either the order finds this run, or this check finds
    // the latch. Checking only before the run is discoverable, as the `run`
    // command does, leaves a gap in which a kill reaches neither.
    write_record(&paths, &spec, 0, NameState::Running, &now_rfc3339(), mode);
    let refuse_start = |why: String| {
        eprintln!(
            "killhookd: {} is {why}; the agent was not started",
            spec.name
        );
        let _ = fs::remove_file(paths.run_record(&spec.run_id));
        let _ = fs::remove_file(&socket);
        3
    };
    // Debug builds only: hold the start-up window open, so that a test can
    // land a kill inside it (D-56). A release build has no such delay.
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var("KILLHOOK_TEST_START_DELAY_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
    {
        thread::sleep(Duration::from_millis(ms.min(10_000)));
    }
    match latch::blocking(&paths, &spec.name) {
        Ok(None) => {}
        Ok(Some(latch)) => {
            return refuse_start(format!(
                "latched as {} (order {}, reason: {})",
                latch.state.as_str(),
                latch.order,
                latch.reason
            ))
        }
        Err(e) => return refuse_start(format!("not startable: latches cannot be read: {e}")),
    }
    // A throttle on a name above this run, whose order may still be applied,
    // is applied at the start (D-188). Read after the record is written, as
    // the latches are, so that either `vf` delivers the throttle to this run
    // or this run finds its record.
    let throttles_found_at = now_ms();
    let start_throttles = match start_throttles(&paths, &spec.name, throttles_found_at) {
        Ok(orders) => orders,
        Err(why) => return refuse_start(why),
    };
    let rate = spec.proxy.as_ref().and_then(|config| config.throttle_rate);
    if let (Some(first), None) = (start_throttles.first(), rate) {
        // No default rate: it does not start unthrottled, which would
        // loosen the order (D-180, D-188).
        return refuse_start(format!(
            "throttled by order {} on {}, which covers it, and a run beneath a throttle needs --throttle-rate: VioletFish has no default rate (D-180, D-188)",
            first.payload["id"].as_str().unwrap_or("?"),
            first.payload["target"].as_str().unwrap_or("?")
        ));
    }

    // The supervisor must outlive terminal signals aimed at the agent.
    set_signals(libc::SIG_IGN);

    // The proxy has to be listening before the agent starts, because the
    // agent's environment carries its address, and before the scope is
    // built, because the agent must be allowed to connect to its port.
    let (proxy, trips) = match spec.proxy.clone().map(Proxy::start) {
        Some(Ok((proxy, trips))) => (Some(proxy), Some(trips)),
        Some(Err(e)) => {
            eprintln!("killhookd: cannot start the model proxy: {e}");
            let _ = fs::remove_file(&socket);
            return 1;
        }
        None => (None, None),
    };
    // Slowed from the agent's first call: the orders are accepted and
    // reported once the run is set up, below.
    if let (Some(first), Some(proxy)) = (start_throttles.first(), &proxy) {
        proxy.throttle(first.payload["id"].as_str().unwrap_or("?"));
    }

    // Build the file scope now and enforce it in the child just before the
    // agent starts.
    let mut prepared = match &spec.scope {
        Some(file_scope) => {
            let mut file_scope = file_scope.clone();
            if let (Some(ports), Some(proxy)) = (file_scope.tcp_ports.as_mut(), &proxy) {
                ports.push(proxy.port());
            }
            match scope::prepare(&file_scope) {
                Ok(prepared) => Some(prepared),
                Err(message) => {
                    eprintln!("killhookd: {message}");
                    let _ = fs::remove_file(&socket);
                    return 1;
                }
            }
        }
        None => None,
    };

    // Where the scope is enforced by a system tool rather than in this
    // process, the agent is started through that tool.
    let argv = match &spec.scope {
        Some(file_scope) => scope::wrap_for(file_scope, Some(&socket), &spec.command),
        None => spec.command.clone(),
    };
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).current_dir(&spec.workspace);
    let (marker, run_id) = tracker.marker();
    command.env(marker, run_id);
    // The anchor's pipe is the supervisor's alone.
    command.env_remove(crate::anchor::FD_VARIABLE);
    // Held keys and decoys stay with the proxy: the agent has only the
    // keys' placeholders, and nothing of the decoys.
    command.env_remove(crate::decoy::VARIABLE);
    // The supervisor's own switch, not the agent's (D-257).
    command.env_remove(crate::pause::SWITCH);
    command.env_remove(crate::pause::RELEASE_SWITCH);
    command.env_remove(crate::pause::HALT_REPORT_SWITCH);
    command.env_remove(crate::pause::UNLATCH_SWITCH);
    command.env_remove(crate::pause::HOLD_LOCK_SWITCH);
    for (name, _) in std::env::vars_os() {
        if name
            .to_str()
            .is_some_and(|name| name.starts_with(&proxy::held_variable("")))
        {
            command.env_remove(name);
        }
    }
    if let Some(proxy) = &proxy {
        command.envs(proxy.env());
    }
    #[cfg(target_os = "linux")]
    let register_pipe = match spec.register_dir.as_deref().map(crate::register::create) {
        Some(Ok(pipe)) => {
            command.env(crate::register::VARIABLE, &pipe.path);
            Some(pipe)
        }
        Some(Err(e)) => {
            eprintln!("killhookd: cannot make the registration pipe: {e}");
            let _ = fs::remove_file(paths.run_record(&spec.run_id));
            let _ = fs::remove_file(&socket);
            return 1;
        }
        None => None,
    };
    // SAFETY: the closure only resets signal dispositions, which is
    // async-signal-safe. Ignored signals would otherwise be inherited.
    unsafe {
        command.pre_exec(move || {
            set_signals(libc::SIG_DFL);
            if let Some(prepared) = prepared.as_mut() {
                scope::enforce(prepared)?;
            }
            Ok(())
        });
    }
    let child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("killhookd: cannot start `{}`: {e}", spec.command[0]);
            let _ = fs::remove_file(&socket);
            return 127;
        }
    };
    let primary = child.id() as i32;
    tracker.set_primary(primary);
    // The child is reaped through waitpid below, not through this handle.
    std::mem::forget(child);

    let started_ms = now_ms();
    let shared = Arc::new(Shared {
        spec,
        paths,
        primary,
        started_at: rfc3339(started_ms),
        tracker,
        state: Mutex::new(NameState::Running),
        children: Mutex::new(Vec::new()),
        op: Mutex::new(()),
        insiders: AtomicUsize::new(0),
        outsiders: AtomicUsize::new(0),
        reads_for_callers: AtomicU64::new(0),
        applied: Mutex::new(BTreeSet::new()),
        last_stop: AtomicU64::new(0),
        proxy,
        halt: Mutex::new(None),
        start_reports: Mutex::new(Vec::new()),
    });
    let _ = beating.set(Arc::clone(&shared));
    if let Some(file) = hold_lock {
        let for_lock = Arc::clone(&shared);
        thread::spawn(move || hold_lock_while(file, for_lock));
    }
    if !start_throttles.is_empty() {
        apply_start_throttles(&shared, start_throttles, throttles_found_at);
    }
    if let Some(trips) = trips {
        let for_breakers = Arc::clone(&shared);
        thread::spawn(move || {
            for trip in trips {
                breaker_hold(&for_breakers, &trip);
            }
        });
    }
    write_run_record(&shared);
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "run_started",
            "name": shared.spec.name,
            "command": shared.spec.command,
            "containment": shared.spec.containment(),
            "tracking": mode.as_str(),
            // VioletFish's own entry, so it may say this (D-233).
            "watchdog": watchdog_member(&shared.spec),
            "at": shared.started_at,
        }),
    );
    eprintln!(
        "killhook: {} started ({}{})",
        shared.spec.name,
        if shared.spec.scope.is_some() {
            "contained: file and signal scope enforced"
        } else {
            "observed mode: no file scope"
        },
        match &shared.proxy {
            Some(proxy) => format!("; model proxy on port {}", proxy.port()),
            None => String::new(),
        }
    );

    #[cfg(target_os = "linux")]
    if let Some(pipe) = register_pipe {
        let for_pipe = Arc::clone(&shared);
        thread::spawn(move || serve_register_pipe(&for_pipe, pipe));
    }
    let for_halts = Arc::clone(&shared);
    thread::spawn(move || watch_halt(&for_halts));
    let for_listener = Arc::clone(&shared);
    thread::spawn(move || {
        // One thread per connection, so a silent client cannot delay an order.
        for stream in listener.incoming().flatten() {
            let shared = Arc::clone(&for_listener);
            thread::spawn(move || handle(&shared, stream));
        }
    });
    let for_monitor = Arc::clone(&shared);
    let mut reported: Vec<(i32, String)> = Vec::new();
    thread::spawn(move || loop {
        let observed = for_monitor.tracker.mode() == Mode::Observed;
        thread::sleep(if observed {
            OBSERVED_POLL
        } else {
            MEMBERSHIP_POLL
        });
        let mut children = for_monitor.children.lock().unwrap();
        // An observing tracker must keep looking even with no children, or
        // it would miss processes that detach.
        if observed || !children.is_empty() {
            refresh_children(&for_monitor.tracker, &mut children);
        }
        drop(children);
        // Without kernel help the anchor needs the list to fail closed.
        if observed {
            let members = for_monitor.tracker.members_with_start();
            if members != reported {
                crate::anchor::report_members(&members);
                reported = members;
            }
        }
    });

    let exit = wait_for_primary(primary, shared.tracker.mode() == Mode::Subreaper);

    // Let an order in progress finish and report before cleaning up.
    let _guard = shared.op.lock().unwrap();
    let leftovers = kill_tree(&|| shared.tracker.live_swept(), KILL_WINDOW);
    if shared.tracker.mode() == Mode::Subreaper {
        reap_children(Duration::from_secs(1));
    }
    // A halt whose run ended before its deadline has completed (D-175).
    let halt = shared.halt.lock().unwrap().take();
    if let Some(halt) = halt {
        if *shared.state.lock().unwrap() == NameState::Halting {
            let outcome = if leftovers.is_empty() {
                (NameState::Killed, "confirmed", Vec::new())
            } else {
                (
                    NameState::Severed,
                    "applied",
                    residual_items(&leftovers, "window-elapsed"),
                )
            };
            halt_report(&shared, &halt, outcome, true);
        }
    }
    // The refusals past the cap not yet summed, before the run's end
    // (D-266).
    if let Some(proxy) = &shared.proxy {
        proxy.flush_refusals();
    }
    let final_state = *shared.state.lock().unwrap();
    let _ = audit::append(
        &shared.paths,
        &json!({
            "type": "run_ended",
            "name": shared.spec.name,
            "exit": exit,
            "state": final_state.as_str(),
            "leftover_processes": leftovers.len(),
            "model": shared.proxy.as_ref().map(Proxy::stats),
            "at": now_rfc3339(),
        }),
    );
    let _ = fs::remove_file(shared.paths.run_record(&shared.spec.run_id));
    let _ = fs::remove_file(shared.paths.run_socket(&shared.spec.run_id));
    exit
}

/// A TCP port a contained agent may connect to: 1 to 65535.
pub fn parse_port(value: &str) -> Result<u16, String> {
    value
        .parse()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| format!("--allow-port needs a port from 1 to 65535, not `{value}`"))
}

/// A TCP port a contained agent may bind besides port 0: 1 to 65535
/// (D-221).
pub fn parse_bind_port(value: &str) -> Result<u16, String> {
    value
        .parse()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| format!("--allow-bind needs a port from 1 to 65535, not `{value}`"))
}

/// Parses the arguments of `killhookd supervise`.
pub fn parse_args(args: &[String]) -> Result<(Paths, RunSpec), String> {
    let mut name = None;
    let mut run_id = None;
    let mut workspace = None;
    let mut state_dir = None;
    let mut sock_dir = None;
    let mut file_scope: Option<FileScope> = None;
    let mut proxy: Option<proxy::Config> = None;
    let mut observe_processes = false;
    let mut allow_unix_sockets = false;
    let mut allow_all_ports = false;
    let mut tcp_ports: Vec<u16> = Vec::new();
    let mut bind_ports: Vec<u16> = Vec::new();
    // Each held key's variable, with the routes it may go to (D-141).
    let mut key_env: Vec<(String, Vec<String>)> = Vec::new();
    let mut register_dir: Option<PathBuf> = None;
    let mut decoys = false;
    let mut final_hold_ms = None;
    let mut token_expiry_ms = None;
    let mut throttle_queue = None;
    let mut mcp_drain_ms = None;
    let mut watchdog_ms = DEFAULT_WATCHDOG_MS;
    let mut on_daemon_loss = Level::Hold;
    let mut i = 0;
    while i < args.len() {
        let key = args[i].as_str();
        if key == "--" {
            i += 1;
            break;
        }
        if key == "--allow-unix-sockets" {
            allow_unix_sockets = true;
            i += 1;
            continue;
        }
        if key == "--allow-all-ports" {
            allow_all_ports = true;
            i += 1;
            continue;
        }
        if key == "--observe-processes" {
            observe_processes = true;
            i += 1;
            continue;
        }
        if key == "--proxy" {
            proxy.get_or_insert_with(proxy::Config::default);
            i += 1;
            continue;
        }
        if key == "--decoys" {
            decoys = true;
            i += 1;
            continue;
        }
        let value = args
            .get(i + 1)
            .ok_or_else(|| format!("{key} needs a value"))?
            .clone();
        match key {
            "--name" => name = Some(value),
            "--run-id" => run_id = Some(value),
            "--workspace" => workspace = Some(PathBuf::from(value)),
            "--state-dir" => state_dir = Some(PathBuf::from(value)),
            "--sock-dir" => sock_dir = Some(PathBuf::from(value)),
            "--ro" => file_scope
                .get_or_insert_with(FileScope::default)
                .read_only
                .push(PathBuf::from(value)),
            "--rw" => file_scope
                .get_or_insert_with(FileScope::default)
                .read_write
                .push(PathBuf::from(value)),
            "--register-dir" => register_dir = Some(PathBuf::from(value)),
            "--allow-port" => tcp_ports.push(parse_port(&value)?),
            "--allow-bind" => bind_ports.push(parse_bind_port(&value)?),
            "--key-env" => key_env.push(proxy::parse_key_env(&value)?),
            "--upstream-key" => proxy
                .get_or_insert_with(proxy::Config::default)
                .key_places
                .push(proxy::parse_upstream_key(&value)?),
            "--budget" => {
                proxy.get_or_insert_with(proxy::Config::default).budget =
                    Some(proxy::Budget::parse(&value)?)
            }
            "--loop-limit" => {
                let limit: u32 = value
                    .parse()
                    .ok()
                    .filter(|n| *n >= 2)
                    .ok_or("--loop-limit needs a number of 2 or more")?;
                proxy.get_or_insert_with(proxy::Config::default).loop_limit = Some(limit)
            }
            "--prices" => {
                proxy.get_or_insert_with(proxy::Config::default).prices =
                    proxy::load_prices(std::path::Path::new(&value))
                        .map_err(|e| format!("price table {value}: {e}"))?
            }
            "--upstream" => proxy
                .get_or_insert_with(proxy::Config::default)
                .upstreams
                .push(proxy::parse_upstream(&value)?),
            // The commit check's gate (`docs/COMMIT-CHECK.md`, part 1). `vf`
            // has checked these against the scope and the check service.
            "--check" => proxy
                .get_or_insert_with(proxy::Config::default)
                .checks
                .push(proxy::parse_check(&value)?),
            // A compensable route's undo action (D-204), which `vf` has
            // checked against the route's class.
            "--undo" => proxy
                .get_or_insert_with(proxy::Config::default)
                .undos
                .push(proxy::parse_undo(&value)?),
            "--final-hold" => final_hold_ms = Some(parse_ms("--final-hold", &value, 0)?),
            "--token-expiry" => token_expiry_ms = Some(parse_ms("--token-expiry", &value, 1)?),
            // The rate a throttle slows the run to, set in advance (D-180),
            // and the most calls that may wait (D-189).
            "--throttle-rate" => {
                proxy
                    .get_or_insert_with(proxy::Config::default)
                    .throttle_rate = Some(proxy::parse_throttle_rate(&value)?)
            }
            "--throttle-queue" => throttle_queue = Some(proxy::parse_throttle_queue(&value)?),
            // A checked route that is an MCP endpoint (D-191), and how long
            // a released MCP call's connection is kept (D-196).
            "--mcp" => {
                let config = proxy.get_or_insert_with(proxy::Config::default);
                if config.mcp.contains(&value) {
                    return Err(format!("--mcp {value}: given twice"));
                }
                config.mcp.push(value);
            }
            "--mcp-drain" => mcp_drain_ms = Some(parse_ms("--mcp-drain", &value, 1)?),
            // The watchdog (D-233, D-234), whose timer the anchor runs.
            "--watchdog" => watchdog_ms = parse_ms("--watchdog", &value, LEAST_WATCHDOG_MS)?,
            "--on-daemon-loss" => on_daemon_loss = parse_on_daemon_loss(&value)?,
            other => return Err(format!("unknown option {other}")),
        }
        i += 2;
    }
    // A held key comes in this process's environment, not on its command
    // line, which any process of the user can read.
    for (name, routes) in &key_env {
        let key = std::env::var(proxy::held_variable(name))
            .map_err(|_| format!("--key-env {name}: the key was not passed to the supervisor"))?;
        proxy
            .get_or_insert_with(proxy::Config::default)
            .held_keys
            .push(proxy::HeldKey::for_routes(
                proxy::placeholder(name, key_env.len()),
                key,
                routes.clone(),
            ));
    }
    // Decoys come the way a held key does, in this process's environment,
    // and are meaningful only when the agent cannot call the provider
    // directly, that is when the proxy holds its key (D-65).
    if decoys {
        if key_env.is_empty() {
            return Err("--decoys needs --key-env".to_string());
        }
        let text = std::env::var(crate::decoy::VARIABLE)
            .map_err(|_| "--decoys: the decoys were not passed to the supervisor".to_string())?;
        let list = crate::decoy::parse(&text).map_err(|e| format!("--decoys: {e}"))?;
        proxy.get_or_insert_with(proxy::Config::default).decoys =
            Some(crate::decoy::Decoys::new(&list)?);
    }
    if let Some(config) = &proxy {
        if matches!(config.budget, Some(proxy::Budget::Usd(_))) && config.prices.is_empty() {
            return Err("a budget in usd needs a price table: --prices <file>".to_string());
        }
    }
    let command: Vec<String> = args[i..].to_vec();
    if command.is_empty() {
        return Err("a command is required after --".to_string());
    }
    let name = name.ok_or("--name is required")?;
    if !killhook_proto::is_anl_name(&name) {
        return Err(format!("`{name}` is not a valid name"));
    }
    if throttle_queue.is_some() && proxy.as_ref().and_then(|c| c.throttle_rate).is_none() {
        return Err("--throttle-queue needs --throttle-rate".to_string());
    }
    // `vf` has checked these; refused here too, since an MCP route that is
    // not checked would have nothing to do (D-191).
    if let Some(config) = &proxy {
        for route in &config.mcp {
            if !config.checks.iter().any(|(checked, _)| checked == route) {
                return Err(format!(
                    "--mcp {route} needs --check {route}=<class> on the same route (D-191)"
                ));
            }
        }
    }
    if mcp_drain_ms.is_some() && proxy.as_ref().is_none_or(|c| c.mcp.is_empty()) {
        return Err("--mcp-drain needs --mcp".to_string());
    }
    let paths = Paths::from_dirs(
        &state_dir.ok_or("--state-dir is required")?,
        &sock_dir.ok_or("--sock-dir is required")?,
    );
    if let Some(config) = proxy.as_mut() {
        config.final_hold_ms = final_hold_ms.unwrap_or(proxy::DEFAULT_FINAL_HOLD_MS);
        config.token_expiry_ms = token_expiry_ms.unwrap_or(proxy::DEFAULT_TOKEN_EXPIRY_MS);
        config.throttle_queue = throttle_queue;
        config.mcp_drain_ms = mcp_drain_ms.unwrap_or(crate::mcp::DEFAULT_DRAIN_MS);
        config.log = Some(proxy::RunLog {
            paths: paths.clone(),
            name: name.clone(),
        });
        if !config.checks.is_empty() {
            // The Warden's key signs the call tokens (D-77).
            let key = crate::warden::load_or_create(&paths)
                .map_err(|e| format!("the Warden key: {e}"))?;
            config.gate = Some(proxy::Gate {
                key: Arc::new(key),
                name: name.clone(),
                paths: paths.clone(),
            });
        }
    }
    let spec = RunSpec {
        name,
        run_id: run_id.ok_or("--run-id is required")?,
        workspace: workspace.ok_or("--workspace is required")?,
        command,
        scope: file_scope.map(|mut scope| {
            scope.protected = vec![paths.state.clone(), paths.sock.clone()];
            scope.allow_unix_sockets = allow_unix_sockets;
            // Only the ports named; none at all if none are.
            scope.tcp_ports = (!allow_all_ports).then_some(tcp_ports);
            // Binding is always restricted, whatever the connect rule:
            // port 0 and the ports named (D-220, D-221, D-226).
            scope.bind_ports = Some(bind_ports);
            scope
        }),
        proxy,
        observe_processes,
        register_dir,
        watchdog_ms,
        on_daemon_loss,
    };
    Ok((paths, spec))
}

/// The level of `--on-daemon-loss` (D-234): `hold` or `kill`.
pub fn parse_on_daemon_loss(value: &str) -> Result<Level, String> {
    match value {
        "hold" => Ok(Level::Hold),
        "kill" => Ok(Level::Kill),
        _ => Err(format!(
            "--on-daemon-loss needs hold or kill, not `{value}`"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn above(pid: i32, argv: &[&str]) -> Above {
        Above {
            pid,
            argv: argv.iter().map(|a| a.to_string()).collect(),
            cgroup: None,
        }
    }

    fn in_unit(unit: &str) -> Above {
        Above {
            pid: 500,
            argv: vec!["perl".into(), "orphan.pl".into()],
            cgroup: Some(format!(
                "0::/user.slice/user-1000.slice/user@1000.service/app.slice/{unit}\n"
            )),
        }
    }

    /// D-162: a caller with no marker is another run's if another run's
    /// supervisor or anchor is above it, or if it is in another run's
    /// systemd unit; this run's own supervisor, anchor and unit, and an
    /// ordinary shell's parents, do not make it so.
    #[test]
    fn a_caller_is_another_runs_by_its_supervisor_its_anchor_or_its_unit() {
        let (me, anchor) = (100, 99);
        let caller = above(500, &["perl", "orphan.pl"]);
        let shell = [
            above(400, &["bash"]),
            above(300, &["sshd: mahesh"]),
            above(1, &["/sbin/init"]),
        ];
        let chain = |first: Above| {
            let mut chain = vec![first];
            chain.extend_from_slice(&shell);
            chain
        };
        // Another run's supervisor, built in or as killhookd.
        for supervisor in [
            above(
                200,
                &[
                    "/usr/bin/violetfish",
                    "__supervise",
                    "--name",
                    "anl://t/b/r-2",
                ],
            ),
            above(
                200,
                &[
                    "/usr/local/bin/killhookd",
                    "supervise",
                    "--name",
                    "anl://t/b/r-2",
                ],
            ),
        ] {
            assert!(
                another_run_above(&caller, &chain(supervisor.clone()), me, anchor, "r-1"),
                "{supervisor:?}"
            );
        }
        // Another run's anchor: observed tracking, where the orphan's parent
        // is the anchor.
        let other_anchor = above(201, &["vf", "killhook", "run", "--name", "b", "--", "perl"]);
        assert!(another_run_above(
            &caller,
            &chain(other_anchor),
            me,
            anchor,
            "r-1"
        ));
        // Another run's unit, with systemd: the orphan's parent is the user
        // manager.
        let systemd = [above(250, &["/usr/lib/systemd/systemd", "--user"])];
        assert!(another_run_above(
            &in_unit("killhook-r-2.service"),
            &systemd,
            me,
            anchor,
            "r-1"
        ));
        // Not another run's: an ordinary shell's process, and this run's own
        // supervisor, anchor and unit.
        assert!(!another_run_above(&caller, &shell, me, anchor, "r-1"));
        let own = [
            above(me, &["/usr/bin/violetfish", "__supervise"]),
            above(anchor, &["vf", "killhook", "run", "--", "sh"]),
        ];
        assert!(!another_run_above(&caller, &own, me, anchor, "r-1"));
        assert!(!another_run_above(
            &in_unit("killhook-r-1.service"),
            &systemd,
            me,
            anchor,
            "r-1"
        ));
        // Names that only look like one: words later in a command line,
        // and a unit name that is not a run's.
        let lookalikes = [
            above(410, &["tail", "-f", "__supervise"]),
            above(411, &["bash", "-c", "vf killhook run -- sh"]),
            above(412, &["killhookd", "status", "supervise"]),
        ];
        assert!(!another_run_above(&caller, &lookalikes, me, anchor, "r-1"));
        assert!(!another_run_above(
            &in_unit("killhook-helper.timer"),
            &systemd,
            me,
            anchor,
            "r-1"
        ));
    }

    /// A supervisor for the tests below, of a run `anl://tester/agent/r-1`
    /// under `root`.
    fn test_shared(tag: &str) -> (PathBuf, Arc<Shared>) {
        let root = std::env::temp_dir().join(format!("kh-sup-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("state").display().to_string();
        let sock = root.join("sock").display().to_string();
        let work = root.display().to_string();
        let args: Vec<String> = [
            "--name",
            "anl://tester/agent/r-1",
            "--run-id",
            "r-1",
            "--workspace",
            &work,
            "--state-dir",
            &state,
            "--sock-dir",
            &sock,
            "--",
            "true",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (paths, spec) = parse_args(&args).unwrap();
        paths.ensure().unwrap();
        let shared = Arc::new(Shared {
            spec,
            paths,
            primary: std::process::id() as i32,
            started_at: rfc3339(now_ms()),
            tracker: Tracker::new(Mode::Observed, "r-1"),
            state: Mutex::new(NameState::Running),
            children: Mutex::new(Vec::new()),
            op: Mutex::new(()),
            insiders: AtomicUsize::new(0),
            outsiders: AtomicUsize::new(0),
            reads_for_callers: AtomicU64::new(0),
            applied: Mutex::new(BTreeSet::new()),
            last_stop: AtomicU64::new(0),
            proxy: None,
            halt: Mutex::new(None),
            start_reports: Mutex::new(Vec::new()),
        });
        (root, shared)
    }

    /// #62: identifying a caller from outside reads the whole process table
    /// once at most. On macOS each reading starts `ps`, and the rules that
    /// read a process's arguments and control group apply on Linux only
    /// (D-162), so there they must not cost a reading of their own.
    #[test]
    fn identifying_a_caller_from_outside_reads_the_process_table_once_at_most() {
        let (root, shared) = test_shared("reads");
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let before = procs::table_reads_here();
        assert!(matches!(classify_caller(&shared, &ours), Peer::Operator));
        let reads = procs::table_reads_here() - before;
        assert!(reads <= 1, "{reads} readings of the process table");
        let _ = std::fs::remove_dir_all(root);
    }

    /// #62, asked for by the owner on 28 December: how long identifying one
    /// caller from outside the run takes here. On macOS it runs `ps` for
    /// the caller's environment and for the process table; on Linux it
    /// reads `/proc`. Twenty callers one at a time, then 64 at once, as
    /// when every outside slot is being filled. The times are written to
    /// standard error past the test harness's capture, so that CI's log
    /// shows them; the test checks only that each is the operator.
    #[test]
    fn identifying_a_caller_from_outside_is_timed() {
        let (root, shared) = test_shared("timed");
        let time_one = || {
            let (ours, _theirs) = UnixStream::pair().unwrap();
            let began = Instant::now();
            let peer = classify(&shared, &ours);
            let took = began.elapsed().as_secs_f64() * 1000.0;
            assert!(matches!(peer, Peer::Operator));
            took
        };
        let mut one: Vec<f64> = (0..20).map(|_| time_one()).collect();
        one.sort_by(f64::total_cmp);
        let began = Instant::now();
        let mut together: Vec<f64> = thread::scope(|scope| {
            let threads: Vec<_> = (0..64).map(|_| scope.spawn(time_one)).collect();
            threads.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let all = began.elapsed().as_secs_f64() * 1000.0;
        together.sort_by(f64::total_cmp);
        let _ = writeln!(
            std::io::stderr(),
            "#62 measure ({}): identifying one caller took median {:.1} ms, slowest {:.1} ms, of 20 one at a time; 64 at once took {:.1} ms in all, median {:.1} ms, slowest {:.1} ms",
            std::env::consts::OS,
            one[10],
            one[19],
            all,
            together[32],
            together[63]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// #62: a record whose signature does not verify is refused without
    /// waiting for the operation lock, so a stream of them cannot delay
    /// the operator's own order behind it.
    #[test]
    fn an_order_or_reset_that_does_not_verify_is_refused_while_the_lock_is_held() {
        let (root, shared) = test_shared("verify-first");
        let held = shared.op.lock().unwrap();
        for request in [
            json!({ "op": "order" }),
            json!({ "op": "order", "jws": "not.a.jws" }),
            json!({ "op": "reset", "jws": "e30.e30.AAAA" }),
        ] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let worker = {
                let shared = Arc::clone(&shared);
                thread::spawn(move || handle(&shared, theirs))
            };
            writeln!(&ours, "{request}").unwrap();
            ours.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(&ours);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert_eq!(first.trim(), r#"{"received":true}"#, "{request}");
            let mut reply = String::new();
            let read = reader.read_line(&mut reply);
            assert!(
                read.is_ok_and(|n| n > 0),
                "{request}: no refusal while the lock was held"
            );
            let reply: Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(reply["ok"], false, "{request}: {reply}");
            worker.join().unwrap();
        }
        drop(held);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D-191, D-196: `--mcp <route>` marks a checked route as an MCP
    /// endpoint, `--mcp-drain` bounds a released call's drain, 5 minutes by
    /// default; `--mcp` on a route that is not checked is refused.
    #[test]
    fn mcp_routes_and_their_drain_parse() {
        let root = std::env::temp_dir().join(format!("kh-sup-mcp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("state").display().to_string();
        let sock = root.join("sock").display().to_string();
        let work = root.display().to_string();
        let args = |extra: &[&str]| -> Vec<String> {
            let mut list: Vec<String> = [
                "--name",
                "anl://tester/agent/r-1",
                "--run-id",
                "r-1",
                "--workspace",
                &work,
                "--state-dir",
                &state,
                "--sock-dir",
                &sock,
                "--proxy",
                "--upstream",
                "tools=http://127.0.0.1:9",
                "--check",
                "tools=final",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            list.extend(extra.iter().map(|s| s.to_string()));
            list.extend(["--".to_string(), "true".to_string()]);
            list
        };
        let config = |extra: &[&str]| parse_args(&args(extra)).map(|(_, spec)| spec.proxy.unwrap());
        let plain = config(&[]).unwrap();
        assert!(plain.mcp.is_empty());
        let marked = config(&["--mcp", "tools"]).unwrap();
        assert_eq!(marked.mcp, ["tools"]);
        assert_eq!(marked.mcp_drain_ms, crate::mcp::DEFAULT_DRAIN_MS);
        assert_eq!(marked.mcp_drain_ms, 300_000);
        let drained = config(&["--mcp", "tools", "--mcp-drain", "250"]).unwrap();
        assert_eq!(drained.mcp_drain_ms, 250);
        for bad in [
            &["--mcp", "other"][..],
            &["--mcp", "tools", "--mcp", "tools"],
            &["--mcp-drain", "250"],
            &["--mcp", "tools", "--mcp-drain", "0"],
            &["--mcp", "tools", "--mcp-drain", "soon"],
        ] {
            assert!(config(bad).is_err(), "{bad:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// D-220, D-221, D-226: a contained run's scope always restricts
    /// binding, to the ports named with `--allow-bind` besides port 0, with
    /// or without `--allow-all-ports`.
    #[test]
    fn the_scope_takes_the_bind_list() {
        let spec = |extra: &[&str]| {
            let mut args: Vec<String> = [
                "--name",
                "anl://tester/agent/r-1",
                "--run-id",
                "r-1",
                "--workspace",
                "/nonexistent/work",
                "--state-dir",
                "/nonexistent/state",
                "--sock-dir",
                "/nonexistent/sock",
                "--ro",
                "/usr",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            args.extend(extra.iter().map(|s| s.to_string()));
            args.extend(["--".to_string(), "sh".to_string()]);
            parse_args(&args).map(|(_, spec)| spec)
        };
        let binds = |extra: &[&str]| spec(extra).unwrap().scope.unwrap().bind_ports;
        assert_eq!(binds(&[]), Some(vec![]));
        assert_eq!(
            binds(&["--allow-bind", "8000", "--allow-bind", "3000"]),
            Some(vec![8000, 3000])
        );
        assert_eq!(
            binds(&["--allow-all-ports", "--allow-bind", "8000"]),
            Some(vec![8000])
        );
        for bad in ["0", "65536", "x"] {
            let refused = spec(&["--allow-bind", bad]).map(|_| ()).unwrap_err();
            assert!(refused.contains("--allow-bind"), "{bad}: {refused}");
        }
    }

    #[test]
    fn ext_names_follow_the_schema_pattern() {
        for good in ["dev.killhook.example", "org.example-2", "a.b", "0.9-x.y"] {
            assert!(is_ext_name(good), "{good}");
        }
        for bad in [
            "example",
            "",
            ".",
            "a.",
            ".a",
            "a..b",
            "Dev.example",
            "dev_x.example",
            "dev.example ",
            "dev.exämple",
        ] {
            assert!(!is_ext_name(bad), "{bad}");
        }
    }

    #[test]
    fn only_the_members_the_draft_defines_are_allowed() {
        let order = json!({
            "type": "order", "v": "0.1", "id": "o-1", "target": "anl://a/b",
            "level": "kill", "reason": "r", "issued_by": { "type": "operator", "id": "k" },
            "issued_at": "t", "expires_at": "t", "epoch": 1, "require": "confirmed",
            "deadline": "t", "ext": { "dev.killhook.example": { "level": "run" } },
        });
        assert_eq!(defined_members(&order, "order"), Ok(()));
        // The same members, less those only an order has, make a reset.
        let mut reset = order.clone();
        for member in ["level", "require", "deadline"] {
            reset.as_object_mut().unwrap().remove(member);
        }
        assert_eq!(defined_members(&reset, "reset"), Ok(()));
        // Members are read in name order, so the first one named is `deadline`.
        let error = defined_members(&order, "reset").unwrap_err();
        assert!(error.contains("\"deadline\""), "{error}");

        let mut extra = order.clone();
        extra["Colour"] = json!(1);
        let error = defined_members(&extra, "order").unwrap_err();
        assert!(error.contains("does not define: \"Colour\""), "{error}");
        let mut issuer = order.clone();
        issuer["issued_by"]["name"] = json!("x");
        let error = defined_members(&issuer, "order").unwrap_err();
        assert!(
            error.contains("issued_by") && error.contains("\"name\""),
            "{error}"
        );
        for ext in [json!("x"), json!(["dev.x"]), json!(null), json!(1)] {
            let mut bad = order.clone();
            bad["ext"] = ext;
            let error = defined_members(&bad, "order").unwrap_err();
            assert!(error.contains("ext is not an object"), "{error}");
        }
        assert!(defined_members(&json!([1]), "order").is_err());
    }

    #[test]
    fn a_long_member_name_is_cut_in_the_message() {
        let long = "x".repeat(1000);
        let message = shown(&long);
        assert!(message.len() < 80, "{message}");
        assert!(message.ends_with("..."), "{message}");
        assert_eq!(shown("a\"b"), "\"a\\\"b\"");
    }

    /// D-267: a halt's ending, whether its result is `killed` or `severed`,
    /// latches the name and shows the result on the run before it writes
    /// the final report, so that a report in the log never proves a stop the
    /// latch does not yet claim. The switch for tests stops it between the
    /// two writes.
    #[test]
    fn a_halts_ending_latches_the_name_before_its_final_report_for_both_results() {
        let root = std::env::temp_dir().join(format!("kh-sup-halt-end-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let state = root.join("state").display().to_string();
        let sock = root.join("sock").display().to_string();
        let work = root.display().to_string();
        let name = "anl://tester/agent/r-1";
        let args: Vec<String> = [
            "--name",
            name,
            "--run-id",
            "r-1",
            "--workspace",
            &work,
            "--state-dir",
            &state,
            "--sock-dir",
            &sock,
            "--",
            "true",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (paths, spec) = parse_args(&args).unwrap();
        paths.ensure().unwrap();
        let pause = root.join("pause");
        crate::pause::pause_halt_report_at(pause.clone());
        let shared = Arc::new(Shared {
            spec,
            paths,
            primary: std::process::id() as i32,
            started_at: rfc3339(now_ms()),
            tracker: Tracker::new(Mode::Observed, "r-1"),
            state: Mutex::new(NameState::Halting),
            children: Mutex::new(Vec::new()),
            op: Mutex::new(()),
            insiders: AtomicUsize::new(0),
            outsiders: AtomicUsize::new(0),
            reads_for_callers: AtomicU64::new(0),
            applied: Mutex::new(BTreeSet::new()),
            last_stop: AtomicU64::new(0),
            proxy: None,
            halt: Mutex::new(None),
            start_reports: Mutex::new(Vec::new()),
        });
        let reports_for = |order: &str| -> Vec<Value> {
            audit::read_all(&shared.paths)
                .unwrap()
                .into_iter()
                .filter(|r| r["type"] == "report" && r["order"] == order)
                .collect()
        };
        let residual = vec![
            json!({ "item": "location", "ref": "pid:1", "kind": "process",
                                    "last_state": "D", "why": "window-elapsed" }),
        ];
        for (result, stage, residual) in [
            (NameState::Killed, "confirmed", Vec::new()),
            (NameState::Severed, "applied", residual),
        ] {
            *shared.state.lock().unwrap() = NameState::Halting;
            let issued = now_ms();
            let halt = Halt {
                id: names::new_record_id("o"),
                reason: "test halt".to_string(),
                deadline: rfc3339(issued + 60_000),
                deadline_ms: issued + 60_000,
                issued_ms: Some(issued),
                jws: None,
            };
            let ending = {
                let shared = Arc::clone(&shared);
                let halt = halt.clone();
                thread::spawn(move || halt_report(&shared, &halt, (result, stage, residual), true))
            };
            let until = Instant::now() + Duration::from_secs(10);
            while !pause.exists() && Instant::now() < until {
                thread::sleep(Duration::from_millis(10));
            }
            assert!(
                pause.exists(),
                "the halt's ending never stopped between its writes"
            );

            // Between the two writes: the latch claims the result, the run
            // shows it, and no report proves it yet.
            let latched = latch::blocking(&shared.paths, name).unwrap();
            let found = latched.as_ref().map(|l| (l.state, l.order.as_str()));
            assert_eq!(
                found,
                Some((result, halt.id.as_str())),
                "{}: the latch before the report",
                result.as_str()
            );
            assert_eq!(*shared.state.lock().unwrap(), result);
            assert!(
                reports_for(&halt.id).is_empty(),
                "{}: a report before the latch: {:?}",
                result.as_str(),
                reports_for(&halt.id)
            );

            std::fs::remove_file(&pause).unwrap();
            let report = ending.join().unwrap();
            assert_eq!(report["result"], result.as_str(), "{report}");
            let logged = reports_for(&halt.id);
            assert_eq!(logged.len(), 1, "{logged:?}");
            assert_eq!(logged[0]["result"], result.as_str(), "{logged:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    /// A record signed by an enrolled key that looks like a throttle of the
    /// run, members and all, but whose payload is not of type `order`
    /// (`docs/WATCHDOG.md` part 8.1, option B).
    fn not_an_order(shared: &Shared, id: &str) -> String {
        let (operator, _) = sign::load_or_create_identity(&shared.paths).unwrap();
        let now = now_ms();
        operator.sign(&json!({
            "type": "reset", "v": PROTOCOL_VERSION, "id": id, "target": "anl://tester/agent",
            "level": "throttle", "reason": "test",
            "issued_by": { "type": "operator", "id": operator.kid },
            "issued_at": rfc3339(now), "expires_at": rfc3339(now + 60_000), "epoch": now,
        }))
    }

    /// Part 8.1, option B: a throttle record whose signed payload is not an
    /// order throttles nothing at a run's start.
    #[test]
    fn a_throttle_record_that_is_not_an_order_is_ignored_at_start() {
        let (root, shared) = test_shared("not-order-start");
        let now = now_ms();
        crate::throttle::set(
            &shared.paths,
            &crate::throttle::Record {
                target: "anl://tester/agent".to_string(),
                order: "o-not".to_string(),
                reason: "test".to_string(),
                issued_at: rfc3339(now),
                expires_at: rfc3339(now + 60_000),
                expires_ms: now + 60_000,
                jws: not_an_order(&shared, "o-not"),
            },
        )
        .unwrap();
        let found = start_throttles(&shared.paths, "anl://tester/agent/r-1", now).unwrap();
        assert!(found.is_empty(), "{found:?}");
        let _ = std::fs::remove_dir_all(root);
    }

    /// Part 8.1, option B: a signed record that is not an order is not
    /// taken for a throttle the run was applied at its start.
    #[test]
    fn a_record_that_is_not_an_order_is_not_a_throttle_started_with() {
        let (root, shared) = test_shared("not-order-started");
        shared
            .start_reports
            .lock()
            .unwrap()
            .push(json!({ "type": "report", "order": "o-not" }));
        let request = json!({ "op": "order", "jws": not_an_order(&shared, "o-not") });
        assert_eq!(started_with(&shared, &request), None);
        let _ = std::fs::remove_dir_all(root);
    }
}
