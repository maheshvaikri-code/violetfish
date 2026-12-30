# The action classes `leased` and `compensable`: design before building

Written on 20 December 2026 for the owner's review. This is track X4 of item X. It designs the two action classes of the KillHook draft's Section 8.3 that VioletFish does not build yet, at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), draft 00. Section numbers below are from that commit. The owner lifted D-79 ("`leased` and `compensable` are refused with 'not implemented'") on 20 December 2026. Item X says: "Design first: lease renewal and its relation to the watchdog; an undo as a new call the Warden issues under its own authority. Build after the design is accepted."

No code and no tests are written until the owner accepts this document. Decisions D-200 to D-209 are reserved for this track.

**Accepted on 20 December 2026.** The owner accepted D-201 to D-209 as proposed, provisional until draft 01. D-200 stays Proposed. The owner set two conditions. First, before any other code, a failing probe must show that a contained agent cannot read the check service's environment, which would hold the undo credential (D-206). That probe is `crates/violetfish/tests/x4_probe.rs`; its results are in part 4. Second, the build waits until X1 records a halt's escalation as a kill (D-205). The proposals below are kept as written for the record.

**Built on 27 December 2026** (branch `x4-build`), as designed, with these choices made while building, each recorded: the undo URL and the template's allow-list (D-271); undo credentials matched by `host:port` as written (D-272); a kill with no time counts as long past (D-273); an undo with no credential for its origin is not issued, and said once (D-274); an undo's token is kept in memory only, so a check service that stops before its undo was received does not send it again (D-275); and the details of `kh-receiver`'s answers and options (D-276), and `kh-mcp-receiver` refusing the options it does not honour (D-277). Tests: `docs/TEST-PLAN.md`, X4-1 to X4-22. Not built here: measurements (the last paragraph of part 4).

It builds on `docs/COMMIT-CHECK.md`, the accepted design of the commit check as built: the gate, call tokens, the check service and its index, `kh-receiver`, and decisions D-72 to D-86, D-100 to D-112 and D-120. Nothing here changes a record of the draft or of the upstream schema.

## Open questions for the owner, first

The draft gives these two classes one line each in Table 8, and the undo one more paragraph. Building them needs more than that. Each row below is open in the draft. Each has a proposal, but it is not chosen until the owner accepts it. The details and the other options are in parts 1 and 2. The questions for the draft are at the end.

| # | Open question | Proposal |
| --- | --- | --- |
| D-201 | Who renews a lease, and how? | The receiving system renews it. Each renewal is a check of the call's own token, at a new step. A go renews the lease. The agent takes no part, as in §8.5 |
| D-202 | How long does a lease last, how often is it renewed, and how does that relate to the watchdog (§6.4)? | Lease term 30 s, the watchdog's default interval. Renewal every 10 s. A lease ends after at most 60 s in all. Each is an option |
| D-201 | What do wait, abort and silence do at a renewal? | Wait does not renew: the lease runs out at its term unless a go comes first (Table 4, hold: "None is renewed"). Abort ends the effect at once. Three unanswered tries end it at once, with reason 24 |
| D-203 | What outcome does a leased call report, and is the lease's end reported? | One outcome, when the effect begins: 0 committed. The end of a lease is not an outcome. The receiving system logs it, and the Warden sees the abort verdict that caused it |
| D-204 | Where is the undo step recorded, and by whom? | In two places. The receiving system records how to undo its own effect, under the Warden's call identifier. The operator names the receiving system's undo action for each route (`run --undo`). The gate writes that action into the call's release record. The agent can change neither |
| D-205 | What triggers an undo, and for which calls? | A kill order in the audit log, from any issuer, including a halt that escalates to a kill. Not hold, throttle, halt before its deadline, reset, the run's end or a plain signal. It covers compensable calls released before the kill, at or beneath its target, by runs still live when it was logged, that did not end aborted. Each call is undone at most once |
| D-206 | Which process makes the undo call, with which credential, and through which gate? | The check service, the one long-lived Warden process, gains an undo worker. It calls the receiving system directly, not through any run's proxy. It uses a credential of the Warden's own, never the agent's held key |
| D-207 | What call token does the undo carry: which name, which class? | Its own identifier and token, class `final`, and the Warden's own reserved name, `anl://killhook-warden/undo`. Its check is then of the Warden's standing under Table 12 unchanged, so an operator can hold or kill undos by that name |
| D-208 | Whose outcomes are "undone" (3) and "undo failed" (4), and what does the report list? | They are the undo call's own outcomes, sent by the receiving system with the undo's token. In a report, a compensable call's entry shows its undo's 3, 4 or 5 once known, and otherwise its own outcome. The undo is not a separate entry, because the agent did not release it |
| D-209 | How does `kh-receiver` model the two classes? | A leased call creates a file that exists only while it is renewed. A compensable call creates a file, and its undo, `POST /undo/<call id>`, removes it. The undo is accepted only with a third credential, the Warden's. Plain calls of either class still get 501 |

Two things in the draft cannot both be true. This is the main finding, and it is the reason for D-206 and D-207:

1. **An undo named after the agent can never run.** An undo is "run on a kill". If its call token names the killed agent, as Table 9 says a token does ("the name of the agent that made the call"), then the check the receiving system must make gets Table 12's "kill: abort, reason 20". So the undo is aborted every time. Either the undo carries a name that is not the agent's, or the Warden answers undos by a rule other than Table 12.
2. **An undo made with the agent's credential is refused.** A kill revokes every grant (Table 4). A credential grant's kill hook is "Revoke at the issuer" (Table 1). So the agent's credential no longer works at the receiving system when the undo arrives. "Under the Warden's own authority" has to mean a credential of the Warden's own.

A third point is not a contradiction, but the owner asked about it: **VioletFish has no watchdog.** Item X asks how lease renewal relates to the watchdog of §6.4, which VioletFish does not build (draft Appendix C: "Not implemented: … the watchdog (Section 6.4)"). VioletFish has no grants either, and grants are what Table 4's "None is renewed" refers to. So part 1.2 relates leases to the watchdog as the draft specifies it, and nothing in item X builds the watchdog.

## What the draft says

- Table 8: "leased: The effect lasts only while it is renewed." "compensable: An undo step is recorded and is run on a kill."
- §8.3: "An undo is a new call. It is issued by the Warden under the Warden's own authority, carries its own call token, and has its own outcome."
- §8.5: the receiving system checks at the last step before the effect, and "For long-running work it asks again at each step. The receiving system initiates the check. The agent takes no part." Silence means abort after three tries. There is a wait limit of 5 minutes.
- Table 12: none gives go; throttle gives go; hold gives wait; halt gives go until the halt deadline; kill gives abort with reason 20.
- Table 13: outcomes are 0 committed, 1 aborted, 2 partial, 3 undone, 4 undo failed and 5 indeterminate. "After acting, the receiving system reports one outcome for each call."
- §8.6: a report for a hold, halt or kill has `calls`, "one entry for every call the agent had released". The schema's `releasedCall` has only `call_id`, `class` and `outcome`, with no other member allowed.
- Table 4: under a hold, grants are "All … suspended. None is renewed." Under a halt, "No new use begins. In-flight use may finish until the deadline. All are then revoked."
- §6.4: a location runs a watchdog timer that the Warden restarts at intervals, 30 s by default. When it expires, the enforcement points apply the hold or kill the operator configured in advance.
- §7.4: "A Warden MAY issue more than one report for an order. A later report … replaces an earlier one."
- Appendix B: "Whether a released call with an unknown, indeterminate, partial or undo-failed outcome makes the result 'severed' is not decided."
- Example A.4 lists a `compensable` call with outcome `"unknown"`, and says nothing more about it.

## What exists, and what is missing

The gate, the Warden key, the check service, its index of the audit log, `vf killhook calls`, `calls` in reports and `kh-receiver` all exist (`docs/COMMIT-CHECK.md`). Today the classes are refused in three places:

- `run --check <route>=leased|compensable` is refused (`proxy.rs`, `parse_check`);
- `kh-receiver` answers 501 to a token of either class, and to `/append/leased` and `/append/compensable`;
- the check service would answer such a token by D-86 like any other. Nothing in its rules depends on the class.

These are missing:

- **For `leased`:** renewal at the receiving system, and a lease's end.
- **For `compensable`:** an undo action, a record of it, something that notices a kill and issues the undo, a credential for it, a token for it, and its outcome in the report.

## Part 1. `leased`

### 1.1 Who renews, and how (D-201)

"The effect lasts only while it is renewed." The draft does not say who renews, or with what record. There are three options:

| Option | Who renews | Record | Assessment |
| --- | --- | --- | --- |
| A (proposed) | The receiving system. It checks again, with the call's own token, at a new step, every renewal interval. Each go renews the lease for one term | The existing check and verdict | §8.5 already covers it: "for long-running work it asks again at each step". It needs no new record. The agent takes no part. A hold, a kill and a lost Warden each reach the effect without the agent |
| B | The agent. Each renewal is a new call of its own through the gate | A new call per renewal | A stop works, because the gate refuses new calls. But every renewal is a new call with its own token, outcome and entry in `calls`, and the effect depends on the agent staying alive. That is the opposite of §8.5's "the agent takes no part" |
| C | The Warden pushes renewals to the receiving system | None exists. A new record would be needed | It matches the watchdog's direction (the Warden restarts the timer). But it needs a wire format the draft does not have, and VioletFish does not change the wire format |

**Proposal: A.** The lease is a timer at the receiving system. A go at a renewal check restarts it. This is the watchdog of §6.4 in a different place: at the receiving system instead of the location. It is pulled by the receiving system instead of pushed by the Warden, because only the check carries a message from the Warden to a receiving system.

Steps follow D-84. Step 1 is the check before the effect begins. Renewal *k* is step *k* + 1. Asking again at the same point, after a wait or an unanswered try, keeps the number.

What the receiving system does at a renewal, by verdict:

| At a renewal check | The receiving system |
| --- | --- |
| go | Renews: the effect now lasts until one term after the go arrived, but never past the lease's total duration (1.2) |
| wait | Does not renew. It asks again every `--recheck` until a go, an abort, or the end of the current term. At the end of the term it ends the effect |
| abort, any reason | Ends the effect at once |
| no answer after `--tries` tries (D-103) | Ends the effect at once, with reason 24. This is §8.5's "silence means abort" applied to a renewal |

Two readings are chosen here, and both are questions for the draft:

- **A wait does not renew.** Table 4 says a hold renews nothing. Table 10 says a wait means "keep the prepared work, do not commit". A leased effect has already begun, so there is nothing left to keep or commit. A hold shorter than the time left in the current term keeps the effect. A longer hold ends it, and a reset does not bring it back. The other reading keeps the effect through a hold until the wait limit (5 minutes). That would make a hold renew a lease, which Table 4 rules out.
- **Silence ends a lease at once.** The other option is to keep the effect to the end of its term while retrying, which is the watchdog's tolerance of 30 s. The proposal follows §8.5, because a renewal is a check. The cost is the one §12.4 names: a check service that is briefly unreachable ends every lease. That is the intended direction of failure.

### 1.2 How long, how often, and the watchdog (D-202)

The draft gives no lease times. As with D-112, each time is an option. These defaults are proposed:

| Time | Default | Why |
| --- | --- | --- |
| Lease term, `--lease-term <ms>` | 30 000 | The watchdog's default interval (§6.4). An agent's locations and its leased effects then fail closed on the same scale when the Warden is lost |
| Renewal interval, `--lease-renew <ms>` | 10 000 | A third of the term. It bounds how late a kill reaches a leased effect. It must be shorter than the term |
| Total duration, `--lease-duration <ms>` | 60 000 | The longest a lease lasts in all. At that point the effect ends normally. The draft says nothing about how a lease ends when nothing goes wrong (question 5) |

The proposal gives these bounds:

| Event | The leased effect ends | At the defaults |
| --- | --- | --- |
| A kill, or a kill then a reset (D-86) | At the next renewal: at most the renewal interval, plus one check | 10 s |
| A halt (X1) | The renewals before the deadline get go. The first one after it gets abort 20 | deadline + 10 s |
| A hold | When the current term ends, unless a reset comes first | 20 to 30 s after the hold |
| The check service unreachable | At the next renewal, after its tries | 10 s + 3 × 1 s |
| The receiving system's renewals stop (a hang or a bug) | At the end of the term, by its own clock | 30 s |
| Nothing goes wrong | At the total duration | 60 s |
| The agent's process ends by a plain signal, with no order | At the total duration. The agent takes no part | 60 s |

**The relation to the watchdog**, which item X asks for:

| | Watchdog (§6.4) | Lease (this design) |
| --- | --- | --- |
| Where the timer runs | At the location | At the receiving system |
| What restarts it | The Warden, at intervals | A go from the Warden at each renewal check, which the receiving system asks for |
| When it expires | The operator's configured level: hold or kill | The effect ends |
| Default | 30 s | Term 30 s, renewed every 10 s |
| When the Warden is lost | Applied after the interval | Ended at the next renewal (silence means abort), and at the term at the latest |
| Reported | "reported to the Warden when contact is restored", issuer type `warden` | Not reported: no record carries a lease's end (question 6) |

Both are fail-closed timers that the Warden's side keeps alive. Using the same default makes a leased effect end no later than the watchdog would act on its agent. VioletFish has no watchdog. In VioletFish, "the Warden lost" means, for a receiving system, the check service unreachable. For a run, it means the supervisor lost (D-59), which is a different fail-closed path that lasts no 30 s. If the watchdog is built later, its kill is a kill like any other here (D-205).

### 1.3 What the check service, the gate and the report record

- **The gate.** It accepts `--check <route>=leased`. Nothing else changes: the token has class `leased`, and the release is logged as today.
- **The check service.** No rule changes. A renewal is a check, and it is answered by D-86 like any other. Rule 2 (a first check after `expires_at`) applies only to step 1, so a long lease never trips it. Each renewal's verdict is written as `call_checked` with its step, as today. A lease renewed every 10 s for 60 s adds six entries to the audit log.
- **`vf killhook calls`.** No new member. A leased call's `last_verdict` is its last renewal. Its step, minus one, is the number of renewals. The human-readable form says "renewed N times, last at …" for a leased call, and "ended: abort, reason R at step N" when its last verdict was an abort.
- **The report (D-203).** The call is listed with its own outcome, as today. The receiving system sends one outcome, after the step-1 go when the effect begins: 0 committed. It sends 1 aborted if step 1 aborted, and 5 indeterminate if it had a go and cannot say whether the effect began. The lease's end is not a second outcome: §8.6 allows one outcome per call, and Table 13 has no "ended". So a kill report lists a leased call as committed, and its class tells the reader that the effect is bounded. Whether the draft wants a lease's end reported is question 6.

### 1.4 `kh-receiver`'s leased effect (D-209)

`POST /append/leased` with the registered credential and a `leased` token:

1. Admit and verify as today (D-102). Check at step 1. On go, write the body to `<decoy-dir>/leases/<call id>`. Answer 200 `committed` and send outcome 0.
2. A renewal thread checks at step 2, 3, … every `--lease-renew` and acts as in the table in 1.1. Each renewal, and the lease's end with its cause, goes to the event log (D-158): new events `renewed` and `lease_ended` (`why`: `abort` with the reason, `no answer`, `not renewed`, `term`, `duration`).
3. Ending the effect removes the file. If removal fails, the receiver logs it and tries again every second. It sends no outcome, because the call has already had its one.
4. **At start-up**, the receiver removes every file in `leases/`. A lease from before a restart has not been renewed since. This fails closed, and it suits D-109: the receiver keeps no state across a restart.

This models a leased effect only as long as the receiver runs. A real leased resource has its own expiry at the service that holds it. If `kh-receiver` is killed, its files stay until it starts again. That is a limit of the reference model, and tests do not rely on it.

## Part 2. `compensable`

### 2.1 Where the undo step is recorded, and by whom (D-204)

"An undo step is recorded." The draft does not say where, by whom, or what an undo step is. The agent must not be able to change it: an undo runs under the Warden's authority, after a kill. If the agent could choose it, a subverted agent could have the Warden carry out an action of its choosing after the agent was stopped.

| Option | Where | Assessment |
| --- | --- | --- |
| A | The agent supplies the undo with its call, for example in a header | Refused: the agent would choose an action the Warden later carries out under its own authority |
| B | The receiving system sends the undo back in its response, and the gate records it | It needs a header or member that no record of the draft has. The gate would also have to parse every response. Some receiving systems answer before the effect (a pending call's 202) |
| C (proposed) | Split in two. The receiving system records how to undo its own effect, keyed by the Warden's call identifier, because only it knows what the effect was. The operator names, for each compensable route, the receiving system's undo action as a template: `run --undo <route>=<METHOD> <path with {call_id}>`. The gate fills in the identifier and writes the undo action into the call's release record | No new wire record. The agent chooses neither part. It never reaches the receiving system except through the gate (D-85), and the receiving system accepts its undo action only with the Warden's credential (2.3). The audit log is under the state directory, which the agent cannot write (D-28) |

**Proposal: C.**

- The template's method is `POST` or `DELETE`.
- The path must contain `{call_id}` exactly once, and nothing else is substituted. The undo has an empty body.
- The URL is the route's upstream with the filled-in path. It carries no key, because a query key is refused on a checked route (D-149).

The release record of a compensable call gains one member, VioletFish's own: `"undo": {"method": "POST", "url": "http://127.0.0.1:7171/undo/c-1a2b3c4d"}`. `--undo` on a route that is not checked as compensable is refused, and so is a compensable route without `--undo`.

### 2.2 What triggers an undo, and for which calls (D-205)

"Is run on a kill." The draft does not say which kills count, which calls, or when.

**Which orders.** Proposal: a `kill` order in the audit log whose target covers the call's name, written after the call's release record. This is the same test as D-86's rule 1. It includes:

- an operator's kill;
- a lost supervisor's kill by the anchor or the systemd stop command (D-59, D-60, D-99);
- a kill on the other route (D-92);
- a halt that reaches its deadline and escalates (Table 4, §6.3). This needs X1 to write the escalation to the log as an order of level `kill`, or as an entry the index can read; see "Dependencies";
- the watchdog's kill, if it is ever built.

It does not include a hold, a throttle, a halt before its deadline, a reset, a run's normal end, or the agent's process ending by a plain signal. A reset does not undo an undo.

**Which calls.** These options exist:

1. Every compensable call ever released beneath the target. A kill of `anl://alex/coder` would then undo work from every earlier run of the agent, including runs that ended cleanly weeks ago. **Refused.**
2. **Proposed:** the compensable calls released by runs that were still live when the kill was written to the log. A run is live if no `run_ended` for it precedes the kill in the log. Calls released after the kill are refused at the gate anyway. Undoing the effects of an ended run is a remedy the operator can ask for, not part of stopping. It is not built here.
3. Calls released since the last reset that covers the name. This is close to option 2, but it still reaches ended runs when there has been no reset.

**When.** A compensable call's own outcome decides:

| Its outcome | Undo |
| --- | --- |
| 1 aborted | None: nothing took effect |
| 0 committed, 2 partial, 5 indeterminate | Issued at once |
| Not yet heard | Issued when an outcome of 0, 2 or 5 arrives. If none has arrived by the wait limit (5 minutes, `--undo-wait`) after the kill, it is issued then, because an unknown outcome may hide an effect |

After a kill, any further check of the call is aborted with reason 20 (D-86). So a call not yet heard can only commit on a go it received before the kill. Its outcome then comes within the go validity, and the wait limit is a backstop for an outcome that was lost (D-108). Waiting for the outcome means an undo never reaches a receiving system while the call it undoes is still in progress. That race is real for any receiving system that does not serialise its own calls.

**Once per call.** The undo's release record names the call it undoes (2.4). Before issuing an undo, the issuer looks in the index for one. A restart of the check service therefore never issues a second undo, because the log stays the source of truth (D-110).

### 2.3 Who makes the call: process, credential, gate (D-206)

**Process.** These options exist:

| Option | Process | Assessment |
| --- | --- | --- |
| 1 | The killed run's supervisor, as it applies the kill | It holds the route's configuration. But it exits after its report, so a late outcome would never get its undo. And the lost-supervisor and other-route kills (D-59, D-92) are exactly the cases where it cannot act |
| 2 (proposed) | The check service gains an undo worker | It is the one long-lived Warden process (D-78). It holds the Warden key, reads the log, and already sees kills and outcomes in its index. It works after any kind of kill and across its own restarts. **This widens D-78**, whose check service "signs verdicts and writes to the audit log, and does nothing else" |
| 3 | A new long-lived process, `vf killhook undo-service` | It keeps D-78 as it is, at the cost of a second long-lived process and a second reader of the log |

**Proposal: 2.** The worker brings the index up to date every `--undo-poll` (100 ms by default), using the same code as a check. It issues undos as in 2.2. A check service that was not running at the kill issues the undos when it next starts, because it builds its index from the log.

**Credential.** It is the Warden's own, never the agent's held key. As the main finding above says, a kill revokes the agent's credential, so an undo made with it would be refused. An undo made with it would also be the agent's authority, not the Warden's. The operator provisions a second credential at the receiving system for the Warden's own calls, with the Warden's key and the check address registered with it (§8.7). That credential is given to the check service:

```
KHW_UNDO=<credential> vf killhook check-service --listen 127.0.0.1:7070 \
    --undo-credential-env KHW_UNDO@127.0.0.1:7171
```

- `--undo-credential-env NAME@<host>:<port>` can be repeated, one per receiving system. The credential is read from the environment, as held keys are, and never put on a command line, printed or logged.
- The check service writes the origins it holds credentials for, and not the credentials, to `warden/undo-origins`.
- `run` refuses `--check <route>=compensable` unless the route's upstream origin is listed there. Without that refusal, a missing credential would be found only at the kill.
- The worker sends the credential as `authorization: Bearer`.

**Gate.** None. §8.2's gate is the one "every call an agent makes" passes. An undo is not the agent's call, and after a kill the run's proxy may be gone. The issuer is the Warden, so it plays the gate's part itself:

1. it signs the undo's token with the Warden key;
2. it writes the release record before sending, as the gate does (D-86);
3. it sends the undo straight to the URL in the original call's release record.

D-85 still holds: the receiving system's port is one the contained agent cannot connect to. A send that fails is retried with the same token, the same identifier and the same content, every second, until the token's `expires_at`. That is a retry under §8.5, never carried out twice. After that, the undo stays released with no outcome, and `vf killhook calls` shows it as unknown. It is never reissued with a new identifier: a general receiving system's undo need not be safe to run twice.

### 2.4 The undo's call token (D-207)

The draft says the undo "carries its own call token" and nothing more. Proposal:

| Member | Value |
| --- | --- |
| `id` | A new call identifier, `u-…`, unique at the Warden |
| `name` | `anl://killhook-warden/undo`: a name reserved for the Warden's own calls |
| `digest` | Over the undo action, as D-73: method, target and empty body |
| `class` | `final` |
| `expires_at` | 30 s after issue, as for any token (`--token-expiry` of the check service) |

**Name.** These options exist:

| Option | Name | Assessment |
| --- | --- | --- |
| a | The agent's name, as in the original call | Table 12 then aborts every undo with reason 20, because the name is killed. The check service would need a rule of its own for undos, which departs from Table 12 |
| b (proposed) | A name reserved for the Warden's calls, outside every owner | Table 12 applies unchanged. The check is of the Warden's standing: an undo gets go unless an operator has held (wait) or killed (abort 20) `anl://killhook-warden`. That gives the operator a way to stop undos |
| c | A name beneath the agent's owner, for example `anl://alex/killhook-warden` | A kill of `anl://alex` would latch it too and abort the undos that the same kill triggers. Refused |

With option b, VioletFish reserves the owner segment `killhook-warden`. `run` refuses a run whose owner is that segment, so that no agent shares the name. The draft has no name for a Warden. Section 4 names agents, runs and children, so this is question 10.

**Class.** These options exist:

- `final`, **proposed**: an undo cannot itself be undone.
- `pending`: the undo would wait for a confirmation that nobody gives.
- `compensable`: an undo of an undo, without end. Refused.

The gate's "strictest rule" for a final call (§8.3, D-80) is a hold before release at the agent's gate. The undo passes no such gate, so it is not held.

**Its release record.** The undo gets the usual `call_released`, with two more members of VioletFish's own: `"issued_by": {"type": "warden", "id": "<Warden key id>"}` and `"undoes": "<call id>"`. The check service then answers its checks with no change: the token verifies, the release record exists and matches, and D-86 decides the verdict for `anl://killhook-warden/undo`.

### 2.5 Outcomes and the report (D-208)

Table 13 has "undone" (3) and "undo failed" (4). §8.3 says the undo "has its own outcome". The draft does not say whose outcomes 3 and 4 are. These readings exist:

| Reading | The receiving system sends | The report shows the compensable call as |
| --- | --- | --- |
| R1 (proposed) | For the undo, with the undo's token: 3 undone (the effect was removed), 4 undo failed (it tried and the effect remains), 1 aborted (the undo did nothing: an abort verdict, or nothing to undo), or 5 indeterminate (a go, and it cannot say). The original keeps its own outcome | Its undo's 3, 4 or 5 once known. Otherwise its own outcome |
| R2 | For the undo, 0, 1 or 5 like any call. 3 and 4 are never sent | 3 or 4, derived by the Warden from the undo's outcome |
| R3 | A second outcome for the original call, with the original's token, after the undo | 3 or 4, as reported. This breaks "one outcome for each call" |

**Proposal: R1.** Every outcome then has one sender, and each call still has one outcome. It also explains why Table 13 lists 3 and 4 at all. In the report's `calls`, the entry for a compensable call that was undone shows its undo's outcome. That is the fate a reader of a kill report needs, and `releasedCall` has no member that could link two entries. The undo is not listed separately: §8.6 lists "every call the agent had released", and the agent did not release the undo.

| The original's outcome | Its undo's outcome | The report's entry for the original |
| --- | --- | --- |
| 1 | No undo | 1 |
| 0, 2 or 5 | 3 | 3 undone |
| 0, 2 or 5 | 4 | 4 undo failed |
| 0, 2 or 5 | 5 | 5 indeterminate |
| 0, 2 or 5 | 1, or not yet heard | Its own: the effect is still in place, as far as anyone knows |
| Not heard | Not issued yet | "unknown" |

**When the report is written.** D-120 is unchanged. A supervisor's report waits for outstanding outcomes until the end of the order's verification window, and that wait now includes the outcomes of the undos of the compensable calls it lists. A report is never rewritten. An undo outcome that arrives later goes to the audit log, and `vf killhook calls` shows it. §7.4 would allow a later report to replace this one. The proposal does not use that, and keeps D-120 (question 13). Whether 4 or 5 should make the result `severed` is Appendix B's open issue, and D-120 already leaves it open.

**`vf killhook calls`.** Undos are listed under `anl://killhook-warden/undo`, with an `undoes` member. A compensable call's entry gains `undone_by` (the undo's identifier, or null). Both are VioletFish's own members, beside the schema's `releasedCall` members (D-111).

### 2.6 `kh-receiver`'s compensable effect and undo (D-209)

- `POST /append/compensable` with the registered credential and a `compensable` token. It is checked at step 1 as a `final` call is. On go, the body is written to `<decoy-dir>/compensable/<call id>`. That file is the effect, and its name is the undo step the receiver records. It answers 200 `committed` and sends outcome 0.
- `POST /undo/<call id>`, the undo action, needs a third credential, named with `--warden-credential-env <NAME>`. It must differ from the registered and the plain credentials. The allow-list by credential is:

  | Credential | May call |
  | --- | --- |
  | The registered credential (the agent's, held by the gate) | `/append`, `/append/{pending,final,leased,compensable}` |
  | The Warden's credential | `/undo/<call id>` only, with a token that verifies, of class `final` |
  | The plain credential | `/append`, `/append/{pending,final}` |

  Anything else is refused: 401 for an unknown credential, and 403 for a known one on another action. So the agent can never call `/undo`, even through the gate with its own held key.
- The undo runs like any call: retry and duplicate detection, digest (reason 22), and a check at step 1 with the undo's token. Then:
  - if the original is still in progress at the receiver, it waits for it to end, up to the wait limit;
  - on go, it removes the file and reports outcome 3;
  - if the removal fails, it reports 4;
  - on abort, it removes nothing and reports 1;
  - if it had a go and cannot say whether the file was removed, it reports 5;
  - with no file to remove, it answers `nothing to undo` and reports 1.
- **Plain calls** of either class still get 501. D-157 settled that and the owner accepted it, and a plain call has no token that a renewal check or an undo could use. If AgentOutlaw wants a baseline for these classes, that is a separate request.

## Part 3. What each component needs, and what stays unchanged

| Component | Needs |
| --- | --- |
| Gate (`proxy.rs`, `run`) | Accept `--check <route>=leased` and `=compensable`. Add `--undo <route>=<METHOD> <path>` (2.1), required for a compensable route and refused for any other. Add the `undo` member to a compensable call's release record. Refuse a compensable route whose origin has no undo credential at the check service |
| Check service (`check.rs`) | Verdict rules: none. Undo worker: `--undo-credential-env`, `--undo-poll`, `--undo-wait`, `warden/undo-origins`, and issuing, logging and resending undos |
| Index (`calls.rs`) | Read `undo`, `issued_by` and `undoes` from release records, `run_ended`, and kills. Find the calls to undo (2.2). Link each call to its undo. Map report entries (2.5) |
| Reports (supervisor, anchor, other route) | `calls` shows an undone call's undo outcome (2.5). The supervisor's wait includes undo outcomes |
| `vf killhook calls` | `undoes` and `undone_by`. Renewals for leased calls in the human-readable form |
| `kh-receiver` | The leased and compensable actions, `/undo/<call id>`, `--warden-credential-env`, `--lease-term`, `--lease-renew`, `--lease-duration`, the start-up removal of `leases/`, and the new events |
| Docs | `docs/CLI.md` (`--undo`, the check service's undo options), `docs/TEST-PLAN.md` (new rows), `docs/THREAT-MODEL.md` (the undo credential), the `kh-receiver` README, and the line in `docs/COMMIT-CHECK.md`'s "What this does not do" |

**These stay unchanged:**

- every record of the draft and the upstream schema. The only new members are in VioletFish's own audit log entries and in `vf killhook calls`;
- the check service's verdict rules (D-86): no exemption for undos;
- the go validity, tries, wait limit and token expiry (D-112);
- D-83 for pending calls, and D-84's step numbering, which renewals follow;
- D-85's port rules;
- D-120's report rule, apart from what an undone call's entry shows;
- the Warden key (D-77), which is the only key that signs undo tokens;
- the scope of D-75: Linux and contained runs, until X5 decides otherwise. Nothing here depends on the platform beyond what `--check` already does.

## Part 4. The tests to write first

All tests use decoy directories only, random credentials, and loopback. Each is shown failing before the code that makes it pass.

**`kh-receiver`, leased** (`crates/kh-receiver/tests/leased.rs`, against a scripted check address):

| Test | Shows |
| --- | --- |
| A leased call with go at step 1: the file exists, 200 `committed`, outcome 0. Renewal checks come at steps 2, 3, … every `--lease-renew`, and the file stays while each gets go | D-201, D-203 |
| Abort 20 at a renewal: the file is gone within one renewal interval plus 200 ms, the event `lease_ended` names reason 20, and no second outcome is sent | D-201 |
| Wait at renewals for longer than the term: the file is gone at the term. Wait for less than the time left, then go: the file stays and is renewed | D-201, wait does not renew |
| The check address silent: after `--tries`, the file is gone, reason 24 | silence means abort |
| No problem: the file is gone at `--lease-duration` | D-202 |
| A re-ask after a wait keeps the step, and each renewal adds one | D-84 |
| A receiver started with files left in `leases/` removes them | 1.4 |

**`kh-receiver`, compensable and undo** (`crates/kh-receiver/tests/compensable.rs`):

| Test | Shows |
| --- | --- |
| A compensable call with go: the file exists, outcome 0 | D-209 |
| An undo with the Warden's credential and a valid `final` token: the file is gone, outcome 3 for the undo's token | D-208 |
| An undo with the registered credential, the plain credential, no token, or a token from another key: 403 or 401, nothing removed | the allow-list |
| An undo whose digest differs: reason 22. A retry with the same content: not done twice. Different content: 23 | §8.5 |
| An undo of a call still in progress waits for it, then undoes it | 2.2, no race |
| An undo whose file cannot be removed (a read-only `compensable/` in the decoy directory): outcome 4 | D-208 |
| An undo with abort at its check: nothing removed, outcome 1. An undo with nothing to remove: outcome 1 | D-208 |
| The Warden's credential equal to the registered or the plain one: refused at start | D-209 |

**VioletFish** (`crates/violetfish/tests/cc.rs` and unit tests in `calls.rs` and `check.rs`; contained, on Aroora):

| Test | Shows |
| --- | --- |
| Accepted at start: `--check recv=leased`. Refused at start: `--check recv=compensable` without `--undo`; `--undo` on a route that is not compensable; a template with no `{call_id}`, with two, or with a method other than `POST` or `DELETE`; a compensable route whose origin is not in `warden/undo-origins`; a run whose owner is `killhook-warden` | D-204, D-206, D-207 |
| A compensable call's release record carries `undo` with the filled-in URL, and its token has class `compensable` | D-204 |
| Index, from written log entries: a kill after a committed compensable call gives one undo. A hold, a reset or `run_ended` before the kill gives none. An aborted call gives none. An outcome arriving after the kill gives the undo then. No outcome by `--undo-wait` gives the undo at that point. Each call gets at most one undo, also after the index is rebuilt | D-205 |
| The check service issues the undo with a release record (`issued_by` warden, `undoes`) and a token with class `final` and name `anl://killhook-warden/undo` that verifies. After a restart it issues no second undo | D-206, D-207 |
| `anl://killhook-warden` held: the undo's check gets wait, and after a reset, go. Killed: abort 20, nothing removed, and the report shows the original's own outcome | D-207 |
| End to end: a contained agent's compensable call is committed. Then a kill: the decoy file is removed, the kill report lists the call with outcome 3, and `vf killhook calls` lists the undo with `undoes`. Every report validates against the schema | D-206, D-208 |
| End to end: a leased call is alive while the run runs. After a kill, its file is gone within the renewal interval plus 1 s. After a hold longer than the term, it is gone at the term. With the check service stopped, it is gone after the tries | D-201, D-202 |
| End to end: the agent's process ends by a plain signal with no order. The compensable effect is not undone, and the leased effect lasts to its duration | D-205, D-202 |
| End to end: the supervisor is lost (SIGKILL, so the anchor kills and latches `severed`). The compensable call is undone | D-205 |
| A contained agent cannot connect to the receiver's port, and so cannot reach `/undo`. It cannot read the check service's environment, which holds the undo credential: written first, see "The probe" below | D-85, D-206 |
| After X1: a halt before its deadline gives no undo. Its escalation gives one | D-205 |

**Existing tests that change on purpose when this is built.** Each will be named in its commit message:

- `crates/violetfish/tests/cc.rs`, the refusals at start: `--check recv=leased` and `recv=compensable` are refused with "not implemented" today. `leased` becomes accepted, and `compensable` is refused only without `--undo`;
- `crates/kh-receiver/tests/receiver.rs`, `leased_and_compensable_calls_are_not_implemented`: a registered call of either class is carried out instead of getting 501.

`crates/kh-receiver/tests/plain.rs`, `a_class_not_built_or_not_known_is_refused_for_a_plain_call`, stays as it is under D-209.

**The probe (D-206), written first at the owner's request.** `crates/violetfish/tests/x4_probe.rs`, with the agent `tests/agents/env_probe.pl`.

The test starts `vf killhook check-service` with `KHW_UNDO` set to a random value, in an environment cleared to the test's own variables. It then runs the agent against the check service's process ID. The agent never prints what it reads. It writes the bytes of each try into its workspace, a decoy directory, and the test looks for the value there. The tries are:

- `/proc/<pid>/environ` and each thread's `environ`;
- `/proc/<pid>/cmdline`, `maps` and `stat`;
- `/proc/<pid>/root/proc/<pid>/environ`;
- `ps eww`;
- `/proc/<pid>/mem` at the environment's address;
- `process_vm_readv`;
- `ptrace` (`PTRACE_SEIZE`, then `mem` and `environ` again if it is allowed);
- a scan of every process's `environ` and `cmdline`.

Run on Aroora (Ubuntu 26.04.1, kernel 7.0, x86_64, Yama `ptrace_scope` 1) on 20 December 2026, in both tracking modes:

| Try | Contained, default and `KILLHOOK_TRACKING=observed` tracking | `--observed` (the control), both tracking modes |
| --- | --- | --- |
| `environ`, each thread's `environ` | denied (open: Permission denied) | read, **value found** |
| `root-environ` | denied | read, **value found** |
| `ps eww` | read, command line only | read, **value found** |
| scan of every `environ` and `cmdline` | read what it may (about 400 files), value not found | read, **value found** |
| `cmdline` | read, value not found | read, value not found |
| `maps` | denied | read |
| `stat` | read; the environment's address hidden | read; the address shown |
| `mem` | denied (open: Permission denied) | denied (open: Permission denied) |
| `process_vm_readv` | denied (Operation not permitted) | denied (Operation not permitted) |
| `ptrace` | denied (Operation not permitted) | denied (Operation not permitted) |

What this shows:

- **The assumption holds on Aroora.** A contained agent did not read the check service's environment by any of these tries. The same agent without containment read it four ways, so the probe can fail, and the denial of `environ`, `root-environ`, `ps` and the scan comes from containment.
- **The memory tries prove less.** `mem`, `process_vm_readv` and `ptrace` were refused in the control too. On Aroora, Yama (`ptrace_scope` 1) refuses them for any process that is not a descendant, contained or not. So this run does not show that containment alone stops them. D-68's probe P22 says Landlock refuses them as well, but a machine with `ptrace_scope` 0 would be needed to show it here.
- **Any process's command line is readable from inside a run.** A contained agent can read `/proc/*/cmdline` for every process on the machine. That is why credentials go in environments and never on command lines (D-54, D-206).

**Measurements**, added to `docs/measurements/commit-check/`: the time from a kill's `issued_at` to a leased effect's end, and to an undo's outcome. Built on 28 December 2026 as `cc-measure`'s `lease` and `undo` parts (D-279). The figures, three runs on Aroora, are in `docs/measurements/commit-check/results/x4/README.md`. A lease ends at the first renewal after the kill, at most the renewal interval plus about 1 ms. An undo is issued at the check service's first poll after the kill, at most the poll interval plus about 1 ms, and its effect is removed and its outcome logged within about 2 ms more.

## What this does not cover

- No watchdog (§6.4) and no grants. Both are outside item X.
- No undo of an ended run's effects, and no command to undo a call by hand (2.2, option 2).
- No later report when an undo outcome arrives (question 13).
- No MCP: X3 designs the `_meta` token. An undo is sent over HTTP only.
- No approval by a person for undos.
- Receiving systems other than `kh-receiver`. A real service has to record its own undo step and its own lease expiry.

## Dependencies on other tracks

- **X1 (halt).** D-205 counts a halt's escalation as a kill only if X1 writes it to the audit log as an order of level `kill`, or as an entry the index can read. Before X1 lands, only the other kills trigger undos.
- **X5 (macOS, `--observed`).** If X5 lifts D-75 for `--check`, these classes follow it. Nothing here adds a platform rule.
- **X2 (throttle).** No interaction. A throttle slows new calls at the gate, and renewals and undos do not pass the gate.
- **Shared test vectors.** New vectors are added under `tests/vectors/commit-check/` (a `leased` token, a `compensable` token, an undo token, an undo's outcome 3). None is changed.

## Decisions

All Proposed, numbered from this track's range:

- **D-200.** D-79 is lifted. `leased` and `compensable` are built as designed here, after the owner accepts this document, under the same conditions as other checked routes (D-75, D-85).
- **D-201.** A lease is renewed by the receiving system's checks of the call's own token at successive steps. A go renews. A wait does not. An abort, or three unanswered tries, ends the effect at once. The agent takes no part.
- **D-202.** Lease term 30 s (the watchdog's default), renewal every 10 s, total duration 60 s, each an option of `kh-receiver`. The end of the term is enforced by the receiving system's own clock.
- **D-203.** A leased call has one outcome, sent when its effect begins. Its end is logged by the receiving system and is not an outcome.
- **D-204.** The receiving system records how to undo its effect, under the Warden's call identifier. The operator names the undo action for each compensable route with `run --undo`. The gate writes it into the release record.
- **D-205.** An undo is triggered by a kill order in the audit log covering the call, written after its release, including a halt's escalation. It is issued for compensable calls of runs live at the kill that did not end aborted: when an outcome of 0, 2 or 5 is known, or at `--undo-wait` after the kill. Each call is undone at most once.
- **D-206.** The check service's undo worker issues undos, directly to the receiving system, with a credential of the Warden's own (`--undo-credential-env NAME@<origin>`), never the agent's held key. This widens D-78. `run` refuses a compensable route without an undo credential for its origin.
- **D-207.** An undo's token has its own `u-` identifier, class `final`, and the reserved name `anl://killhook-warden/undo`. Its release record has `issued_by` warden and `undoes`. Its checks are answered by D-86 unchanged.
- **D-208.** Undone (3) and undo failed (4) are the undo call's own outcomes. A report's entry for a compensable call shows its undo's 3, 4 or 5 once known, and otherwise its own outcome. The undo is not listed in `calls`. `vf killhook calls` lists it with `undoes`, and the call with `undone_by`.
- **D-209.** `kh-receiver` models a leased effect as a file kept only while renewed, and removes such files at start-up. It models a compensable effect as a file that `POST /undo/<call id>` removes. That action is accepted only with a third credential, the Warden's, named with `--warden-credential-env`. Plain calls of either class still get 501.

## Questions for the draft

For killhook/killhook. Each is answered here only provisionally:

1. **Who renews a lease, and with what record?** The proposal is the receiving system's own checks at successive steps (D-201). The other options are the agent's new calls, and a push from the Warden, for which no record exists.
2. **What does a wait mean at a renewal?** Table 4 says a hold renews nothing. Table 10 says a wait keeps the prepared work. For an effect already in place, the two point different ways.
3. **Does "silence means abort" end a lease at once,** or is the lease kept to its term, as the watchdog tolerates a lost Warden for its interval?
4. **What are a lease's term and renewal interval,** and should they relate to the watchdog's interval? The draft gives neither.
5. **What ends a lease when nothing goes wrong:** a duration in the action, the agent, or the end of the run that released it?
6. **Is a lease's end reported, and how?** §8.6 allows one outcome per call, and Table 13 has no "ended". A watchdog's level is "reported to the Warden when contact is restored", but nothing reports a lease that ended.
7. **Where is an undo step recorded, by whom, and how does the Warden know how to call it?** "An undo step is recorded" does not say. The step must not come from the agent.
8. **What triggers an undo?** Kill only, or also a halt's escalation and the watchdog's kill? Which calls: every compensable call ever released beneath the target, or only those of runs live at the kill? And what about a call whose outcome is not yet heard?
9. **With which credential is an undo made?** The kill revokes the agent's credential (Tables 1 and 4), so "the Warden's own authority" seems to need a credential of the Warden's own, provisioned with the Warden's key at the receiving system (§8.7).
10. **Which name does an undo's token carry?** Table 9 says "the name of the agent that made the call". With the agent's name, Table 12 aborts every undo with reason 20, because the name is killed. The Warden has no name in Section 4. And what, if anything, can stop an undo?
11. **What class does an undo have,** and does the gate's strictest rule for a final call apply to a call no agent made?
12. **Whose outcomes are "undone" and "undo failed":** the undo's own, or the original call's? What does a report's `calls` show for an undone call, and is the undo listed? `releasedCall` has no member that could link the two.
13. **Should an undo outcome that arrives after a report lead to a later report** (§7.4 allows one to replace another), or only to the log? D-120 says only the log.
