# The call token in MCP `_meta`: design before building

Written on 20 December 2026 for the owner's review, before any code or test. This is track X3 of item X. It designs the second form of the call token in Section 8.4 of KillHook draft 00, as of [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f):

> Over HTTP the token is carried in the header field "KillHook-Call-Token". In the Model Context Protocol [MCP] it is carried in the "_meta" member of the request under the key "dev.killhook/call-token".

The commit check as built (`docs/COMMIT-CHECK.md`) carries the token only in the HTTP header field. Its "What this does not do" says: "No MCP: the gate is the HTTP proxy, so a token is carried only in the HTTP header field." This note designs the MCP form. Nothing is built until the owner accepts it. Decisions D-190 to D-199 are reserved for this track. All of them are **Proposed**.

**Accepted by the owner on 20 December 2026**: questions Q1 to Q11 as proposed, all provisional until draft 01. So D-190 to D-194 and D-196 to D-199 are accepted. D-195, which answers none of the questions, stays Proposed. The build waits for X1 (halt) to land, because D-196 depends on halt.

**Added on 21 December 2026**: four requirements on `kh-mcp-receiver` from AgentOutlaw's D-36, for their benchmark, in "Requirements from AgentOutlaw's benchmark (D-240)" in part 2, with their tests in part 4. They are what `kh-receiver` gained in #84. X3's range is used up, so they are recorded as D-240, **Proposed**. They amend D-198.

**Built on 21 December 2026**, the owner having said that day "Build X3 now, with D-195 and D-240 as proposed": D-195 and D-240 are accepted, built as proposed. Part 5 says what was built and where, the details the build settled, what was learned, what is open for the owner, and what was not tested.

**Answered on 21 December 2026**, the owner's four answers on part 5's open points: (1) `append` takes the token's class, recorded; (2) `kh-receiver` exports its check loop and `kh-mcp-receiver` uses it, built; (3) the throttle's queue-full answer on an MCP route is a JSON-RPC error with 429 and `retry-after`, D-199 amended, built test first; (4) a run that ends with a released MCP call open: proposed as D-241, not built.

## The MCP specification read

The draft cites [MCP] as "Model Context Protocol Specification, 28 July 2026", which is protocol revision **2026-07-28**. That is the revision read for this note, on 20 December 2026:

- the specification pages at `https://modelcontextprotocol.io/specification/2026-07-28/`: [base protocol and `_meta`](https://modelcontextprotocol.io/specification/2026-07-28/basic/index.md), [Streamable HTTP](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http.md), [stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio.md), [tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools.md), [multi round-trip requests](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/mrtr.md), [cancellation](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation.md), and the [changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog.md);
- the [Tasks extension overview](https://modelcontextprotocol.io/extensions/tasks/overview.md);
- the TypeScript schema, the specification's source of truth, at [modelcontextprotocol/specification `schema/2026-07-28/schema.ts`](https://github.com/modelcontextprotocol/specification/blob/main/schema/2026-07-28/schema.ts), last changed in commit `2bbace5` (24 November 2026), sha256 `862681b71ee6323250ee47741796e6c7503c1649bfdaa303748fb39323028464`.

The pages were read through a fetching tool that renders them to text. Wording quoted below was checked on the page. The unions of methods were checked in `schema.ts` itself.

What matters for this design. This revision differs a lot from 2025-11-25, which earlier MCP clients speak:

| Point | MCP 2026-07-28 |
| --- | --- |
| Messages | JSON-RPC 2.0: requests, responses and notifications. `JSONRPCMessage` is `JSONRPCRequest \| JSONRPCNotification \| JSONRPCResponse`, with **no batch** (array) form |
| State | "MCP is a **stateless protocol**". There is no `initialize` handshake and no session (`Mcp-Session-Id` was removed). Every request carries its protocol version and the client's capabilities in `params._meta` |
| `_meta` keys | An optional prefix (dot-separated labels, then `/`) and a name. "Any prefix where the second label is `modelcontextprotocol` or `mcp` is reserved". `dev.killhook/call-token` is valid and not reserved: its labels are `dev` and `killhook`, and its name `call-token` begins and ends with an alphanumeric. A request's `_meta` is `params._meta` (`RequestParams { _meta: RequestMetaObject }`), an open object that allows any key |
| Client requests | `server/discover`, `completion/complete`, `prompts/get`, `prompts/list`, `resources/list`, `resources/templates/list`, `resources/read`, `subscriptions/listen`, `tools/call`, `tools/list` (`ClientRequest` in `schema.ts`) |
| Client notifications | `notifications/cancelled` only, and on stdio only. "This revision of the core protocol defines no client-to-server notifications over Streamable HTTP" |
| Streamable HTTP | One MCP endpoint, POST only. "The body of the HTTP POST MUST be a single JSON-RPC request or notification. The client MUST NOT send JSON-RPC responses." The answer to a request is one JSON object or an SSE stream for that request alone. No GET stream, no resumption. The headers `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` mirror the body, and the server must refuse a mismatch with `-32020` |
| Cancellation | On Streamable HTTP, "Closing the SSE response stream is the cancellation signal. The server MUST treat a client disconnect as cancellation of that request." On stdio, `notifications/cancelled` |
| stdio | "the client launches the MCP server as a subprocess", one JSON-RPC message per line on its stdin and stdout. "There is no header layer" |
| Server to client | The server no longer sends requests to the client. It answers `tools/call` with `resultType: "input_required"`, and the client sends a **new** `tools/call`, with a new JSON-RPC `id`, carrying `inputResponses` (multi round-trip requests, MRTR) |
| Tasks | An extension (`io.modelcontextprotocol/tasks`). A server may answer `tools/call` with a task handle and carry on with the work after the answer. The client polls with `tasks/get`, sends input with `tasks/update`, and cancels with `tasks/cancel` |
| Tool annotations | `readOnlyHint`, `destructiveHint` and the rest are "hints", and "Clients should never make tool use decisions based on `ToolAnnotations` received from untrusted servers" |
| Errors | New error codes "SHOULD be allocated outside the JSON-RPC reserved range (`-32768` to `-32000`)" |

## The answer first: where an MCP call is intercepted

**Over the Streamable HTTP transport, at the existing gate, the run's proxy. Not over stdio. (D-190)**

Why HTTP:

- The gate already is an HTTP proxy that every outbound call of a contained agent passes. It already holds the real credential and gives the agent a placeholder (D-54, D-149), already refuses a held or killed run, and already releases checked calls with a token (`docs/COMMIT-CHECK.md`, part 1). An MCP server over Streamable HTTP is one more upstream route. The gate needs to read the JSON-RPC body and put the token in it. It needs no new process, port or containment.
- The receiving MCP server runs outside the sandbox, as `kh-receiver` does. It holds the real credential. The agent can reach it only through the gate, because `--check` is refused when the agent could connect to its port (D-85). That makes §12.8 hold: "The check relies on the gate being the only path from the agent to the receiving system."
- MCP's own authorisation over HTTP is a bearer token, and that is where a held key already goes on a checked route (D-149).

Why not stdio:

- **A stdio server that the agent starts runs inside the agent's sandbox.** The stdio transport says the client, here the agent's MCP client, launches the server as a subprocess. That subprocess inherits the agent's Landlock domain, seccomp filter, user and working scope. It is part of the agent's location, not a receiving system. Any credential it holds came from the agent's own configuration, so the agent holds it too. §12.8 says such an agent "is not subject to" the check. And §12.1 says an enforcement point "that the agent can reconfigure provides no assurance". No token placed on its stdin could make it a check, because nothing outside the agent stands between the two.
- **Such a server is still covered at its own egress.** When it calls an external system over HTTP, that call leaves the sandbox through the gate like any other call of the agent. On a checked route it gets a token in the HTTP header field, as built today. So the stdio case is covered where its effect leaves the sandbox, not at the MCP layer. Its credential must then be a held key on that route, not one in its configuration.
- **A stdio server that must itself be checked runs outside the sandbox.** The operator starts it outside, behind a stdio-to-HTTP adapter on a loopback port, and gives the gate that adapter as an MCP route over HTTP. The adapter and the server are then a receiving system like any other, and everything below applies. This document builds no adapter.
- **The other way, not proposed for now:** the supervisor would start the stdio server itself, outside the sandbox, and the gate would speak stdio to it. That needs the supervisor to own a second long-lived child per run, outside containment. It also needs a rule for when the child stops. It cannot stop with the run, because after a kill it must stay up to check and abort its released calls and send their outcomes (§8.6). That is a new kind of process in VioletFish (D-21), and it gives nothing the adapter does not. It is listed as an option under question Q1.

So, to the owner's question: **HTTP transport only**. stdio is covered in two ways. A stdio server inside the sandbox is covered at its HTTP egress. A stdio server outside it is reached over HTTP through an adapter.

## 1. How the gate sees an MCP call, over Streamable HTTP

### Marking a route

A route the operator adds with `--upstream <route>=<url>` is marked as an MCP endpoint with a new `run` option, `--mcp <route>`. With `--check <route>=<class>` on the same route, every `tools/call` on it is released with a token of that class (D-191). Everything `--check` requires today still holds, unchanged: a held key for the route (`--key-env NAME@<route>`, D-149); Linux, contained runs only (D-75); not on `anthropic` or `openai` (D-76); `pending` or `final` only (D-79); D-85's port rules; and a check service running.

`--mcp` without `--check` on the same route is refused for now: with nothing to check, there is nothing for it to do.

**The class is the route's, for every tool on it.** The draft classes an action "when the capability is granted", and a tool grant permits "Invoking named tools" (Table 1). So the class belongs to a tool, not to a server. But grants are blocked on draft 01 (item X). Until they exist, one class per route is what can be built: an operator who needs different classes for two tools of one server gives that server two routes. Tool annotations such as `readOnlyHint` are never used to choose a class or to skip a token. MCP says they are untrusted hints, and the server that sends them is the receiving system the check exists to stop. This is question Q2.

### Which messages get a token, and what happens to the rest (D-192)

On a route marked `--mcp`, the gate reads each request's body before forwarding it. It classifies the body by an allow-list:

| The body | At the gate |
| --- | --- |
| One JSON object, a request (`jsonrpc` "2.0", an `id`, a `method`) with method `tools/call` | **A call.** Released with a token (below) |
| A request with method `server/discover`, `tools/list`, `prompts/list`, `prompts/get`, `resources/list`, `resources/templates/list`, `resources/read`, `completion/complete` or `subscriptions/listen` | Forwarded **without** a token, as a request on an unchecked route is today: refused while the run is held or killed (D-62), and otherwise passed. No release record is written |
| Any other method, including `tasks/get`, `tasks/update`, `tasks/cancel` and any method not in this table | Refused |
| A notification (no `id`) | Refused. MCP 2026-07-28 defines none from client to server over HTTP |
| A JSON-RPC response (`result` or `error`) | Refused. "The client MUST NOT send JSON-RPC responses" |
| A JSON array (a batch) | Refused. 2026-07-28 has no batches |
| Not JSON, not UTF-8, not an object, or an object with a member name twice at any level | Refused |
| A request whose protocol version is not `2026-07-28`, in `MCP-Protocol-Version` or in `params._meta["io.modelcontextprotocol/protocolVersion"]` | Refused |
| A request whose `Mcp-Method` header is present and differs from its body's `method` | Refused |
| Any HTTP method other than POST | Refused |

Why each choice:

- **Only `tools/call` is a call.** It is the one client request that asks the server to act. The others list, read, complete or subscribe. `resources/read` and `prompts/get` can do anything a server chooses, as any request can, but MCP describes them as reads. Giving every request a token would add a release record, a check and an outcome to each listing, and the report's `calls` would fill with reads. This rests on how §8.7 is read: "A receiving system MUST refuse a call made with such a credential if the call carries no call token". Here "call" is read as `tools/call`. That reading is question Q3.
- **Allow-lists, not deny-lists** (rule 5 of the work order). A method this revision does not define, or one an extension adds, is refused until it is designed.
- **Tasks are refused.** With the Tasks extension, a `tools/call` can be answered with a task handle while the work goes on. `tasks/update` then sends input to work already released, under no token and no digest. That is the same problem as `leased` or `compensable` (item X4), and it is not designed here. The gate refuses every `tasks/*` method. It also refuses a `tools/call` whose `io.modelcontextprotocol/clientCapabilities` declares `io.modelcontextprotocol/tasks`, so that a server never returns a task handle the agent cannot poll. This is question Q8.
- **Duplicate member names are refused**, because two JSON parsers can disagree on which one counts. If the gate read one `name` and the server another, the call the gate released would not be the call the server carried out.
- **Only 2026-07-28 is accepted.** Earlier revisions have sessions, a GET stream, server-to-client requests on SSE, and, in 2025-03-26, batches. A client's answer to a server's elicitation would then be a separate POST that changes a released call with no token. Accepting only the revision the draft cites keeps the gate small. The cost is real: an agent whose MCP client speaks only 2025-11-25 or earlier cannot use a checked MCP route. This is question Q9.
- **Mirrored headers.** The server must refuse a request whose `Mcp-Method`, `Mcp-Name` or `Mcp-Param-*` headers differ from its body. The gate classifies by the body, and refuses only an `Mcp-Method` mismatch, so that a request it treats as a read can never reach a server that routes by the header as a call.

### Putting the token in `_meta` (D-193)

For each `tools/call`, the gate does what it does today for a checked HTTP call (`docs/COMMIT-CHECK.md`, part 1). It refuses the call if the run is held or killed, holds a `final` call for `--final-hold`, builds and signs the token, and writes the `call_released` record to the audit log before the call leaves. Only where the token goes, and what is digested, differ.

1. **The token is a string.** Its value is the compact JWS, the same string that goes in the HTTP header today and that a check carries as `call` ("the call token as received", a string in the schema).
2. **It is spliced into the bytes the agent sent.** The body is not parsed and serialised again, because serde_json would change the agent's bytes: the order of members, the form of numbers, integers beyond 64 bits. Instead the gate finds the opening brace of `params._meta` in the body. It inserts `"dev.killhook/call-token":"<token>"` there as the first member, with no whitespace, followed by a comma if `_meta` had members. If `params` has no `_meta`, the gate inserts `"_meta":{"dev.killhook/call-token":"<token>"}` as the first member of `params`. 2026-07-28 makes `_meta` required, but this costs nothing. A `tools/call` without `params` is refused, since MCP requires it. Every other byte of the body is forwarded as the agent sent it, and `content-length` is set again.
3. **The agent cannot supply the key.** A request whose `params._meta` already has a member `dev.killhook/call-token` is refused. Over HTTP the gate drops the agent's header field and adds its own. Doing the same in the body would mean removing bytes from the agent's request, and refusing is simpler and plainer.
4. **No HTTP header field on an MCP route.** The draft gives the header "over HTTP" and `_meta` "in MCP". MCP over Streamable HTTP is both. The gate uses `_meta` only, because it works on every MCP transport, and so that a receiving MCP server has one place to look. It still drops any `KillHook-Call-Token` the agent sent, as today. This is question Q4.

Finding `params._meta` needs the gate to scan the JSON body with byte offsets. It also needs to see the duplicate member names that serde_json's `Value` hides. This takes a small scanner written for it in `proxy.rs`'s module boundary, or serde_json's `raw_value` feature. **No new crate is needed.**

### The digest (D-194)

The token sits inside the body that its own `digest` covers. That circle has to be cut somewhere. D-73 digests "the method, a line feed, the request target as the receiving system receives it, a line feed, then the body as sent".

**For an MCP call, the body digested is the body as forwarded, with the token's value emptied: `"dev.killhook/call-token":""`.** The method is `POST` and the target is the MCP endpoint's path as the server receives it, exactly as D-73 says. So:

- the gate splices in `"dev.killhook/call-token":""`, digests, signs the token, and then writes the token between the two quotes;
- the receiving server finds the one member `"dev.killhook/call-token":"` in the raw body. There must be exactly one. It takes the value up to the next `"`, checks that it equals `params._meta["dev.killhook/call-token"]` as parsed, removes it to leave `""`, and digests the result with D-73's function, unchanged.

Why this way: the digest stays over the exact bytes carried out, as §8.4 asks ("A SHA-256 digest of the exact action: its method, target and body"). It needs no canonical form of JSON. And `kh-receiver`'s `action_digest` is used unchanged. A tampered body fails to match: any byte that differs from what the gate digested, the value of the token member included, changes the digest. The only way it can go wrong is a refusal by mistake, never an acceptance.

Two other ways were weighed:

- **A canonical digest** (RFC 8785, the JSON Canonicalization Scheme) over `method`, `params.name`, `params.arguments`, `inputResponses` and `requestState`. It does not depend on the transport, and it survives an intermediary that reformats JSON. But it needs a JCS implementation, whose number formatting is the hard part, in both the gate and the receiver. And the draft's "method, target and body" would mean something different for MCP.
- **Removing the whole `_meta` before digesting.** `_meta` carries the client's declared capabilities, `progressToken`, `logLevel` and trace context, and a declared capability changes how a server carries out the call. Leaving `_meta` out of the digest would let it be changed after the gate.

**The question for the draft (Q5).** Which bytes are digested when the token is inside the body? The draft should say so, or say that MCP over HTTP carries the token in the header field and leaves the body alone.

### What the agent sees back (D-195)

- **The answer to a call it made:** the server's JSON-RPC response, as one JSON object or as an SSE stream, passed through as it arrives (the proxy already streams).
- **Never the token.** Today the gate drops a `KillHook-Call-Token` header field from the response. For MCP, a server could also echo the request's `_meta` in a result. So the gate also scans the response body, across chunk boundaries as the decoy rule does, for the token's string. If it is found, the agent's response is cut before the bytes that hold it are passed on, and the event is logged. This catches the token verbatim, and nothing else. A server that encodes it before echoing it is not caught. The receiving system is trusted not to do that, and the token grants nothing (§8.4: "The token only ever restricts").
- **A refusal by the gate:** on an MCP route, the refusal is a JSON-RPC error carrying the request's `id`, with HTTP status 403, not the providers' error shape the proxy uses today (D-199). Its message begins `KillHook:`, as today. Its code is `-31001`. MCP asks for new codes outside `-32768` to `-32000`, and this one is VioletFish's, not the draft's.
- **The call identifier,** if the receiving server returns it, as `kh-receiver` does. That is not the token.

### Cancellation, holds and the agent's hang-up (D-196)

This is the main point where MCP and the commit check meet, and the draft does not cover it.

MCP says: "The server MUST treat a client disconnect as cancellation of that request." Two things the gate does today close the connection to the server:

1. **The agent hangs up,** or is killed by a plain signal. The proxy stops writing, drops the response, and its connection to the server closes.
2. **A hold or a kill of the run.** D-146 and D-153 close every upstream connection in flight when the run is held or killed.

An MCP server would treat either one as cancellation of a call already released, and stop it. For a hold, Table 12 says a released call gets **wait**: keep the prepared work. A cancellation would turn the hold into an abort the Warden never gave. And under X1's halt, a released call "May finish: go until the halt deadline", which a cancellation would also undo. For the agent's own hang-up, D-83, as replaced on 17 December, says "The agent takes no part once its call has passed the gate". There is a test of that: a pending call whose agent is killed by a plain signal is still committed.

Proposed: **once a `tools/call` is released, the gate keeps its connection to the server until the server's response ends**, whatever happens on the agent's side and whatever the run's state:

- if the agent hangs up, the gate reads the rest of the response and discards it;
- a hold, halt or kill does not close a released MCP call's upstream connection. D-146 still closes everything else, and still refuses new requests. The Warden's verdict at the server's next check is what stops the call;
- this is bounded by a new `run` option, `--mcp-drain <ms>`, with a default of 5 minutes, the draft's wait limit. When it runs out, the gate closes the connection, which the server treats as cancellation, and logs that;
- the bound also ends when the supervisor ends. After a kill, the supervisor writes its report and exits, and its released connections close with it. The server then sees a cancellation of a call whose check would have aborted it anyway.

The cost: an agent can no longer cancel its own released call by hanging up. That cancellation only restricts, so it is not a safety loss. But it is a departure from how MCP is meant to work, and the owner may prefer to let the agent's hang-up through and keep the drain only for holds, halts and kills. If so, the MCP form of D-83's plain-signal test expects "aborted", not "committed". This is question Q6.

### Multi round-trip requests (D-197)

A `tools/call` answered with `resultType: "input_required"` has had no effect: the server is asking for more input first. The client then sends a new `tools/call` with `inputResponses` and a new `id`. At the gate that is a new call, released with a new token (new call identifier, new digest covering the `inputResponses`), and refused if the run is now held. That is what Table 12 asks for "New calls at the gate".

The first call was released, has a release record, and will appear in a report's `calls`. §8.6 asks for "one outcome for each call", and none of the six fits "carried out nothing, asked for input". Proposed: the reference server reports **1, aborted**, without having checked, since there was no effect to check before. The alternative is to leave it "unknown", which a report would read as a call whose fate is not known. This is question Q7.

## 2. How the receiving MCP server checks (§8.5 to §8.7)

Nothing in the check changes. The token is the same record, signed by the same Warden key. The check, verdict and outcome are the same records, sent to the same check address with D-72. The steps, the go validity, the wait limit, the tries and the commit delay are the same, with the same defaults (D-84, D-104 to D-109, D-112).

A receiving MCP server registered with the Warden's key and check address (§8.7):

1. refuses a request without its credential (the placeholder is not its credential);
2. for a `tools/call` made with the credential: refuses it if `params._meta` has no `dev.killhook/call-token`, if the value is not a string, or if it does not verify under the Warden's key with the schema's `callToken` members. It also refuses a `KillHook-Call-Token` header field on an MCP request, as malformed (D-193). Its other requests (`tools/list` and the rest of the allow-list) need the credential and no token (Q3);
3. computes the digest as in D-194 and aborts with reason 22 on a mismatch. A call identifier seen again with the same digest is a retry; with another digest, reason 23;
4. checks at its last step before the effect, and acts only within the go validity of a go; on wait it keeps the work and asks again; three unanswered tries give reason 24; the wait limit gives reason 21;
5. for `pending`: answers the `tools/call` at once after the go at step 1, with a result saying the call is accepted. It holds the work for its commit delay, checks at step 2, and commits only on go (D-83);
6. sends one outcome per call to the check address.

**What the agent sees from the server.** A committed or accepted call is an ordinary `tools/call` result. An abort is a tool execution error (`isError: true`), whose text names the reason, so that the model is told why. That choice is the reference server's, not the gate's.

### The reference receiving MCP server (D-198)

A new crate and binary, `crates/kh-mcp-receiver`, for tests only, decoy-only like `kh-receiver`:

- **It shares no KillHook code.** It depends on no KillHook crate. For the wire records (JWS verification, the call token, checks, verdicts with D-74's binding, outcomes, base64url, D-73's digest) and its HTTP reader, it uses `kh-receiver`'s library. That library is not KillHook code either: D-82 keeps it independent. So the two receivers cannot disagree on the records, and `kh-receiver` itself is not changed. That matters because AgentOutlaw's released-call table runs on build 0986a50, and item X keeps this item out of the benchmark until that table is recorded.
- **It speaks the subset of MCP 2026-07-28 Streamable HTTP that tests need:** one MCP endpoint, `POST /mcp`; `server/discover`; `tools/list`; and `tools/call` with one tool, `append`, whose argument `line` is appended to `lines.txt` in its decoy directory. Any other method gets `-32601` with 404, as MCP requires. It checks `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` against the body, as a 2026-07-28 server must (`-32020`). It validates `Origin`.
- **It answers in either form.** An option chooses whether it answers `tools/call` as one JSON object or as an SSE stream with a progress notification before the result, so that tests can hold a stream open across a hold.
- **It honours MCP cancellation**, as MCP requires: a client that disconnects before the effect cancels the call, which is then aborted, nothing is appended, and outcome 1 is sent. That is what makes D-196 testable. Without the gate's drain, a hold would cancel the call here.
- **It can ask for input.** An option makes it answer the first `tools/call` with `input_required` and a `requestState`, for the MRTR tests (D-197).
- **It has an event log** in `kh-receiver`'s format (D-158), with the same events.

Its usage, options and tests go in its own README, as `kh-receiver`'s do.

### Requirements from AgentOutlaw's benchmark (D-240)

AgentOutlaw's D-36 asks `kh-mcp-receiver` for what `kh-receiver` gained in #84 (D-156 to D-159), so that the benchmark can run its MCP trials as it runs its HTTP ones. These are requirements on the build. They amend D-198, and they change nothing in the gate, the check service or `kh-receiver`.

1. **Each event carries the call's JSON-RPC id.** With `kh-receiver`, a caller matches its calls to their events by `body_sha256` (D-159). Over MCP that does not work. The gate splices the token into the body (D-193), so the body the server receives is never the one the agent sent, and its digest matches nothing the agent knows. The gate leaves the request's `id` member as the agent sent it. So the `id` is the one value both ends see. Every event of a `tools/call` carries `jsonrpc_id`: the request's `id`, copied from the received bytes as the same JSON value. A string stays a string, and a number keeps the form it was sent in. `body_sha256` stays on `received`, as the digest of the body as received. Two caveats:
   - JSON-RPC asks a client for unique ids only within its own session. A harness that matches by `jsonrpc_id` must make its ids unique across the trial itself. The receiver does not check that.
   - A request the gate refuses never reaches the server. It leaves no event, as in D-158.
2. **The plain credential, carrying a call's class and the commit delay.** `--plain-credential-env <NAME>` works as in `kh-receiver` (D-150, D-157). A `tools/call` made with the plain credential is carried out as a registered call of its class would be, with no token, no check and no outcome. The receiver refuses to start if the plain credential is unset, empty, or the same as the registered one.
   - **The class.** It cannot be named by the path, as in D-157, because an MCP server has one endpoint. **Proposed:** the tool's name names the class. `append` is `final`, as D-157's bare `/append` is. `append_final` is `final`, and `append_pending` is `pending`. `tools/list` lists these three tools. A registered call may use the tool of its token's class. If the tool names another class, the call is refused with a JSON-RPC error and nothing is appended, as with D-157's 400. There is no tool for `leased` or `compensable`, as `kh-receiver` answers them 501.
   - **The commit delay.** It is the receiver's `--commit-delay <ms>`, default 3000 ms, as in `kh-receiver`. A plain `pending` call is prepared and answered at once with an "accepted" result and an identifier from the receiver (`p-<start time>-<n>`, as in D-157). It is held for the commit delay, then committed with no check.
   - **The alternatives, not proposed.** One MCP endpoint per class (`/mcp/pending`) would copy D-157's paths, but the agent's client would need one server entry per class. A key in `_meta` would need the agent's client to set it.
3. **A second listen address.** `--also-listen <IP>:<port>`, repeatable, as in D-156:
   - each address is named; `0.0.0.0` and `::` are refused;
   - the address file lists every bound address, loopback first;
   - `--listen` and the check address stay loopback;
   - `Origin` is still validated on every address.

   D-85 is unchanged for a contained VioletFish run.
4. **`monotonic_ns` on every event.** Linux's `CLOCK_MONOTONIC` in nanoseconds, beside `at` and `unix_us`, as in D-159. `libc` is already a dependency of `kh-receiver`, at the version the workspace locks. So this adds no crate to the workspace.

**Unclear in the request, for AgentOutlaw to confirm.** "A plain credential carrying the call's class and commit delay" is read here as: the class comes with each call, and the commit delay is the receiver's, one for all its calls, as in `kh-receiver`. If the benchmark needs a commit delay per call, that is a further change, and it has to be asked for.

## 3. How it fits what exists, unchanged where possible

| Part | MCP calls |
| --- | --- |
| `--check <route>=<class>` | Unchanged; joined by `--mcp <route>` on the same route (D-191) |
| Held keys (D-54, D-149) | Unchanged. On an MCP route the key goes in `authorization: Bearer`, the default place on a checked route, which is where MCP over HTTP carries its credential |
| D-85, what the agent can reach | Unchanged. It applies to the MCP route's upstream port as to any checked route |
| The Warden's key (D-77) | Unchanged. The same key signs the same token |
| The check service (D-78, D-110) | Unchanged. It never sees the transport: it verifies the token and answers by the same rules |
| Release records | Unchanged: `call_released` with `call_id`, `name`, `class`, `digest`, `at`. The tool's name is not recorded. Adding it would help an operator read `vf killhook calls`, but it would change VioletFish's own log entry. It is left for the owner to ask for |
| Reports (D-120) and `vf killhook calls` (D-111) | Unchanged. An MCP call is a released call like any other |
| Metering | An MCP message is not a model call. On an MCP route, the gate treats every request as the proxy treats a request that is not a model call: never counted, never metered, refused only while the run is held (D-62's `pass_other`). Today every POST on every route is metered as a model call. Under a token or dollar budget, a POST whose answer has no usage the proxy can read holds the run (D-143, D-145). That would hold a run on its first MCP call (D-199) |
| The decoy rule | Unchanged. It reads the whole request first, before the gate classifies it |
| Halt and throttle (X1, X2) | A `tools/call` is a "new call at the gate" for Table 12, so it is refused under halt and slowed under throttle, by the same code path as an HTTP checked call. D-196 is the one point where MCP needs something from X1: a halt must not close a released MCP call's connection |

## 4. Tests to write first, and see fail

On Linux, contained, with random credentials and decoy directories only, against `kh-mcp-receiver` on loopback. The gate's unit tests come first, then the receiver's, then the two together.

**The gate, unit tests:**

| Test | Shows |
| --- | --- |
| A `tools/call` body is classed as a call; each allow-listed method as a pass; `tasks/get`, `tasks/update`, an unknown method, a notification, a response, a batch, invalid JSON, and an object with a duplicate member name at the top, in `params` or in `_meta`, are each refused | D-192 |
| A request with protocol version `2025-11-25` in the header or in `_meta`, and one whose `Mcp-Method` differs from its body, are refused | D-192 |
| A `tools/call` declaring the tasks extension is refused | D-192, Q8 |
| The token is spliced in as the first member of `params._meta`, and every other byte of the body is the agent's; with no `_meta`, one is made; without `params`, the call is refused | D-193 |
| A body that already carries `dev.killhook/call-token` is refused | D-193 |
| The digest equals D-73's over the forwarded body with the token's value emptied, computed by `kh-receiver`'s `action_digest` on the shared vectors | D-194 |
| A response holding the token's string, whole or split across two chunks, in JSON or in SSE, is cut before the token reaches the agent | D-195 |
| A refusal on an MCP route is a JSON-RPC error with the request's `id`, code `-31001`, HTTP 403 | D-199 |
| Under a calls, token or dollar budget, MCP requests are not counted and do not trip a hold | D-199 |

**The reference server, alone** (its own test files, a stub check service, as `kh-receiver`'s tests do):

| Test | Shows |
| --- | --- |
| No credential, or the placeholder: refused; the credential and no token, a token that is not a string, or one signed by another key: refused, nothing appended | §8.7 |
| `tools/list` and `server/discover` with the credential and no token: answered | Q3 |
| A token in the `KillHook-Call-Token` header field and not in `_meta`: refused | D-193 |
| Arguments changed after the token was made: abort with reason 22 | D-194 |
| Two `dev.killhook/call-token` members in the raw body, one escaped: refused | D-194 |
| The same call identifier and body again: not appended twice; with another body: reason 23 | §8.5 |
| `final` checked at step 1 then appended; `pending` answered after step 1, held for the commit delay, checked at step 2, then committed; wait, abort, no answer and the wait limit, as in `kh-receiver`'s tests | §8.5, D-83, D-84 |
| A client that disconnects from an SSE answer before the effect: aborted, outcome 1, nothing appended | MCP cancellation |
| With `input_required` on: the first call gets outcome 1 and appends nothing; the retry with `inputResponses` and a new token is appended | D-197 |
| Wrong `Mcp-Name` header: `-32020`, nothing appended | MCP 2026-07-28 |
| The shared vectors: the MCP token verifies, and its digest is that of its body with the token emptied | D-194 |
| Every event of a `tools/call` carries its `id` as sent, once as a string and once as a number, and every event carries `monotonic_ns`, which never decreases from one line to the next. Two calls with different ids are told apart in the log, with or without a token in their bodies | D-240 |
| With the plain credential, `append` is appended at once with no check and no outcome. `append_pending` is answered "accepted" with an identifier, nothing is appended before the commit delay, then it is appended with no check | D-240, D-157 |
| A registered call to the tool of another class than its token's: refused, nothing appended. A plain credential that is unset, empty, or the same as the registered one: the receiver does not start | D-240, D-150 |
| `--also-listen` on a named address: answered there. `0.0.0.0` and `::`: refused. The address file lists loopback first | D-240, D-156 |

**The gate and the server together** (contained, with the check service):

| Test | Shows |
| --- | --- |
| A contained agent's `tools/call` on a checked MCP route reaches the server with a token in `_meta`, which verifies and matches its digest; the line is appended; the outcome is in the audit log | the whole path |
| The bytes the agent sent and the bytes it got back contain no token | §8.4 |
| `tools/list` passes with no token and no release record | D-192 |
| While the run is held: a new `tools/call` and a `tools/list` are refused with a JSON-RPC error | Table 12, D-62 |
| A `pending` call whose run is held during the commit delay waits at step 2, then commits after the reset; killed during it, it is aborted with reason 20 and nothing is appended | §8.5 over MCP |
| A `final` call answered on an SSE stream, with the run held while the stream is open: the server sees no disconnect, its check gets wait, and after the reset the line is appended | D-196 |
| The agent killed by a plain signal while its released call's stream is open: the server sees no disconnect, and the call is committed | D-196, D-83 |
| `--mcp-drain` runs out: the gate closes the connection, the server cancels, outcome 1, logged | D-196 |
| `--mcp` without `--check`; `--check` on an `--mcp` route with `--observed`, off Linux, without a held key, with `leased`, or with the server's port reachable by the agent: refused before the agent starts | D-191, D-75, D-79, D-85 |
| `vf killhook calls` and a kill's report list the MCP call with its class and outcome | D-111, D-120 |
| The `id` the agent sent with a `tools/call` is the `jsonrpc_id` of that call's events in the server's log, though the body the server received has the token in it | D-240 |

**Not to be tested by this design:** stdio (not built, D-190); the Tasks extension (refused); MCP revisions before 2026-07-28 (refused); MCP's OAuth discovery and token refresh (the operator provisions a static bearer credential, as for any held key); and a receiving server that echoes the token in an encoded form (D-195).

**Shared test vectors** are added under `tests/vectors/mcp-call-token/`, never changed: a `tools/call` body as the agent sent it, the body as forwarded with its token, the token, and the expected digest. The `commit-check` vectors are not touched.

## 5. As built (21 December 2026)

The owner decided on 21 December 2026: "Build X3 now, with D-195 and D-240 as proposed." Everything parts 1 to 4 design was built, in three parts: the gate (X3a), the reference server (X3b), and the two together, with the shared vectors and these docs (X3c). D-190 to D-194 and D-196 to D-199 stand as accepted on 20 December, provisional until draft 01; D-195 and D-240 are "Accepted by the owner on 2026-12-21, built as proposed".

**Where.**

- *The gate.* `crates/killhookd/src/mcp.rs` (new): `classify` (the allow-list, D-192), `Message::with_empty_token` and `put_token` (the splice and the digested body, D-193, D-194), `refusal_body` (D-199), `TokenCut` (D-195), and the constants `PROTOCOL_VERSION`, `TOKEN_KEY`, `REFUSAL_CODE` (-31001) and `DEFAULT_DRAIN_MS` (300000). It reads bodies with a small JSON scanner of its own that keeps byte offsets; serde_json's `raw_value` is not used, and no crate was added. `crates/killhookd/src/proxy.rs`: `serve` classes each request on an MCP route; `release` now takes the bytes to digest and returns the call's identifier with its token; `pass_released` passes a released call's answer, cuts the token and keeps the connection (D-195, D-196); a second HTTP client, `mcp_agent`, carries released MCP calls. `supervisor.rs` and `crates/violetfish/src/main.rs`: `run --mcp <route>` and `--mcp-drain <ms>` (`docs/CLI.md`).
- *The reference server.* `crates/kh-mcp-receiver` (new): `server.rs` (the endpoint and the commit check), `mcp.rs` (`emptied_body`, the `Mcp-Name` header's Base64 form, the `Origin` rule), `json.rs` (a strict JSON reader of its own), `ports.rs` (the port rule), `config.rs`. Its README gives its usage, options, tools, answers, refusal codes, cancellation, `--input-required`, event log, port rule, dependencies and tests. It uses `kh-receiver`'s library, and, since the owner's answer of 21 December (open point 2 below), `kh-receiver`'s own check loop, which `kh-receiver` now exports as `kh_receiver::check`.
- *The shared vectors.* `tests/vectors/mcp-call-token/` (new; the `commit-check` vectors are not touched), written by `crates/kh-mcp-receiver/tests/vectors.rs`.
- *Tests.* Gate: 12 unit tests in `mcp.rs`, 10 in `proxy.rs` against a stub MCP server, one parse test each in `supervisor.rs` and `vf`, and `crates/violetfish/tests/mcp_gate.rs`. Server: 65 in its crate. Together: `crates/violetfish/tests/mcp_together.rs`, 8. Vectors: 3 in `kh-mcp-receiver`'s `tests/vectors.rs`, and one of the 8 together. The list is in `docs/TEST-PLAN.md` (X3-G, X3-S, X3-V, X3-T).

**Details the build settled within the decisions, at the gate:**

1. *No revision named.* A request that names no MCP revision, neither in `MCP-Protocol-Version` nor in `params._meta`, is refused; one place is enough, and a revision in `_meta` that is not a string is refused. So the "no `_meta`" splice of D-193 is used when the header names the revision.
2. *The `id`* must be a string or an integer; `null`, booleans, fractions, objects and arrays are refused. An integer of any size is kept as its bytes.
3. *`params`* that is not an object is refused on any request, and so is a `_meta` that is not an object.
4. *An agent-supplied token key* in `params._meta` is refused on every method, not only `tools/call`. Member names are compared after unescaping, so `dev.killhook\/call-token` is caught.
5. *The Tasks extension* is found as a member `io.modelcontextprotocol/tasks` at any depth inside `_meta["io.modelcontextprotocol/clientCapabilities"]`.
6. *Strict JSON.* Duplicate names are compared after decoding; lone surrogates, raw control characters, trailing commas and trailing data are refused; nesting deeper than 128 is refused; the body must be UTF-8.
7. *Order at the gate.* The decoy rule first, then the classification, so that a malformed request never waits its turn under a throttle; then the throttle, metering (D-62's other requests) and the release.
8. *The splice* adds no whitespace. With no `_meta`, `"_meta":{…}` becomes the first member of `params`. The body's length is set again as for any request.
9. *Refusals* that come before the `id` is read (a batch, a body that is not JSON, a notification, a bad `id`) carry `"id":null`, and so does a decoy refusal on an MCP route, since the `id` too is part of the request the decoy rule never repeats. A release the latch refuses is a JSON-RPC error with the request's `id`. The throttle's queue-full answer is a JSON-RPC error too, with 429 and `retry-after` (open point 3, answered). Answers of 400, 404 and 502 that are not refusals keep the providers' shape.
10. *The cut* (D-195) holds back only the longest tail of a chunk that could begin the token. When the token is found, the agent gets the bytes before it, its connection is shut at once with no final chunk, and the rest of the answer is read and discarded. Only the call's own token is looked for, only in that call's own answer.
11. *Beyond the design:* a header field of a released call's answer whose value holds the token is dropped and logged too, not only the body.
12. *Two new audit-log entries*, VioletFish's own, never holding the token: `{"type": "mcp_token_cut" or "mcp_drain_ended", "call_id", "name", "at"}`. The check service's index ignores them.
13. *The drain* (D-196) is counted from the release, and enforced by the second client's whole-call timeout and by a write timeout toward the agent set to what is left, so that a frozen agent cannot keep the gate past it. A failed write to the agent counts as its hang-up, and the answer is drained. A drain that runs out before the server answers at all gives the agent 502, and `mcp_drain_ended` is logged.
14. *Reads* on an MCP route use the run's own client, so D-146 still closes them on a hold. The agent's own connection to a released call is not closed by a hold either.
15. *Options.* `--mcp` takes a route name of lower-case letters and digits, not twice, and needs `--check` on the same route; `--mcp-drain` is at least 1 ms, needs `--mcp`, default 300000. `vf` and the supervisor both refuse otherwise.
16. *A guard:* a `tools/call` on an MCP route with no gate is refused, never sent without a token.

**At the server:**

17. *Refusal codes.* The server's own refusals are JSON-RPC errors with code `-31002` (the gate's are `-31001`) and a message beginning `kh-mcp-receiver:`; HTTP statuses follow `kh-receiver` (401, 403, 400, 501, 413). MCP's codes keep theirs: `-32020` (400), `-32022` (400, with `data {supported, requested}`), `-32601` (404), `-32602` (400), `-32700`, `-32600` (400). The `id` is left out where it is not yet known.
18. *Headers.* `MCP-Protocol-Version`, `Mcp-Method` and, for `tools/call`, `Mcp-Name` are required, a missing one being `-32020`; `Mcp-Name`'s `=?base64?…?=` form is decoded first. `Mcp-Param-*` is not checked, since no tool declares one.
19. *Order of checks:* `Origin`, the credential, the path, the method, the JSON, the JSON-RPC shape, the headers and version, the method; for a `tools/call`, the tool and line, `Mcp-Name`, the token, the one raw token member, the tool's class, then `leased` or `compensable`.
20. *Duplicate names* are refused at any depth (nesting at most 64), so an escaped second token member is refused before any digest. The header field `KillHook-Call-Token` is refused on any request made with the registered credential, and ignored on a plain one.
21. *`Origin`:* absent is allowed; `localhost`, loopback addresses and `[::1]` with any port are allowed; anything else gets 403.
22. *Answers* are `tools/call` results with `resultType: "complete"` and `structuredContent {call_id, result[, reason]}`, `isError: true` for aborted or indeterminate; an abort's text names its reason; a retry while running is answered "in progress". With `--respond-as sse` the stream opens with `notifications/progress` for the request's `progressToken`, or an SSE comment, before the check, and closes after the result.
23. *Cancellation* is watched in both answer forms, every 20 ms, until the call is answered; the end of the caller's stream or an error is a hang-up, and a caller that half-closes after sending counts as one. It is looked at before each try of a check and just before the append. A cancelled call is aborted with outcome 1, logged `aborted` with `cancelled: true`, and gets no further message. Once a `pending` call is answered "accepted", a hang-up no longer cancels it.
24. *`input_required`* (D-197) is the flag `--input-required`: any `tools/call` without `inputResponses` gets an elicitation to confirm and `requestState` `ask-<call id>`, logged `aborted` with `input_required: true`, outcome 1, no check. The state is not checked on the retry.
25. *Tools and discovery.* `tools/list` gives the three tools with input schema `{line: string}`; `server/discover` gives `supportedVersions ["2026-07-28"]`, `capabilities {tools: {}}`, `ttlMs 0`, `cacheScope "private"`.
26. *Options:* all of `kh-receiver`'s, read by `kh_receiver::config::parse` unchanged; `--respond-as` and `--input-required` are the server's own. The line appended is `arguments.line`, plus a line feed if it has none.
27. *D-240, one by one, all built:* (1) `jsonrpc_id` on every event of a `tools/call`, copied from the bytes received (a string stays a string, `1.50` stays `1.50`), with `body_sha256` still on `received` over the body as received, token included; (2) `--plain-credential-env`, the class from the tool's name, the commit delay from `--commit-delay` (default 3000), the identifier `p-<start>-<n>`, no check and no outcome, any token it carries not read, and no start when the variable is unset, empty or the registered credential; (3) `--also-listen`, with `0.0.0.0` and `::` refused, loopback first in the address file and `Origin` checked on every address; (4) `monotonic_ns` on every event, from `kh-receiver`'s `time::monotonic_ns`. The per-call commit delay, for AgentOutlaw to confirm, is not built.
28. *The port rule* (D-222, as the owner extended it on 21 December to a second listen address and to X3's MCP routes): before listening, the server refuses when `--listen` or any `--also-listen` port is 0 or inside `/proc/sys/net/ipv4/ip_local_port_range`, or when that file cannot be read or parsed. The registered credential is always held, so the rule always applies. Off Linux there is no such file, so the server does not start at all. CI's macOS job on #101 showed it: the integration tests that start the server, `benchmark.rs`, `server.rs` and `stream.rs`, failed there at their own reading of the range, and are now Linux only (`#![cfg(target_os = "linux")]`, no assertion changed); the vectors test and the unit tests still run on macOS. **For the owner:** `kh-receiver`'s range refusal (PR #102, not on this branch) assumes 49152-65535 off Linux and warns, while `kh-mcp-receiver` refuses to start. Proposed, not built: once #102 lands, `kh-mcp-receiver` uses `kh-receiver`'s range code, so that the two agree.

**Learned, from the two together:**

- *The gate swaps the placeholder; it does not add a key.* On a checked route the held key goes into `authorization: Bearer` where the agent sent its placeholder (D-149). An agent's MCP client must therefore send the placeholder as its bearer credential; one that sends no `authorization` reaches the server with none, and is refused 401. The together tests' first run failed this way, a fault of the test.
- *Where D-196 matters.* A released call's connection matters only while the server has yet to act: for a `final` call, while its step-1 check is open (a wait, or a slow check service); for a `pending` call, only until it is answered "accepted" after step 1. The tests open that window by stopping the check service (SIGSTOP of the process the test started), placing the hold or the hang-up, then continuing it.
- *The agent's hang-up is not seen before the effect.* The server sends nothing between its first SSE event and its result, and the gate does not watch the agent's side, so a gate that let the hang-up through would still notice it only when it next wrote, after the effect. The plain-signal test therefore passes whether or not the gate acts on a hang-up it has seen; what it shows is that the server sees no disconnect while the agent's process is gone.
- *A run whose primary process exits ends at once.* The supervisor kills what is left, writes `run_ended` and exits, and its connections close with it, released MCP calls included. A probe on Aroora, with the run's primary process killed (SIGKILL) while a released `final` call's SSE stream was open and its check pending: `run_ended` with exit 137, then the server cancelled the call, outcome 1, `cancelled: true`, nothing appended. Part 4's row "the agent killed by a plain signal while its released call's stream is open: … committed" therefore holds for an agent process that is not the run's primary (the together test kills the agent's curl, a child of the primary), and not when the primary itself dies. D-196 says the bound ends "when the supervisor ends", so the build follows it, but the row and that sentence disagree. Open, below.

**Open for the owner** (kept as built, not decided here):

1. **`append` with a registered `pending` token (D-240 against D-157).** *Answered by the owner on 21 December 2026: "append takes the token's class, as built", reading (a). Recorded in D-240's row; no code changed.* D-240 says "`append` is `final`, as D-157's bare `/append` is". In D-157, bare `/append` names no class for a registered call, whose token's class applies; `final` is for a plain call. Built (a): `append` takes the token's class for a registered call, and is `final` only for a plain call; only `append_final` and `append_pending` refuse a token of another class. The other reading (b): `append` is always `final`, and a `pending` token on it is refused. A one-line change; under (b) the server's test `a_pending_call_is_accepted_on_go_then_committed_on_go_after_the_commit_delay`, which uses `append` with a `pending` token, would change. The together tests use `append_pending` for `pending` calls and `append` only with `final` tokens, so they hold under either reading.
2. **`kh-mcp-receiver` copies `kh-receiver`'s private check loop** (`obtain_go`, `ask`, sending the outcome) instead of `kh-receiver` exporting it. D-198 says it uses `kh-receiver`'s library. *Answered by the owner on 21 December 2026: "Export kh-receiver's check loop and have kh-mcp-receiver use it; the kh-receiver binary's behaviour and tests stay unchanged." Built:* `crates/kh-receiver/src/check.rs` (new, public) holds `Checker` with `obtain_go`, `ask`, `commit` (check at the last step, carry the effect out within the go validity, ask again when the go ran out) and `send_outcome`, moved out of `receiver.rs`; both servers call it, and the copy in `kh-mcp-receiver`'s `server.rs` is deleted. The two copies differed in four places, each now given by the caller, so that neither server's behaviour changed: (a) what an event is written with (`kh-mcp-receiver` adds `jsonrpc_id`); (b) cancellation, which only `kh-mcp-receiver` has: it is asked before each try and just before the append, and `kh-receiver` passes "never"; (c) the effect, appending the body or `arguments.line`, under each server's own lock and checks; (d) the name its log lines begin with. A check that aborts is `kh_receiver::check::Aborted(reason)`, which each server turns into its own `Finish`. A refactor, so no test was written to fail first. `cargo test -p kh-receiver` passed 93 before and 93 after, no `kh-receiver` test changed; `kh-mcp-receiver`'s passed 68 (1 ignored) before and after (WSL). Still copied, outside the check loop and not asked for: `decoy_dir` (its message names the program), `same_secret`, `class_name`, `body_sha256`, the reading of the two credentials, and the event log's opening and line format.
3. **The throttle's queue-full answer on an MCP route (D-199 against D-189).** D-199 makes every refusal on an MCP route a JSON-RPC error with 403; D-189 answers a call beyond the queue with 429 and `retry-after`. Built at first: today's providers-shape 429 on every route. Options: (a) 403 as D-199 says; (b) a JSON-RPC error body keeping 429 and `retry-after`, proposed by X3a; (c) unchanged. *Answered by the owner on 21 December 2026: option (b); D-199 is amended to except it; D-189 is accepted. Built, test first:* on an MCP route the queue-full answer is HTTP 429 with `retry-after`, `content-type: application/json`, and the body `{"jsonrpc":"2.0","id":<the request's id>,"error":{"code":-31001,"message":"KillHook: this run is throttled at …, and … calls are already waiting at the gate, the most that may wait; this call was not sent. Try again in … s"}}`, the same message as on any route. The id is always known there, since the throttle comes after the classification (item 7). Other routes keep the providers' shape, unchanged. The test, `a_call_beyond_the_queue_on_an_mcp_route_gets_429_as_a_json_rpc_error` in `proxy.rs`, failed first with the providers' body (no `jsonrpc` member), then passed. D-199's row now reads "… HTTP 403, except the throttle's queue-full answer (D-189), which keeps HTTP 429 and `retry-after` with the same JSON-RPC error body …", status "Accepted by the owner on 2026-12-20, provisional until draft 01; amended by the owner on 2026-12-21".
4. **A run that ends with a released MCP call open** (found here; "Learned" above). Options: (a) as built: the supervisor ends with the run and its released MCP calls' connections close, so the server cancels them, outcome 1; (b) when the primary process exits, the supervisor keeps the gate up, refusing new requests, until its released MCP calls' answers end or `--mcp-drain` runs out, then ends. Proposed: (b), since D-83 says "the agent takes no part once its call has passed the gate", and D-196 keeps the connection through the agent's own hang-up for that reason. After a kill nothing changes either way: the server's next check is aborted with reason 20. Not built; the together test covers the agent's process that is not the primary. *Answered by the owner on 21 December 2026: option (b), only when the run ends without a kill; the report and exit status not delayed; bounded by `--mcp-drain`; the first test an agent killed by a plain signal whose released `pending` call is committed; a proposal for how the connection is kept, before building.* Proposed in "A run that ends with a released MCP call open: proposal" below, **D-241, Proposed**. Not built.
5. **A commit delay per call**, from AgentOutlaw's request (D-240's "unclear" point): not built, as before.

**Item X6.** D-222 (X6, being built on `x6-bind-ports`, not on main) will refuse `run --check` when a checked route's port, or the check service's, is in the system's ephemeral range. An MCP route is a checked route, so that refusal covers it. The owner's D-222 applies to every address a checked route or the check service listens on, a second listen address included, and to X3's MCP routes and X4's undo origins; `kh-mcp-receiver`'s own rule (item 28) is its part of it. VioletFish's refusal is not built here. The together tests give the server and the check service fixed loopback ports below the range, so they keep passing when X6 lands; X6's refusal on an MCP route is to be tested after both merge. `mcp_gate.rs` (X3a) starts its stub server and the check service on port 0; with X6 merged, its expected refusal messages may be met by the D-222 refusal first, and it may need X6's helpers for ports below the range.

**Shown failing.** Before the vector files existed, the server's three vector tests, the gate's vector test and the whole-path test failed (no such file). The plain-signal test, whose contained agent sends the placeholder, passed at once. The other together tests failed only because the test, playing the agent, sent no placeholder (above); fixed in the test, they passed at once, since both parts were built. No fix was needed in the gate or the server. Each together row was then shown to fail under a deliberate break, applied to a copy on Aroora alone, one at a time, and reverted:

| Break | Test that failed, and how |
| --- | --- |
| The gate digests the agent's body, not the forwarded one with the token emptied (D-194) | The whole path: the server aborted the call with reason 22 |
| The gate writes the emptied member with a space (D-193) | The gate's vector test: its bytes differ from the vector's |
| A refusal while held in the providers' shape (D-199) | Held: no `jsonrpc` member in the refusal |
| A released MCP call on the run's own client, which a hold shuts (D-196) | SSE through a hold: the server saw a disconnect |
| No drain bound (D-196) | The drain: no `mcp_drain_ended` |
| The test kills the run's primary process, not the agent's curl | Plain signal: the line never came; the server cancelled (see "Learned") |
| The server commits a `pending` call without its step-2 check (D-83) | Both `pending` tests: a wait at step 2 never came; the kill's report listed outcome 0 |
| The server logs no `jsonrpc_id` (D-240) | The whole path: no events carry the id sent |

After them, with every break reverted, `cargo test --workspace` on Aroora passed 520, failed 0, ignored 8, in the default tracking mode and in `KILLHOOK_TRACKING=observed`, with `KILLHOOK_SCHEMA` set; fmt and clippy with `-D warnings` are clean (WSL).

**Not tested:**

- a halt, or a halt's escalation to a kill, with a released MCP call open in a real run (the gate's unit test covers `Proxy::halt`); a kill with a `final` call's stream open (the kill test's `pending` call was already answered);
- the throttle on an MCP route in a contained run: its queue-full answer is tested against the stub server only (open point 3);
- D-195's cut against the real server, which never echoes the token (tested against a stub);
- `--input-required` (D-197) through the gate; the server's own tests cover it;
- the plain credential and `--also-listen` through the gate (the gate always sends the held key);
- an MCP upstream over HTTPS; MCP's OAuth; stdio (not built, D-190); the Tasks extension and revisions before 2026-07-28 against the real server (refused at the gate, unit-tested);
- a go that expires between arrival and append; outcomes never acknowledged; a restart of the server; a half-closing client; an unreadable range file end to end;
- X6's refusal of an ephemeral port on an MCP route (after both merge);
- the time the gate adds to an MCP call: not measured;
- macOS, and `--observed`, which `--check` refuses (D-75).

### A run that ends with a released MCP call open: proposal (D-241, Proposed)

Written on 21 December 2026, after the owner's answer to open point 4: "option (b), only when the run ends without a kill; after a kill the supervisor does not wait. The report and exit status are not delayed, the wait is bounded by --mcp-drain, and the first test is an agent killed by a plain signal whose released pending call is committed. Propose how the connection is kept without delaying the report before building." Nothing here is built.

**What has to be kept, and by whom.** A released MCP call's connection to the server is a TCP connection held by the gate, which is a set of threads inside the supervisor's process (`proxy.rs`, `pass_released`, reading through the second HTTP client, `mcp_agent`, a `ureq` agent). Today, when the run's primary process exits, `supervise_run` kills what is left of the run, writes `run_ended`, returns; `supervise` tells the anchor `finished` with the exit status and the process exits, which closes the connection. The anchor (`vf killhook run`, D-59) waits for the supervisor process to exit (`waitpid`) before it returns that status. So the connection lives exactly as long as the supervisor process, and `vf`'s exit status waits for that process. To keep the connection without delaying `vf`, either the supervisor process outlives `vf`, or the connection is moved to another process that does.

**When it applies.** Only when the run ends without a kill: the primary process exits on its own, or is ended by a signal that KillHook did not send (a plain `kill`, the OOM killer, a crash), and the run's final state is not `killed` or `severed`. A run held, or throttled, when its primary exits counts as ended without a kill. After a kill order, a halt's escalation, or a halt completed by the run's end (D-175, whose report says `killed`), the supervisor does not wait, as today. Under `KILLHOOK_SYSTEMD=1` (D-60) the supervisor is a service's main process, `vf` waits on `systemd-run --wait`, and the service's control group is killed when it exits; that mode is not designed here and keeps today's behaviour in a first build (asked below).

**Options.**

| | Who holds the connection | For | Against |
| --- | --- | --- | --- |
| (a) | **The supervisor itself, staying alive after the run's end, detached from `vf`.** It writes `run_ended` and tells the anchor `finished`, with the exit status and the number of calls still open; the anchor returns that status at once, without waiting for the process to exit; the supervisor carries on alone until its open calls' answers end or their drains run out, then exits | No new process, no new code path for the bytes: the threads already reading the answers carry on unchanged. Works for an HTTPS upstream as for HTTP. The drain bound already exists per call (item 13) | A supervisor process that outlives its `vf`, re-parented to the nearest subreaper above `vf` or to init. It must let go of `vf`'s terminal and pipes, and be visible and killable by the user (below) |
| (b) | **A detached drainer process,** `killhookd __drain`, to which the supervisor hands each open upstream socket (inherited across `exec`, or by `SCM_RIGHTS`) before it exits as today | The supervisor's life is unchanged; the drainer is small and plainly named in `ps` | `ureq` does not give up the socket of a response in progress, nor the bytes it has buffered; a TLS session cannot be handed over at all. It needs the gate's MCP client replaced by one of VioletFish's own, plain HTTP only, or HTTPS upstreams left out. The drainer must find where the answer ends by itself |
| (c) | **The check service relays released MCP calls,** so that the connection never belonged to the run | The connection outlives any run, and the check service already outlives runs | The check service, which holds the Warden key, would carry agent bodies and held keys on the data path; a much larger change to what D-78 and D-110 built, and to the threat model (item X4's probe is about that service's environment). Out of proportion to the problem |

**Proposed: (a).** In detail:

1. *Order at the run's end, unchanged up to `run_ended`.* The primary exits; the supervisor kills and reaps what is left (`kill_tree`, `reap_children`), as today, so no process of the agent remains; it tells the proxy to refuse every new request and to close every connection except released MCP calls' (`Proxy::halt` already does both, since D-196 keeps those calls on their own client); it writes `run_ended`, which gains one member, `mcp_open`, the number of released MCP calls whose answers have not ended (0 when none). Only then does anything new happen.
2. *No wait when nothing is open, or after a kill.* With `mcp_open` 0, or a final state `killed` or `severed`, the supervisor exits as today, closing what is open (after a kill the server sees a disconnect of a call whose next check is aborted with reason 20 anyway).
3. *The report and the exit status are not delayed.* Otherwise the supervisor sends the anchor `{"finished": true, "exit": <status>, "draining": <n>}` and closes the pipe. The anchor, on `draining`, stops waiting for the supervisor process and returns the exit status at once; `vf` prints one line to standard error, `violetfish: <n> released MCP call(s) still open; killhookd (pid <p>) keeps their connections until they end, at most <s> s (--mcp-drain, D-241)`, and exits with the agent's status, as today. The time from the primary's exit to `vf`'s exit grows only by the anchor reading one more member.
4. *Detaching.* Before it sends `finished`, the supervisor points its standard input, output and error at `/dev/null` (`dup2`), so that a shell pipe or a `$(…)` that reads `vf`'s output sees its end when `vf` exits, not when the drain ends; it drops the control socket's listener (the socket file is already removed at the run's end, and so is the run record), and keeps only the threads of the open calls. It stops ignoring SIGTERM, SIGINT and SIGHUP, which it ignores during the run so that terminal signals reach the agent, not it (D-59); with no agent left there is nothing to protect, and a plain `kill <pid>` must end it.
5. *The bound.* Each call's drain is counted from its release, as built (item 13), so no call is kept longer than `--mcp-drain` (default 300000 ms) after its release, and the supervisor exits at the latest `--mcp-drain` after the run's end. A timer thread enforces that last bound by exiting the process, in case a thread is stuck. Nothing else keeps it alive: when the last open call's answer ends or its drain runs out, it exits with the same status it gave the anchor.
6. *Logged,* in the audit log, VioletFish's own entries, never holding a token: `mcp_drain_started {name, pid, calls: [call_id…], until, at}` when it detaches; for each call, the existing `mcp_drain_ended` when its drain runs out, and a new `mcp_drained {call_id, name, at}` when its answer ends within it; and `mcp_drain_exit {name, pid, at}` as it exits. The check service's index ignores them, as it ignores the other two (item 12). The call's outcome reaches the audit log from the server, through the check service, as for any call.
7. *Accounting.* On Linux the detached supervisor is re-parented to the nearest subreaper above `vf` (a user's systemd, a terminal multiplexer) or to init; it has no children, since the agent's processes were all killed and reaped before. It holds no name state, no latch and no control socket, so `vf killhook status` does not list the run, an order to the name finds no run, and a second run with the same name may start at once and runs as any other: its own supervisor, its own proxy port, its own calls. A kill or hold of the name issued meanwhile still reaches the drained calls where it matters, at their next check: the check service answers from the name's latch, not from the run. Proposed as well: a drain record, `drains/<run id>.json` beside the run records, holding `{pid, start time, name, run_id, calls, until}`, written at detaching and removed at exit, so that `status` can print "draining: <n> MCP calls, until <time>, pid <p>"; a record whose pid is gone, or has another start time, is stale, ignored and removed. Without it the process shows only in `ps`, as `killhookd`.
8. *If the machine's user kills it,* by any signal: its connections close, the server treats them as cancellations, and the calls end aborted, outcome 1, `cancelled: true`, which is today's behaviour, and a restriction only. No report is written and nothing is latched: the agent is gone, so there is nothing to fail closed, and no anchor is watching it. `mcp_drain_exit` is not logged then, so a `mcp_drain_started` without it says the drain was cut short.

**What this changes in decisions.** D-196's "the bound also ends when the supervisor ends" becomes "… ends when the supervisor ends; a supervisor whose run ended without a kill stays, detached, until its released MCP calls' answers end, bounded by `--mcp-drain` (D-241)". D-59 is unchanged in what it guards (a run does not outlive its supervisor); it gains the case of a supervisor that outlives its run and its `vf`, holding nothing of the agent. `run_ended` gains `mcp_open`. No record of the draft changes.

**The first test, as the owner asked (description only, not written).** In `mcp_together.rs`, contained on Linux, with `kh-mcp-receiver` and the check service on fixed loopback ports below the ephemeral range: the run's primary process is the agent itself, a shell that writes its own pid to a decoy file and then sends one `tools/call` of `append_pending` through the gate on a `pending` route, answered as SSE. The test stops the check service (SIGSTOP to the process it started) so that the call's step-1 check is open, waits for `call_released`, then sends SIGKILL to the agent's pid, which it read from the file. It expects: `vf` exits within 2 s of the kill, well inside `--mcp-drain`, with status 137, and `run_ended` is in the audit log with `mcp_open` 1, both before the check service is let go; then the test continues the check service (SIGCONT); the server sees no disconnect (no `cancelled` event), gets go at step 1, answers "accepted", holds for its commit delay, gets go at step 2 and appends the line; the call's outcome is 0, committed, in the audit log; `mcp_drained` is logged for it; and the detached supervisor's pid, from `mcp_drain_started`, is gone soon after, by itself. Its pair, to show the condition: the same, but the run is killed by a KillHook kill order instead of a plain signal: `vf` exits as today, `mcp_open` is 1 but no drain starts, and the call ends aborted (reason 20, or cancelled) with nothing appended. Today's build fails the first test where part 5's probe found it: the server cancels the call when the supervisor exits. Not committed even as `#[ignore]`: the log entries and `mcp_open` it reads are this proposal's, and it can only run on Aroora, which was unreachable when this was written.

**Asked of the owner.** (1) Option (a), as detailed, or (b) or (c). (2) The drain record and its line in `status`: wanted, or `ps` and the audit log enough? (3) A run that is halting when its primary exits (D-175 reports it `killed`): no drain, as proposed, or a drain bounded also by the halt's deadline? (4) Under `KILLHOOK_SYSTEMD=1` (D-60): today's behaviour in a first build, as proposed, or designed now?

## Open questions, with proposals

Each has a proposed decision. None is built until the owner decides.

| # | Question | Options | Proposed |
| --- | --- | --- | --- |
| Q1 | Where is an MCP call intercepted? | (a) Streamable HTTP at the gate; (b) also stdio, with the supervisor starting the server outside the sandbox; (c) also stdio inside the sandbox | (a). stdio inside the sandbox cannot be checked (§12.1, §12.8) and is covered at its HTTP egress. A stdio server outside it goes behind an operator's adapter. (b) waits until there is a reason for a supervisor-owned server that outlives the run. **D-190** |
| Q2 | How is an MCP call's class set? | (a) per route; (b) per tool, `--check <route>:<tool>=<class>`; (c) from tool annotations | (a) until grants exist; (b) with draft 01's tool grants; never (c). **D-191** |
| Q3 | Which MCP requests are "calls" that need a token (§8.4, §8.7)? | (a) `tools/call` only; (b) every request; (c) `tools/call`, `resources/read` and `prompts/get` | (a), with an allow-list of other requests passed untokened and everything else refused. **D-192** |
| Q4 | MCP over HTTP: the header field, `_meta`, or both? | (a) `_meta` only; (b) header only; (c) both, the same token | (a): it is the form the draft gives for MCP, and the only one that works on stdio. **D-193** |
| Q5 | What is digested when the token is inside the body? | (a) the body as forwarded with the token's value emptied; (b) a canonical JSON form of the call's parts; (c) the body with `_meta` removed | (a): exact bytes, D-73's function unchanged, no canonical form needed. **D-194** |
| Q6 | Does an MCP disconnect cancel a released call? | (a) the gate keeps a released call's connection through the agent's hang-up and through hold, halt and kill, bounded by `--mcp-drain`; (b) the same, but the agent's own hang-up passes through; (c) as today, D-146 closes everything | (a): the verdict alone stops a released call, as D-83 has it for HTTP. **D-196** |
| Q7 | What outcome has a call answered `input_required`? | (a) 1 aborted; (b) none, so "unknown"; (c) a new outcome in the draft | (a) for now. **D-197** |
| Q8 | The Tasks extension | (a) refused at the gate; (b) `tasks/get` and `tasks/cancel` passed, `tasks/update` given a token | (a) until designed with X4's `leased` and `compensable`. **D-192** |
| Q9 | Which MCP revisions does the gate accept? | (a) 2026-07-28 only; (b) also 2025-11-25, with sessions, the GET stream and client responses passed | (a). Under (b), a client's answer to a server's elicitation changes a released call with no token. **D-192** |
| Q10 | The reference server: where? | (a) a new crate using `kh-receiver`'s library; (b) an `/mcp` endpoint inside `kh-receiver` | (a): `kh-receiver` is left as the benchmark uses it. **D-198** |
| Q11 | Gate refusals and metering on an MCP route | the shape of a refusal; whether MCP requests count against a budget | A JSON-RPC error with the request's `id`, code `-31001`, HTTP 403. Not metered: refused only while held. **D-199** |

## Questions for the draft

For killhook/killhook. Each is answered here only provisionally:

1. **The digest when the token is in the body** (D-194). §8.4 digests "its method, target and body", and in MCP the token is in the body. Which bytes are digested? This design's answer: the body as forwarded, with the token's value emptied. The draft could instead define a canonical form, or carry the token in the header field whenever MCP runs over HTTP.
2. **Which MCP messages are calls** (D-192). Does §8.7's "a call made with such a credential" mean every JSON-RPC request made with the credential, or only `tools/call`? And are reads (`resources/read`, `prompts/get`) calls?
3. **Header or `_meta` for MCP over HTTP** (D-193). Streamable HTTP is both HTTP and MCP. Which form applies, and must a receiving system refuse the other?
4. **"The `_meta` member of the request".** In MCP a request's `_meta` is `params._meta`, and a JSON-RPC request has no top-level `_meta`. The draft could say `params._meta`, and that the value is the compact JWS as a string. Section 13 might also list the `_meta` key beside the HTTP field it expects to register.
5. **Cancellation of a released call** (D-196). MCP makes a client's disconnect a cancellation. Can an agent, or a gate, cancel a released call at the receiving system, and does a hold that closes connections turn "wait" into an abort? The draft says the agent "takes no part" in the check (§8.5), but not whether its cancellation counts.
6. **A call that ends asking for input** (D-197). Under MCP's multi round-trip requests a `tools/call` can end with no effect, and the retry is a new call. Which outcome does the first report? Table 13 has no "not carried out".
7. **Calls whose work outlives their answer** (Tasks). A task handle returns before the work is done, and `tasks/update` changes it later. Is input sent to released work a new call that needs its own token?
8. **The class of an MCP call.** A server offers many tools. The draft classes an action "when the capability is granted" (§8.3); with tool grants not yet specified, should the class be carried per tool in the grant, and may a gate ever use a server's own tool annotations?
9. **A stdio server inside the agent's location.** §8.2 says every call to an external system passes the gate. A stdio MCP server started by the agent is not external: it runs inside the agent's sandbox. The draft could say that such a server is part of the location, that its own outbound calls are what the gate sees, and that a stdio server that must be checked runs outside the agent's confinement.

## What this design does not do

- No code and no tests in this round.
- No stdio interception, no stdio-to-HTTP adapter, and no supervisor-started MCP server.
- No Tasks extension, and no MCP revision before 2026-07-28.
- No per-tool classes: they wait for grants (draft 01).
- No MCP OAuth flow: the credential is a static bearer key the operator provisions, held by the gate.
- No change to the wire records, the check service, the Warden key, the release record or reports.
- Not on macOS, and not with `--observed` (D-75 stands; item X5 is separate).

## Decisions proposed

D-190 to D-199, all Proposed, in `docs/DECISIONS.md`:

| # | In short |
| --- | --- |
| D-190 | MCP calls are intercepted over Streamable HTTP at the existing gate, not over stdio |
| D-191 | `--mcp <route>` with `--check <route>=<class>`: one class for every `tools/call` on the route; annotations never used |
| D-192 | Only `tools/call` gets a token; an allow-list of other requests passes untokened; everything else is refused, including batches, responses, notifications, `tasks/*`, the tasks capability and revisions other than 2026-07-28 |
| D-193 | The token is the compact JWS as a string at `params._meta["dev.killhook/call-token"]`, spliced in as the first member; no header field on MCP routes; an agent-supplied key is refused |
| D-194 | The digest is D-73's over the body as forwarded with the token's value emptied |
| D-195 | The gate cuts a response that holds the token's string |
| D-196 | A released MCP call's upstream connection is kept through the agent's hang-up and through hold, halt and kill, up to `--mcp-drain` (default 5 minutes) |
| D-197 | A `tools/call` answered `input_required` gets outcome 1, aborted; its retry is a new call |
| D-198 | The reference receiving MCP server is the crate `kh-mcp-receiver`, using `kh-receiver`'s library and no KillHook crate, decoy-only |
| D-199 | Refusals on an MCP route are JSON-RPC errors (code `-31001`, HTTP 403, but 429 with `retry-after` when a throttle's queue is full, amended 2026-12-21); MCP requests are not metered as model calls |
| D-240 | Added 21 December 2026, Proposed, from AgentOutlaw's D-36: `kh-mcp-receiver` logs each call's JSON-RPC id and `monotonic_ns` on every event, takes a plain credential whose call's class is named by its tool, and listens on named addresses beside loopback. Amends D-198 |
| D-241 | Added 21 December 2026, Proposed, from the owner's answer to part 5's open point 4: a supervisor whose run ended without a kill stays alive, detached from `vf`, holding only its released MCP calls' connections until their answers end or `--mcp-drain` runs out; `vf`'s exit status and `run_ended` are not delayed. Amends D-196 |
