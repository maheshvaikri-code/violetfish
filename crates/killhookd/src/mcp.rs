//! The call token in MCP `_meta` (item X3, `docs/MCP-CALL-TOKEN.md`): what
//! the gate does with a request on a route marked `--mcp`.
//!
//! An MCP call is intercepted over the Streamable HTTP transport, at the
//! run's proxy, and not over stdio (D-190). The gate reads each request's
//! body and classes it by an allow-list (D-192): a `tools/call` is a call,
//! released with a token; a few other requests pass without one; anything
//! else is refused. The token goes into the bytes the agent sent, as the
//! first member of `params._meta`, under `dev.killhook/call-token` (D-193),
//! and the digest covers the body as forwarded with the token's value
//! emptied (D-194). A response that holds the token is cut before it
//! reaches the agent (D-195), and a refusal is a JSON-RPC error (D-199).
//!
//! The body is never parsed and serialised again: a small scanner finds
//! byte offsets, and sees the duplicate member names that a parser into a
//! map would hide.

/// The one MCP revision the gate accepts (D-192, Q9): the one the draft
/// cites.
pub const PROTOCOL_VERSION: &str = "2026-07-28";

/// The `_meta` key that carries a call token in MCP (draft §8.4).
pub const TOKEN_KEY: &str = "dev.killhook/call-token";

/// The JSON-RPC error code of a refusal by the gate on an MCP route (D-199).
/// VioletFish's, outside JSON-RPC's reserved range, as MCP asks.
pub const REFUSAL_CODE: i64 = -31001;

/// How long the gate keeps a released call's connection to the server open
/// by default, whatever happens on the agent's side: the draft's wait limit,
/// 5 minutes (D-196).
pub const DEFAULT_DRAIN_MS: u64 = 300_000;

/// What the gate does with a request it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A `tools/call`: released with a token.
    Call,
    /// A request on the allow-list of reads: forwarded without a token.
    Pass,
}

/// A request the gate accepts on an MCP route.
#[derive(Debug)]
pub struct Message {
    pub kind: Kind,
    pub method: String,
    /// The request's `id`, as its bytes in the body.
    pub id: Vec<u8>,
    splice: Option<Splice>,
}

/// Where the token goes in a call's body.
#[derive(Debug, Clone, Copy)]
struct Splice {
    /// The byte just after the opening brace of `params._meta`, or of
    /// `params` when it has no `_meta`.
    at: usize,
    /// `params` has no `_meta`, so one is made.
    make_meta: bool,
    /// The object the member goes into already has members.
    comma: bool,
}

/// Why the gate refuses a request, and the request's `id` when it could be
/// read, for the JSON-RPC error.
#[derive(Debug)]
pub struct Refused {
    pub message: String,
    pub id: Option<Vec<u8>>,
}

/// The requests that pass without a token: the client requests of MCP
/// 2026-07-28 other than `tools/call` (D-192, Q3).
const PASSED: [&str; 9] = [
    "server/discover",
    "tools/list",
    "prompts/list",
    "prompts/get",
    "resources/list",
    "resources/templates/list",
    "resources/read",
    "completion/complete",
    "subscriptions/listen",
];

/// Where a request names the MCP revision it speaks, in its `_meta`.
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
/// Where a request declares the client's capabilities, in its `_meta`.
const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
/// The Tasks extension, refused until it is designed (D-192, Q8).
const TASKS_EXTENSION: &str = "io.modelcontextprotocol/tasks";

/// Classes one request on an MCP route (D-192).
pub fn classify(
    http_method: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<Message, Refused> {
    let refuse = |message: String, id: Option<&[u8]>| Refused {
        message,
        id: id.map(<[u8]>::to_vec),
    };
    if http_method != "POST" {
        return Err(refuse(
            format!("an MCP endpoint takes POST only, not {http_method} (D-192)"),
            None,
        ));
    }
    let text = std::str::from_utf8(body).map_err(|_| {
        refuse(
            "the body is not UTF-8, so it is not an MCP request (D-192)".to_string(),
            None,
        )
    })?;
    let root = Scanner::new(text).document().map_err(|e| {
        refuse(
            format!(
                "the body is not one JSON object as MCP {PROTOCOL_VERSION} sends it: {e} (D-192)"
            ),
            None,
        )
    })?;
    let members = match &root.node {
        Node::Object { members, .. } => members,
        Node::Array => {
            return Err(refuse(
                format!("a batch (a JSON array) is not MCP {PROTOCOL_VERSION}: send one request at a time (D-192)"),
                None,
            ))
        }
        _ => {
            return Err(refuse(
                "the body is not a JSON object, so it is not an MCP request (D-192)".to_string(),
                None,
            ))
        }
    };
    let get = |key: &str| members.iter().find(|m| m.key == key);
    // The id, when it is one MCP allows: a string or an integer.
    let id = get("id").and_then(|m| match m.value.node {
        Node::Str(_) | Node::Number { integer: true } => Some(&body[m.value.start..m.value.end]),
        _ => None,
    });
    if get("result").is_some() || get("error").is_some() {
        return Err(refuse(
            "this is a JSON-RPC response, and an MCP client must not send one (D-192)".to_string(),
            id,
        ));
    }
    if !get("jsonrpc").is_some_and(|m| matches!(&m.value.node, Node::Str(v) if v == "2.0")) {
        return Err(refuse(
            "this is not a JSON-RPC 2.0 request: `jsonrpc` must be \"2.0\" (D-192)".to_string(),
            id,
        ));
    }
    let method = match get("method").map(|m| &m.value.node) {
        Some(Node::Str(method)) => method.clone(),
        _ => return Err(refuse("the request has no method (D-192)".to_string(), id)),
    };
    if get("id").is_none() {
        return Err(refuse(
            format!("`{method}` is a notification, and MCP {PROTOCOL_VERSION} defines none from client to server over HTTP (D-192)"),
            None,
        ));
    }
    let Some(id) = id else {
        return Err(refuse(
            "the request's id must be a string or an integer (D-192)".to_string(),
            None,
        ));
    };
    let header = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    };
    if let Some(named) = header("mcp-method") {
        if named != method {
            return Err(refuse(
                format!("the Mcp-Method header names `{named}`, but the body's method is `{method}` (D-192)"),
                Some(id),
            ));
        }
    }
    let params = match get("params") {
        None => None,
        Some(Member {
            value:
                Value {
                    node: Node::Object { open, members },
                    ..
                },
            ..
        }) => Some((*open, members)),
        Some(_) => {
            return Err(refuse(
                "the request's params must be an object (D-192)".to_string(),
                Some(id),
            ))
        }
    };
    let meta = match params.and_then(|(_, members)| members.iter().find(|m| m.key == "_meta")) {
        None => None,
        Some(Member {
            value:
                Value {
                    node: Node::Object { open, members },
                    ..
                },
            ..
        }) => Some((*open, members)),
        Some(_) => {
            return Err(refuse(
                "the request's params._meta must be an object (D-192)".to_string(),
                Some(id),
            ))
        }
    };
    let in_meta = |key: &str| meta.and_then(|(_, members)| members.iter().find(|m| m.key == key));
    if in_meta(TOKEN_KEY).is_some() {
        return Err(refuse(
            format!("the request already carries `{TOKEN_KEY}` in params._meta; only the gate puts a call token there (D-193)"),
            Some(id),
        ));
    }
    let in_body = match in_meta(VERSION_KEY).map(|m| &m.value.node) {
        None => None,
        Some(Node::Str(version)) => Some(version.as_str()),
        Some(_) => {
            return Err(refuse(
                format!("`{VERSION_KEY}` in params._meta must be a string (D-192)"),
                Some(id),
            ))
        }
    };
    let named = [header("mcp-protocol-version"), in_body];
    for version in named.iter().flatten() {
        if *version != PROTOCOL_VERSION {
            return Err(refuse(
                format!(
                    "MCP revision {version} is not accepted here: only {PROTOCOL_VERSION} (D-192)"
                ),
                Some(id),
            ));
        }
    }
    if named.iter().all(Option::is_none) {
        return Err(refuse(
            format!("the request names no MCP revision, in the MCP-Protocol-Version header or in params._meta; only {PROTOCOL_VERSION} is accepted (D-192)"),
            Some(id),
        ));
    }
    if method != "tools/call" {
        if PASSED.contains(&method.as_str()) {
            return Ok(Message {
                kind: Kind::Pass,
                method,
                id: id.to_vec(),
                splice: None,
            });
        }
        return Err(refuse(
            format!("`{method}` is not on the gate's allow-list of MCP requests (D-192)"),
            Some(id),
        ));
    }
    let Some((params_open, params_members)) = params else {
        return Err(refuse(
            "a tools/call needs params (D-193)".to_string(),
            Some(id),
        ));
    };
    if in_meta(CAPABILITIES_KEY).is_some_and(|m| m.value.names(TASKS_EXTENSION)) {
        return Err(refuse(
            format!("the call declares the tasks extension ({TASKS_EXTENSION}), which the gate does not release (D-192)"),
            Some(id),
        ));
    }
    let splice = match meta {
        Some((open, members)) => Splice {
            at: open + 1,
            make_meta: false,
            comma: !members.is_empty(),
        },
        None => Splice {
            at: params_open + 1,
            make_meta: true,
            comma: !params_members.is_empty(),
        },
    };
    Ok(Message {
        kind: Kind::Call,
        method,
        id: id.to_vec(),
        splice: Some(splice),
    })
}

impl Message {
    /// The body as it is forwarded, with the token's value empty, and the
    /// offset at which the token's value goes (D-193, D-194). A request that
    /// is not a call gets no token: its body is returned as it is, with its
    /// length as the offset.
    pub fn with_empty_token(&self, body: &[u8]) -> (Vec<u8>, usize) {
        let Some(splice) = self.splice else {
            return (body.to_vec(), body.len());
        };
        let mut out = Vec::with_capacity(body.len() + TOKEN_KEY.len() + 16);
        out.extend_from_slice(&body[..splice.at]);
        if splice.make_meta {
            out.extend_from_slice(b"\"_meta\":{");
        }
        out.push(b'"');
        out.extend_from_slice(TOKEN_KEY.as_bytes());
        out.extend_from_slice(b"\":\"");
        let at = out.len();
        out.push(b'"');
        if splice.make_meta {
            out.push(b'}');
        }
        if splice.comma {
            out.push(b',');
        }
        out.extend_from_slice(&body[splice.at..]);
        (out, at)
    }
}

/// `forwarded` with `token` written at `at`, between the two quotes that
/// `with_empty_token` left empty.
pub fn put_token(forwarded: &[u8], at: usize, token: &str) -> Vec<u8> {
    let at = at.min(forwarded.len());
    let mut out = Vec::with_capacity(forwarded.len() + token.len());
    out.extend_from_slice(&forwarded[..at]);
    out.extend_from_slice(token.as_bytes());
    out.extend_from_slice(&forwarded[at..]);
    out
}

/// The body of a refusal on an MCP route: a JSON-RPC error with the
/// request's `id`, or `null` when it could not be read (D-199).
pub fn refusal_body(id: Option<&[u8]>, message: &str) -> String {
    let id = id.map_or(std::borrow::Cow::Borrowed("null"), String::from_utf8_lossy);
    let message = serde_json::Value::String(format!("KillHook: {message}"));
    format!(
        r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{REFUSAL_CODE},"message":{message}}}}}"#
    )
}

/// Watches a response, chunk by chunk, for a call's token (D-195). It holds
/// back only the bytes at the end of a chunk that could begin the token.
pub struct TokenCut {
    token: Vec<u8>,
    held: Vec<u8>,
    found: bool,
}

impl TokenCut {
    pub fn new(token: &str) -> TokenCut {
        TokenCut {
            token: token.as_bytes().to_vec(),
            held: Vec::new(),
            found: false,
        }
    }

    /// Takes the next chunk of the response, and returns the bytes that may
    /// go on to the agent now. Once the token is found it returns the bytes
    /// before it, and nothing from then on.
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<u8> {
        if self.found {
            return Vec::new();
        }
        self.held.extend_from_slice(chunk);
        if self.token.is_empty() {
            return std::mem::take(&mut self.held);
        }
        if let Some(at) = find(&self.held, &self.token) {
            self.found = true;
            let before = self.held[..at].to_vec();
            self.held.clear();
            return before;
        }
        // Keep the longest end of what is held that could begin the token.
        let longest = (self.token.len() - 1).min(self.held.len());
        let keep = (1..=longest)
            .rev()
            .find(|&k| self.held.ends_with(&self.token[..k]))
            .unwrap_or(0);
        let send = self.held.len() - keep;
        self.held.drain(..send).collect()
    }

    /// Whether the token has been found.
    pub fn found(&self) -> bool {
        self.found
    }

    /// At the end of the response: the bytes still held back, none of which
    /// is the token.
    pub fn finish(self) -> Vec<u8> {
        if self.found {
            Vec::new()
        } else {
            self.held
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// How deep a body may nest before the gate refuses to read it: serde_json's
/// own limit.
const MAX_DEPTH: usize = 128;

/// One JSON value of the body, with where it lies.
struct Value {
    node: Node,
    start: usize,
    end: usize,
}

enum Node {
    /// `open` is the byte offset of the opening brace.
    Object {
        open: usize,
        members: Vec<Member>,
    },
    Array,
    /// The string as decoded.
    Str(String),
    Number {
        integer: bool,
    },
    Literal,
}

struct Member {
    /// The name as decoded, escapes undone.
    key: String,
    value: Value,
}

impl Value {
    /// Whether an object at any depth of this value has a member `key`.
    fn names(&self, key: &str) -> bool {
        match &self.node {
            Node::Object { members, .. } => {
                members.iter().any(|m| m.key == key || m.value.names(key))
            }
            _ => false,
        }
    }
}

/// A strict reader of one JSON text (RFC 8259) that keeps byte offsets and
/// refuses a member name given twice in one object.
struct Scanner<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    depth: usize,
}

type Scan<T> = Result<T, String>;

impl<'a> Scanner<'a> {
    fn new(text: &'a str) -> Scanner<'a> {
        Scanner {
            text,
            bytes: text.as_bytes(),
            at: 0,
            depth: 0,
        }
    }

    fn document(mut self) -> Scan<Value> {
        self.space();
        let value = self.value()?;
        self.space();
        if self.at != self.bytes.len() {
            return Err(format!("more follows the JSON value, at byte {}", self.at));
        }
        Ok(value)
    }

    fn space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn expect(&mut self, byte: u8) -> Scan<()> {
        if self.bytes.get(self.at) == Some(&byte) {
            self.at += 1;
            Ok(())
        } else {
            Err(format!("expected `{}` at byte {}", byte as char, self.at))
        }
    }

    fn value(&mut self) -> Scan<Value> {
        let start = self.at;
        let node = match self.bytes.get(self.at) {
            Some(b'{') => self.object()?,
            Some(b'[') => self.array()?,
            Some(b'"') => Node::Str(self.string()?),
            Some(b'-' | b'0'..=b'9') => self.number()?,
            Some(_) => self.literal()?,
            None => return Err("the body ends before a value".to_string()),
        };
        Ok(Value {
            node,
            start,
            end: self.at,
        })
    }

    fn deeper(&mut self) -> Scan<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(format!("nested more than {MAX_DEPTH} deep"));
        }
        Ok(())
    }

    fn object(&mut self) -> Scan<Node> {
        let open = self.at;
        self.deeper()?;
        self.at += 1;
        let mut members: Vec<Member> = Vec::new();
        self.space();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            self.depth -= 1;
            return Ok(Node::Object { open, members });
        }
        loop {
            self.space();
            if self.bytes.get(self.at) != Some(&b'"') {
                return Err(format!("expected a member name at byte {}", self.at));
            }
            let key = self.string()?;
            self.space();
            self.expect(b':')?;
            self.space();
            let value = self.value()?;
            if members.iter().any(|m| m.key == key) {
                return Err(
                    "a member name is given twice in one object, so two readers could disagree on it"
                        .to_string(),
                );
            }
            members.push(Member { key, value });
            self.space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b'}') => {
                    self.at += 1;
                    break;
                }
                _ => return Err(format!("expected `,` or `}}` at byte {}", self.at)),
            }
        }
        self.depth -= 1;
        Ok(Node::Object { open, members })
    }

    fn array(&mut self) -> Scan<Node> {
        self.deeper()?;
        self.at += 1;
        self.space();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            self.depth -= 1;
            return Ok(Node::Array);
        }
        loop {
            self.space();
            self.value()?;
            self.space();
            match self.bytes.get(self.at) {
                Some(b',') => self.at += 1,
                Some(b']') => {
                    self.at += 1;
                    break;
                }
                _ => return Err(format!("expected `,` or `]` at byte {}", self.at)),
            }
        }
        self.depth -= 1;
        Ok(Node::Array)
    }

    fn string(&mut self) -> Scan<String> {
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(&byte) = self.bytes.get(self.at) else {
                return Err("a string is not closed".to_string());
            };
            match byte {
                b'"' => {
                    self.at += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.at += 1;
                    let escaped =
                        match self.bytes.get(self.at) {
                            Some(b'"') => '"',
                            Some(b'\\') => '\\',
                            Some(b'/') => '/',
                            Some(b'b') => '\u{8}',
                            Some(b'f') => '\u{c}',
                            Some(b'n') => '\n',
                            Some(b'r') => '\r',
                            Some(b't') => '\t',
                            Some(b'u') => {
                                self.at += 1;
                                let high = self.hex4()?;
                                let code = if (0xD800..0xDC00).contains(&high) {
                                    if self.bytes.get(self.at..self.at + 2) != Some(b"\\u") {
                                        return Err("a lone surrogate in a string".to_string());
                                    }
                                    self.at += 2;
                                    let low = self.hex4()?;
                                    if !(0xDC00..0xE000).contains(&low) {
                                        return Err("a lone surrogate in a string".to_string());
                                    }
                                    0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                                } else if (0xDC00..0xE000).contains(&high) {
                                    return Err("a lone surrogate in a string".to_string());
                                } else {
                                    high
                                };
                                out.push(char::from_u32(code).ok_or_else(|| {
                                    "an escape that is not a character".to_string()
                                })?);
                                continue;
                            }
                            _ => return Err(format!("a bad escape at byte {}", self.at)),
                        };
                    out.push(escaped);
                    self.at += 1;
                }
                0x00..=0x1f => {
                    return Err(format!(
                        "a control character in a string at byte {}",
                        self.at
                    ))
                }
                _ => {
                    // The text is UTF-8, and this is the start of a character.
                    let Some(c) = self
                        .text
                        .get(self.at..)
                        .and_then(|rest| rest.chars().next())
                    else {
                        return Err(format!("a broken character at byte {}", self.at));
                    };
                    out.push(c);
                    self.at += c.len_utf8();
                }
            }
        }
    }

    fn hex4(&mut self) -> Scan<u32> {
        let digits = self
            .text
            .get(self.at..self.at + 4)
            .filter(|digits| digits.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(|| format!("a bad \\u escape at byte {}", self.at))?;
        self.at += 4;
        u32::from_str_radix(digits, 16).map_err(|e| e.to_string())
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.bytes.get(self.at), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Scan<Node> {
        let bad = |at: usize| format!("a bad number at byte {at}");
        let start = self.at;
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        match self.bytes.get(self.at) {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(bad(start)),
        }
        let mut integer = true;
        if self.bytes.get(self.at) == Some(&b'.') {
            self.at += 1;
            integer = false;
            if self.digits() == 0 {
                return Err(bad(start));
            }
        }
        if matches!(self.bytes.get(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            integer = false;
            if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return Err(bad(start));
            }
        }
        Ok(Node::Number { integer })
    }

    fn literal(&mut self) -> Scan<Node> {
        for word in ["true", "false", "null"] {
            if self.bytes[self.at..].starts_with(word.as_bytes()) {
                self.at += word.len();
                return Ok(Node::Literal);
            }
        }
        Err(format!("not a JSON value at byte {}", self.at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn headers(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    fn versioned() -> Vec<(String, String)> {
        headers(&[("mcp-protocol-version", PROTOCOL_VERSION)])
    }

    fn request(method: &str, params: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","id":7,"method":"{method}","params":{params}}}"#)
    }

    fn call_body() -> String {
        request(
            "tools/call",
            r#"{"name":"append","arguments":{"line":"x"},"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","progressToken":"p-1"}}"#,
        )
    }

    fn classed(body: &str) -> Result<Message, Refused> {
        classify("POST", &versioned(), body.as_bytes())
    }

    fn refused(body: &[u8]) -> Refused {
        match classify("POST", &versioned(), body) {
            Ok(message) => panic!(
                "accepted as {:?}: {}",
                message.kind,
                String::from_utf8_lossy(body)
            ),
            Err(refused) => refused,
        }
    }

    /// D-192: `tools/call` is a call; each request on the allow-list passes.
    #[test]
    fn a_tools_call_is_a_call_and_each_listed_request_passes() {
        let message = classed(&call_body()).unwrap();
        assert_eq!(message.kind, Kind::Call);
        assert_eq!(message.method, "tools/call");
        assert_eq!(message.id, b"7");
        for method in [
            "server/discover",
            "tools/list",
            "prompts/list",
            "prompts/get",
            "resources/list",
            "resources/templates/list",
            "resources/read",
            "completion/complete",
            "subscriptions/listen",
        ] {
            let message = classed(&request(method, "{}")).unwrap();
            assert_eq!(message.kind, Kind::Pass, "{method}");
        }
        // A request with no params passes too, when it is not a call.
        let bare = r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#;
        assert_eq!(classed(bare).unwrap().kind, Kind::Pass);
        assert_eq!(classed(bare).unwrap().id, br#""a""#);
    }

    /// D-192: everything else is refused, by an allow-list.
    #[test]
    fn everything_else_is_refused() {
        for method in [
            "tasks/get",
            "tasks/update",
            "tasks/cancel",
            "tasks/list",
            "tools/destroy",
            "initialize",
            "notifications/cancelled",
            "",
        ] {
            let refusal = refused(request(method, "{}").as_bytes());
            assert!(refusal.message.contains(method), "{method}: {refusal:?}");
            // The id is known, so the error can carry it (D-199).
            assert_eq!(refusal.id.as_deref(), Some(&b"7"[..]), "{method}");
        }
        for body in [
            // A notification: no id.
            r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"append"}}"#,
            // Responses.
            r#"{"jsonrpc":"2.0","id":1,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":1,"message":"m"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","result":{}}"#,
            // A batch.
            r#"[{"jsonrpc":"2.0","id":1,"method":"tools/list"}]"#,
            // Not JSON, or not one JSON object.
            "",
            "{",
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"} {}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list",}"#,
            r#"{'jsonrpc':'2.0'}"#,
            r#""tools/call""#,
            "null",
            "7",
            // Not JSON-RPC 2.0, or an id MCP does not allow.
            r#"{"jsonrpc":"1.0","id":1,"method":"tools/list"}"#,
            r#"{"id":1,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":null,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":{"a":1},"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":[1],"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":true,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":1.5,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":7}"#,
            // params that are not an object, and a _meta that is not one.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":[]}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","_meta":[]}}"#,
            // A lone surrogate is not a character.
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"x":"\ud800"}}"#,
            // A raw control character inside a string.
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{\"x\":\"a\u{1}b\"}}",
        ] {
            refused(body.as_bytes());
        }
        // Not UTF-8.
        refused(
            b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{\"x\":\"\xff\"}}",
        );
        // Too deep to read safely.
        let deep = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{{"x":{}1{}}}}}"#,
            "[".repeat(200),
            "]".repeat(200)
        );
        refused(deep.as_bytes());
        // Any HTTP method other than POST.
        for method in ["GET", "PUT", "DELETE", "HEAD"] {
            assert!(classify(method, &versioned(), call_body().as_bytes()).is_err());
        }
    }

    /// D-192: a member name twice, at any level, is refused, also when one
    /// of the two is written with an escape.
    #[test]
    fn a_member_name_twice_at_any_level_is_refused() {
        for body in [
            r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","method":"tools/call","params":{"name":"a"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","name":"b"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","name":"b"}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","_meta":{"k":1,"k":2}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"a","arguments":{"deep":[{"x":1,"x":1}]}}}"#,
        ] {
            let refusal = refused(body.as_bytes());
            assert!(refusal.message.contains("twice"), "{body}: {refusal:?}");
        }
    }

    /// D-192, Q9: only revision 2026-07-28, in the header or in `_meta`,
    /// and an `Mcp-Method` header must agree with the body.
    #[test]
    fn another_protocol_revision_or_a_mismatched_method_header_is_refused() {
        let old = headers(&[("mcp-protocol-version", "2025-11-25")]);
        assert!(classify("POST", &old, call_body().as_bytes()).is_err());
        let in_meta = request(
            "tools/call",
            r#"{"name":"a","_meta":{"io.modelcontextprotocol/protocolVersion":"2025-11-25"}}"#,
        );
        let refusal = refused(in_meta.as_bytes());
        assert!(refusal.message.contains("2025-11-25"), "{refusal:?}");
        let not_text = request(
            "tools/call",
            r#"{"name":"a","_meta":{"io.modelcontextprotocol/protocolVersion":20260728}}"#,
        );
        refused(not_text.as_bytes());
        // No revision named anywhere: not known to be 2026-07-28.
        assert!(classify("POST", &[], request("tools/list", "{}").as_bytes()).is_err());
        // Named in _meta only, or in the header only: accepted.
        assert!(classify("POST", &[], call_body().as_bytes()).is_ok());
        assert!(classify("POST", &versioned(), request("tools/list", "{}").as_bytes()).is_ok());
        // The header and the body must agree on the method.
        let mut mismatched = versioned();
        mismatched.push(("mcp-method".into(), "tools/list".into()));
        assert!(classify("POST", &mismatched, call_body().as_bytes()).is_err());
        let mut matched = versioned();
        matched.push(("mcp-method".into(), "tools/call".into()));
        assert!(classify("POST", &matched, call_body().as_bytes()).is_ok());
    }

    /// D-192, Q8: a `tools/call` declaring the tasks extension is refused.
    #[test]
    fn a_call_declaring_the_tasks_extension_is_refused() {
        let body = request(
            "tools/call",
            r#"{"name":"a","_meta":{"io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.modelcontextprotocol/tasks":{}}}}}"#,
        );
        let refusal = refused(body.as_bytes());
        assert!(refusal.message.contains("tasks"), "{refusal:?}");
        // Other capabilities are fine.
        let body = request(
            "tools/call",
            r#"{"name":"a","_meta":{"io.modelcontextprotocol/clientCapabilities":{"extensions":{"io.example/other":{}}}}}"#,
        );
        assert_eq!(classed(&body).unwrap().kind, Kind::Call);
    }

    fn forwarded(body: &str, token: &str) -> String {
        let message = classed(body).unwrap();
        let (empty, at) = message.with_empty_token(body.as_bytes());
        String::from_utf8(put_token(&empty, at, token)).unwrap()
    }

    /// D-193: the token is spliced into the agent's bytes as the first
    /// member of `params._meta`; every other byte is the agent's.
    #[test]
    fn the_token_is_spliced_in_as_the_first_member_of_meta() {
        let token = "eyJhbGciOiJFZERTQSJ9.eyJ0eXBlIjoiY2FsbCJ9.c2ln";
        let body = call_body();
        let expected = body.replacen(
            r#""_meta":{"#,
            &format!(r#""_meta":{{"{TOKEN_KEY}":"{token}","#),
            1,
        );
        assert_eq!(forwarded(&body, token), expected);
        // The empty form, which is digested (D-194).
        let message = classed(&body).unwrap();
        let (empty, at) = message.with_empty_token(body.as_bytes());
        let empty = String::from_utf8(empty).unwrap();
        assert_eq!(
            empty,
            body.replacen(
                r#""_meta":{"#,
                &format!(r#""_meta":{{"{TOKEN_KEY}":"","#),
                1
            )
        );
        assert_eq!(&empty[at - 1..=at], "\"\"");
        // An empty _meta, and whitespace the agent put there.
        let body = request("tools/call", r#"{ "name" : "a" , "_meta" : { } }"#);
        assert_eq!(
            forwarded(&body, "T"),
            request(
                "tools/call",
                &format!(r#"{{ "name" : "a" , "_meta" : {{"{TOKEN_KEY}":"T" }} }}"#)
            )
        );
        let body = request("tools/call", "{\"name\":\"a\",\"_meta\":\n{ \"k\" : 1 }}");
        assert_eq!(
            forwarded(&body, "T"),
            request(
                "tools/call",
                &format!("{{\"name\":\"a\",\"_meta\":\n{{\"{TOKEN_KEY}\":\"T\", \"k\" : 1 }}}}")
            )
        );
    }

    /// D-193: with no `_meta`, one is made as the first member of `params`.
    #[test]
    fn with_no_meta_one_is_made() {
        let body = request("tools/call", r#"{"name":"a"}"#);
        let mut with_header = versioned();
        with_header.push(("mcp-method".into(), "tools/call".into()));
        let message = classify("POST", &with_header, body.as_bytes()).unwrap();
        let (empty, at) = message.with_empty_token(body.as_bytes());
        assert_eq!(
            String::from_utf8(put_token(&empty, at, "T")).unwrap(),
            request(
                "tools/call",
                &format!(r#"{{"_meta":{{"{TOKEN_KEY}":"T"}},"name":"a"}}"#)
            )
        );
        let body = request("tools/call", "{}");
        assert_eq!(
            forwarded(&body, "T"),
            request(
                "tools/call",
                &format!(r#"{{"_meta":{{"{TOKEN_KEY}":"T"}}}}"#)
            )
        );
    }

    /// D-193: a call needs `params`, and the agent cannot supply the key.
    #[test]
    fn a_call_without_params_or_carrying_the_key_is_refused() {
        refused(br#"{"jsonrpc":"2.0","id":1,"method":"tools/call"}"#);
        for meta in [
            format!(r#"{{"{TOKEN_KEY}":"forged"}}"#),
            format!(r#"{{"a":1,"{TOKEN_KEY}":""}}"#),
            r#"{"dev.killhook\/call-token":"forged"}"#.to_string(),
            r#"{"dev.killhook/call-token":"forged"}"#.to_string(),
        ] {
            let body = request("tools/call", &format!(r#"{{"name":"a","_meta":{meta}}}"#));
            let refusal = refused(body.as_bytes());
            assert!(refusal.message.contains(TOKEN_KEY), "{meta}: {refusal:?}");
        }
        // On any request, not only a call.
        let body = request(
            "tools/list",
            &format!(r#"{{"_meta":{{"{TOKEN_KEY}":"x"}}}}"#),
        );
        refused(body.as_bytes());
    }

    /// D-193: numbers keep the form the agent sent, beyond 64 bits too.
    #[test]
    fn numbers_and_escapes_keep_their_form() {
        let body = request(
            "tools/call",
            r#"{"name":"a","arguments":{"n":123456789012345678901234567890,"f":1.0e+2,"s":"é\n"},"_meta":{}}"#,
        );
        let sent = forwarded(&body, "T");
        assert!(sent.contains(r#""n":123456789012345678901234567890,"f":1.0e+2,"s":"é\n""#));
        let big_id = r#"{"jsonrpc":"2.0","id":123456789012345678901234567890,"method":"tools/call","params":{"name":"a"}}"#;
        assert_eq!(
            classed(big_id).unwrap().id,
            b"123456789012345678901234567890"
        );
    }

    /// D-199: a refusal on an MCP route is a JSON-RPC error with the
    /// request's id, code -31001, and a message that begins `KillHook:`.
    #[test]
    fn a_refusal_is_a_json_rpc_error_with_the_requests_id() {
        let body: Value = serde_json::from_str(&refusal_body(Some(b"7"), "held")).unwrap();
        assert_eq!(body["jsonrpc"], "2.0");
        assert_eq!(body["id"], 7);
        assert_eq!(body["error"]["code"], REFUSAL_CODE);
        assert_eq!(body["error"]["message"], "KillHook: held");
        let text = refusal_body(Some(br#""r-1""#), "a \"quoted\" reason");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["id"], "r-1");
        assert_eq!(body["error"]["message"], "KillHook: a \"quoted\" reason");
        let body: Value = serde_json::from_str(&refusal_body(None, "bad")).unwrap();
        assert!(body["id"].is_null());
        // A large id keeps its form.
        let text = refusal_body(Some(b"123456789012345678901234567890"), "x");
        assert!(
            text.contains(r#""id":123456789012345678901234567890"#),
            "{text}"
        );
    }

    const TOKEN: &str = "eyJhbGciOiJFZERTQSJ9.eyJpZCI6ImMtMSJ9.U2lnbmF0dXJl";

    fn cut(chunks: &[&[u8]]) -> (Vec<u8>, bool) {
        let mut cut = TokenCut::new(TOKEN);
        let mut out = Vec::new();
        for chunk in chunks {
            out.extend(cut.feed(chunk));
        }
        let found = cut.found();
        if !found {
            out.extend(cut.finish());
        }
        (out, found)
    }

    /// D-195: a response holding the token, whole or split anywhere across
    /// two chunks, in JSON or in SSE, is cut before the token.
    #[test]
    fn a_response_holding_the_token_is_cut_before_it() {
        let json = format!(
            r#"{{"jsonrpc":"2.0","id":7,"result":{{"content":[],"_meta":{{"{TOKEN_KEY}":"{TOKEN}"}}}}}}"#
        );
        let sse = format!(
            "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\n\ndata: {json}\n\n"
        );
        for whole in [json.as_bytes(), sse.as_bytes()] {
            let before = &whole[..find(whole, TOKEN.as_bytes()).unwrap()];
            let (out, found) = cut(&[whole]);
            assert!(found);
            assert_eq!(out, before);
            let start = find(whole, TOKEN.as_bytes()).unwrap();
            for at in start.saturating_sub(3)..=start + TOKEN.len() + 3 {
                let (a, b) = whole.split_at(at);
                let (out, found) = cut(&[a, b]);
                assert!(found, "split at {at}");
                assert_eq!(out, before, "split at {at}");
            }
        }
    }

    /// D-195: a response without the token passes whole, also when a chunk
    /// ends with what could begin the token.
    #[test]
    fn a_response_without_the_token_passes_whole() {
        let body = format!(
            "data: {{\"x\":\"{}\"}}\n\ndata: end {}\n\n",
            &TOKEN[..20],
            &TOKEN[..TOKEN.len() - 1]
        );
        for size in [1, 2, 7, 20, body.len()] {
            let chunks: Vec<&[u8]> = body.as_bytes().chunks(size).collect();
            let (out, found) = cut(&chunks);
            assert!(!found, "chunk size {size}");
            assert_eq!(out, body.as_bytes(), "chunk size {size}");
        }
        // Nothing is held back that could not begin the token.
        let mut watch = TokenCut::new(TOKEN);
        assert_eq!(watch.feed(b"data: {}\n\n"), b"data: {}\n\n");
        assert_eq!(watch.feed(b"abc eyJ"), b"abc ");
        assert_eq!(watch.feed(b"x"), b"eyJx");
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }
}
