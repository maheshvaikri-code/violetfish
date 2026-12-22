//! The shared MCP call-token vectors (`tests/vectors/mcp-call-token/`), the
//! server's side (`docs/MCP-CALL-TOKEN.md`, part 4, "The reference server,
//! alone", the shared-vector row; D-193, D-194): each vector's token
//! verifies under the commit-check vectors' test key, and its digest is
//! D-73's over its forwarded body with the token's value emptied, as this
//! server empties it and as `kh-receiver`'s `action_digest` computes it.
//!
//! The gate's side is in `crates/violetfish/tests/mcp_together.rs`: the
//! gate's own splice makes the same forwarded bytes from the same agent
//! body, and a call the gate releases carries the same digest.
//!
//! The files are made by the code below from the vectors' fixed test key
//! and fixed times, so they are the same each time. The bodies, as the
//! agent sends them and as the gate digests them, are written out by hand,
//! apart from either side's code. Regenerate with
//! `cargo test -p kh-mcp-receiver --test vectors -- --ignored write_mcp_call_token_vectors`.

mod common;

use std::path::{Path, PathBuf};

use common::{TestKey, EMPTY_MEMBER, ENDPOINT, TOKEN_KEY};
use kh_mcp_receiver::mcp::emptied_body;
use kh_receiver::wire::{self, Class, WardenKey};
use serde_json::{json, Value};

fn mcp_vectors_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/vectors/mcp-call-token")
}

fn mcp_vector(file: &str) -> Value {
    let path = mcp_vectors_dir().join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
    serde_json::from_str(&text).unwrap()
}

/// Each vector: its file, its class, its call identifier, the body as the
/// agent sends it, and the body as the gate forwards it with the token's
/// value emptied, which is what is digested (D-194).
const CASES: [(&str, &str, &str, &str, &str); 2] = [
    (
        // `params._meta` present, with spaces the gate must keep: the token
        // goes in as its first member, followed by a comma (D-193).
        "call-final.json",
        "final",
        "c-vector-mcp-final",
        r#"{"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28"}, "name": "append", "arguments": {"line": "a line from the MCP vector"}}}"#,
        r#"{"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"_meta": {"dev.killhook/call-token":"","io.modelcontextprotocol/protocolVersion": "2026-07-28"}, "name": "append", "arguments": {"line": "a line from the MCP vector"}}}"#,
    ),
    (
        // No `params._meta`: the gate makes one as the first member of
        // `params` (D-193). The revision is then named by the header only.
        "call-pending-no-meta.json",
        "pending",
        "c-vector-mcp-pending",
        r#"{"jsonrpc":"2.0","id":"v-2","method":"tools/call","params":{"name":"append_pending","arguments":{"line":"a pending line from the MCP vector"}}}"#,
        r#"{"jsonrpc":"2.0","id":"v-2","method":"tools/call","params":{"_meta":{"dev.killhook/call-token":""},"name":"append_pending","arguments":{"line":"a pending line from the MCP vector"}}}"#,
    ),
];

/// Every vector file, by name, with its contents.
fn mcp_call_token_vectors() -> Vec<(&'static str, String)> {
    let key = TestKey::vector();
    let pretty = |value: &Value| format!("{}\n", serde_json::to_string_pretty(value).unwrap());
    let mut files = Vec::new();
    for (file, class, id, agent, digested) in CASES {
        let action = json!({ "method": "POST", "target": ENDPOINT });
        let payload = json!({
            "type": "call", "v": "0.1", "id": id, "name": "anl://tester/agent/r-1",
            // D-73 over the body with the token's value emptied (D-194).
            "digest": wire::action_digest("POST", ENDPOINT, digested.as_bytes()),
            "class": class,
            "expires_at": "2026-12-21T12:00:30.000Z",
        });
        let jws = key.sign(&payload);
        assert_eq!(digested.matches(EMPTY_MEMBER).count(), 1, "{file}");
        let forwarded = digested.replacen(EMPTY_MEMBER, &format!(r#""{TOKEN_KEY}":"{jws}""#), 1);
        files.push((
            file,
            pretty(&json!({
                "action": action,
                "agent_body": agent,
                "digested_body": digested,
                "forwarded_body": forwarded,
                "payload": payload,
                "jws": jws,
            })),
        ));
    }
    files
}

#[test]
#[ignore = "writes the vector files; run by hand to regenerate them"]
fn write_mcp_call_token_vectors() {
    std::fs::create_dir_all(mcp_vectors_dir()).unwrap();
    for (file, text) in mcp_call_token_vectors() {
        std::fs::write(mcp_vectors_dir().join(file), text).unwrap();
    }
}

#[test]
fn the_mcp_vectors_are_the_ones_the_code_makes() {
    for (file, text) in mcp_call_token_vectors() {
        let on_disk = std::fs::read_to_string(mcp_vectors_dir().join(file))
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(on_disk, text, "{file} differs from what the code makes");
    }
}

/// The server's side of the shared vectors (D-193, D-194): the token
/// verifies under the test key; the one token member this server finds in
/// the forwarded body holds that token; emptying it gives the digested body
/// byte for byte; and `kh-receiver`'s `action_digest` over it is the
/// token's digest. The agent's body, the forwarded one with the token
/// emptied and taken out again, differs only by the member the gate added.
#[test]
fn the_mcp_vectors_tokens_verify_and_their_digests_are_the_emptied_bodys() {
    let key = WardenKey::from_record(&std::fs::read_to_string(common::vector_key_file()).unwrap())
        .unwrap();
    for (file, class, id, agent, digested) in CASES {
        let vector = mcp_vector(file);
        let jws = vector["jws"].as_str().unwrap();
        let token = wire::verify_call_token(jws, &key).unwrap_or_else(|e| panic!("{file}: {e}"));
        assert_eq!(token.id, id, "{file}");
        let expected_class = if class == "final" {
            Class::Final
        } else {
            Class::Pending
        };
        assert_eq!(token.class, expected_class, "{file}");
        assert_eq!(vector["agent_body"], agent, "{file}");
        assert_eq!(vector["digested_body"], digested, "{file}");

        let forwarded = vector["forwarded_body"].as_str().unwrap();
        let (emptied, value) = emptied_body(forwarded.as_bytes()).unwrap();
        assert_eq!(value, jws, "{file}: the token member's value");
        assert_eq!(
            String::from_utf8(emptied.clone()).unwrap(),
            digested,
            "{file}"
        );
        assert_eq!(
            wire::action_digest(
                vector["action"]["method"].as_str().unwrap(),
                vector["action"]["target"].as_str().unwrap(),
                &emptied
            ),
            token.digest,
            "{file}"
        );
        assert_eq!(vector["payload"]["digest"], token.digest.as_str(), "{file}");
        // Every byte of the agent's body is kept: taking the member the gate
        // added back out gives the agent's body again.
        let added = if file.contains("no-meta") {
            format!(r#""_meta":{{{EMPTY_MEMBER}}},"#)
        } else {
            format!("{EMPTY_MEMBER},")
        };
        assert_eq!(digested.replacen(&added, "", 1), agent, "{file}");
    }
}

/// A vector's forwarded body with one byte of its arguments changed no
/// longer matches its token's digest, so the server would abort it with
/// reason 22 (D-194).
#[test]
fn a_changed_byte_in_a_vectors_forwarded_body_changes_its_digest() {
    let vector = mcp_vector("call-final.json");
    let forwarded = vector["forwarded_body"].as_str().unwrap();
    let changed = forwarded.replacen("a line from", "a line form", 1);
    assert_ne!(changed, forwarded);
    let (emptied, _) = emptied_body(changed.as_bytes()).unwrap();
    assert_ne!(
        wire::action_digest("POST", ENDPOINT, &emptied),
        vector["payload"]["digest"].as_str().unwrap()
    );
}
