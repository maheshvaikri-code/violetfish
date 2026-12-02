//! Knowing which processes belong to a run.
//!
//! Two ways, chosen when the supervisor starts:
//!
//! * `Subreaper` (Linux). The kernel hands every orphaned descendant to the
//!   supervisor, so the run is exactly the supervisor's descendants.
//! * `Observed` (macOS, and anywhere the first is unavailable). There is no
//!   such kernel help: a process whose parent exits is handed to the system
//!   and leaves the tree. The supervisor therefore watches the process table
//!   and remembers every process it has seen in the run, and also looks for
//!   a marker variable that the run's processes inherit. A process that both
//!   detaches between two looks and removes the marker is not found.

use crate::procs::{self, Proc};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The variable every process of a run inherits, holding the run's id.
pub const MARKER: &str = "KILLHOOK_RUN_ID";

/// How often, at most, the marker is searched for outside an order.
const SWEEP_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Subreaper,
    Observed,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Subreaper => "subreaper",
            Mode::Observed => "observed",
        }
    }
}

struct Seen {
    /// Process id to start time, for every process seen in the run that is
    /// still alive. The start time tells a process from a later one that was
    /// given the same id.
    members: BTreeMap<i32, String>,
    last_sweep: Option<Instant>,
    /// The agent process the supervisor started.
    primary: Option<i32>,
}

pub struct Tracker {
    mode: Mode,
    root: i32,
    run_id: String,
    seen: Mutex<Seen>,
}

/// Brings the member set up to date from one reading of the process table.
/// `marked` lists processes that carry the run's marker.
fn update(
    members: &mut BTreeMap<i32, String>,
    table: &[(Proc, String)],
    root: i32,
    primary: Option<i32>,
    marked: &[i32],
) {
    // Forget processes that are gone, or whose id now belongs to another.
    members.retain(|pid, start| {
        table
            .iter()
            .any(|(proc, started)| proc.pid == *pid && started == start)
    });
    // The supervisor's own ancestors can never be part of its run.
    let mut ancestors = vec![root];
    while let Some((parent, _)) = table
        .iter()
        .find(|(proc, _)| Some(&proc.pid) == ancestors.last())
    {
        if parent.ppid <= 0 || ancestors.contains(&parent.ppid) {
            break;
        }
        ancestors.push(parent.ppid);
    }
    for (proc, start) in table {
        let helper = proc.ppid == root && Some(proc.pid) != primary;
        if marked.contains(&proc.pid) && !ancestors.contains(&proc.pid) && !helper {
            members.insert(proc.pid, start.clone());
        }
    }
    // A process belongs if it is the agent the supervisor started, or its
    // parent already belongs. The supervisor's other children are its own
    // helpers (the `ps` that produced this table) and are left out.
    loop {
        let before = members.len();
        for (proc, start) in table {
            let is_primary = Some(proc.pid) == primary && proc.ppid == root;
            if proc.pid != root && (is_primary || members.contains_key(&proc.ppid)) {
                members.insert(proc.pid, start.clone());
            }
        }
        if members.len() == before {
            break;
        }
    }
}

impl Tracker {
    pub fn new(mode: Mode, run_id: &str) -> Tracker {
        Tracker {
            mode,
            root: std::process::id() as i32,
            run_id: run_id.to_string(),
            seen: Mutex::new(Seen {
                members: BTreeMap::new(),
                last_sweep: None,
                primary: None,
            }),
        }
    }

    /// Tells the tracker which process is the agent. Until then nothing is
    /// found by parentage.
    pub fn set_primary(&self, pid: i32) {
        self.seen.lock().unwrap().primary = Some(pid);
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The marker to put in the agent's environment.
    pub fn marker(&self) -> (String, String) {
        (MARKER.to_string(), self.run_id.clone())
    }

    fn read(&self, sweep: bool) -> Vec<Proc> {
        if self.mode == Mode::Subreaper {
            return procs::live_descendants(self.root);
        }
        let mut seen = self.seen.lock().unwrap();
        let due = seen.last_sweep.is_none_or(|at| at.elapsed() >= SWEEP_EVERY);
        let marked = if sweep || due {
            seen.last_sweep = Some(Instant::now());
            procs::marked(MARKER, &self.run_id)
        } else {
            Vec::new()
        };
        let table = procs::snapshot_with_start();
        let primary = seen.primary;
        update(&mut seen.members, &table, self.root, primary, &marked);
        table
            .iter()
            .map(|(proc, _)| *proc)
            .filter(|proc| seen.members.contains_key(&proc.pid) && proc.is_live())
            .collect()
    }

    /// Every live process of the run, as far as is known.
    pub fn live(&self) -> Vec<Proc> {
        self.read(false)
    }

    /// The same, after also searching for the marker. Slower; used when an
    /// order is being applied.
    pub fn live_swept(&self) -> Vec<Proc> {
        self.read(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: i32, ppid: i32, start: &str) -> (Proc, String) {
        (
            Proc {
                pid,
                ppid,
                state: 'S',
            },
            start.to_string(),
        )
    }

    fn pids(members: &BTreeMap<i32, String>) -> Vec<i32> {
        members.keys().copied().collect()
    }

    #[test]
    fn a_process_seen_once_is_kept_after_it_is_orphaned() {
        let mut members = BTreeMap::new();
        // 100 is the supervisor; 101 the agent; 102 its child.
        let before = [
            entry(1, 0, "a"),
            entry(100, 1, "b"),
            entry(101, 100, "c"),
            entry(102, 101, "d"),
        ];
        update(&mut members, &before, 100, Some(101), &[]);
        assert_eq!(pids(&members), [101, 102]);
        // 101 exits; 102 is handed to process 1.
        let after = [
            entry(1, 0, "a"),
            entry(100, 1, "b"),
            entry(102, 1, "d"),
            entry(103, 102, "e"),
        ];
        update(&mut members, &after, 100, Some(101), &[]);
        assert_eq!(
            pids(&members),
            [102, 103],
            "the orphan and what it starts stay"
        );
    }

    #[test]
    fn a_reused_process_id_is_not_mistaken_for_a_member() {
        let mut members = BTreeMap::new();
        update(
            &mut members,
            &[entry(100, 1, "b"), entry(101, 100, "c")],
            100,
            Some(101),
            &[],
        );
        // 101 has gone and the id now belongs to an unrelated process.
        update(
            &mut members,
            &[entry(100, 1, "b"), entry(101, 1, "later")],
            100,
            Some(101),
            &[],
        );
        assert!(members.is_empty());
    }

    #[test]
    fn the_marker_finds_a_process_that_was_never_seen() {
        let mut members = BTreeMap::new();
        // 300 detached before it was ever seen beneath the supervisor.
        let table = [
            entry(1, 0, "a"),
            entry(50, 1, "s"),
            entry(100, 50, "b"),
            entry(300, 1, "x"),
            entry(301, 300, "y"),
        ];
        update(&mut members, &table, 100, Some(101), &[]);
        assert!(members.is_empty());
        update(&mut members, &table, 100, Some(101), &[300]);
        assert_eq!(pids(&members), [300, 301]);
    }

    #[test]
    fn the_supervisor_and_its_ancestors_are_never_members() {
        let mut members = BTreeMap::new();
        // The operator's shell (50) happens to carry the marker text.
        let table = [
            entry(1, 0, "a"),
            entry(50, 1, "s"),
            entry(100, 50, "b"),
            entry(101, 100, "c"),
        ];
        update(&mut members, &table, 100, Some(101), &[1, 50, 100, 101]);
        assert_eq!(pids(&members), [101]);
    }

    #[test]
    fn the_supervisors_own_helpers_are_not_members() {
        let mut members = BTreeMap::new();
        // 101 is the agent; 102 is a `ps` the supervisor started, which
        // inherited nothing but may show the marker text in its arguments.
        let table = [
            entry(100, 1, "b"),
            entry(101, 100, "c"),
            entry(102, 100, "d"),
            entry(103, 102, "e"),
        ];
        update(&mut members, &table, 100, Some(101), &[102]);
        assert_eq!(pids(&members), [101]);
    }

    #[test]
    fn observed_mode_follows_a_real_orphan() {
        use std::process::{Command, Stdio};
        // A shell that starts a detached grandchild and exits at once.
        let tracker = Tracker::new(Mode::Observed, "t-unit-test");
        let (key, value) = tracker.marker();
        let mut shell = Command::new("sh")
            .args(["-c", "(sleep 30 &) ; exit 0"])
            .env(key, value)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        tracker.set_primary(shell.id() as i32);
        shell.wait().unwrap();
        // The grandchild is no longer beneath this process. The marker finds it.
        let live = tracker.live_swept();
        assert_eq!(live.len(), 1, "{live:?}");
        assert!(procs::live_descendants(tracker.root)
            .iter()
            .all(|p| p.pid != live[0].pid));
        procs::signal(live[0].pid, libc::SIGKILL);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !tracker.live_swept().is_empty() {
            assert!(Instant::now() < deadline, "the orphan did not go away");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
