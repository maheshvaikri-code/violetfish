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

/// Classes one request on an MCP route (D-192).
pub fn classify(
    http_method: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<Message, Refused> {
    let _ = (http_method, headers, body);
    todo!("D-192")
}

impl Message {
    /// The body as it is forwarded, with the token's value empty, and the
    /// offset at which the token's value goes (D-193, D-194).
    pub fn with_empty_token(&self, body: &[u8]) -> (Vec<u8>, usize) {
        let _ = body;
        todo!("D-193")
    }
}

/// `forwarded` with `token` written at `at`, between the two quotes that
/// `with_empty_token` left empty.
pub fn put_token(forwarded: &[u8], at: usize, token: &str) -> Vec<u8> {
    let _ = (forwarded, at, token);
    todo!("D-193")
}

/// The body of a refusal on an MCP route: a JSON-RPC error with the
/// request's `id`, or `null` when it could not be read (D-199).
pub fn refusal_body(id: Option<&[u8]>, message: &str) -> String {
    let _ = (id, message);
    todo!("D-199")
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
        let _ = (chunk, &self.token, &self.held);
        todo!("D-195")
    }

    /// Whether the token has been found.
    pub fn found(&self) -> bool {
        self.found
    }

    /// At the end of the response: the bytes still held back, none of which
    /// is the token.
    pub fn finish(self) -> Vec<u8> {
        todo!("D-195")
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
        refused(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{\"x\":\"\xff\"}}");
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
            body.replacen(r#""_meta":{"#, &format!(r#""_meta":{{"{TOKEN_KEY}":"","#), 1)
        );
        assert_eq!(&empty[at - 1..=at], "\"\"");
        // An empty _meta, and whitespace the agent put there.
        let body = request("tools/call", r#"{ "name" : "a" , "_meta" : { } }"#);
        assert_eq!(
            forwarded(&body, "T"),
            request(
                "tools/call",
                &format!(r#"{{ "name" : "a" , "_meta" : {{"{TOKEN_KEY}":"T"}} }}"#)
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
            request("tools/call", &format!(r#"{{"_meta":{{"{TOKEN_KEY}":"T"}}}}"#))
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
            let body = request(
                "tools/call",
                &format!(r#"{{"name":"a","_meta":{meta}}}"#),
            );
            let refusal = refused(body.as_bytes());
            assert!(refusal.message.contains(TOKEN_KEY), "{meta}: {refusal:?}");
        }
        // On any request, not only a call.
        let body = request("tools/list", &format!(r#"{{"_meta":{{"{TOKEN_KEY}":"x"}}}}"#));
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
        assert_eq!(classed(big_id).unwrap().id, b"123456789012345678901234567890");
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
        assert!(text.contains(r#""id":123456789012345678901234567890"#), "{text}");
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
        let body = format!("data: {{\"x\":\"{}\"}}\n\ndata: end {}\n\n", &TOKEN[..20], &TOKEN[..TOKEN.len() - 1]);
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
