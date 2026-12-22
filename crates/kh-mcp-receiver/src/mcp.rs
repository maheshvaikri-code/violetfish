//! What this server reads of MCP 2026-07-28 Streamable HTTP beyond JSON:
//! the token member in the raw body (D-194), the `Mcp-Name` header's
//! encoded form, and `Origin`.

/// The `_meta` key of the call token (draft Section 8.4).
pub const TOKEN_KEY: &str = "dev.killhook/call-token";

/// The token member as the gate writes it, up to the opening quote of its
/// value (D-193): no whitespace.
const MEMBER_START: &[u8] = b"\"dev.killhook/call-token\":\"";

/// Finds the one member `"dev.killhook/call-token":"` in the raw body and
/// returns the body with its value removed, leaving `""`, and the value:
/// the bytes up to the next `"` (D-194). There must be exactly one such
/// member, and its value must end at that quote. The caller checks that
/// the value is the parsed `params._meta["dev.killhook/call-token"]`.
pub fn emptied_body(body: &[u8]) -> Result<(Vec<u8>, String), String> {
    let found: Vec<usize> = body
        .windows(MEMBER_START.len())
        .enumerate()
        .filter(|(_, w)| *w == MEMBER_START)
        .map(|(at, _)| at)
        .collect();
    let start = match found[..] {
        [one] => one + MEMBER_START.len(),
        [] => {
            return Err(format!(
                "the body holds no \"{TOKEN_KEY}\" member as the gate writes it"
            ))
        }
        _ => {
            return Err(format!(
                "the body holds the \"{TOKEN_KEY}\" member more than once"
            ))
        }
    };
    let length = body[start..]
        .iter()
        .position(|&b| b == b'"')
        .ok_or("the call token's value does not end")?;
    let value = std::str::from_utf8(&body[start..start + length])
        .map_err(|_| "the call token is not UTF-8")?;
    if value.contains('\\') {
        return Err("the call token's value holds an escape".into());
    }
    let mut emptied = body[..start].to_vec();
    emptied.extend_from_slice(&body[start + length..]);
    Ok((emptied, value.to_string()))
}

/// The prefix and suffix of a header value in its Base64 form.
const SENTINEL: (&str, &str) = ("=?base64?", "?=");

/// A mirrored header value as the body holds it: as sent, or decoded from
/// the form `=?base64?<standard base64 of UTF-8>?=` (MCP 2026-07-28,
/// "Value Encoding").
pub fn decode_header_value(value: &str) -> Result<String, String> {
    let Some(encoded) = value
        .strip_prefix(SENTINEL.0)
        .and_then(|rest| rest.strip_suffix(SENTINEL.1))
    else {
        return Ok(value.to_string());
    };
    let bytes = base64_standard(encoded)?;
    String::from_utf8(bytes).map_err(|_| "a Base64 header value that is not UTF-8".to_string())
}

/// Standard base64 (RFC 4648, Section 4), padded or not, through
/// `kh-receiver`'s base64url decoder.
fn base64_standard(text: &str) -> Result<Vec<u8>, String> {
    let unpadded = text.trim_end_matches('=');
    if text.len() - unpadded.len() > 2 || unpadded.contains(['-', '_']) {
        return Err("not standard base64".into());
    }
    kh_receiver::b64::decode(&unpadded.replace('+', "-").replace('/', "_"))
}

/// Whether an `Origin` may call this server: one whose host is loopback,
/// `localhost`, `127.0.0.1` or `[::1]`, over http or https, with any port.
/// A browser page from any other origin is refused (MCP 2026-07-28: servers
/// MUST validate `Origin` against DNS rebinding); a client that sends no
/// `Origin`, as programs do, is not.
pub fn origin_allowed(origin: &str) -> bool {
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        match v6.split_once(']') {
            Some((host, after)) => (host, after),
            None => return false,
        }
    } else {
        match rest.find(':') {
            Some(at) => (&rest[..at], &rest[at..]),
            None => (rest, ""),
        }
    };
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| !p.is_empty() && p.parse::<u16>().is_ok());
    let host_ok = host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    port_ok && host_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_one_token_member_is_found_and_emptied() {
        let body = br#"{"params":{"_meta":{"dev.killhook/call-token":"a.b.c","x":1}}}"#;
        let (emptied, value) = emptied_body(body).unwrap();
        assert_eq!(value, "a.b.c");
        assert_eq!(
            emptied,
            br#"{"params":{"_meta":{"dev.killhook/call-token":"","x":1}}}"#.to_vec()
        );
    }

    #[test]
    fn none_or_two_token_members_are_refused() {
        for body in [
            br#"{"params":{"_meta":{}}}"#.to_vec(),
            br#"{"params":{"_meta":{"dev.killhook/call-token":"a","dev.killhook/call-token":"a"}}}"#
                .to_vec(),
            br#"{"params":{"_meta":{"dev.killhook/call-token":"a"}},"dev.killhook/call-token":"a"}"#
                .to_vec(),
            // A value that does not end at the next quote: escapes.
            br#"{"params":{"_meta":{"dev.killhook/call-token":"a\"b"}}}"#.to_vec(),
            // Unterminated.
            br#"{"params":{"_meta":{"dev.killhook/call-token":"abc"#.to_vec(),
        ] {
            assert!(
                emptied_body(&body).is_err(),
                "{}",
                String::from_utf8_lossy(&body)
            );
        }
    }

    #[test]
    fn a_header_value_may_be_base64_encoded() {
        assert_eq!(decode_header_value("append").unwrap(), "append");
        assert_eq!(
            decode_header_value("=?base64?YXBwZW5k?=").unwrap(),
            "append"
        );
        assert_eq!(
            decode_header_value("=?base64?SGVsbG8sIOS4lueVjA==?=").unwrap(),
            "Hello, 世界"
        );
        for bad in ["=?base64?***?=", "=?base64?/w==?="] {
            assert!(decode_header_value(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_loopback_origin_is_allowed() {
        for good in [
            "http://localhost",
            "http://localhost:3000",
            "http://127.0.0.1",
            "https://127.0.0.1:8443",
            "http://[::1]:8080",
        ] {
            assert!(origin_allowed(good), "{good}");
        }
        for bad in [
            "null",
            "http://attacker.example",
            "http://localhost.attacker.example",
            "http://127.0.0.1.attacker.example",
            "http://10.0.0.1",
            "file://",
            "",
            "http://localhost:abc",
        ] {
            assert!(!origin_allowed(bad), "{bad}");
        }
    }
}
