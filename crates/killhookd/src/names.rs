//! Building names for runs.

use crate::util::now_ms;

/// Turns arbitrary text into a valid name segment: lower-case letters, digits,
/// `.`, `_` and `-`, starting with a letter or digit.
pub fn sanitize_segment(text: &str, fallback: &str) -> String {
    let mut out: String = text
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    while out.starts_with(['.', '_', '-']) {
        out.remove(0);
    }
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

/// A short identifier for a run, unique enough for one user on one machine.
pub fn new_run_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0);
    let mixed = (now_ms() ^ (nanos << 20) ^ ((std::process::id() as u64) << 40))
        .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("{:08x}", (mixed >> 32) as u32)
}

/// A short identifier for an order or reset.
pub fn new_record_id(prefix: &str) -> String {
    format!("{prefix}-{}", new_run_id())
}

/// A report's own identifier, which the draft requires to be unique at the
/// Warden that wrote it: `rpt-` and 128 random bits in hex. Reports are
/// written by several processes, supervisors and anchors, so a counter in
/// one of them would not do. If the system's random source cannot be read,
/// the time in nanoseconds, the process ID and a counter stand in, which
/// differ between reports on one machine unless its clock goes back.
pub fn new_report_id() -> String {
    use std::io::Read;
    use std::sync::atomic::{AtomicU32, Ordering};
    let mut bytes = [0u8; 16];
    let random = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if random.is_ok() {
        return format!(
            "rpt-{}",
            bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
    }
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    format!(
        "rpt-{nanos:016x}{:08x}{:08x}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// The agent-level name: `anl://<owner>/<agent>`.
pub fn agent_name(owner: &str, label: &str) -> String {
    format!(
        "anl://{}/{}",
        sanitize_segment(owner, "user"),
        sanitize_segment(label, "agent")
    )
}

/// The run-level name: `anl://<owner>/<agent>/r-<id>`.
pub fn run_name(owner: &str, label: &str, run_id: &str) -> String {
    format!("{}/r-{run_id}", agent_name(owner, label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use killhook_proto::is_anl_name;

    #[test]
    fn report_ids_are_128_random_bits_and_distinct() {
        let ids: Vec<String> = (0..1000).map(|_| new_report_id()).collect();
        for id in &ids {
            let hex = id.strip_prefix("rpt-").unwrap_or_else(|| panic!("{id}"));
            assert_eq!(hex.len(), 32, "{id}");
            assert!(hex.bytes().all(|b| b.is_ascii_hexdigit()), "{id}");
        }
        let mut distinct = ids.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(distinct.len(), ids.len());
    }

    #[test]
    fn sanitizes_to_valid_segments() {
        assert_eq!(sanitize_segment("Claude Code", "x"), "claude-code");
        assert_eq!(sanitize_segment("--weird", "x"), "weird");
        assert_eq!(sanitize_segment("", "agent"), "agent");
        assert_eq!(sanitize_segment("///", "agent"), "agent");
        assert_eq!(sanitize_segment("ignore_stop.sh", "x"), "ignore_stop.sh");
    }

    #[test]
    fn built_names_are_valid() {
        let name = run_name("Mahesh V", "My Agent!", &new_run_id());
        assert!(is_anl_name(&name), "{name}");
        assert!(is_anl_name(&agent_name("", "")));
    }
}
