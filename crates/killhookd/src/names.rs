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
