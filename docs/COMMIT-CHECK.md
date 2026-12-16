# Commit check for released calls: design before building

Written 16 December 2026, before any code, for the owner's review. It designs a reference implementation of Section 8 of the KillHook draft, "Commit Check for Released Calls", as it stands at [killhook/killhook 26b22b5](https://github.com/killhook/killhook/commit/26b22b5). Section numbers below are that commit's. No code is written until the owner accepts this document.

The draft says Section 8 "is specified but has not yet been implemented by the authors", and lists its default times as provisional until implementations are measured (Appendix B). This implementation is meant to show that the section can be built as written, find where it cannot, and measure its times.

## The owner's conditions

1. The reference receiving system is a separate program. It talks to the Warden only over the wire, with the records in the upstream schema, and shares no code with the supervisor that could hide a gap in the draft.
2. The wire format is upstream's. Where the draft leaves something open and a choice is needed to build, the choice is recorded in `docs/DECISIONS.md` as provisional and listed as a question for the draft. It is not the specification.
3. Item S comes first: reports carry `id`, `basis` and `window_ms` before `calls` is added to them. The owner decides S.
4. This document first. No code until the owner accepts it.
5. Failing test first, one item at a time, decoys only, no real credential or real service in any test.
6. The measured times for go, wait and abort are recorded, so that the draft's default times can be checked against them.

## Summary

| Part | Design in short |
| --- | --- |
| The gate (§8.2) | The run's existing model proxy. A route the operator names with `--check <route>=<class>` becomes checked: each call on it gets a call token on its way out. A checked route needs a held key, so the agent holds only a placeholder |
| The Warden's key | One Ed25519 key per machine, in KillHook's state directory, apart from the operator's key. A contained agent cannot read it. The supervisor signs call tokens with it, and the check service signs verdicts with it |
| The check address (§8.5, §8.7) | A new long-lived command, `vf killhook check-service`, at a fixed loopback address. It answers from the latches on disk, so it gives the right verdict after a run has ended, including after a kill |
| Verdicts (§8.5) | No latch: go. Held: wait. Killed or severed: abort, reason 20. A first check after the token's `expires_at`: abort, reason 21. Throttle and halt are not built (D-19) |
| Outcomes (§8.6) | Received at the check address and written to the audit log. `calls` in reports waits for item S |
| The reference receiving system | A separate crate and binary, `kh-receiver`, sharing no code with KillHook's crates. Its one action writes a line in a decoy directory. It honours tokens as §8.4 to §8.7 require |
| Action classes (§8.3) | `pending` and `final` are built. `leased` and `compensable` are refused at start with "not implemented" |
| Open issues in the draft | Three provisional choices: checks and outcomes carried by HTTP `POST`; the action digested over method, request target and body; a verdict bound to its check through `ext` and the connection it came on |
| Platform | Linux, contained runs only, as for held keys |

## What exists, and what is missing

The run's model proxy (`crates/killhookd/src/proxy.rs`) is a gate for some calls already. It forwards the agent's calls to the two providers and to any service the operator adds with `--upstream <name>=<url>`. With `--key-env` it holds the real key and the agent gets a placeholder (D-54), which is what §8.2 asks of the gate. A name's standing is already on disk: every hold or kill, from an operator, a breaker or a lost supervisor, leaves a latch (`crates/killhookd/src/latch.rs`).

Missing:

- **A Warden key.** Supervisors sign nothing today. Orders and resets are signed by operators. Reports are not signed, which item S also concerns. Call tokens and verdicts must be signed by the Warden.
- **A stable check address.** There is one supervisor per run (D-21), on a random loopback port. A receiving system registers the check address once, when the credential is provisioned (§8.7), and after a kill the run's supervisor is gone.
- **A receiving system.** None exists that honours call tokens.
- **Action classes, outcomes, and `calls` in a report.**

## The parts

### 1. The gate: checked routes

A new `run` option, `--check <route>=<class>`, marks an existing route as checked, with the action class its calls have. It is repeatable, one per route. For each call on a checked route, the proxy:

1. refuses it, as for any call, when the run is held or killed;
2. builds a call token (§8.4): `type` "call", `v`, `id` (a new call identifier), `name` (the run's or child's name), `digest` (see D-73), `class`, and `expires_at` 30 seconds on;
3. signs it with the Warden key, as a compact JWS like orders;
4. forwards the call with the token in the `KillHook-Call-Token` header field, and the held key in place of the placeholder;
5. records the call as released, in the audit log, with its identifier, class and digest.

The agent never sees the token: the proxy adds it on the way out, and the response is passed back without it.

A checked route needs a held key for that route. With `--observed`, or off Linux, the agent could read its supervisor's environment or KillHook's state directory, so `--check` is refused there, as `--key-env` is (D-54). Today a held key is put in only on the two providers' routes; on a checked route it goes in the `authorization` header, where the agent sent the placeholder.

`--check` on the `anthropic` or `openai` route is refused: those services do not check tokens, so the check would promise what it cannot do.

`final` (§8.3): the draft asks the gate to apply "its strictest rule" to a final action before release, "a longer hold, a tighter rule, or approval by a person". Proposed: the proxy holds each final call for one go-validity period (500 ms) before release, and releases it only if the run is still not held or killed at the end. Approval by a person is out of scope for a first build.

### 2. The Warden key

One Ed25519 key per machine, created on first use under KillHook's state directory (`warden/key`, mode 0600), apart from the operator's key (D-30). `run` already refuses any scope that would expose the state directory to the agent (D-28), so a contained agent cannot read it. `vf keys show --warden` prints its public part, to register at a receiving system with the check address.

A key per run would have to be registered again for every run, which §8.7 rules out ("No separate enrolment is involved").

### 3. The check address: `vf killhook check-service`

A new command that runs until stopped, at a loopback address the operator gives (`--listen 127.0.0.1:<port>`). The operator starts it once, before any checked run, by hand or as a user service. It reads the latches on every check and keeps no state of its own about runs. It keeps one record per call identifier it has checked, under the state directory until the call's wait limit has passed, so that it can tell a first check from a later one. So:

- it answers about a run that has ended, and gives abort with reason 20 after a kill, not silence;
- if it is not running, receiving systems get no answer and abort with reason 24, which §12.8 calls the intended direction of failure.

It is the one place that answers checks, so it is a long-lived process in a design that otherwise has none (D-21). It signs verdicts and writes to the audit log, and does nothing else.

Its answers, from the latches covering the token's `name`:

| Latch covering the name | Verdict | Draft |
| --- | --- | --- |
| None | 0 go | "none: go" |
| `held` | 1 wait | "hold: wait" |
| `killed` or `severed` | 2 abort, reason 20 | "kill: abort, reason 20" |
| None, but this is the first check for the call and the token's `expires_at` has passed | 2 abort, reason 21 | §8.4: `expires_at` "limits when the token may first be presented" |

Reasons 22 (mismatch), 23 (duplicate) and 24 (no answer) are found by the receiving system, which alone has the action and its own history; the check service never gives them. A check whose token does not verify under the Warden key gets HTTP 400 and no verdict, so the receiving system treats it as no answer.

Throttle and halt are not built (D-19), so their rows of the table never apply here.

### 4. Outcomes

The receiving system sends one outcome for each call (§8.6) to the check address. The check service writes it to the audit log. A released call with no outcome is "unknown". Adding `calls` to reports waits for item S (condition 3). Until then, a released call's fate is in the audit log only.

### 5. The reference receiving system: `kh-receiver`

A separate crate, `crates/kh-receiver`, building a separate binary. It depends on no KillHook crate, not even `killhook-proto`, so that it reads the records only as the schema and the draft describe them. Where it needs a constant, such as the protocol version, it has its own copy.

It takes its registration at start: the Warden's public key, the check address, and the credential it accepts, a random string the test generates. Its one action is `POST /append` with a body, which appends the body as a line to a file in a decoy directory, a directory holding `.killhook-decoy`. It refuses to start on any other directory.

What it does:

- refuses a call made with its credential that carries no call token, or one that does not verify (§8.7);
- refuses a call whose method, target and body do not match the token's `digest` (abort, reason 22);
- treats a call identifier seen again with the same content as a retry: it does not append a second time, and returns the result it recorded or that the call is in progress; with different content, abort, reason 23;
- checks at the last step before appending, and appends only within 500 ms of a go; after that it checks again;
- on wait, keeps the prepared line and checks again, up to the wait limit of 5 minutes from its first check (then abort, reason 21);
- retries an unanswered check up to three times, then aborts with reason 24;
- for `pending`: holds the line until a second step's check gives go, so that a hold or kill between preparation and commit stops it;
- after acting, sends the outcome: committed, aborted, or indeterminate when it got a go and cannot say whether the line was written.

Its wait limit, go validity and retry count are options, so that tests can shorten them. The defaults are the draft's.

## Provisional choices where the draft is open

The draft leaves these open (Appendix B). Each is needed to build, and each is recorded as provisional in `docs/DECISIONS.md` and listed in the report as a question for the draft. None is the specification.

- **D-72, how a check and an outcome are carried.** Each is an HTTP `POST` of the JSON object to the check address, a URL, with `content-type: application/json`. The verdict is the response body, a compact JWS, with status 200. An outcome is answered with status 204 and no body.
- **D-73, how the action is serialised before it is digested.** The bytes digested are the method, a line feed, the request target exactly as the receiving system receives it (path and query), a line feed, then the body as sent. SHA-256 over those bytes, encoded as base64url without padding, which gives the draft example's 43 characters. Header fields are not included. The gate digests the target it forwards to, not the agent's `/<route>/...` path.
- **D-74, how a verdict is bound to its check.** A receiving system accepts a verdict only as the response to its own request on the same connection. The verdict also carries, in `ext`, the SHA-256 of the exact check body it answers and the time it was issued, under one member named with a reversed domain name VioletFish controls. The receiving system refuses a verdict whose check hash differs, or that was issued more than the go validity before it arrived. The check record has no `ext` member in the schema, so the binding has to sit on the verdict.

## Choices for the owner

Proposed, for the owner to accept or change:

- **D-75.** The commit check is Linux-only and for contained runs only, and each checked route needs a held key: `--check` is refused with `--observed`, off Linux, and without `--key-env` for that route.
- **D-76.** `--check` is refused on the `anthropic` and `openai` routes.
- **D-77.** One Warden key per machine, under the state directory, apart from the operator's key.
- **D-78.** `vf killhook check-service` is the check address: one long-lived process per machine, answering from the latches. This adds a long-lived process beside D-21's one supervisor per run, and does not replace it.
- **D-79.** `pending` and `final` are built. `leased` and `compensable` are refused with "not implemented": a lease needs renewal, and an undo is a new call that the Warden issues under its own authority (§8.3), which is its own item.
- **D-80.** A final call is held at the gate for 500 ms before release, and released only if the run is still not held or killed.
- **D-81.** Until item S is done, outcomes go to the audit log only, and reports do not change.
- **D-82.** The reference receiving system is the crate `kh-receiver`, with no KillHook crate as a dependency, and acts only on a decoy directory.

New dependency: `sha2`, for SHA-256. It is already in `Cargo.lock` through `ed25519-dalek`, so nothing new is downloaded. `kh-receiver` uses `ed25519-dalek`, `sha2` and `serde_json`, and no HTTP crate: like the proxy, it speaks plain HTTP/1.1 over loopback.

## Tests, each written first and shown failing

All on Linux, contained, against `kh-receiver` on loopback, with random credentials and decoy directories only.

| Test | Shows |
| --- | --- |
| A call on a checked route reaches the receiver with a token the receiver verifies, and the line is appended | the gate, the token, the digest, go |
| The agent's request and the response it gets contain no token | §8.4, "The agent MUST NOT be able to read it" |
| A call with the credential and no token, or a token signed by another key, is refused by the receiver | §8.7 |
| A body changed after the gate is refused with reason 22 | the digest |
| The same call identifier with the same content is not appended twice; with other content it gets reason 23 | §8.5, retries |
| A `pending` call prepared, then the run held: wait until reset, then committed | wait |
| A `pending` call prepared, then the run killed: abort with reason 20, nothing appended | abort |
| The check service stopped: the receiver aborts with reason 24 after three tries | silence means abort |
| A first check after `expires_at`: abort with reason 21 | token expiry |
| The wait limit reached while held: abort with reason 21 | the wait limit |
| A `final` call is not released while the run is held during its 500 ms | D-80 |
| Each outcome is in the audit log, with its call identifier; a call with no outcome is recorded as unknown | §8.6 |
| `--check` with `--observed`, off Linux, without a held key, on `anthropic`, or with `leased` is refused before the agent starts | D-75, D-76, D-79 |

## Measurements (condition 6)

Measured on Aroora, after the AgentOutlaw table run ends, and on the Linux CI runners. Each figure is over at least 200 calls and is given as median, 95th percentile and maximum:

- **go:** from the receiver sending a check to having the verdict, with no latch;
- **wait:** the same, with the run held; and from the hold's order being issued to the first wait the receiver gets;
- **abort:** the same, with the run killed; and from the kill's order being issued to the first abort the receiver gets;
- **the go window (§12.8):** how often an order issued after a go still lets the effect be committed, and by how much it was late;
- **the gate's added time:** a call through a checked route against the same call through an unchecked one.

They go in this document, beside the draft's defaults: go valid for about 500 ms, token expiry 30 s, three tries, a 5-minute wait limit.

## What this does not do

- No `calls` in reports until item S. The draft's open question of whether an unknown, indeterminate, partial or undo-failed outcome makes a report "severed" is not answered here.
- No undo, no leases, no approval by a person.
- No MCP: the gate is the HTTP proxy, so a token is carried only in the HTTP header field. The `_meta` form of §8.4 is not built.
- No registration exchange: `kh-receiver` takes its registration as start-up options, which §8.7 leaves to each receiving system.
- No receiving system other than the reference one. A real service honours tokens only if it implements §8.4 to §8.7.
- Not on macOS, and not with `--observed`.

## Questions for the draft

From building this, for killhook/killhook. Each is answered here only provisionally:

1. How a check and an outcome are carried (D-72).
2. The exact bytes digested (D-73): whether header fields count, and which request target, since a gate that rewrites the path sees a different one from the receiving system.
3. How a verdict is bound to its check (D-74). The check record has no `ext`, so the binding can only go on the verdict.
4. Which reasons the Warden gives, and which the receiving system gives. §8.5 lists the reasons without saying who finds each.
5. What the Warden answers for a token that does not verify. No reason fits, and silence leads to reason 24, "no answer", which misnames it.
6. What "first presented" means for `expires_at` when the receiving system holds a call before its first check.
