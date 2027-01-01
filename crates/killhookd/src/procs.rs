//! Process enumeration and signalling.
//!
//! On Linux the process table is read from /proc. Elsewhere it is read from
//! `ps`, which is slower. The `ps` path also runs on Linux, where it is
//! tested; it has not been run on macOS.

use std::cell::Cell;
use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How many times a reading of the whole table by `ps` is tried before it
/// is given up, and the pause between tries (D-296).
const PS_TRIES: u32 = 20;
const PS_PAUSE: Duration = Duration::from_millis(10);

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

/// Runs `ps` with `args` and returns what it printed, read to its end,
/// with its exit status if this thread could take it (D-296). Another
/// thread of this process may have reaped the `ps` first: the anchor's
/// main thread waits with `waitpid(-1)` while its watchdog reads the
/// table. The status is then unknown, and the output, which `ps` had
/// closed, is still whole.
fn run_ps(args: &[&str]) -> Option<(String, Option<ExitStatus>)> {
    let mut child = Command::new("ps")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = Vec::new();
    let read = child.stdout.take()?.read_to_end(&mut out);
    let status = child.wait().ok();
    read.ok()?;
    Some((String::from_utf8_lossy(&out).into_owned(), status))
}

/// A reading of the whole table by `ps` with `args`, taken only when it
/// is whole: `ps` did not say it failed, and its output holds this process,
/// as every whole table does (D-296). Tried `PS_TRIES` times; `None`, and
/// a message, if no reading was whole.
fn whole_table(args: &[&str]) -> Option<String> {
    let me = std::process::id().to_string();
    for attempt in 0..PS_TRIES {
        if attempt > 0 {
            std::thread::sleep(PS_PAUSE);
        }
        let Some((out, status)) = run_ps(args) else {
            continue;
        };
        if status.is_some_and(|status| !status.success()) {
            continue;
        }
        if out
            .lines()
            .any(|line| line.split_whitespace().next() == Some(me.as_str()))
        {
            return Some(out);
        }
    }
    eprintln!("killhook: the process table could not be read with ps in {PS_TRIES} tries");
    None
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
    let Some(output) = whole_table(&["-axo", "pid=,ppid=,stat="]) else {
        return Vec::new();
    };
    output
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
    let Some(output) = whole_table(&["-axo", "pid=,ppid=,stat=,lstart="]) else {
        return Vec::new();
    };
    output.lines().filter_map(parse_ps_line).collect()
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
    let Some(output) = whole_table(&["axeww", "-o", "pid=", "-o", "command="]) else {
        return Vec::new();
    };
    parse_marked(&output, key, value)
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
    let (output, _) = run_ps(&["eww", "-o", "command=", "-p", &pid.to_string()])?;
    output
        .split_whitespace()
        .find_map(|word| word.strip_prefix(&prefix).map(str::to_string))
}

/// Picks the environment out of what `sysctl(KERN_PROCARGS2)` gives on
/// macOS: the argument count, the executable's path, padding, the
/// arguments, then the environment, which ends at an empty string.
pub fn parse_procargs2(buffer: &[u8]) -> Option<Vec<String>> {
    let argc = i32::from_ne_bytes(buffer.get(..4)?.try_into().ok()?);
    let mut rest = &buffer[4..];
    // The executable's path, then the padding after it.
    rest = &rest[rest.iter().position(|byte| *byte == 0)?..];
    rest = &rest[rest.iter().position(|byte| *byte != 0)?..];
    for _ in 0..argc {
        rest = &rest[rest.iter().position(|byte| *byte == 0)? + 1..];
    }
    Some(
        rest.split(|byte| *byte == 0)
            .take_while(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .collect(),
    )
}

/// The environment `pid` was started with, apart from its arguments. Only
/// the user's own processes can be read.
#[cfg(target_os = "linux")]
pub fn environment(pid: i32) -> Option<Vec<String>> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    Some(
        environ
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .collect(),
    )
}

/// The environment `pid` was started with, apart from its arguments. Only
/// the user's own processes can be read.
#[cfg(target_os = "macos")]
pub fn environment(pid: i32) -> Option<Vec<String>> {
    let mut argmax: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let mut name = [libc::CTL_KERN, libc::KERN_ARGMAX];
    // SAFETY: the name has two entries, and the output is one integer of
    // the size given.
    let read = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            2,
            (&mut argmax as *mut libc::c_int).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    let mut buffer = vec![0u8; usize::try_from(argmax).ok()?];
    let mut size = buffer.len();
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    // SAFETY: the name has three entries, and the output buffer has the
    // size given, which the call lowers to what it wrote.
    let read = unsafe {
        libc::sysctl(
            name.as_mut_ptr(),
            3,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if read != 0 {
        return None;
    }
    buffer.truncate(size);
    parse_procargs2(&buffer)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn environment(_pid: i32) -> Option<Vec<String>> {
    None
}

/// The live processes in `table` whose environment, not their arguments,
/// holds `KEY=value` exactly. Only the user's own processes can be read.
pub fn marked_in_environment(table: &[Proc], key: &str, value: &str) -> Vec<Proc> {
    let entry = format!("{key}={value}");
    table
        .iter()
        .filter(|proc| proc.is_live())
        .filter(|proc| environment(proc.pid).is_some_and(|env| env.contains(&entry)))
        .copied()
        .collect()
}

/// The arguments `pid` was started with, `argv[0]` first, if they can be
/// read: on Linux from `/proc/<pid>/cmdline`. Elsewhere none (D-162).
pub fn argv(pid: i32) -> Option<Vec<String>> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    Some(
        cmdline
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| String::from_utf8_lossy(entry).into_owned())
            .collect(),
    )
}

/// The control group of `pid`, as `/proc/<pid>/cgroup` gives it, on Linux.
pub fn cgroup(pid: i32) -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()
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
/// When `pid` started, as a string to compare with a later reading of the
/// same process: a process whose id was reused has another start time.
#[cfg(target_os = "linux")]
pub fn start_time(pid: i32) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 22, the start time in clock ticks since boot; fields are
    // counted from the state, field 3, after the command's last `)`.
    let after = &stat[stat.rfind(')')? + 1..];
    after.split_whitespace().nth(19).map(str::to_string)
}

#[cfg(not(target_os = "linux"))]
pub fn start_time(pid: i32) -> Option<String> {
    let (output, status) = run_ps(&["-o", "lstart=", "-p", &pid.to_string()])?;
    let text = output.trim().to_string();
    (status.is_none_or(|status| status.success()) && !text.is_empty()).then_some(text)
}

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
    fn procargs2_gives_the_environment_and_not_the_arguments() {
        let mut buffer = 2i32.to_ne_bytes().to_vec();
        buffer.extend_from_slice(b"/bin/sleep\0\0\0\0sleep\0K=argument\0K=v\0HOME=/h\0\0apple=x\0");
        assert_eq!(parse_procargs2(&buffer).unwrap(), ["K=v", "HOME=/h"]);
        // Cut short anywhere, it gives nothing rather than a wrong list.
        assert!(parse_procargs2(&buffer[..3]).is_none());
        assert!(parse_procargs2(&buffer[..12]).is_none());
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn a_marker_is_found_in_the_environment_and_never_in_the_arguments() {
        let value = format!("r{}", std::process::id());
        let entry = format!("PROCS_TEST_MARK={value}");
        let mut marked = std::process::Command::new("sleep")
            .arg("30")
            .env("PROCS_TEST_MARK", &value)
            .spawn()
            .unwrap();
        // Only names the marker among its arguments.
        let mut named = std::process::Command::new("sh")
            .args(["-c", "sleep 30; true", &entry])
            .env_remove("PROCS_TEST_MARK")
            .spawn()
            .unwrap();
        let ours = [marked.id() as i32, named.id() as i32];
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let found = loop {
            let table: Vec<Proc> = snapshot()
                .into_iter()
                .filter(|proc| ours.contains(&proc.pid))
                .collect();
            let found = marked_in_environment(&table, "PROCS_TEST_MARK", &value);
            if !found.is_empty() || std::time::Instant::now() >= deadline {
                break found;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        };
        for child in [&mut marked, &mut named] {
            let _ = child.kill();
            let _ = child.wait();
        }
        let pids: Vec<i32> = found.iter().map(|proc| proc.pid).collect();
        assert_eq!(pids, [ours[0]]);
    }

    #[test]
    fn this_process_is_in_the_snapshot() {
        let me = std::process::id() as i32;
        assert!(snapshot().iter().any(|p| p.pid == me));
        assert!(exists(me));
    }
}
