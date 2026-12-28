//! No listening port in the system's ephemeral range (the owner's rule of
//! 21 December 2026 for D-222).

use std::net::SocketAddr;

/// Where Linux keeps its ephemeral port range.
pub const RANGE_FILE: &str = "/proc/sys/net/ipv4/ip_local_port_range";

/// Reads the range file's two numbers: the first and last port, inclusive.
pub fn parse_range(text: &str) -> Result<(u16, u16), String> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [low, high] = parts[..] else {
        return Err(format!("{RANGE_FILE} does not hold two ports: {text:?}"));
    };
    let port = |p: &str| {
        p.parse::<u16>()
            .map_err(|_| format!("{RANGE_FILE} does not hold two ports: {text:?}"))
    };
    let (low, high) = (port(low)?, port(high)?);
    if low > high {
        return Err(format!(
            "{RANGE_FILE} gives its ports out of order: {text:?}"
        ));
    }
    Ok((low, high))
}

/// Refuses every listening address whose port is in the ephemeral range,
/// port 0 included, since the port the system picks for it is in that
/// range; and refuses too when the range cannot be read, saying why.
/// `addresses` pairs each address with the option that named it. `range`
/// is the range file's text, or why it could not be read.
///
/// Why: a contained agent may bind ports in the ephemeral range, which a
/// system hands out to any program. A receiving system that holds a
/// credential must not listen where the agent could take its port first,
/// or take it over once the receiver stops (D-222, as the owner extended
/// it on 21 December 2026 to a second listen address and to X3's MCP
/// routes). The registered credential is required, so this server always
/// holds one.
pub fn refuse_ephemeral(
    addresses: &[(&str, SocketAddr)],
    range: Result<String, String>,
) -> Result<(), String> {
    let text = range.map_err(|why| {
        format!(
            "cannot read the ephemeral port range from {RANGE_FILE}: {why}; \
             refusing to listen while holding a credential without it"
        )
    })?;
    let (low, high) = parse_range(&text)?;
    for (option, addr) in addresses {
        let port = addr.port();
        if port == 0 || (low..=high).contains(&port) {
            return Err(format!(
                "{option} {addr}: port {port} is in the system's ephemeral port range \
                 {low}-{high} ({RANGE_FILE}){}; a contained agent may bind such a port. \
                 Name a port below {low} or above {high}",
                if port == 0 {
                    ", where port 0 picks one"
                } else {
                    ""
                }
            ));
        }
    }
    Ok(())
}

/// Reads the range file.
pub fn read_range() -> Result<String, String> {
    std::fs::read_to_string(RANGE_FILE).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    fn the_range_file_is_two_ports() {
        assert_eq!(parse_range("32768\t60999\n").unwrap(), (32768, 60999));
        assert_eq!(parse_range("1024 65535").unwrap(), (1024, 65535));
        for bad in ["", "32768", "a b", "60999 32768", "1 2 3", "0 70000"] {
            assert!(parse_range(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_port_in_the_range_or_port_0_is_refused() {
        let range = || Ok("32768 60999\n".to_string());
        assert!(refuse_ephemeral(&[("--listen", at(32767))], range()).is_ok());
        assert!(refuse_ephemeral(&[("--listen", at(61000))], range()).is_ok());
        for port in [0, 32768, 40000, 60999] {
            let error = refuse_ephemeral(&[("--listen", at(port))], range()).unwrap_err();
            assert!(error.contains("ephemeral"), "{error}");
            assert!(error.contains("--listen"), "{error}");
        }
        let error = refuse_ephemeral(
            &[("--listen", at(20000)), ("--also-listen", at(50000))],
            range(),
        )
        .unwrap_err();
        assert!(error.contains("--also-listen"), "{error}");
    }

    #[test]
    fn a_range_that_cannot_be_read_refuses_and_says_why() {
        let error = refuse_ephemeral(
            &[("--listen", at(20000))],
            Err("No such file or directory".into()),
        )
        .unwrap_err();
        assert!(error.contains(RANGE_FILE), "{error}");
        assert!(error.contains("No such file"), "{error}");
        assert!(refuse_ephemeral(&[("--listen", at(20000))], Ok("garbage".into())).is_err());
    }
}
