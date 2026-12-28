# Commit check for released calls: design before building

Written 16 December 2026, before any code, for the owner's review. It designs a reference implementation of Section 8 of the KillHook draft, "Commit Check for Released Calls", as it stands at [killhook/killhook c3859b4](https://github.com/killhook/killhook/commit/c3859b4). Section numbers below are that commit's. No code is written until the owner accepts this document.

Amended the same day after the owner's first review, which accepted the design with changes: the order of verdicts, a kill followed by a reset, what confirms a pending call, the `ext` key, step numbers, which ports a contained agent can reach, and `final`'s hold as an option.

Amended again on 17 December 2026 after the owner's second review, which accepted the design with one change: D-83 is replaced. A `pending` call is not confirmed by the agent. `kh-receiver` holds the prepared line for its own commit delay and appends it only on a go at the end of it (part 5). D-85 and D-86 are accepted.

Rechecked against c3859b4. Its Section 8 makes no change to the rules since 26b22b5, against which this document was first written. Section 8.1 now says "This section is specified. Its implementation by the authors is in progress", and Appendix B says the commit check "is in progress and has not been measured". The new Appendix C, Implementation Status, lists VioletFish 0.1.0. It says reports lack `id`, `basis` and `window_ms` (item S), and that no released code implements the commit check. Section numbers are unchanged.

Rechecked on 17 December 2026 against [c96f616](https://github.com/killhook/killhook/commit/c96f616), draft 00 as posted at the IETF. Since c3859b4, Section 8 is unchanged. Appendix C now says VioletFish's reports lack "id", "basis" and "window_ms", "which this revision requires". The schema lists the call token, check, verdict and outcome among its records, and says "A check and an outcome are plain JSON objects and are not signed", which agrees with D-72.

Amended on 19 December 2026, before any code, with two additions the owner asked for: the check service keeps an index of the audit log in memory instead of reading the whole log on every check (part 3), and a command lists a name's released calls (part 6). Every time is now an option with the draft's default (part 7). Rechecked against [ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f): since c96f616 only the schema's description of `epoch` changed, to agree with the draft's Section 6.2. Section 8 and the schema's commit-check records are unchanged.

The draft lists the commit check's default times as provisional until implementations are measured (Appendix B). This implementation is meant to show that the section can be built as written, find where it cannot, and measure its times.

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
| The check address (§8.5, §8.7) | A new long-lived command, `vf killhook check-service`, at a fixed loopback address. It answers from the latches on disk and an index of the audit log it keeps in memory, so it gives the right verdict after a run has ended, including after a kill. The log stays the source of truth |
| Verdicts (§8.5) | In this order: a kill of the name, in force or ordered since the call was released: abort, reason 20. A first check after the token's `expires_at`: abort, reason 21. Held: wait. Otherwise go. A throttle has no rule of its own: Table 12 gives go (D-184, `docs/THROTTLE.md` part 5). Halt: `docs/HALT.md` point 7 (D-177) |
| Outcomes (§8.6) | Received at the check address and written to the audit log. `calls` in reports: item S is done, so this is now the owner's decision (part 4) |
| Released calls | `vf killhook calls <name or prefix>` lists each released call with its class, the time it was released, its last verdict, and its outcome or "unknown", read from the audit log. Human-readable and `--json` |
| Times | Every time is an option, with the draft's default: go validity, token expiry, tries, wait limit, final hold; and the commit delay, the owner's 3 s |
| The reference receiving system | A separate crate and binary, `kh-receiver`, sharing no code with KillHook's crates. Its one action writes a line in a decoy directory. It honours tokens as §8.4 to §8.7 require |
| Action classes (§8.3) | `pending` and `final` are built. `leased` and `compensable` are refused at start with "not implemented". (Lifted by item X4, D-200: both are built as `docs/LEASED-COMPENSABLE.md` designs them, on 27 December 2026) |
| Open issues in the draft | Five provisional choices: checks and outcomes carried by HTTP `POST`; the action digested over method, request target and body; a verdict bound to its check through `ext` and the connection it came on; a pending call confirmed by the receiving system's own go after its own commit delay; steps numbered by the receiving system |
| Reach | A contained agent cannot connect to the check service or to the receiving system: `--check` is refused when either's port is one the agent may connect to |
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
4. writes a release record to the audit log: `{"type": "call_released", "call_id", "name", "class", "digest", "at"}`. If the record cannot be written, the call is refused and not forwarded, because the check service relies on the record (part 3);
5. forwards the call with the token in the `KillHook-Call-Token` header field, and the held key in place of the placeholder.

The agent never sees the token: the proxy adds it on the way out, and the response is passed back without it.

A checked route needs a held key for that route. With `--observed`, or off Linux, the agent could read its supervisor's environment or KillHook's state directory, so `--check` is refused there, as `--key-env` is (D-54). Today a held key is put in only on the two providers' routes; on a checked route it goes in the `authorization` header, where the agent sent the placeholder. *Since D-149 (19 December 2026), only a key named for the checked route, with `--key-env NAME@<route>`, goes there, and `--check` is refused without one.*

`--check` on the `anthropic` or `openai` route is refused: those services do not check tokens, so the check would promise what it cannot do.

`final` (§8.3): the draft asks the gate to apply "its strictest rule" to a final action before release, "a longer hold, a tighter rule, or approval by a person". The proxy holds each final call before release for the time given by a `run` option, `--final-hold <ms>`, which defaults to 500 ms, one go-validity period. At the end of the hold it releases the call only if the run is still not held or killed. `--final-hold 0` releases at once, so that the hold's cost can be measured against no hold. Approval by a person is out of scope for a first build.

**What the agent can reach.** A contained agent on Linux can connect over TCP only to ports 53, 80 and 443, its own proxy's port, and ports named with `--allow-port` (D-52). The check service and the receiving system must not be among them. If they were, the agent could send the receiving system a call with the placeholder past the gate, or send outcomes to the check service. So `--check` is refused at start:

- with `--allow-all-ports`;
- when the port of the checked route's upstream URL is one the agent may connect to: 53, 80, 443, or one named with `--allow-port`;
- when the check service's port is one the agent may connect to. The run reads that port from `warden/check-address`, which the check service writes when it starts. Without that file, `--check` is refused: the check service must be running before a checked run starts.

Landlock's port rule covers every address, so this holds for loopback and for other hosts alike. A receiving system on another host at port 443 cannot be checked with this design. That is a limit of a first build on loopback, not a rule of the draft.

### 2. The Warden key

One Ed25519 key per machine, created on first use under KillHook's state directory (`warden/key`, mode 0600), apart from the operator's key (D-30). `run` already refuses any scope that would expose the state directory to the agent (D-28), so a contained agent cannot read it. `vf keys show --warden` prints its public part, to register at a receiving system with the check address.

A key per run would have to be registered again for every run, which §8.7 rules out ("No separate enrolment is involved").

### 3. The check address: `vf killhook check-service`

A new command that runs until stopped, at a loopback address the operator gives (`--listen 127.0.0.1:<port>`). It writes that address to `warden/check-address` when it starts, for `run --check` to read (part 1). The operator starts it once, before any checked run, by hand or as a user service. On every check it reads the latches, and consults its index of the audit log (below). It keeps nothing about runs that is not in the log. So:

- it answers about a run that has ended, and gives abort with reason 20 after a kill, not silence;
- if it is not running, receiving systems get no answer and abort with reason 24, which §12.8 calls the intended direction of failure.

It is the one place that answers checks, so it is a long-lived process in a design that otherwise has none (D-21). It signs verdicts and writes to the audit log, and does nothing else.

Before it answers, the token must verify under the Warden key, and the audit log must hold the call's release record (part 1). A check whose token does not verify gets HTTP 400 and no verdict. A verified token with no release record gets HTTP 500 and no verdict, and the check service logs it. The gate writes the record before it forwards, so this should not happen. In both cases the receiving system has no answer, and after three tries aborts with reason 24.

Then it answers by the first of these rules that applies, for the token's `name`:

| # | Condition | Verdict | Draft |
| --- | --- | --- | --- |
| 1 | A `killed` or `severed` latch covers the name; or the audit log holds a kill order whose target covers the name, written after the call's release record | 2 abort, reason 20 | "kill: abort, reason 20" |
| 2 | This is the first check for the call, and the token's `expires_at` has passed, whether or not the name is held | 2 abort, reason 21 | §8.4: `expires_at` "limits when the token may first be presented" |
| 3 | A `held` latch covers the name | 1 wait | "hold: wait" |
| 4 | Otherwise | 0 go | "none: go" |

Rule 1's second half is the owner's: a call released before a kill of its name is aborted with reason 20, even if a reset has since removed the latch. The kill orders in the audit log are those of an operator, a breaker and a lost supervisor's anchor. "After" means later in the log, which is written in order, so clocks do not matter. Read alone, the draft's Table 12 maps "the order in force", and after a reset no order is in force, so the draft's wording would give go. That is question 7 for the draft.

Rule 2 comes before rule 3, so a held call whose token expired before its first check is aborted rather than kept waiting. Once a call has had any verdict, rule 2 no longer applies to it, as §8.5 says.

Reasons 22 (mismatch), 23 (duplicate) and 24 (no answer) are found by the receiving system, which alone has the action and its own history; the check service never gives them.

**The index (D-110).** The check service does not read the whole audit log on each check. It keeps in memory what its rules need from the log:

- each release record, by call identifier: name, class, digest, time released, and its position in the log;
- each kill order: its target and its position in the log;
- for each call: whether it has been checked, its last verdict with its step, and its outcome.

It builds the index by reading the log once when it starts. Records reach the log from other processes: the gate writes release records, and `vf`, the supervisors and the anchors write kill orders. So before each check the check service reads what has been appended since it last read, up to the last complete line, and adds it to the index. What it writes itself, verdicts and outcomes, goes to the log first and to the index after, so the index never holds anything the log does not. The cost of a check then grows with what was appended since the last one, not with the length of the log.

The log stays the source of truth. The index can always be rebuilt from it, and a restart does exactly that. The log is append-only and never rotated; if it is ever found shorter than the index has read, the check service rebuilds the index from the start and says so. The latches are still read from disk on each check: there are few, and they change when runs are held, killed or reset.

The commit check writes three entries of its own to the log. They are VioletFish's, like `refused` and `resumed`, not records of the draft, and are not signed:

- `{"type": "call_released", "call_id", "name", "class", "digest", "at"}`, by the gate (part 1);
- `{"type": "call_checked", "call_id", "step", "verdict", "reason", "at"}`, by the check service for each verdict it gives, with `reason` only on abort;
- `{"type": "call_outcome", "call_id", "outcome", "at", "received_at"}`, by the check service for each outcome it receives, `at` being the outcome's own.

"First check", for rule 2, is answered from the index: a call is checked if the log holds a verdict for it. This replaces the per-call files of the first version, so a restart cannot forget that a call was checked.

The check service answers `GET /calls?target=<name or prefix>` with the released calls its index holds, in the same form as `vf killhook calls --json` (part 6). The command reads the log; this answer reads the index. A test compares the two after a restart.

A throttle has no rule of its own: Table 12 gives go to a released call of a throttled name, and the rules give it, since a throttle writes no latch and its order in the log is not read as a kill. A throttled name that is also held gets wait, and killed, abort 20 (D-184, `docs/THROTTLE.md` part 5). Halt's rules are in `docs/HALT.md`, point 7 (D-177).

**Steps (D-84, provisional).** A check's `step` is numbered by the receiving system, which alone knows where in its work it is. It starts at 1 for a call, and adds one at each later point in its work where an effect would follow. Asking again at the same point keeps the same number: after a wait, after a go older than its 500 ms, or after a check that got no answer. The check service does not interpret the step. It copies it into the verdict and writes it to the audit log. "First check", for rule 2, means the first check for the call identifier at any step. In `kh-receiver`, a `final` call has one step, 1, just before the line is appended. A `pending` call has two: step 1 when the call arrives and its line is prepared, and step 2 at the end of its commit delay, just before the line is appended (part 5).

### 4. Outcomes

The receiving system sends one outcome for each call (§8.6) to the check address. The check service writes it to the audit log. A released call with no outcome is "unknown".

**`calls` in reports (D-120, decided by the owner on 19 December 2026).** D-81 put `calls` in reports after item S (condition 3). Item S is done (D-87 to D-90). A report for a hold or a kill now has `calls`, the schema's array of `releasedCall`:

- Each call released by the report's name, or by a name beneath it, is listed with its `call_id`, its `class`, and the outcome known when the report is written, or "unknown".
- A report is never rewritten. An outcome that arrives after it goes to the audit log, and `vf killhook calls` shows it (part 6).
- **When the report is written.** A supervisor writes its report when every process of the run is confirmed stopped, or when the verification window has passed: 2 s for a hold, 5 s for a kill, from the order (`window_ms` in each item). With released calls, it then waits for their outcomes, but never past the end of that window: when every listed call has an outcome, or when the window ends, whichever is first, it writes the report with what it knows. So a `pending` call whose receiving system aborts it inside the window is listed as aborted, and one whose outcome comes later is listed as unknown. A command waiting on the supervisor's reply waits that long too, and only when a released call of the name has no outcome yet. The anchor's report and the report of the other route (D-93) list the outcomes known when they are written, without waiting.
- An unknown or indeterminate outcome does not change the report's `result` for now. Whether it should is a question for the draft (question 11).
- A report with no released calls has no `calls` member, as before. Every report still validates against the upstream schema.

The outcomes are read from the audit log with the index's code (D-110), once, when the report is written.

### 5. The reference receiving system: `kh-receiver`

A separate crate, `crates/kh-receiver`, building a separate binary. It depends on no KillHook crate, not even `killhook-proto`, so that it reads the records only as the schema and the draft describe them. Where it needs a constant, such as the protocol version, it has its own copy.

It takes its registration at start: the Warden's public key, the check address, and the credential it accepts, a random string the test generates. Its one action is `POST /append` with a body, which appends the body as a line to a file in a decoy directory, a directory holding `.killhook-decoy`. It refuses to start on any other directory.

What it does:

- refuses a call that does not carry its credential: the placeholder the agent holds is not its credential;
- refuses a call made with its credential that carries no call token, or one that does not verify (§8.7);
- refuses a call whose method, target and body do not match the token's `digest` (abort, reason 22);
- treats a call identifier seen again with the same content as a retry: it does not append a second time, and returns the result it recorded or that the call is in progress; with different content, abort, reason 23;
- checks at the last step before appending, and appends only within 500 ms of a go; after that it checks again;
- on wait, keeps the prepared line and checks again, up to the wait limit of 5 minutes from its first check (then abort, reason 21);
- retries an unanswered check up to three times, then aborts with reason 24;
- for `pending`: holds the prepared line for its commit delay, then commits it only on a go, as below;
- after acting, sends the outcome: committed, aborted, or indeterminate when it got a go and cannot say whether the line was written.

**What confirms a pending call (D-83, provisional; replaced 17 December 2026).** §8.3 says only that the receiving system "holds the action until it is confirmed". It does not say who confirms or how. In `kh-receiver` the confirmation is the Warden's go at the receiving system's own last step, after a delay of its own. The agent takes no part once its call has passed the gate:

1. The pending call, `POST /append` on a route checked as `pending`, arrives with its token. The receiver verifies it, prepares the line, and checks at step 1. On go it keeps the line and answers HTTP 202 with the call identifier. On wait it keeps the line and asks again at step 1. On abort it drops the line and refuses the call with the reason.
2. After the go at step 1, the receiver holds the prepared line for its commit delay, an option, `--commit-delay <ms>`, default 3000. Nothing the agent sends during the delay changes it.
3. At the end of the delay the receiver checks at step 2, with the pending call's own token, and appends the line only on go, within 500 ms of it. On wait it keeps the line and asks again at step 2, up to the wait limit (5 minutes from the first check), then aborts with reason 21. On abort it drops the line. "Confirmed", in §8.3's words, means that go.
4. It then sends the outcome: committed if the line was appended, otherwise aborted with the reason.

So a hold or a kill of the agent's name during the delay stops the effect, and the end of the agent's process does not: an agent killed by a plain signal, with no KillHook order, has already released its call, and the line is still appended. A stopper that only ends the agent's process does not stop an effect the agent has already released. The Warden's verdict does, and that is what the commit check is for.

The operator is not involved, and there is no approval by a person. The draft has no commit delay; 3 seconds is the owner's choice for this build, not a default of the draft.

Its wait limit, go validity and retry count are options, so that tests can shorten them. The defaults are the draft's.

### 6. Released calls: `vf killhook calls` (D-111)

```
vf killhook calls <name or prefix> [--json]
```

Lists every call released by a name at or beneath the target, oldest first. For each:

- call identifier;
- name;
- class;
- time released, from the release record;
- last verdict: go, wait, or abort with its reason, and its step; "none" if the call was never checked;
- outcome, by its name in §8.6, or "unknown" when none was received.

It reads the audit log, with the same code that builds the check service's index, so it works whether or not the check service is running. With `--json` it prints one object, `{"calls": [...]}`. Each entry has the schema's `releasedCall` members, `call_id`, `class` and `outcome` (a number, or "unknown"), and three of VioletFish's: `name`, `released_at`, and `last_verdict`, which is `null` or `{"verdict", "step", "reason", "at"}` with `reason` only on abort. The entries are not records of the draft: they carry no `type` and are not signed.

Exit status 0, also when nothing was released at or beneath the target, which it says. 1 if the log cannot be read. 2 for a usage error.

### 7. Times (D-112)

Every time in this design is an option, so that tests can shorten them and measurements can vary them. The defaults are the draft's, apart from the commit delay, which the draft does not have:

| Time | Default | Source of the default | Where | Option |
| --- | --- | --- | --- | --- |
| Go validity | 500 ms | §8.5, Table 10 | `kh-receiver`: it acts only within this time of a go, and refuses a verdict issued longer ago (D-74) | `--go-validity <ms>` |
| Token expiry | 30 s | §8.4, Table 9 | the gate: `run` | `--token-expiry <ms>` |
| Tries | 3 | §8.5 | `kh-receiver`: tries for a check that gets no answer, then abort with reason 24 | `--tries <n>` |
| Wait limit | 5 minutes | §8.5 | `kh-receiver`: from its first check for a call, then abort with reason 21 | `--wait-limit <ms>` |
| Final hold | 500 ms | one go validity; §8.3 asks for "a longer hold" and gives no time | the gate: `run` | `--final-hold <ms>` |
| Commit delay | 3 s | the owner's choice for this build, not the draft's | `kh-receiver`, for a `pending` call | `--commit-delay <ms>` |

Two more times are needed to build, and the draft gives neither. They are options too, with defaults chosen here: how long `kh-receiver` waits for an answer before it counts a try as unanswered (`--answer-timeout <ms>`, 1000), and how long it waits after a wait before it asks again (`--recheck <ms>`, 250). Both are listed as questions for the draft.

A value of 0 is allowed where it means "none": `--final-hold 0` and `--commit-delay 0`. The others must be at least 1.

## Provisional choices where the draft is open

The draft leaves these open: the first three are in its Appendix B, and the last two were found while writing this design. Each is needed to build, and each is recorded as provisional in `docs/DECISIONS.md` and listed in the report as a question for the draft. None is the specification.

- **D-72, how a check and an outcome are carried.** Each is an HTTP `POST` of the JSON object to the check address, a URL, with `content-type: application/json`. The verdict is the response body, a compact JWS, with status 200. An outcome is answered with status 204 and no body.
- **D-73, how the action is serialised before it is digested.** The bytes digested are the method, a line feed, the request target exactly as the receiving system receives it (path and query), a line feed, then the body as sent. SHA-256 over those bytes, encoded as base64url without padding, which gives the draft example's 43 characters. Header fields are not included. The gate digests the target it forwards to, not the agent's `/<route>/...` path.
- **D-74, how a verdict is bound to its check.** A receiving system accepts a verdict only as the response to its own request on the same connection. The verdict also carries one `ext` member, the only one VioletFish adds:

  ```json
  "ext": {
    "dev.violetfish.check-binding": {
      "check_sha256": "<SHA-256 of the exact check body, base64url without padding>",
      "issued_at": "<the time the verdict was issued, RFC 3339>"
    }
  }
  ```

  The key is the one the owner gave, and it matches the schema's pattern for `ext` names. The receiving system refuses a verdict whose `check_sha256` is not the hash of the body it sent, or whose `issued_at` is more than the go validity before it arrived. The check record has no `ext` member in the schema, so the binding has to sit on the verdict.
- **D-83, what confirms a pending call.** The receiving system's own go at step 2, after its own commit delay. Replaced on 17 December 2026: the first version had the agent confirm with a second call through the gate. See part 5.
- **D-84, who numbers steps.** The receiving system; see part 3.

## Decisions

Where each decision stands after the owner's reviews on 16 and 17 December:

- **D-72, D-73.** Accepted as provisional. They are still questions for the draft.
- **D-74.** Provisional. The owner gave the `ext` key, `dev.violetfish.check-binding`, and it is now in the text.
- **D-75.** Accepted. The commit check is Linux-only and for contained runs only, and each checked route needs a held key: `--check` is refused with `--observed`, off Linux, and without `--key-env` for that route.
- **D-76.** Accepted. `--check` is refused on the `anthropic` and `openai` routes.
- **D-77.** Accepted. One Warden key per machine, under the state directory, apart from the operator's key.
- **D-78.** Accepted. `vf killhook check-service` is the check address: one long-lived process per machine, answering from the latches and the audit log. This adds a long-lived process beside D-21's one supervisor per run, and does not replace it. Its verdicts follow the order the owner set, in part 3.
- **D-79.** Accepted. `pending` and `final` are built. `leased` and `compensable` are refused with "not implemented": a lease needs renewal, and an undo is a new call that the Warden issues under its own authority (§8.3), which is its own item.
- **D-80.** Accepted as an option. `--final-hold <ms>`, default 500, holds a final call at the gate before release, and releases it only if the run is still not held or killed.
- **D-81.** Accepted. Until item S is done, outcomes go to the audit log only, and reports do not change.
- **D-82.** Accepted. The reference receiving system is the crate `kh-receiver`, with no KillHook crate as a dependency, and acts only on a decoy directory.
- **D-83.** Replaced by the owner on 17 December, and provisional: a `pending` call is committed by the receiving system on a go at step 2, after its own commit delay, default 3 s. The agent does not confirm it. A question for the draft.
- **D-84.** Provisional: who numbers steps. A question for the draft.
- **D-85.** Accepted on 17 December: `--check` is refused when the agent could connect to the receiving system's or the check service's port (part 1).
- **D-86.** Accepted on 17 December, set by the owner: the order of verdicts, and abort with reason 20 for a call released before a kill of its name, even after a reset, decided from the release record in the audit log (part 3). It is also question 7 for the draft.
- **D-110.** Asked for by the owner on 19 December: the check service keeps an index of the audit log in memory, built when it starts and brought up to date before each check from what was appended since. The log is the source of truth. The per-call files of the first version are dropped.
- **D-111.** Asked for by the owner on 19 December: `vf killhook calls <name or prefix> [--json]` lists released calls, read from the log (part 6). The member names VioletFish adds beside the schema's `releasedCall` are proposed.
- **D-120.** Decided by the owner on 19 December: reports for a hold or a kill have `calls` (part 4). Built last, with the gate.
- **D-112.** Asked for by the owner on 19 December: every time is an option with the draft's default (part 7). The answer timeout and the recheck interval, which the draft does not give, are proposed.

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
| A `pending` call whose run is held during the commit delay: wait at step 2, then committed after the reset | wait, D-83 |
| A `pending` call whose run is killed during the commit delay: abort with reason 20, nothing appended | abort, D-83 |
| A `pending` call whose agent process is killed by a plain signal during the commit delay, with no KillHook order: committed | D-83: the agent does not confirm |
| The check service stopped: the receiver aborts with reason 24 after three tries | silence means abort |
| A first check after `expires_at`: abort with reason 21 | token expiry |
| A first check after `expires_at` while the run is held: abort with reason 21, not wait | D-86, the order of verdicts |
| A call released, then its name killed and reset, then its first check: abort with reason 20, nothing appended | D-86, a kill then a reset |
| A call released after a kill and a reset of its name: go | D-86 does not reach calls released after the kill |
| The wait limit reached while held: abort with reason 21 | the wait limit |
| Each verdict echoes the check's step, and a re-ask after wait keeps the step | D-84 |
| A `final` call is not released while the run is held during its `--final-hold`; with `--final-hold 0` it is released at once | D-80 |
| A contained agent connecting straight to `kh-receiver`'s port, with the placeholder, is refused: the connection fails, and nothing is appended | D-85 |
| A request sent straight to `kh-receiver` by the test, with the placeholder and no token, is refused, and nothing is appended | §8.7, without containment |
| A contained agent connecting straight to the check service's port is refused | D-85 |
| `--check` with `--allow-all-ports`, with `--allow-port` naming the receiver's or the check service's port, or with no check service running, is refused before the agent starts | D-85 |
| Each outcome is in the audit log, with its call identifier; a call with no outcome is recorded as unknown | §8.6 |
| `--check` with `--observed`, off Linux, without a held key, on `anthropic`, or with `leased` is refused before the agent starts | D-75, D-76, D-79 |
| After calls, checks, outcomes, a kill and a reset, the check service is stopped and started again: its `GET /calls` answer equals `vf killhook calls --json`, which reads the log, before and after; a call checked before the restart is not treated as a first check after it; a call released before the kill is still aborted with reason 20 | D-110: the index and the log agree after a restart |
| Records appended by other processes between two checks (a release, a kill order) are in the index at the next check | D-110: brought up to date before each check |
| An audit log with a partial last line: the check service reads up to the last complete line, and reads the rest once it is complete | D-110 |
| `vf killhook calls` on a prefix lists each released call with its class, time, last verdict and outcome, "unknown" for a call with none, "none" for one never checked; `--json` gives the same, and each entry's `call_id`, `class` and `outcome` validate against the schema's `releasedCall` | D-111 |
| `vf killhook calls` with nothing released says so and exits 0 | D-111 |
| A `pending` call released by a run that is then killed, whose receiving system aborts it inside the kill's verification window: the report lists it as aborted (outcome 1); a call whose outcome comes after the window: listed as unknown, and `vf killhook calls` shows the later outcome; the report is not rewritten; every report validates against the schema | D-120 |
| Each time option is accepted and used, and each default is the draft's: a token expires 30 s after release, a go older than 500 ms is not acted on, 3 tries, a 5-minute wait limit, a 500 ms final hold, a 3 s commit delay; a value of 0 is refused where it does not mean "none" | D-112 |

## Measurements (condition 6)

Measured on Aroora (12 cores, Linux 7.0) on 19 December 2026, with release builds of this tree. The program, how to run it and the raw output are in [`docs/measurements/commit-check/`](measurements/commit-check/). There were three runs, one after another, of 200 samples per figure; each range below runs from the lowest of the three to the highest. Times are in milliseconds, as median / 95th percentile / maximum. The Linux CI runners were not measured.

| What | Draft's default | Measured |
| --- | --- | --- |
| A check, go (no latch) | | 0.21–0.27 / 0.25–0.29 / 0.39–0.44 |
| A check, wait (held) | | 0.22–0.26 / 0.28–0.29 / 0.31–0.33 |
| A check, abort (killed) | | 0.23 / 0.25–0.30 / 0.31–0.33 |
| A check, go, with an audit log of 100 records | | 0.22 / 0.25–0.29 / 0.36–0.40 |
| The same, 10,000 records (1.2 MB) | | 0.22–0.23 / 0.27–0.30 / 0.43–0.57 |
| The same, 100,000 records (12.1 MB) | | 0.23–0.24 / 0.27–0.28 / 0.45–0.62 |
| Building the index at start: 100, 10,000, 100,000 records | | 0, 7–8, 76–82 (three starts per run, whole ms) |
| From a hold's `issued_at` to the first wait | wait limit 5 min | 0 / 1 / 2–3 |
| From a kill's `issued_at` to the first abort | | 1 / 2 / 2–5 |
| A call through the proxy, route not checked | | 0.32–0.46 / 0.40–0.64 / 0.54–2.41 |
| The same, checked, `pending` | token expiry 30 s | 0.39–0.56 / 0.43–0.83 / 0.51–1.39 |
| The same, checked, `final`, `--final-hold 0` | | 0.38–0.54 / 0.45–0.76 / 0.56–1.09 |
| The same, checked, `final`, `--final-hold 500` | final hold 500 ms | 500.70–500.75 / 500.86–500.97 / 501.02–502.37 |
| The go window in use: from the go to the end of the call, at `kh-receiver` | go valid about 500 ms | 0 / 1 / 1 |

What they show:
- **A check takes about a quarter of a millisecond,** whatever the verdict, and does not grow with the audit log: with 100,000 records it is within 0.02 ms of the median with 100. Building the index is the cost the log's size has, about 0.8 ms per 1,000 records, once at start (D-110).
- **An order reaches the next check within the log's resolution.** The first wait or abort comes within 0 to 5 ms of the order's `issued_at`, measured by a client checking without pause. Both ends are clock times in whole milliseconds, and a kill's figure includes the latch being written after `issued_at`.
- **The gate adds 0.05 to 0.10 ms** to a call (the medians of `pending` against the route not checked). The final hold adds its own length and 0.2 to 0.4 ms more (D-80). Every case is far inside a token's 30 s.
- **The go window was never used.** In 600 trials a final call went through the gate to `kh-receiver`, and the program issued a kill as soon as the release was in the log. Every call was committed, none aborted, and none was committed after the kill was issued: `kh-receiver` had appended within a millisecond of its go, before the kill. So the 500 ms a go stays valid is a bound far from what is used here. It is the time a slower receiving system could take to act on a go after an order; nothing here measures that.
- **Not measured:**
  - the number of tries, 3, which matters only when the check service does not answer;
  - `kh-receiver`'s commit delay. A `pending` call is answered 202 at once, so its time to the agent is the gate's figure above. Its effect is committed after the commit delay (3 s by default, the owner's and not the draft's, D-83) and one more check.
- **The third run's load was higher,** 3.7 to 4.2 during its orders and gate parts against about 1.5 in the others: a test run in a virtual machine on the same host, not part of this work, started with it. Its gate figures are the high ends of the ranges.

## What this does not do

- The draft's open question of whether an unknown, indeterminate, partial or undo-failed outcome makes a report "severed" is not answered here: for now it does not change the result (D-120).
- No undo, no leases, no approval by a person.
- No MCP here: this design carries the token only in the HTTP header field. The `_meta` form of §8.4 was built later, on 21 December 2026, as item X3 (`docs/MCP-CALL-TOKEN.md`, D-190 to D-199, D-240): on a route marked `run --mcp`, each `tools/call` carries the token in `params._meta` and never in a header field, its digest is over the body with the token's value emptied, and the reference receiving MCP server is `kh-mcp-receiver`. Every other checked route is as described here.
- No registration exchange: `kh-receiver` takes its registration as start-up options, which §8.7 leaves to each receiving system.
- No receiving system other than the reference one. A real service honours tokens only if it implements §8.4 to §8.7.
- Not on macOS, and not with `--observed`.

## Questions for the draft

From building this, for killhook/killhook. Each is answered here only provisionally:

1. How a check and an outcome are carried (D-72).
2. The exact bytes digested (D-73): whether header fields count, and which request target, since a gate that rewrites the path sees a different one from the receiving system.
3. How a verdict is bound to its check (D-74). The check record has no `ext`, so the binding can only go on the verdict. And since "a receiver ignores members it does not understand", a binding carried in `ext` protects only receiving systems that know it.
4. Which reasons the Warden gives, and which the receiving system gives. §8.5 lists the reasons without saying who finds each.
5. What the Warden answers for a token that does not verify. No reason fits, and silence leads to reason 24, "no answer", which misnames it.
6. What "first presented" means for `expires_at` when the receiving system holds a call before its first check. And which comes first when a call is both held and past `expires_at` at its first check: wait or abort with reason 21 (D-86 chooses abort).
7. A kill and then a reset before a released call's first check. Table 12 maps "the order in force", and after the reset there is none, so the draft's wording gives go. D-86 gives abort with reason 20, because the call was released by an agent that was then killed. Should a kill reach every call released before it, whatever follows?
8. What confirms a `pending` action (D-83). Here the receiving system confirms it itself: it holds the action for a delay of its own and commits it only on a go at the end, so the agent takes no part after its call. Is that what "holds the action until it is confirmed" means? Should the draft say who confirms, and whether a delay belongs to the class?
9. Who numbers `step`, and whether asking again at the same point repeats the number (D-84).
10. How long a receiving system waits for an answer before it counts a try as unanswered, and how soon it asks again after a wait (D-112). The draft gives the number of tries and the wait limit, but neither of these.
11. Whether a report whose `calls` hold an unknown or indeterminate outcome should say so in its `result` (D-120). For now it does not.
