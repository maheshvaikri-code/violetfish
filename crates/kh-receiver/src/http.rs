//! Plain HTTP/1.1 over loopback TCP, by hand: one request per connection,
//! a body only by `content-length`, and the connection closed after the
//! response.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The most bytes of request line and header fields read.
pub const MAX_HEAD: usize = 16 * 1024;
/// The largest body accepted, in a request or a response.
pub const MAX_BODY: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The request target exactly as received (D-73).
    pub target: String,
    /// Header fields in the order received, names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// The value of the field `name` (lower case). An error when the field
    /// is given more than once.
    pub fn header(&self, name: &str) -> Result<Option<&str>, String> {
        let mut found = self.headers.iter().filter(|(n, _)| n == name);
        let first = found.next().map(|(_, v)| v.as_str());
        if found.next().is_some() {
            return Err(format!("the field {name:?} is given more than once"));
        }
        Ok(first)
    }

    /// The target's path: the target up to any `?`.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }
}

#[derive(Debug)]
pub enum ReadError {
    /// The peer closed or the read timed out before a whole request.
    Io(io::Error),
    /// Not a request this server takes; answered 400.
    Bad(String),
    /// A body over `MAX_BODY`; answered 413.
    TooLarge,
}

/// Reads one request.
pub fn read_request(stream: &mut impl Read) -> Result<Request, ReadError> {
    let (head, mut body) = read_head(stream).map_err(|e| match e {
        HeadError::Io(e) => ReadError::Io(e),
        HeadError::TooLong => ReadError::Bad("the request head is too long".into()),
    })?;
    let head =
        String::from_utf8(head).map_err(|_| ReadError::Bad("the head is not UTF-8".into()))?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ReadError::Bad("not an HTTP/1.1 request line".into()));
    };
    if !version.starts_with("HTTP/1.") || method.is_empty() || !target.starts_with('/') {
        return Err(ReadError::Bad("not an HTTP/1.1 request line".into()));
    }
    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| ReadError::Bad("a header field without a colon".into()))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let mut request = Request {
        method: method.to_string(),
        target: target.to_string(),
        headers,
        body: Vec::new(),
    };
    if request
        .headers
        .iter()
        .any(|(n, _)| n == "transfer-encoding")
    {
        return Err(ReadError::Bad(
            "transfer-encoding is not taken; send content-length".into(),
        ));
    }
    let length = match request.header("content-length").map_err(ReadError::Bad)? {
        None => 0,
        Some(text) => text
            .parse::<usize>()
            .map_err(|_| ReadError::Bad("content-length is not a number".into()))?,
    };
    if length > MAX_BODY {
        return Err(ReadError::TooLarge);
    }
    if body.len() > length {
        return Err(ReadError::Bad("more bytes than content-length".into()));
    }
    let start = body.len();
    body.resize(length, 0);
    stream
        .read_exact(&mut body[start..])
        .map_err(ReadError::Io)?;
    request.body = body;
    Ok(request)
}

enum HeadError {
    Io(io::Error),
    TooLong,
}

/// Reads up to the blank line that ends the head. Returns the head, without
/// that line, and any bytes of the body read with it.
fn read_head(stream: &mut impl Read) -> Result<(Vec<u8>, Vec<u8>), HeadError> {
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let body = raw.split_off(end + 4);
            raw.truncate(end);
            return Ok((raw, body));
        }
        if raw.len() > MAX_HEAD {
            return Err(HeadError::TooLong);
        }
        let n = stream.read(&mut buf).map_err(HeadError::Io)?;
        if n == 0 {
            return Err(HeadError::Io(io::ErrorKind::UnexpectedEof.into()));
        }
        raw.extend_from_slice(&buf[..n]);
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        _ => "Status",
    }
}

/// Writes a response with a JSON body (or none, for an empty `body`) and
/// `connection: close`.
pub fn write_response(stream: &mut impl Write, status: u16, body: &str) -> io::Result<()> {
    let mut response = format!("HTTP/1.1 {status} {}\r\n", reason_phrase(status));
    if !body.is_empty() {
        response.push_str("content-type: application/json\r\n");
    }
    response.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ));
    stream.write_all(response.as_bytes())?;
    stream.flush()
}

/// Sends `body` as `POST <path>` with `content-type: application/json` to
/// `addr` and returns the status and body of the response. Gives up at
/// `timeout` after it starts, whatever the step.
pub fn post_json(
    addr: SocketAddr,
    path: &str,
    body: &str,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    let deadline = Instant::now() + timeout;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "no answer in time".to_string())
    };
    let mut stream = TcpStream::connect_timeout(&addr, left()?).map_err(|e| e.to_string())?;
    stream
        .set_write_timeout(Some(left()?))
        .map_err(|e| e.to_string())?;
    let request = format!(
        "POST {path} HTTP/1.1\r\nhost: {addr}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| e.to_string())?;
    // Read to the end of the body by content-length, or to the end of the
    // connection when there is none.
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut eof = false;
    loop {
        if let Some((status, body_at, length)) = parse_response_head(&raw)? {
            let have = raw.len() - body_at;
            match length {
                Some(length) if length > MAX_BODY => return Err("the answer is too large".into()),
                Some(length) if have >= length => {
                    return Ok((status, raw[body_at..body_at + length].to_vec()))
                }
                None if eof => return Ok((status, raw[body_at..].to_vec())),
                _ if eof => return Err("the answer ended early".into()),
                _ => {}
            }
        } else if eof {
            return Err("no HTTP response".into());
        }
        if raw.len() > MAX_HEAD + MAX_BODY {
            return Err("the answer is too large".into());
        }
        stream
            .set_read_timeout(Some(left()?))
            .map_err(|e| e.to_string())?;
        match stream.read(&mut buf) {
            Ok(0) => eof = true,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// The status, where the body starts and the content-length of a response
/// whose head has been read in full; None while it has not.
fn parse_response_head(raw: &[u8]) -> Result<Option<(u16, usize, Option<usize>)>, String> {
    let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let head = std::str::from_utf8(&raw[..end]).map_err(|_| "the response head is not UTF-8")?;
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| {
            let mut parts = line.split(' ');
            parts.next().filter(|v| v.starts_with("HTTP/1."))?;
            parts.next()?.parse::<u16>().ok()
        })
        .ok_or("no HTTP status line")?;
    let mut length = None;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                length = Some(
                    value
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| "a bad content-length in the answer")?,
                );
            }
        }
    }
    Ok(Some((status, end + 4, length)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(raw: &str) -> Result<Request, ReadError> {
        read_request(&mut raw.as_bytes())
    }

    #[test]
    fn reads_a_request_with_a_body() {
        let request = read(
            "POST /append?x=1 HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nKillHook-Call-Token: t\r\n\r\nhello",
        )
        .unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/append?x=1");
        assert_eq!(request.path(), "/append");
        assert_eq!(request.header("killhook-call-token").unwrap(), Some("t"));
        assert_eq!(request.header("authorization").unwrap(), None);
        assert_eq!(request.body, b"hello");
        let empty = read("GET / HTTP/1.1\r\n\r\n").unwrap();
        assert!(empty.body.is_empty());
    }

    #[test]
    fn a_repeated_field_is_an_error_when_asked_for() {
        let request =
            read("POST / HTTP/1.1\r\nAuthorization: a\r\nauthorization: b\r\n\r\n").unwrap();
        assert!(request.header("authorization").is_err());
    }

    #[test]
    fn refuses_what_it_does_not_take() {
        for raw in [
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: x\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab",
            "POST /\r\n\r\n",
            "POST / HTTP/1.1\r\nNoColon\r\n\r\n",
        ] {
            assert!(matches!(read(raw), Err(ReadError::Bad(_))), "{raw:?}");
        }
        let big = format!(
            "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY + 1
        );
        assert!(matches!(read(&big), Err(ReadError::TooLarge)));
        assert!(matches!(
            read("POST / HTTP/1.1\r\nContent-Length: 9\r\n\r\nshort"),
            Err(ReadError::Io(_))
        ));
    }

    #[test]
    fn writes_a_response() {
        let mut out = Vec::new();
        write_response(&mut out, 202, r#"{"a":1}"#).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 202 Accepted\r\n"), "{text}");
        assert!(text.contains("content-length: 7\r\n"));
        assert!(text.contains("connection: close\r\n"));
        assert!(text.ends_with("\r\n\r\n{\"a\":1}"));
        let mut none = Vec::new();
        write_response(&mut none, 204, "").unwrap();
        assert!(String::from_utf8(none)
            .unwrap()
            .ends_with("content-length: 0\r\nconnection: close\r\n\r\n"));
    }
}
