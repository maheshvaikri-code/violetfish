# MCP call-token test vectors

The bytes the two sides of the call token in MCP `_meta` are tested against: the gate in `killhookd` (`crates/killhookd/src/mcp.rs`) and the reference receiving MCP server `kh-mcp-receiver`, which uses no KillHook crate. Their only contract is the wire format and the decisions D-193 and D-194 in `docs/DECISIONS.md`. See `docs/MCP-CALL-TOKEN.md`.

Added with item X3 on 21 December 2026. Never changed: a new case is a new file. The `commit-check` vectors are not touched; these use their test key.

| File | What it holds |
| --- | --- |
| `call-final.json` | A `final` `tools/call` whose `params._meta` has a member and whose JSON has spaces: the token goes in as the first member of `_meta`, followed by a comma |
| `call-pending-no-meta.json` | A `pending` `tools/call` with no `params._meta`: the gate makes one as the first member of `params` |

Each file holds:

- `agent_body`: the body as the agent sends it, with no token;
- `digested_body`: the body as the gate forwards it, with the token's value emptied, `"dev.killhook/call-token":""`. This is what is digested (D-194);
- `forwarded_body`: the body as the gate forwards it, with the token between those two quotes;
- `action`: the method and the request target the receiving server sees, `POST` and `/mcp`;
- `payload`: the call token's payload, whose `digest` is D-73's over `action` and `digested_body`;
- `jws`: the token, a compact JWS signed with `../commit-check/warden-test-key.json`.

How they are made: `agent_body` and `digested_body` are written out by hand in `crates/kh-mcp-receiver/tests/vectors.rs`, apart from either side's code. The digest is computed with `kh-receiver`'s `action_digest`, and the token signed with the commit-check test key. Times are fixed (21 December 2026), so `expires_at` is in the past. `cargo test -p kh-mcp-receiver --test vectors -- --ignored write_mcp_call_token_vectors` writes the files again, and a test fails if they differ from what the code makes.

Who checks what:

- the server's side, in `crates/kh-mcp-receiver/tests/vectors.rs`: the token verifies; the one token member the server finds in `forwarded_body` holds it; emptying it gives `digested_body`; `action_digest` over that is the token's digest;
- the gate's side, in `crates/violetfish/tests/mcp_together.rs`: the gate's own splice turns `agent_body` into `digested_body` and, with the token, into `forwarded_body`; and a contained agent's call with `call-final.json`'s `agent_body`, released by the real gate, carries the vector's digest in its release record.
