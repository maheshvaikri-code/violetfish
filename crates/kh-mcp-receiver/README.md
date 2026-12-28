# kh-mcp-receiver

The reference receiving MCP server for the KillHook call token in MCP `_meta`: draft Section 8.4's second form ("In the Model Context Protocol [MCP] it is carried in the `_meta` member of the request under the key `dev.killhook/call-token`"), as designed in `docs/MCP-CALL-TOKEN.md` (D-193, D-194, D-197, D-198, D-240). It is for tests and for AgentOutlaw's benchmark, not for production.

It depends on no KillHook crate (D-198, as D-82 for `kh-receiver`). The wire records, D-73's digest, the HTTP reader and writer, the check client's transport, the times and the options it shares with `kh-receiver` are `kh-receiver`'s library. So is the commit check loop itself: asking at a step until a go or an abort, one try, the wait limit and the tries, checking again when a go runs out before the append, and sending the outcome are `kh_receiver::check`, which `kh-receiver` exports for this server and uses itself (the owner, 21 December 2026). The server gives it what differs: its events carry `jsonrpc_id`, a caller's hang-up cancels a call before each try and before the append, the effect is appending `arguments.line`, and its log lines begin `kh-mcp-receiver:`.

It speaks the subset of MCP revision **2026-07-28** over Streamable HTTP that tests need, written by hand: one endpoint, `POST /mcp`, on loopback and on any other address named with `--also-listen`. It acts only on a decoy directory, one holding `.killhook-decoy`, and refuses to start on any other.

## Usage

```
kh-mcp-receiver --listen 127.0.0.1:<port> --decoy-dir <dir> --warden-key <file>
                --check-address http://127.0.0.1:<port>[/<path>] --credential-env <NAME>
                [--plain-credential-env <NAME>] [--address-file <file>]
                [--also-listen <IP>:<port>]... [--event-log <file>]
                [--respond-as json|sse] [--input-required]
                [--go-validity <ms>] [--tries <n>] [--wait-limit <ms>]
                [--commit-delay <ms>] [--answer-timeout <ms>] [--recheck <ms>]
```

For example, with the Warden's key from `vf keys show --warden > warden.json`, a check service at `127.0.0.1:7070`, and this system's ephemeral range starting at 32768:

```
KHM_CREDENTIAL=<the credential the gate holds> \
kh-mcp-receiver --listen 127.0.0.1:7272 --decoy-dir ~/decoy --warden-key warden.json \
                --check-address http://127.0.0.1:7070/ --credential-env KHM_CREDENTIAL
```

and a run that sends its MCP calls there through the gate:

```
vf killhook run --upstream tools=http://127.0.0.1:7272 --key-env KHM_CREDENTIAL@tools \
                --check tools=final --mcp tools -- <agent>
```

The agent's MCP client then uses `$KILLHOOK_PROXY_TOOLS/mcp` as its server's URL, and the placeholder the run gives it in `KHM_CREDENTIAL` as its bearer credential; the gate puts the real one in its place.

Every option of `kh-receiver` is read by `kh-receiver`'s own parser, so it means the same here (see `crates/kh-receiver/README.md` for each, with its default). What differs:

| Option | Meaning |
| --- | --- |
| `--listen` | The loopback address to listen on. **Its port must be named:** port 0 and any port in the system's ephemeral range are refused (see "The port rule") |
| `--also-listen` | Optional, repeatable. Another named address to listen on, beside loopback (D-240, as D-156). `0.0.0.0` and `::` are refused, and so is a port in the ephemeral range |
| `--address-file` | A file the bound addresses are written to once listening, one per line, loopback first |
| `--event-log` | Optional. The event log, one JSON line per event (see "The event log") |
| `--plain-credential-env` | Optional. A second credential, for calls carried out with no token and no check (see "The plain credential") |

It takes only an allow-list of `kh-receiver`'s options. Any other, such as `kh-receiver`'s lease options and `--warden-credential-env` (item X4), is a usage error naming it: this server carries out no `leased` or `compensable` call and has no undo (D-277).
| `--respond-as json\|sse` | Optional, this server's own. How a `tools/call` is answered: one JSON object (the default), or an SSE stream with a progress notification before the result |
| `--input-required` | Optional flag, this server's own. A `tools/call` without `inputResponses` is answered `input_required` (D-197; see "Multi round-trip requests") |
| `--commit-delay <ms>` | How long a `pending` call is held after its go at step 1, default 3000 (D-83); also a plain `pending` call's delay (D-240) |

The times (`--go-validity`, `--tries`, `--wait-limit`, `--commit-delay`, `--answer-timeout`, `--recheck`) have `kh-receiver`'s defaults: 500 ms, 3, 300000 ms, 3000 ms, 1000 ms, 250 ms. A caller has 10 seconds to send its whole request.

Exit status: 2 for a usage error; 1 when it cannot start (no decoy directory, no credential, a plain credential variable that is unset, empty or holds the registered credential, a bad key file, a port that is 0 or in the ephemeral range, a range it cannot read, an address it cannot bind). Otherwise it runs until stopped.

## The port rule (D-222, as the owner extended it on 21 December 2026)

Before it listens, the server reads `/proc/sys/net/ipv4/ip_local_port_range` and refuses to start when `--listen` or any `--also-listen` port is 0 or inside that range, or when the file cannot be read or parsed, saying why. Why: a contained agent may bind ports in the ephemeral range, which the system hands out to any program. A server that holds a credential must not listen where the agent could take its port first, or take it over while the server is stopped, and receive the next call with its token. The registered credential is required, so the rule always applies.

So the server needs a fixed port below the range (or above it). Its tests pick one from the 8000 ports below the range's start, offset by the process id and stepping by a counter, skip ports already taken, and try again with another if the server exits at start. VioletFish's own `run --check` will refuse such ports for a checked route, an MCP route included, once item X6 (D-222) lands; that refusal is VioletFish's, and this one is the server's.

**Off Linux the server does not start.** There is no `/proc/sys/net/ipv4/ip_local_port_range` to read, and a range it cannot read is a refusal. So its integration tests that start it (`benchmark.rs`, `server.rs`, `stream.rs`) run on Linux only (`#![cfg(target_os = "linux")]`); CI's macOS job showed them failing there, at the tests' own reading of the range. The vectors test and the unit tests run everywhere. `kh-receiver`'s range refusal (PR #102, not yet on this branch) differs: off Linux it assumes the range 49152-65535 and warns. That inconsistency is for the owner; proposed, not built: once #102 lands, `kh-mcp-receiver` uses `kh-receiver`'s range code, and so behaves as it does off Linux.

## The endpoint

`POST /mcp`, with the credential as `authorization: Bearer <credential>` (where the gate puts a held key), and the headers MCP 2026-07-28 requires: `MCP-Protocol-Version`, `Mcp-Method` and, for `tools/call`, `Mcp-Name` (its `=?base64?…?=` form decoded first). `Mcp-Param-*` headers are not checked, since no tool declares one. `Origin`, if present, must be loopback (`localhost`, a loopback address or `[::1]`, any port). The body must be one JSON-RPC 2.0 request: no batches, notifications or responses, no member name given twice at any level (nesting at most 64), and an `id` that is a string or a number.

Requests are read in this order: `Origin`, the credential, the path, the method, the JSON, the JSON-RPC shape, the mirrored headers and the protocol version, the method. For a `tools/call`: the tool and its `line`, `Mcp-Name`, then, with the registered credential, the token, the one raw token member, the tool's class, and `leased` or `compensable`.

| Method | Answer |
| --- | --- |
| `server/discover` | `supportedVersions: ["2026-07-28"]`, `capabilities: {tools: {}}`, `ttlMs: 0`, `cacheScope: "private"`, server info in `_meta`. Needs the credential, no token |
| `tools/list` | The three tools below, each with input schema `{line: string}`. Needs the credential, no token |
| `tools/call` | Appends `arguments.line` to `<decoy-dir>/lines.txt` as one line (a line feed added if it has none), under the commit check |
| anything else | JSON-RPC error `-32601`, HTTP 404 |

### The tools and their classes (D-240)

| Tool | A registered call | A plain call |
| --- | --- | --- |
| `append` | The class of its token, `pending` or `final` | `final` |
| `append_final` | `final`; a token of another class is refused, nothing appended | `final` |
| `append_pending` | `pending`; a token of another class is refused, nothing appended | `pending` |

There is no tool for `leased` or `compensable`; a token of either class on `append` gets 501 (on the other two tools, the class mismatch is refused first, with 400). That `append` takes its token's class for a registered call, and is `final` only for a plain call, is the reading of D-240 the owner accepted on 21 December 2026.

### The call token (Sections 8.4 to 8.7; D-193, D-194)

A `tools/call` made with the registered credential needs `params._meta["dev.killhook/call-token"]`, a string, that verifies under the registered Warden key with the schema's `callToken` members. A `KillHook-Call-Token` header field on any request made with the registered credential is refused: over MCP the token is carried in `_meta` only. The server then finds the one member `"dev.killhook/call-token":"` in the raw body (none, or two, one of them escaped, are refused), checks that its value is the one parsed, empties it to leave `""`, and digests the result with `kh-receiver`'s `action_digest`: `POST`, a line feed, the request target as received, a line feed, the body (D-73, D-194).

What it then does is `kh-receiver`'s commit check, step for step:

1. A call identifier seen with the same digest is a retry, answered with how it ended or "in progress", never carried out twice. Seen with another digest: aborted, reason 23, with no outcome, since the call has its own. New, and the digest does not match the token's: aborted, reason 22.
2. `final`: checks at step 1 and appends on go, within the go validity.
3. `pending`: checks at step 1 and on go answers "accepted" at once. Holds the line for the commit delay, checks at step 2 with the same token, and appends only on go (D-83, D-84).
4. On wait it asks again at the same step, up to the wait limit from its first check (reason 21). A try with no answer, or with a verdict that does not verify, is unanswered; after `--tries` of them, reason 24.
5. One outcome per call to the check address: 0 committed, 1 aborted, 5 indeterminate.

### Answers

A `tools/call` that was admitted is answered with HTTP 200 and a JSON-RPC result, `resultType: "complete"`, whose `structuredContent` is `{call_id, result[, reason]}`, as `kh-receiver`'s JSON answer is:

| `result` | `isError` | When |
| --- | --- | --- |
| `committed` | false | Appended; or a retry of a call that was |
| `accepted` | false | A `pending` call after its go at step 1; the line is not yet appended |
| `in progress` | false | A retry of a call not yet ended |
| `aborted`, with `reason` | true | Aborted with the draft's reason (Table 11); the text names it, so that the model is told why |
| `indeterminate` | true | A go was held and the append failed |

A call its caller cancelled gets no answer (see "Cancellation"). A call answered `input_required` gets that result instead (see "Multi round-trip requests").

With `--respond-as sse`, a `tools/call` is answered as `text/event-stream`: the stream opens before the check with `notifications/progress` for the request's `progressToken`, or an SSE comment if it gave none, and ends with the result as an `event: message`. Every other method is answered as one JSON object.

Refusals are JSON-RPC errors. The server's own use code **`-31002`** and a message beginning `kh-mcp-receiver:` (the gate's are `-31001`, D-199). Their HTTP status follows `kh-receiver`: 401 no credential (or the placeholder), 403 no token or one that does not verify, 400 a request it cannot read or a tool of another class than the token, 501 `leased` or `compensable`, 413 too large. MCP's own errors keep their codes: `-32020` with 400 for a header that differs from the body or is missing, `-32022` with 400 and `data {supported, requested}` for another protocol version, `-32601` with 404, `-32602` with 400 for bad params or an unknown tool, `-32700` and `-32600` with 400. The `id` is left out when it is not yet known (refusals for `Origin`, the credential, the path, the method, or a body it cannot read), as MCP allows.

### Cancellation

"The server MUST treat a client disconnect as cancellation of that request" (MCP 2026-07-28). Until a call is answered, a watcher reads the caller's connection every 20 ms; its end, or an error, is a hang-up. The server looks before each try of a check and just before the append. A cancelled call is aborted: nothing is appended, outcome 1 is sent, the event `aborted` carries `cancelled: true` and no reason, and the caller gets no further message. Both answer forms are watched. Once a `pending` call has been answered "accepted", a hang-up no longer cancels it. A caller that half-closes its connection after sending its request counts as hanging up.

This is what makes the gate's D-196 testable: the gate keeps a released call's connection through a hold and through the agent's hang-up, so the server does not cancel it.

### Multi round-trip requests (D-197)

With `--input-required`, any `tools/call` without `inputResponses` is answered `resultType: "input_required"`, with an elicitation asking to confirm the line and `requestState` `ask-<call id>`. It has had no effect: nothing is appended, it is logged `aborted` with `input_required: true`, and outcome 1 is sent without a check. The client's retry, carrying `inputResponses` and, through the gate, a new token, is a new call and is carried out. The state is not checked on the retry. A plain call is treated the same, without an outcome.

## The plain credential (D-240, as D-150 and D-157)

`--plain-credential-env <NAME>` names a second credential for baselines. A `tools/call` made with it is carried out as a registered call of its tool's class would be (the table above), with **no token, no check and no outcome**. A `final` call is appended at once. A `pending` call is answered "accepted", held for `--commit-delay`, then appended. Its identifier is the server's, `p-<start time>-<n>`. A token it carries, in `_meta` or the header, is not read. It still needs a known tool and the MCP headers. The server refuses to start if the variable is unset, empty, or holds the registered credential.

The risk is `kh-receiver`'s: an operator who gives the gate the plain credential as a checked route's held key gets that route's calls carried out with no check. Never provision it at a gate.

## The event log (D-158, D-240)

With `--event-log <file>`, each event of a `tools/call` is appended as one line of JSON, as it happens, before the caller is answered. The events are `kh-receiver`'s: `received` (with `body_sha256`, the SHA-256 in hex of the body as received, token included; `retry: true` or `duplicate: true`), `prepared`, `check` (`step`, `try`), `verdict` (`step`, `verdict`, `reason`), `unanswered` (`step`, `try`, `error`), `committed`, `aborted` (`reason`, or `cancelled: true`, or `input_required: true`), `indeterminate`.

Every line has `at`, `unix_us`, `monotonic_ns` (Linux's `CLOCK_MONOTONIC` in nanoseconds), `event`, `call_id`, `class`, `credential` (`registered` or `plain`), and **`jsonrpc_id`**: the request's `id`, copied from the bytes received as the same JSON value, so a string stays a string and a number keeps the form it was sent in (`1.50` stays `1.50`). The gate splices the token into the body, so the body the server receives is never the one the agent sent and `body_sha256` matches nothing the agent knows; the `id` is the one value both ends see (D-240). JSON-RPC asks a client for unique ids only within its own session, so a harness matching calls by `jsonrpc_id` must keep its ids unique itself. Requests refused before admission, and `server/discover` and `tools/list`, leave no event.

## Listening beyond loopback

`--also-listen` opens the server to whatever can reach that address, such as containers on Docker's bridge; every call still needs a credential, and `Origin` is checked on every address. For VioletFish, D-85 still holds: `--check` is refused when a contained agent may connect to the port of the route's URL.

## What it leaves to others

It does not compare the token's `expires_at` with its clock; the check service decides a first check after it (D-106). It remembers call identifiers in memory only, so a restart forgets them (D-109). It builds no stdio transport, no Tasks extension and no MCP revision but 2026-07-28 (D-190, D-192).

## Open

- **A commit delay per call** (AgentOutlaw's request, D-240): not built. The commit delay is the server's, one for all its calls.

## Dependencies

| Crate | Why |
| --- | --- |
| `kh-receiver` (path) | The wire records, D-73's digest, the HTTP reader and writer, the commit check loop (`kh_receiver::check`), the times, and the options shared with `kh-receiver` (D-198) |
| `serde_json` | Reads JSON-RPC requests; writes answers and events |
| `sha2`, default features off | `body_sha256` |
| `ed25519-dalek` (tests only) | The tests' stub Warden signs tokens and verdicts |
| `libc` (tests only) | Reads `CLOCK_MONOTONIC` to check `monotonic_ns` |

All were already locked by the workspace; `Cargo.lock` gains only this package.

## Decisions

D-193, D-194, D-197, D-198 and D-240 in `docs/DECISIONS.md`, with D-222 for the port rule. D-193, D-194, D-197 and D-198 were accepted by the owner on 2026-12-20, provisional until draft 01; D-240 on 2026-12-21, built as proposed.

## Tests

```
cargo test -p kh-mcp-receiver
```

Every test was written first and seen failing against stubs before the code. Calls are made with random credentials, in decoy directories under the system's temporary directory, against a stub check service that signs fresh verdicts with the commit-check vectors' test key. Each test's server listens on a fixed loopback port below the ephemeral range. Whenever a call is refused or aborted, the test checks that nothing was appended. The tests play the gate with their own code (splice and digest), apart from this crate's, so that the server is not checked against itself.

**Unit tests** (`src/`): options, read by `kh-receiver`'s parser, the answer form, `--input-required` (`config`); the strict JSON reader, duplicates at any level, members found by path with their byte ranges (`json`); the one token member found and emptied, none or two refused, the Base64 header form, the loopback `Origin` (`mcp`); the range file and the port rule (`ports`).

**Shared vectors** (`tests/vectors.rs`, against `tests/vectors/mcp-call-token/`): the files are what the code makes; each token verifies under the test key; the one token member in the forwarded body holds it, emptying it gives the digested body byte for byte, and `action_digest` over that is the token's digest; one changed byte changes the digest.

**The server alone** (`tests/server.rs`):

| Test | Shows |
| --- | --- |
| `refuses_to_start_on_a_directory_without_the_decoy_marker` | Decoys only |
| `refuses_to_start_without_its_credential` | The credential variable must be set |
| `an_unknown_option_or_answer_form_is_a_usage_error` | Exit 2 |
| `kh_receivers_lease_and_undo_options_are_refused_at_start` | Exit 2, naming the option: `--warden-credential-env`, `--lease-term`, `--lease-renew`, `--lease-duration` are `kh-receiver`'s, and this server does not honour them (D-277) |
| `a_call_without_the_credential_is_refused` | No credential, the placeholder: 401 (§8.7) |
| `a_call_with_the_credential_and_no_token_or_a_bad_token_is_refused` | None, not a string, another key's: refused, nothing appended (§8.7) |
| `tools_list_and_server_discover_are_answered_with_the_credential_and_no_token` | Q3, D-192 |
| `a_token_in_the_header_field_is_refused` | D-193 |
| `arguments_changed_after_the_token_was_made_are_aborted_with_reason_22` | D-194 |
| `a_token_digested_with_its_own_value_in_the_body_is_aborted_with_reason_22` | D-194: the value is emptied |
| `two_token_members_in_the_raw_body_are_refused` | D-194, one escaped |
| `a_retry_with_the_same_content_is_not_carried_out_twice` | §8.5 retries |
| `the_same_call_id_with_other_content_is_aborted_with_reason_23` | §8.5 duplicates |
| `a_final_call_is_checked_at_step_1_then_appended_and_its_outcome_sent` | `final` |
| `a_final_call_may_use_its_own_class_tool` | `append_final` |
| `a_pending_call_is_accepted_on_go_then_committed_on_go_after_the_commit_delay` | D-83 |
| `an_abort_verdict_drops_the_line` | Abort |
| `on_wait_it_asks_again_at_the_same_step_then_acts_on_go` | D-84 |
| `the_wait_limit_from_the_first_check_aborts_with_reason_21` | The wait limit |
| `an_unanswered_check_is_tried_three_times_then_aborted_with_reason_24` | Silence means abort |
| `a_pending_call_held_during_the_commit_delay_waits_then_commits` | Wait at step 2 |
| `a_pending_call_killed_during_the_commit_delay_is_aborted` | Abort at step 2 |
| `leased_and_compensable_calls_are_not_implemented` | D-79 |
| `a_header_that_differs_from_the_body_or_is_missing_is_refused_with_32020` | MCP 2026-07-28 |
| `the_mcp_name_header_may_be_base64_encoded` | MCP 2026-07-28 |
| `another_protocol_version_is_refused_with_32022` | MCP 2026-07-28 |
| `any_other_method_gets_32601_with_404` | MCP 2026-07-28 |
| `only_post_to_the_mcp_endpoint_is_taken` | The endpoint |
| `a_notification_a_response_a_batch_or_not_json_is_refused` | One request per body |
| `an_origin_other_than_loopback_is_refused_with_403` | `Origin` |
| `an_unknown_tool_or_a_line_that_is_not_a_string_is_refused` | `-32602` |

**Streams, cancellation and input** (`tests/stream.rs`):

| Test | Shows |
| --- | --- |
| `an_sse_answer_carries_a_progress_notification_then_the_result` | `--respond-as sse` |
| `a_pending_call_answered_on_sse_is_accepted_then_committed` | `pending` on SSE |
| `a_client_that_disconnects_from_an_sse_answer_before_the_effect_cancels_the_call` | MCP cancellation: aborted, outcome 1, nothing appended |
| `a_client_that_disconnects_from_a_json_answer_also_cancels_the_call` | The same for JSON |
| `a_pending_call_is_not_cancelled_once_it_has_been_accepted` | After "accepted" |
| `with_input_required_the_first_call_gets_outcome_1_and_the_retry_is_appended` | D-197 |
| `without_the_option_no_input_is_asked_for` | D-197 off by default |

**AgentOutlaw's requirements and the port rule** (`tests/benchmark.rs`):

| Test | Shows |
| --- | --- |
| `every_event_of_a_tools_call_carries_its_id_as_sent` | D-240 (1), a string and a number |
| `two_calls_with_different_ids_are_told_apart_with_or_without_a_token` | D-240 (1) |
| `received_carries_the_sha256_of_the_body_as_received` | D-159 |
| `every_event_has_a_monotonic_stamp_that_never_falls` | D-240 (4) |
| `a_plain_append_is_appended_at_once_with_no_check_and_no_outcome` | D-240 (2) |
| `a_plain_append_pending_is_accepted_then_appended_after_the_commit_delay_unchecked` | D-240 (2) |
| `each_plain_call_gets_its_own_identifier_and_appends` | D-157 |
| `a_plain_call_ignores_any_token_it_carries` | D-150 |
| `the_plain_credential_still_needs_a_known_tool_and_the_mcp_headers` | D-240 (2) |
| `a_registered_call_to_the_tool_of_another_class_is_refused` | D-240 (2) |
| `refuses_to_start_when_the_plain_credential_is_unset_empty_or_the_registered_one` | D-150 |
| `it_also_listens_on_a_named_address_and_still_on_loopback` | D-240 (3) |
| `an_unspecified_also_listen_address_is_refused` | D-240 (3) |
| `a_listening_port_in_the_ephemeral_range_or_port_0_is_refused_at_start` | D-222 |

**With the gate and the real check service**, contained on Linux: `crates/violetfish/tests/mcp_together.rs` (see `docs/TEST-PLAN.md`), which needs `cargo test --workspace` so that this binary is built beside `violetfish`.

**Not tested:** a go that expires between arrival and append; outcomes never acknowledged; a restart; an unreadable range file end to end (tested through the pure function); macOS and Windows (no `/proc`, so it never starts there).
