//! Process enumeration and signalling.
//!
//! On Linux the process table is read from /proc. Elsewhere it is read from
//! `ps`, which is slower. The `ps` path also runs on Linux, where it is
//! tested; it has not been run on macOS.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};

static READS: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static READS_HERE: Cell<u64> = const { Cell::new(0) };
}

/// Counts one reading of the whole process table, in total and on the
/// calling thread. A reading is costly where it starts `ps`.
fn count_read() {
    READS.fetch_add(1, Ordering::Relaxed);
    READS_HERE.with(|reads| reads.set(reads.get() + 1));
}

/// Readings of the whole process table by this process so far.
pub fn table_reads() -> u64 {
    READS.load(Ordering::Relaxed)
}

/// Readings of the whole process table made on the calling thread so far.
pub fn table_reads_here() -> u64 {
    READS_HERE.with(Cell::get)
}

/// One entry of the process table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    /// Process state letter: `R` running, `S` sleeping, `T` stopped, `Z` zombie.
    pub state: char,
}

impl Proc {
    /// A zombie has exited and only awaits reaping; it can run nothing.
    pub fn is_live(&self) -> bool {
        !matches!(self.state, 'Z' | 'X' | 'x')
    }

    pub fn is_stopped(&self) -> bool {
        matches!(self.state, 'T' | 't')
    }
}

/// Parses the contents of /proc/<pid>/stat. The command name is in
/// parentheses and may itself contain spaces and parentheses, so fields are
/// taken after the last `)`.
pub fn parse_stat(pid: i32, stat: &str) -> Option<Proc> {
    let after = &stat[stat.rfind(')')? + 1..];
    let mut fields = after.split_whitespace();
    let state = fields.next()?.chars().next()?;
    let ppid = fields.next()?.parse().ok()?;
    Some(Proc { pid, ppid, state })
}

#[cfg(target_os = "linux")]
pub fn snapshot() -> Vec<Proc> {
    count_read();
    let mut procs = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return procs;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<i32>().ok())
        else {
            continue;
        };
        if let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) {
            if let Some(proc) = parse_stat(pid, &stat) {
                procs.push(proc);
            }
        }
    }
    procs
}

#[cfg(not(target_os = "linux"))]
pub fn snapshot() -> Vec<Proc> {
    count_read();
    let Ok(output) = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,stat="])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok()?;
            let ppid = fields.next()?.parse().ok()?;
            let state = fields.next()?.chars().next()?;
            Some(Proc { pid, ppid, state })
        })
        .collect()
}

/// Parses one line of `ps -axo pid=,ppid=,stat=,lstart=`: the three fields,
/// then the start time, which itself contains spaces.
pub fn parse_ps_line(line: &str) -> Option<(Proc, String)> {
    let mut fields = line.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let ppid = fields.next()?.parse().ok()?;
    let state = fields.next()?.chars().next()?;
    let start = fields.collect::<Vec<_>>().join(" ");
    (!start.is_empty()).then_some((Proc { pid, ppid, state }, start))
}

/// The process table with each process's start time, read from `ps`. Used
/// where descendants cannot be kept beneath the supervisor. The same command
/// works on Linux and macOS.
pub fn snapshot_with_start() -> Vec<(Proc, String)> {
    count_read();
    let Ok(output) = std::process::Command::new("ps")
        .args(["-axo", "pid=,ppid=,stat=,lstart="])
        .env("LC_ALL", "C")
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse_ps_line)
        .collect()
}

/// Picks out, from `ps` output of process id then command and environment,
/// the processes that carry `KEY=value` as a whole word.
pub fn parse_marked(output: &str, key: &str, value: &str) -> Vec<i32> {
    let token = format!("{key}={value}");
    output
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(' ')?;
            rest.split(' ')
                .any(|word| word == token)
                .then(|| pid.parse().ok())?
        })
        .collect()
}

/// Processes of this user whose environment carries `KEY=value`. `ps` shows
/// the environment only for the caller's own processes.
pub fn marked(key: &str, value: &str) -> Vec<i32> {
    count_read();
    let Ok(output) = std::process::Command::new("ps")
        .args(["axeww", "-o", "pid=", "-o", "command="])
        .output()
    else {
        return Vec::new();
    };
    parse_marked(&String::from_utf8_lossy(&output.stdout), key, value)
}

/// The value of `key` in the environment a process was started with, if it
/// can be read. Only the user's own processes can be read.
pub fn env_value(pid: i32, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    if cfg!(target_os = "linux") {
        let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        return environ
            .split(|byte| *byte == 0)
            .filter_map(|entry| std::str::from_utf8(entry).ok())
            .find_map(|entry| entry.strip_prefix(&prefix).map(str::to_string));
    }
    let output = std::process::Command::new("ps")
        .args(["eww", "-o", "command=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .find_map(|word| word.strip_prefix(&prefix).map(str::to_string))
}

/// The chain of parents above `pid`, nearest first, read without taking the
/// whole process table where the system allows it: on Linux from the stat
/// file of each process in the chain.
pub fn ancestors(pid: i32) -> Vec<i32> {
    if !cfg!(target_os = "linux") {
        return ancestors_in(&snapshot(), pid);
    }
    let mut chain = Vec::new();
    let mut current = pid;
    while let Some(proc) = std::fs::read_to_string(format!("/proc/{current}/stat"))
        .ok()
        .and_then(|stat| parse_stat(current, &stat))
    {
        if proc.ppid <= 0 || chain.contains(&proc.ppid) {
            break;
        }
        chain.push(proc.ppid);
        current = proc.ppid;
    }
    chain
}

/// The chain of parents above `pid` in the given table, nearest first.
pub fn ancestors_in(table: &[Proc], pid: i32) -> Vec<i32> {
    let mut chain = Vec::new();
    let mut current = pid;
    while let Some(proc) = table.iter().find(|p| p.pid == current) {
        if proc.ppid <= 0 || chain.contains(&proc.ppid) {
            break;
        }
        chain.push(proc.ppid);
        current = proc.ppid;
    }
    chain
}

/// Every process beneath `root` in the given table, excluding `root` itself.
pub fn descendants_in(table: &[Proc], root: i32) -> Vec<Proc> {
    let mut found: Vec<Proc> = Vec::new();
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for proc in table {
            if proc.ppid == parent && proc.pid != root && !found.iter().any(|p| p.pid == proc.pid) {
                found.push(*proc);
                frontier.push(proc.pid);
            }
        }
    }
    found
}

/// Every live (non-zombie) process beneath `root` right now.
pub fn live_descendants(root: i32) -> Vec<Proc> {
    descendants_in(&snapshot(), root)
        .into_iter()
        .filter(Proc::is_live)
        .collect()
}

/// Sends a signal. Returns false if the process no longer exists or the
/// signal could not be sent.
pub fn signal(pid: i32, sig: i32) -> bool {
    // SAFETY: kill has no memory-safety preconditions.
    unsafe { libc::kill(pid, sig) == 0 }
}

/// True if a process with this identifier exists.
pub fn exists(pid: i32) -> bool {
    // SAFETY: signal 0 only checks for existence.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stat_with_awkward_command_names() {
        let p = parse_stat(42, "42 (sh) S 7 42 42 0 -1 4194304").unwrap();
        assert_eq!((p.pid, p.ppid, p.state), (42, 7, 'S'));
        let p = parse_stat(9, "9 (a b) c)) T 1 9 9").unwrap();
        assert_eq!((p.ppid, p.state), (1, 'T'));
        assert!(parse_stat(1, "garbage").is_none());
    }

    #[test]
    fn finds_all_generations_and_ignores_others() {
        let table = [
            Proc {
                pid: 10,
                ppid: 1,
                state: 'S',
            },
            Proc {
                pid: 11,
                ppid: 10,
                state: 'S',
            },
            Proc {
                pid: 12,
                ppid: 11,
                state: 'R',
            },
            Proc {
                pid: 13,
                ppid: 11,
                state: 'Z',
            },
            Proc {
                pid: 20,
                ppid: 1,
                state: 'S',
            },
        ];
        let mut pids: Vec<i32> = descendants_in(&table, 10).iter().map(|p| p.pid).collect();
        pids.sort();
        assert_eq!(pids, [11, 12, 13]);
        assert!(descendants_in(&table, 20).is_empty());
        assert!(!table[3].is_live());
    }

    #[test]
    fn ps_lines_and_markers_parse() {
        let (proc, start) = parse_ps_line("  812     1 Ss   Tue Dec  1 21:25:11 2026").unwrap();
        assert_eq!((proc.pid, proc.ppid, proc.state), (812, 1, 'S'));
        assert_eq!(start, "Tue Dec 1 21:25:11 2026");
        assert!(parse_ps_line("812 1 Ss").is_none());
        assert!(parse_ps_line("PID PPID STAT STARTED").is_none());
        let output = "  10 sleep 5 HOME=/h KILLHOOK_RUN_ID=abc TERM=x\n\
                      11 sleep 5 KILLHOOK_RUN_ID=abcd\n\
                      12 grep KILLHOOK_RUN_ID=ab\n  13 sh -c x KILLHOOK_RUN_ID=abc\n";
        assert_eq!(parse_marked(output, "KILLHOOK_RUN_ID", "abc"), [10, 13]);
    }

    #[test]
    fn the_ps_table_agrees_with_the_native_one() {
        let me = std::process::id() as i32;
        let table = snapshot_with_start();
        let (mine, start) = table.iter().find(|(p, _)| p.pid == me).unwrap();
        assert!(!start.is_empty());
        let native = snapshot().into_iter().find(|p| p.pid == me).unwrap();
        assert_eq!(mine.ppid, native.ppid);
    }

    #[test]
    fn ancestors_and_environment_are_read() {
        let table = [
            Proc {
                pid: 1,
                ppid: 0,
                state: 'S',
            },
            Proc {
                pid: 5,
                ppid: 1,
                state: 'S',
            },
            Proc {
                pid: 9,
                ppid: 5,
                state: 'S',
            },
        ];
        assert_eq!(ancestors_in(&table, 9), [5, 1]);
        assert!(ancestors_in(&table, 77).is_empty());
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .env("KH_ENV_PROBE", "value-1")
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(
            env_value(child.id() as i32, "KH_ENV_PROBE").as_deref(),
            Some("value-1")
        );
        assert_eq!(env_value(child.id() as i32, "KH_ENV_ABSENT"), None);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn this_process_is_in_the_snapshot() {
        let me = std::process::id() as i32;
        assert!(snapshot().iter().any(|p| p.pid == me));
        assert!(exists(me));
    }
}
