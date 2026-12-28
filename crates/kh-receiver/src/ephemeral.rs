//! The system's ephemeral port range, and the refusal to listen in it
//! (D-222; the owner's decision of 21 December 2026).
//!
//! A program that calls `listen()` on a socket it never bound is given a
//! free port from this range. Landlock's bind right refuses `bind()` only,
//! so a contained agent can take any free port in the range this way. While
//! `kh-receiver` is stopped, an agent holding its port would receive the
//! calls meant for it, each with the credential and a call token. The
//! receiver always holds a credential (`--credential-env` is required), so
//! it refuses to start when any address it would listen on has a port in
//! the range. Port 0 is refused too: the system takes its port from the
//! range.
//!
//! Linux: the range is read from `/proc/sys/net/ipv4/ip_local_port_range`,
//! which IPv6 uses too, at each start. If it cannot be read or understood,
//! the receiver does not start: it cannot tell whether its ports are safe.
//!
//! Other systems: the range is not read. The IANA dynamic range, 49152 to
//! 65535, the default on macOS and Windows, is assumed, and the receiver
//! says so at start. This is weaker: an operator who changed the system's
//! range is not followed, and on macOS a contained agent may bind any port
//! anyway (`docs/BIND-PORTS.md`, "What this does not do").

use std::net::SocketAddr;

/// Where Linux keeps the range.
pub const LINUX_RANGE_FILE: &str = "/proc/sys/net/ipv4/ip_local_port_range";

/// The range assumed where it is not read: IANA's dynamic ports.
pub const ASSUMED_RANGE: Range = Range {
    low: 49152,
    high: 65535,
};

/// A range of ports, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Range {
    pub low: u16,
    pub high: u16,
}

impl Range {
    pub fn contains(&self, port: u16) -> bool {
        (self.low..=self.high).contains(&port)
    }
}

/// The range, and where it came from, for the refusal's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemRange {
    pub range: Range,
    pub source: String,
    /// Said at start when the range was not read (other systems).
    pub warning: Option<String>,
}

/// Parses the Linux file's text: two port numbers, low then high.
pub fn parse(text: &str) -> Result<Range, String> {
    let numbers: Vec<&str> = text.split_whitespace().collect();
    let [low, high] = numbers[..] else {
        return Err(format!("expected two port numbers, found {text:?}"));
    };
    let port = |n: &str| {
        n.parse::<u16>()
            .map_err(|_| format!("{n:?} is not a port number"))
    };
    let (low, high) = (port(low)?, port(high)?);
    if low == 0 || low > high {
        return Err(format!("{low} to {high} is not a range of ports"));
    }
    Ok(Range { low, high })
}

/// The range on Linux, from the text of its file or the error reading it.
pub fn from_linux_file(read: std::io::Result<String>) -> Result<SystemRange, String> {
    let refuse = |why: String| {
        format!(
            "cannot read the ephemeral port range from {LINUX_RANGE_FILE}: {why}. kh-receiver \
             does not start without it: it could not tell whether a contained agent could take \
             its port (D-222)"
        )
    };
    let text = read.map_err(|e| refuse(e.to_string()))?;
    let range = parse(&text).map_err(refuse)?;
    Ok(SystemRange {
        range,
        source: format!("read from {LINUX_RANGE_FILE}"),
        warning: None,
    })
}

/// The range assumed on a system where it is not read.
pub fn assumed() -> SystemRange {
    let Range { low, high } = ASSUMED_RANGE;
    SystemRange {
        range: ASSUMED_RANGE,
        source: "assumed: the IANA dynamic range, not read on this system".into(),
        warning: Some(format!(
            "warning: this system's ephemeral port range is not read; {low} to {high}, the \
             IANA dynamic range, is assumed. A port outside it is accepted even if the system \
             was set to hand it out (D-222)"
        )),
    }
}

/// This system's range: read on Linux, assumed elsewhere.
pub fn system_range() -> Result<SystemRange, String> {
    if cfg!(target_os = "linux") {
        from_linux_file(std::fs::read_to_string(LINUX_RANGE_FILE))
    } else {
        Ok(assumed())
    }
}

/// Refuses the first address whose port is 0 or in the range, saying which
/// address, the range, and why.
pub fn check(addrs: &[SocketAddr], system: &SystemRange) -> Result<(), String> {
    let Range { low, high } = system.range;
    let range = format!(
        "this system's ephemeral port range, {low} to {high} ({})",
        system.source
    );
    for addr in addrs {
        let port = addr.port();
        let what = if port == 0 {
            format!("port 0 has the system choose a port from {range}")
        } else if system.range.contains(port) {
            format!("its port is in {range}")
        } else {
            continue;
        };
        return Err(format!(
            "refusing to listen on {addr}: {what}. The system hands a free port in that range \
             to any program that listens without binding a port first, which Landlock's bind \
             rule does not see, so while kh-receiver is stopped a contained agent could take \
             this port and receive the calls meant for it, with their credential and call \
             token (D-222). Listen on a port below {low}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linux(low: u16, high: u16) -> SystemRange {
        SystemRange {
            range: Range { low, high },
            source: format!("read from {LINUX_RANGE_FILE}"),
            warning: None,
        }
    }

    fn addrs(list: &[&str]) -> Vec<SocketAddr> {
        list.iter().map(|a| a.parse().unwrap()).collect()
    }

    #[test]
    fn the_linux_files_format_is_parsed() {
        assert_eq!(
            parse("32768\t60999\n").unwrap(),
            Range {
                low: 32768,
                high: 60999
            }
        );
        assert_eq!(
            parse(" 1024 1024 ").unwrap(),
            Range {
                low: 1024,
                high: 1024
            }
        );
        for bad in [
            "",
            "32768",
            "32768 60999 1",
            "a b",
            "60999 32768",
            "0 100",
            "1 65536",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} accepted");
        }
    }

    #[test]
    fn a_range_that_cannot_be_read_or_understood_refuses_the_start() {
        let unreadable = from_linux_file(Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such file",
        )))
        .unwrap_err();
        assert!(unreadable.contains(LINUX_RANGE_FILE), "{unreadable}");
        assert!(unreadable.contains("does not start"), "{unreadable}");
        let garbled = from_linux_file(Ok("x\n".into())).unwrap_err();
        assert!(garbled.contains("does not start"), "{garbled}");
        assert_eq!(
            from_linux_file(Ok("32768\t60999\n".into())).unwrap(),
            linux(32768, 60999)
        );
    }

    #[test]
    fn ports_in_the_range_and_port_0_are_refused_and_others_are_not() {
        let system = linux(32768, 60999);
        assert!(check(&addrs(&["127.0.0.1:7171", "[::1]:32767"]), &system).is_ok());
        assert!(check(&addrs(&["127.0.0.1:61000", "10.0.0.5:65535"]), &system).is_ok());
        for bad in [
            "127.0.0.1:32768",
            "[::1]:60999",
            "172.17.0.1:45001",
            "127.0.0.1:0",
        ] {
            let all = addrs(&["127.0.0.1:7171", bad]);
            let error = check(&all, &system).unwrap_err();
            assert!(
                error.starts_with(&format!("refusing to listen on {bad}:")),
                "{error}"
            );
            assert!(error.contains("32768 to 60999"), "{error}");
            assert!(error.contains(LINUX_RANGE_FILE), "{error}");
            assert!(error.contains("D-222"), "{error}");
        }
        assert!(check(&addrs(&["127.0.0.1:0"]), &system)
            .unwrap_err()
            .contains("port 0"));
    }

    #[test]
    fn elsewhere_the_iana_range_is_assumed_and_said() {
        let system = assumed();
        assert_eq!(
            system.range,
            Range {
                low: 49152,
                high: 65535
            }
        );
        assert!(system.warning.as_deref().unwrap().contains("assumed"));
        assert!(check(&addrs(&["127.0.0.1:49151"]), &system).is_ok());
        let error = check(&addrs(&["127.0.0.1:49152"]), &system).unwrap_err();
        assert!(error.contains("assumed"), "{error}");
    }
}
