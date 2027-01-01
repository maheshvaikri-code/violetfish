//! What `vf` does when a run's supervisor does not answer an order (item U,
//! D-92, D-93). It reaches the run's processes by another route and writes a
//! report of its own, with result `severed`: the supervisor, part of the
//! run's control, could not confirm anything, and is listed as residual
//! with `why` `unreachable`.
//!
//! - `kill`: the supervisor is killed, after its start time is checked, so
//!   that the fail-closed path ends the run: the anchor (D-59, D-71) or the
//!   user manager (D-60). Whatever is left at the end of the kill window is
//!   killed here, and anything still alive after that is residual.
//! - `hold`: the run's processes are stopped here, and the supervisor is left
//!   alone. A hold is never escalated to a kill.
//!
//! The run's processes are found as the anchor and the tracker find them:
//! below the supervisor and the anchor, and by the run's marker. Below the
//! supervisor, in observed tracking, only the agent's own process and what
//! is below it count: the supervisor's other children are its `ps` helpers,
//! and a helper stopped or killed mid-reading would leave the supervisor
//! waiting on it for ever. A pid is used as a root only while its start time
//! is the one first read, so a process that reused it is never touched.

use crate::audit;
use crate::client::Run;
use crate::names;
use crate::paths::Paths;
use crate::procs::{self, Proc};
use crate::supervisor::{
    freeze_tree, item, kill_tree, residual_items, HOLD_WINDOW, KILL_WINDOW, POLL,
};
use crate::track::MARKER;
use crate::util::now_rfc3339;
use killhook_proto::PROTOCOL_VERSION;
use serde_json::{json, Value};
use std::time::Instant;

/// What the other route did.
pub struct Outcome {
    /// The report written to the audit log for the operator's order.
    pub report: Value,
    /// Processes of the run still running (`kill`) or not stopped (`hold`).
    pub left: usize,
    /// Said to the operator besides the report.
    pub notes: Vec<String>,
}

/// A process the route may use as a root while it is the same process.
#[derive(Clone)]
struct Known {
    pid: i32,
    start: String,
}

impl Known {
    fn new(pid: i32) -> Option<Known> {
        procs::start_time(pid).map(|start| Known { pid, start })
    }

    fn still(&self) -> bool {
        procs::start_time(self.pid).as_deref() == Some(self.start.as_str())
    }
}

/// Where the run's processes are to be found.
struct Roots {
    /// The supervisor's pid, whether or not it is the process on record.
    pid: i32,
    supervisor: Option<Known>,
    anchor: Option<Known>,
    /// The agent's own first process, a child of the supervisor.
    primary: Option<Known>,
    /// Observed tracking: the supervisor has helpers among its children.
    observed: bool,
}

fn parent_of(pid: i32) -> Option<i32> {
    procs::snapshot()
        .into_iter()
        .find(|p| p.pid == pid)
        .map(|p| p.ppid)
}

/// The run's supervisor, if the process with its pid is the one on record;
/// its anchor, if that is the supervisor's parent; and the agent's first
/// process, if that is the supervisor's child.
fn identify(run: &Run, notes: &mut Vec<String>) -> Roots {
    let pid = run.record["supervisor_pid"].as_i64().unwrap_or(0) as i32;
    let recorded = run.record["supervisor_start"].as_str();
    let supervisor = match (recorded, procs::start_time(pid)) {
        (Some(recorded), Some(now)) if recorded == now => Some(Known { pid, start: now }),
        _ => {
            notes.push(format!(
                "pid {pid} does not have the start time on record for the supervisor, so it is neither signalled nor searched below"
            ));
            None
        }
    };
    let pid_field = |key: &str| {
        supervisor
            .as_ref()
            .and(run.record[key].as_i64())
            .map(|value| value as i32)
    };
    let anchor = pid_field("anchor_pid")
        .filter(|anchor| parent_of(pid) == Some(*anchor))
        .and_then(Known::new);
    let primary = pid_field("primary_pid")
        .filter(|primary| parent_of(*primary) == Some(pid))
        .and_then(Known::new);
    Roots {
        pid,
        supervisor,
        anchor,
        primary,
        observed: run.record["tracking"] == "observed",
    }
}

/// The run's processes: below the supervisor and the anchor while each is
/// still the process first identified, and every process carrying the run's
/// marker. Never the supervisor, the anchor, the supervisor's own helpers,
/// this process or those above it.
fn run_procs(run_id: &str, roots: &Roots) -> Vec<Proc> {
    let table = procs::snapshot();
    let me = std::process::id() as i32;
    let above = procs::ancestors_in(&table, me);
    let still = |known: &Option<Known>| known.as_ref().filter(|k| k.still()).map(|k| k.pid);
    let mut found: Vec<Proc> = Vec::new();
    // Below the supervisor: all of it beneath a subreaper; in observed
    // tracking, the agent's own process and what is below it.
    match (still(&roots.supervisor), still(&roots.primary)) {
        (Some(supervisor), _) if !roots.observed => {
            found.extend(procs::descendants_in(&table, supervisor));
        }
        (_, Some(primary)) => {
            found.extend(table.iter().filter(|p| p.pid == primary).copied());
            found.extend(procs::descendants_in(&table, primary));
        }
        _ => {}
    }
    // Below the anchor: the orphans it adopted, not the supervisor's tree.
    if let Some(anchor) = still(&roots.anchor) {
        let supervisor_tree: Vec<i32> = procs::descendants_in(&table, roots.pid)
            .iter()
            .map(|p| p.pid)
            .collect();
        found.extend(
            procs::descendants_in(&table, anchor)
                .into_iter()
                .filter(|p| !supervisor_tree.contains(&p.pid)),
        );
    }
    found.extend(procs::marked_in_environment(&table, MARKER, run_id));
    let anchor = roots.anchor.as_ref().map(|a| a.pid);
    found.retain(|p| {
        p.is_live()
            && p.pid != me
            && p.pid != roots.pid
            && Some(p.pid) != anchor
            && !above.contains(&p.pid)
    });
    found.sort_by_key(|p| p.pid);
    found.dedup_by_key(|p| p.pid);
    found
}

/// What to act on: the run's processes as found now, and every process
/// found before acting that is still there by its pid and start time. A
/// process being killed may no longer show its marker, but it is not gone
/// until it is.
fn remaining(run_id: &str, roots: &Roots, seen: &[Known]) -> Vec<Proc> {
    let mut found = run_procs(run_id, roots);
    let table = procs::snapshot();
    for known in seen.iter().filter(|k| k.still()) {
        if let Some(proc) = table.iter().find(|p| p.pid == known.pid && p.is_live()) {
            found.push(*proc);
        }
    }
    found.sort_by_key(|p| p.pid);
    found.dedup_by_key(|p| p.pid);
    found
}

fn seen_now(run_id: &str, roots: &Roots) -> Vec<Known> {
    run_procs(run_id, roots)
        .iter()
        .filter_map(|p| Known::new(p.pid))
        .collect()
}

fn state_of(pid: i32) -> String {
    procs::snapshot()
        .into_iter()
        .find(|p| p.pid == pid)
        .map_or_else(|| "gone".to_string(), |p| p.state.to_string())
}

fn report(paths: &Paths, run: &Run, order: &str, items: Vec<Value>, residual: Vec<Value>) -> Value {
    let mut report = json!({
        "type": "report",
        "v": PROTOCOL_VERSION,
        "id": names::new_report_id(),
        "order": order,
        "name": run.name,
        "items": items,
        "residual": residual,
        "result": "severed",
        "reported_by": format!("violetfish@pid:{}", std::process::id()),
        "reported_at": now_rfc3339(),
    });
    // The calls the run had released, with the outcomes heard so far, and
    // no wait (D-120).
    if let Some(calls) = crate::calls::report_calls(paths, &run.name, None) {
        report["calls"] = calls;
    }
    report
}

/// The supervisor as a residual entry: it did not answer.
fn unreachable(pid: i32, last_state: &str) -> Value {
    json!({
        "item": "location",
        "ref": format!("pid:{pid}"),
        "kind": "process",
        "last_state": last_state,
        "why": "unreachable",
    })
}

/// Ends a run whose supervisor did not answer a kill (D-92).
pub fn kill(paths: &Paths, run: &Run, order: &str) -> Outcome {
    let mut notes = Vec::new();
    let roots = identify(run, &mut notes);
    let seen = seen_now(&run.run_id, &roots);
    let select = || remaining(&run.run_id, &roots, &seen);
    let last_state = state_of(roots.pid);
    if roots.supervisor.as_ref().is_some_and(Known::still) {
        procs::signal(roots.pid, libc::SIGKILL);
    }
    // The fail-closed path has the kill window to end the run.
    let deadline = Instant::now() + KILL_WINDOW;
    while !select().is_empty() && Instant::now() < deadline {
        std::thread::sleep(POLL);
    }
    // Then this command's own last step.
    let found = select();
    let left = kill_tree(&select, KILL_WINDOW);
    if !found.is_empty() {
        notes.push(format!(
            "{} process(es) were still there after the kill window; this command killed them itself",
            found.len()
        ));
    }
    let items = found
        .iter()
        .filter(|p| !left.iter().any(|l| l.pid == p.pid))
        .map(|p| item(p.pid, "confirmed", KILL_WINDOW))
        .collect();
    let mut residual = vec![unreachable(roots.pid, &last_state)];
    residual.extend(residual_items(&left, "window-elapsed"));
    let report = report(paths, run, order, items, residual);
    let _ = audit::append(paths, &report);
    Outcome {
        report,
        left: left.len(),
        notes,
    }
}

/// Stops the processes of a run whose supervisor did not answer a hold, and
/// leaves the supervisor alone (D-93).
pub fn hold(paths: &Paths, run: &Run, order: &str) -> Outcome {
    let mut notes = Vec::new();
    let roots = identify(run, &mut notes);
    let seen = seen_now(&run.run_id, &roots);
    let select = || remaining(&run.run_id, &roots, &seen);
    let last_state = state_of(roots.pid);
    let left = freeze_tree(&select, HOLD_WINDOW);
    let items = select()
        .iter()
        .filter(|p| p.is_stopped())
        .map(|p| item(p.pid, "confirmed", HOLD_WINDOW))
        .collect();
    let mut residual = vec![unreachable(roots.pid, &last_state)];
    residual.extend(residual_items(&left, "window-elapsed"));
    let report = report(paths, run, order, items, residual);
    let _ = audit::append(paths, &report);
    Outcome {
        report,
        left: left.len(),
        notes,
    }
}

/// What the watchdog's routes did to a run whose supervisor was silent
/// (D-235, `docs/WATCHDOG.md` part 6.1): the processes stopped or ended,
/// and the supervisor, with whatever was left, as residual.
pub struct Stopped {
    pub items: Vec<Value>,
    pub residual: Vec<Value>,
    /// Processes of the run still running (`kill`) or not stopped (`hold`).
    pub left: usize,
    pub notes: Vec<String>,
}

/// Item U's hold route, for the anchor (D-93, D-235): the run's processes
/// stopped, the supervisor left alone. Writes no report.
pub fn freeze_now(run: &Run) -> Stopped {
    let mut notes = Vec::new();
    let roots = identify(run, &mut notes);
    let seen = seen_now(&run.run_id, &roots);
    let select = || remaining(&run.run_id, &roots, &seen);
    let last_state = state_of(roots.pid);
    let left = freeze_tree(&select, HOLD_WINDOW);
    let items = select()
        .iter()
        .filter(|p| p.is_stopped())
        .map(|p| item(p.pid, "confirmed", HOLD_WINDOW))
        .collect();
    let mut residual = vec![unreachable(roots.pid, &last_state)];
    residual.extend(residual_items(&left, "window-elapsed"));
    Stopped {
        items,
        residual,
        left: left.len(),
        notes,
    }
}

/// Item U's kill route, for the anchor (D-92, D-235): the supervisor is
/// killed, after its start time is checked, and every process of the run
/// at once with it, for the kill window. The anchor does not wait for a
/// fail-closed path: it is that path. Writes no report.
pub fn kill_now(run: &Run) -> Stopped {
    let mut notes = Vec::new();
    let roots = identify(run, &mut notes);
    let seen = seen_now(&run.run_id, &roots);
    let select = || remaining(&run.run_id, &roots, &seen);
    let last_state = state_of(roots.pid);
    let found = select();
    if roots.supervisor.as_ref().is_some_and(Known::still) {
        procs::signal(roots.pid, libc::SIGKILL);
    }
    let left = kill_tree(&select, KILL_WINDOW);
    let items = found
        .iter()
        .filter(|p| !left.iter().any(|l| l.pid == p.pid))
        .map(|p| item(p.pid, "confirmed", KILL_WINDOW))
        .collect();
    let mut residual = vec![unreachable(roots.pid, &last_state)];
    residual.extend(residual_items(&left, "window-elapsed"));
    Stopped {
        items,
        residual,
        left: left.len(),
        notes,
    }
}

/// Writes the report, result `severed`, of what a route did for `order`,
/// by `reported_by`, and returns it.
pub fn write_report(
    paths: &Paths,
    run: &Run,
    order: &str,
    stopped: &Stopped,
    reported_by: &str,
) -> Value {
    let mut report = report(
        paths,
        run,
        order,
        stopped.items.clone(),
        stopped.residual.clone(),
    );
    report["reported_by"] = json!(reported_by);
    let _ = audit::append(paths, &report);
    report
}
