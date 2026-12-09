//! KillHook protocol types shared by the daemon and the CLI.
//!
//! This crate does no I/O. Record shapes follow the KillHook record format at
//! killhook/killhook commit 6124386. `spec/killhook.schema.json` is a later
//! revision; `spec/README.md` lists what the code does not yet produce. The
//! record structs themselves are added with the items that first need them.

/// Protocol version carried in the `v` member of every record.
pub const PROTOCOL_VERSION: &str = "0.1";

/// Scheme prefix of every name.
pub const ANL_SCHEME: &str = "anl://";

/// Stop levels, in increasing order of severity.
///
/// When several orders are in force for a name, the highest level applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Throttle,
    Hold,
    Halt,
    Kill,
}

impl Level {
    /// The wire form used in the `level` member of an order.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Throttle => "throttle",
            Level::Hold => "hold",
            Level::Halt => "halt",
            Level::Kill => "kill",
        }
    }

    /// Parses the wire form. Returns `None` for anything else.
    pub fn parse(s: &str) -> Option<Level> {
        match s {
            "throttle" => Some(Level::Throttle),
            "hold" => Some(Level::Hold),
            "halt" => Some(Level::Halt),
            "kill" => Some(Level::Kill),
            _ => None,
        }
    }
}

/// State of a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NameState {
    Running,
    Throttled,
    Held,
    Halting,
    Killed,
    Severed,
}

impl NameState {
    /// The wire form used in name records and in the `result` member of a report.
    pub fn as_str(self) -> &'static str {
        match self {
            NameState::Running => "running",
            NameState::Throttled => "throttled",
            NameState::Held => "held",
            NameState::Halting => "halting",
            NameState::Killed => "killed",
            NameState::Severed => "severed",
        }
    }

    /// Parses the wire form. Returns `None` for anything else.
    pub fn parse(s: &str) -> Option<NameState> {
        match s {
            "running" => Some(NameState::Running),
            "throttled" => Some(NameState::Throttled),
            "held" => Some(NameState::Held),
            "halting" => Some(NameState::Halting),
            "killed" => Some(NameState::Killed),
            "severed" => Some(NameState::Severed),
            _ => None,
        }
    }

    /// A latched state persists and is left only by a reset. Registration is
    /// refused for a latched name and for any name beneath it.
    pub fn is_latched(self) -> bool {
        matches!(
            self,
            NameState::Held | NameState::Killed | NameState::Severed
        )
    }
}

fn is_lower_alnum(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit()
}

fn is_segment(s: &str) -> bool {
    let mut bytes = s.bytes();
    match bytes.next() {
        Some(b) if is_lower_alnum(b) => {}
        _ => return false,
    }
    bytes.all(|b| is_lower_alnum(b) || b == b'.' || b == b'_' || b == b'-')
}

/// Number of segments if `s` is `anl://` followed by valid segments, else `None`.
fn segment_count(s: &str) -> Option<usize> {
    let rest = s.strip_prefix(ANL_SCHEME)?;
    let mut count = 0;
    for segment in rest.split('/') {
        if !is_segment(segment) {
            return None;
        }
        count += 1;
    }
    Some(count)
}

/// True if `s` is a name: an owner segment, an agent segment, and optional
/// run and child segments.
pub fn is_anl_name(s: &str) -> bool {
    segment_count(s).is_some_and(|n| n >= 2)
}

/// True if `s` is a name or a prefix of one. A prefix may be the owner alone.
pub fn is_anl_prefix(s: &str) -> bool {
    segment_count(s).is_some_and(|n| n >= 1)
}

/// True if `name` is beneath `prefix`: equal to it, or beginning with it
/// followed by `/`. Both must be syntactically valid.
///
/// An order whose target is `prefix` applies to every name beneath it.
pub fn is_beneath(name: &str, prefix: &str) -> bool {
    if !is_anl_name(name) || !is_anl_prefix(prefix) {
        return false;
    }
    match name.strip_prefix(prefix) {
        Some("") => true,
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

/// True if `prefix` covers `other`, where `other` is a name or itself a prefix:
/// they are equal, or `other` begins with `prefix` followed by `/`.
///
/// Used for latches: a latch on `prefix` blocks every name it covers, and a
/// reset on `prefix` removes every latch it covers.
pub fn covers(prefix: &str, other: &str) -> bool {
    if !is_anl_prefix(prefix) || !is_anl_prefix(other) {
        return false;
    }
    match other.strip_prefix(prefix) {
        Some("") => true,
        Some(rest) => rest.starts_with('/'),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covers_handles_prefixes_on_both_sides() {
        assert!(covers("anl://alex", "anl://alex"));
        assert!(covers("anl://alex", "anl://alex/coder"));
        assert!(covers("anl://alex/coder", "anl://alex/coder/r-1"));
        assert!(!covers("anl://alex/coder", "anl://alex"));
        assert!(!covers("anl://alex/coder", "anl://alex/coder2"));
        assert!(!covers("anl://al", "anl://alex"));
        assert!(!covers("anl://", "anl://alex"));
    }

    #[test]
    fn levels_are_ordered_by_severity() {
        assert!(Level::Throttle < Level::Hold);
        assert!(Level::Hold < Level::Halt);
        assert!(Level::Halt < Level::Kill);
        assert_eq!(
            [Level::Hold, Level::Kill, Level::Throttle].iter().max(),
            Some(&Level::Kill)
        );
    }

    #[test]
    fn level_round_trips() {
        for level in [Level::Throttle, Level::Hold, Level::Halt, Level::Kill] {
            assert_eq!(Level::parse(level.as_str()), Some(level));
        }
        assert_eq!(Level::parse("pause"), None);
        assert_eq!(Level::parse("Kill"), None);
    }

    #[test]
    fn state_round_trips_and_latches() {
        let all = [
            NameState::Running,
            NameState::Throttled,
            NameState::Held,
            NameState::Halting,
            NameState::Killed,
            NameState::Severed,
        ];
        for state in all {
            assert_eq!(NameState::parse(state.as_str()), Some(state));
        }
        let latched: Vec<_> = all.iter().filter(|s| s.is_latched()).collect();
        assert_eq!(
            latched,
            [&NameState::Held, &NameState::Killed, &NameState::Severed]
        );
    }

    #[test]
    fn valid_names() {
        assert!(is_anl_name("anl://alex/coder"));
        assert!(is_anl_name("anl://alex/coder/r-7f3a"));
        assert!(is_anl_name("anl://alex/coder/r-7f3a/c-2"));
        assert!(is_anl_name("anl://org.example/build_bot/r1"));
    }

    #[test]
    fn invalid_names() {
        assert!(!is_anl_name("anl://alex")); // owner only is a prefix, not a name
        assert!(!is_anl_name("coder"));
        assert!(!is_anl_name("anl://"));
        assert!(!is_anl_name("anl://alex/"));
        assert!(!is_anl_name("anl://alex//coder"));
        assert!(!is_anl_name("anl://Alex/coder"));
        assert!(!is_anl_name("anl://alex/-coder"));
        assert!(!is_anl_name("anl://alex/co der"));
        assert!(!is_anl_name("http://alex/coder"));
    }

    #[test]
    fn prefixes() {
        assert!(is_anl_prefix("anl://alex"));
        assert!(is_anl_prefix("anl://alex/coder"));
        assert!(!is_anl_prefix("anl://"));
        assert!(!is_anl_prefix("anl://alex/"));
    }

    #[test]
    fn beneath_respects_segment_boundaries() {
        assert!(is_beneath("anl://alex/coder/r-1", "anl://alex/coder"));
        assert!(is_beneath("anl://alex/coder/r-1", "anl://alex"));
        assert!(is_beneath("anl://alex/coder", "anl://alex/coder"));
        assert!(is_beneath(
            "anl://alex/coder/r-1/c-2",
            "anl://alex/coder/r-1"
        ));
        // Same leading characters but a different segment.
        assert!(!is_beneath("anl://alex/coder2/r-1", "anl://alex/coder"));
        assert!(!is_beneath("anl://alexander/coder", "anl://alex"));
        // A parent is not beneath its child.
        assert!(!is_beneath("anl://alex/coder", "anl://alex/coder/r-1"));
        // Invalid input is never beneath anything.
        assert!(!is_beneath("anl://alex", "anl://alex"));
        assert!(!is_beneath("anl://alex/coder", "anl://"));
    }
}
