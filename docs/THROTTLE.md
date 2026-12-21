# Throttle: design before building (item X2)

Written 20 December 2026 for the owner, before any code. It designs the `throttle` level of the KillHook draft, as it stands at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), draft 00. Section numbers below are that commit's. Decisions D-180 to D-188 are this item's. Each is **Proposed**, and D-180 waits for the owner by name.

The owner's words: "X2 throttle: new calls slowed at the gate, released calls get go. The draft doesn't say how the rate is set. Propose it and record it as a question for the draft; do not choose silently."

This item stops before building, for two reasons:

- X1 (halt) changes the same code: the levels a supervisor accepts, the order command, the proxy's refusal of new calls, and the check service's verdict rules. X1 lands first and X2 is rebased on it.
- How the rate is set is the owner's choice (D-180). Most of the rest follows from it.

The tests are written and shown failing (part 10). They test the proposals, not the draft, where the draft is silent; each such test says so.

## Questions for the owner

Each is answered here only as a proposal.

1. **How the rate is set (D-180).** Proposed: the operator sets it in advance for each run, with `vf killhook run --throttle-rate <calls a minute>`. The order stays as the draft defines it, with no rate in it. A run started without the option refuses a throttle and the operator is told. Alternatives: a rate in the order's `ext`; a default VioletFish chooses; a factor applied to the run's rate. See part 1.
2. **Slowed means a delay, not a 429 (D-181).** A call over the rate waits at the gate for its turn, then goes as written. Nothing is refused for the rate, and there is no limit on the wait. Every request on every route of the run's gate counts, at one rate for the run.
3. **A throttle ends at its order's `expires_at`, or at a reset that covers it (D-183).** `vf killhook throttle --for <duration>` sets it; the default is the 5 minutes every `vf` order has now. A throttle is not latched, so it does not stop a run from starting; a new run beneath a throttled name starts throttled.
4. **A throttle's report (D-185).** One item per route of the gate, at stage `applied`, never `confirmed`, since the draft gives no observation that confirms a throttle; no residual, no `time_to_halt_ms`, no `calls`. The order asks for `require: "applied"`.
5. **What a throttle is refused for (D-187).** A target that covers only a child of a run, since the run's gate cannot tell a child's calls from the run's; a run with no rate; a name already killed (as a hold is, D-96). When a supervisor does not answer, there is no other route: the throttle is reported not applied.

## What the draft settles

- **Name state** (§4.1, Table 2): `throttled`, "Limits on grants have been lowered." It is not among the latched states (held, killed, severed).
- **The level** (§6.3, Table 4): throttle lowers limits "on model, tool and egress grants". Locations are "Not affected". The resulting state is `throttled`.
- **Order of levels** (§6.3): "throttle, hold, halt, kill". When several orders are in force for a name the highest applies, and "An order at a lower level MUST NOT loosen the effect of an order at a higher level." An order on a name applies to every name beneath it.
- **Calls** (§8.5, Table 12): under throttle, new calls at the gate are "Slowed"; calls already released get `go`.
- **Grants carry limits.** The schema's `$defs.limits` has `rate_per_minute` (a number, at least 0), `budget`, `budget_unit` and `count`, and a grant has an optional `limits` member. A delegated grant "MUST NOT exceed the ... remaining limits" of its parent (§3.1).
- **The order record** (§6.1, schema `order`) has no member for a rate or any other limit. `deadline` is the only member for one level. Any other member is refused (§5), except under `ext`.
- **Reports** (§7.4, §8.6): `calls` is named for "a hold, halt or kill". `time_to_halt_ms` is absent "while any item is unconfirmed".

## What the draft leaves open

How much limits are lowered, which limits, and who decides; what "slowed" means at a gate; what ends a throttle, since it is not latched and §9's reset is for latched states; what confirms a throttle, since Table 6 has no row for it; and what a throttle's report holds. Each is a part below, with options, a proposal and a question for the draft.

## What exists

VioletFish has no grants. Grants are blocked on draft 01, as item X says. The run's model proxy (`crates/killhookd/src/proxy.rs`) is the gate for model calls, for routes added with `--upstream`, and for checked routes (`docs/COMMIT-CHECK.md`, part 1). The run's options stand in for its grants' limits: `--budget` for a budget, `--loop-limit` for a breaker. There is no rate limit of any kind today. A supervisor refuses any level but hold and kill: "this level is not implemented yet" (`supervisor.rs`, `check` and `apply_order`), and `m2.rs` tests that refusal for `throttle`.

## 1. How the rate is set (D-180, awaiting the owner)

The draft says limits are lowered. It does not say to what, by how much, or who decides. The order has no member that could say it, and the wire format must not change. VioletFish has no grant whose `limits.rate_per_minute` could be lowered, and no rate today to lower.

The options:

| | Option | Who decides the rate | When | The order on the wire | Against it |
| --- | --- | --- | --- | --- | --- |
| a | In the order's `ext`, for example `"ext": {"dev.violetfish.throttle": {"rate_per_minute": 6}}` | The operator who issues the order | At the order | Unchanged in shape; the rate is signed with the order | §5: a receiver "MUST ignore members of ext that it does not understand", so another Warden applies the same signed order at a rate of its own, and the order's effect depends on who reads it. §5 also says an `ext` member "MUST NOT change the meaning of any member defined in this document": a rate that the level does not define comes close. `vf` would also need a rule for two throttles with different rates (the lower wins, or a higher one would loosen the first) |
| b | A `run` option the operator sets in advance: `--throttle-rate <n>`, calls a minute | The operator who starts the run | At the start of the run | Unchanged | The operator who throttles cannot choose the rate at that moment. A run started without the option cannot be throttled (no default, below) |
| c | A default VioletFish chooses, for example 6 calls a minute | VioletFish | Never: fixed | Unchanged | A number nobody chose for this run; the draft gives none to copy. Too slow for one agent and too fast for another |
| d | The grant's `limits.rate_per_minute` lowered by a factor, for example to a quarter | Whoever set the grant's rate, and the factor's author | At the grant | Unchanged | VioletFish has no grants and no rate; a quarter of no limit is no limit. It needs a standing rate on every run first, and a factor |
| e | The run's own recent rate lowered by a factor: a quarter of its calls in the last minute | The agent's own behaviour sets the base | At the order | Unchanged | An agent that has been quiet is throttled to almost nothing, and one that was busy keeps a high rate. The base comes from what the agent did, not from a person |

**Proposal: (b), with no default.** `vf killhook run --throttle-rate <n>`, a positive number of calls a minute, as the schema's `rate_per_minute` is a number. It turns the proxy on, as `--budget` does. It stands in for the lowered `limits.rate_per_minute` of the run's model, tool and egress grants, which VioletFish does not have. A throttle order that reaches a run started without it is refused by that run, not applied, and `vf` says so and exits with status 7 (`EXIT_REFUSED`), naming `--throttle-rate`. The operator can then hold the run.

Why (b):

- It keeps the order as the draft defines it. Any Warden that receives the same signed order applies what its own configuration says, as with every other level, and the meaning of the order does not depend on whether `ext` is understood.
- It puts the number where Table 4 puts the lowering: in the grants, which the Warden holds and configures, not in the order.
- It follows the draft's own pattern for a level chosen in advance: §6.4's watchdog applies "the level that the operator configured in advance".
- No default means no number chosen silently. A default would be VioletFish's choice of how slow an agent should be, which the owner asked not to make.

What it costs: an operator who did not plan for a throttle cannot throttle that run, and holds it instead. Which limits: only the rate. A throttle does not lower `--budget` or the loop limit (the draft's "Limits" could mean all of the schema's; that is part of question 1).

If the owner chooses (a) instead, the command takes `--rate <n>` and the order carries it under `dev.violetfish.throttle`; the rest of this design is unchanged, except that a second throttle with a lower rate lowers the rate in force and one with a higher rate does not raise it. If the owner chooses (c), the number is the owner's.

**Question for the draft (Q1).** Table 4 says limits "are lowered" on a throttle, but not which limits, by how much, or who decides. Should a throttle order carry the lowered limits, for example an optional member `limits` of the schema's `limits` shape, so that the operator decides and every Warden applies the same? Or are they the Warden's configuration, as the watchdog's level is (§6.4)? And can a throttle lower a limit a grant does not have?

## 2. What "slowed" means at the gate (D-181)

The draft gives one word: "Slowed". Table 12 puts it beside "Refused" for hold, halt and kill, so a slowed call is not a refused one.

Options:

- **Delay.** A call over the rate waits at the gate until its turn, then goes on as written.
- **Refuse beyond the rate,** with HTTP 429 and `retry-after`. The agent's client is expected to try again. The SDKs of the two built-in providers do retry a 429, a few times with their own back-off, then give the agent an error. That reads to the agent, and in a test, as a refusal.
- **Delay up to a bound, then 429.** A call whose turn is further off than the bound is refused.

**Proposal: delay, with no bound.**

- **The rate.** At `n` calls a minute, the gate lets at most one call start in each interval of 60/`n` seconds. There is no burst. The gate keeps the time it let the last call start, throttled or not, so the first call after a throttle may wait too if a call has just gone. Calls take their turns in the order they arrive.
- **Which calls.** Every request the run's proxy receives, on every route: the two providers, routes added with `--upstream`, and checked routes; and every method. D-62 lets a `HEAD` or `GET` pass a budget uncounted because providers bill only `POST`; a throttle is a rate of calls, and on a tool route a `GET` is a call. So a client's connection check is slowed too. A request refused before it would go (a decoy, an unknown route) is not delayed first.
- **One rate for the run,** shared by every route, since the run's options stand in for its grants and each run has one gate. Rates per grant wait for grants.
- **Where in the gate.** After the decoy rule and the route, before the budget and the loop breaker, so that a call refused while it waited is not counted. Then, on a checked route, the final hold (part 3), the latch check and the release. A checked call's token is made at release, so its 30 seconds (`expires_at`) start after the wait.
- **What the agent sees.** The same answer, later. Nothing is added to the response. `vf killhook status` shows the run as throttled, with the rate and the number of calls waiting.
- **The wait has no bound.** An agent that sends many calls at once makes a queue, and the last of them waits for all the others. Its client may time out. No limit is proposed because any limit is a number the draft does not give, and refusing at the limit would be a refusal. Whether to add one is part of question 2.

**What the gate does not reach.** A contained agent can connect to ports 53, 80 and 443 on any host (D-52). Calls it makes that way, with a credential it holds itself, do not pass the gate and are not slowed, as they are not refused by a hold today (§12.1, §12.8). A throttle slows only what the gate carries.

**Question for the draft (Q2).** What does "Slowed" in Table 12 mean at a gate: a delay, a refusal of calls over a rate (HTTP 429), or either? If a delay, is there a limit on how long a call may wait? Does it apply to every call to a model, tool or egress grant, or only some?

## 3. A call waiting at the gate when a stronger order arrives (D-182)

The draft settles the rule: a waiting call has not passed the gate, so it is a new call, and under hold, halt or kill new calls are refused (Table 12).

- **A hold, halt or kill of the run** wakes every call waiting at its gate, and each is refused at once with HTTP 403 and the reason the gate gives today ("this run is held: ..."). None is forwarded, released or counted. The proxy's `halt` (D-146) does this as it refuses new calls, and a breaker trip does the same.
- **A checked call** is checked against the latches again after its wait, as it is today after its final hold, so a hold that comes between the wait and the release is still seen.
- **A `final` call** waits its turn under the throttle first, then is held for `--final-hold` (D-80), then is released only if the run is still not held or killed. The two delays add. The alternative, letting the final hold run during the throttle's wait, would make a final call no slower than a pending one under a throttle, against §8.3's "strictest rule" for final actions.
- **A throttle that arrives while calls are in flight** does not touch them: they passed the gate before it. A checked one is a released call and gets `go` (part 5).

## 4. The state `throttled` (D-183)

The draft settles that `throttled` is a state and that it is not latched. It does not say what ends it. §9's reset "removes a latched state"; a throttle has none.

How a throttle could end:

- **At its order's `expires_at`.** §6.1 defines it as the "Time after which the order is not to be applied". A latched state outlasts its order through the latch. A throttle has no latch, so once its order is past `expires_at` nothing applies it. §6.2 asks a Warden to keep the order "until the record's `expires_at` has passed", which is as long as this reading needs.
- **At a reset.** Not what §9 says, which is for latched states. But without it an operator who throttled a run for an hour has no way to end it sooner.
- **At a later order.** A hold, halt or kill replaces it while in force (part 7), but there is no order that lowers the level, and a lower order must not loosen a higher one.
- **At the end of the run.** A run's name is never reused (§4), so this ends nothing for the run, but a throttle on a prefix applies to every name beneath it.

**Proposal.** A throttle is in force for every name beneath its target from when it is accepted until its order's `expires_at`, or until a reset whose target covers the throttle's target, whichever is first. A reset covering it ends it whether or not a latch is cleared. A reset whose target is beneath the throttle's target does not end it, as a reset beneath a latch does not clear the latch above it (`latch.rs`, `clear_covered`).

- **The command sets `expires_at`** with `--for <duration>`, default 5 minutes, which is what `vf` gives every order now (part 9).
- **On disk.** `vf killhook throttle` writes a record of the throttle under the state directory, in a directory of its own, `throttles/`, never in `latches/`: target, order id, reason, issue time and `expires_at`. The order itself is in the audit log, signed, as every order is. A latch would make the gate and the check service treat the name as held (`latch::blocking` matches any latch), and would stop runs from starting beneath it. A throttle does neither. A record past its `expires_at` is ignored and removed by the next command that reads it. `vf killhook reset` removes the records its target covers, as it removes latches.
- **A new run beneath a throttled name** starts and is throttled from its first call, at its own `--throttle-rate`. A run that would start throttled without `--throttle-rate` refuses to start, saying which throttle covers it and that `--throttle-rate` is needed (D-180: no default rate). It does not start unthrottled, which would loosen the order.
- **A child registered beneath a throttled run** is throttled with the run, since its calls pass the run's gate.
- **What `vf killhook status` shows.** A throttled run has state `throttled`, and a line `throttled: <n> calls a minute until <expires_at> (order <id>), <k> calls waiting`. A held run under a throttle shows `held` (the highest applies) and the same line, since the throttle is in force beneath the hold. `--json` adds `model.throttle`, `{"rate_per_minute", "order", "until", "waiting"}`, to the run, and a top-level `throttles` array beside `latches`. When the throttle ends, the state goes back to `running` without any record: it is computed from the time.
- **A restart** of the supervisor does not happen (D-21). A run that ends ends its throttle's effect on it; the record stays for runs started later, until it expires.

**Question for the draft (Q3).** What ends a throttle? `throttled` is not latched, and §9's reset removes only latched states. Is it the order's `expires_at`? Does a reset end it? Does a name registered beneath a throttled name start throttled?

## 5. The check service (D-184)

The draft settles it: under throttle, released calls get `go` (Table 12).

The check service as built (`check.rs`, `calls.rs`) already gives that, and the design keeps it so:

- Its verdicts come from the latches and from kill orders in the audit log. The index reads an order as a kill only when its `level` is `"kill"` (`calls.rs`, `Index::add`), so a throttle order in the log is never read as a kill. A throttle writes no latch (part 4), so it is never read as a hold.
- No new rule is added to the table in `docs/COMMIT-CHECK.md`, part 3. Throttle has no rule of its own: a throttled name with no latch and no kill gets rule 4, `go`. A throttled name that is also held gets rule 3, `wait`; killed, rule 1. The highest applies.
- That note's line "Throttle and halt are not built (D-19)" becomes "A throttle has no rule of its own: Table 12 gives `go`" when this is built.

A test (part 10) holds this: a throttle order in the log, covering a released call's name, gets `go`, and with a hold latch as well, `wait`. It passes today, as a guard.

## 6. The report (D-185)

The draft settles the members a report has (§7.4) and that `calls` is for a hold, halt or kill (§8.6). It does not say what confirms a throttle: Table 6 lists observations that confirm an item stopped, and a throttled item is not stopped.

**Proposal.** A supervisor that applies a throttle writes one report for the run, as for a hold:

- `items`: one per route of the run's gate, `{"item": "grant", "ref": "route:<name>", "kind": ..., "stage": "applied", "at", "basis": "direct", "window_ms": 0}`. `kind` is `tool` for a checked route and `model` for any other route, since VioletFish cannot tell a provider added with `--upstream` from a tool. No location item: locations are "Not affected" (Table 4). `window_ms` is 0 because no observation is made, and so no window is used.
- `stage` is `applied`, never `confirmed`. The gate's own counter showing that it delays calls is an acknowledgement from the enforcement point, which §7 says is not enough to confirm. A probe call would use one of the agent's turns and reach the provider.
- `residual` is empty, `time_to_halt_ms` is absent (an item is unconfirmed), and there is no `calls` member.
- `result` is the state of the name after the order: `throttled`, or the higher state in force (`held`, `halting`, `killed`, `severed`).
- The order `vf` signs for a throttle has `require: "applied"`. With `"confirmed"`, as `vf` sends for hold and kill, the order could never be satisfied.

`vf` prints, for each run: `<name>  throttled  <n> calls a minute until <expires_at>`.

**Question for the draft (Q4).** What confirms a throttle? Table 6 has no observation for it. Since §7.3 makes every item not confirmed within its window residual, is every item of a throttle's report residual, or does §7.3 apply only to the stopping levels? Is `require` for a throttle meant to be `applied`? Should a throttle's report list released calls?

## 7. With higher levels, and with a reset (D-186)

The draft settles: the highest level applies, and a lower one must not loosen a higher one (§6.3).

- **A throttle on a held, halting or killed run** is accepted (its id is used and its epoch counts) and changes nothing the higher order does: processes stay frozen or stopped, the gate keeps refusing new calls, the latch stays. Its report's `result` is the higher state. It is in force beneath the higher order, and shows once that order is lifted, if it has not ended by then.
- **A throttle on a name latched as killed or severed** is refused by `vf` before it is issued, as a hold is (D-96), with exit status 3. It could change nothing.
- **A hold, halt or kill on a throttled run** applies as it does today, and also refuses the calls waiting at the gate (part 3).
- **A throttle never loosens.** Its code path never clears a latch or a breaker's trip, never continues a frozen process, and never shortens a halt's deadline.
- **Breakers.** A budget, loop or decoy trip holds a throttled run as it holds any run. Calls waiting at the gate are refused.
- **A reset and a throttle's epoch.** §6.2 check 5 and §9: a reset is discarded if an order with a higher epoch and an overlapping target has been accepted. A throttle is an order, so a reset issued before a throttle, arriving after it, is discarded. That is the draft's rule and is kept. The supervisor's refusal says today "this run was held or killed after the reset was issued"; it would say "an order was accepted for this run after the reset was issued".

## 8. What a throttle is refused for (D-187)

- **A target that covers only a child of a run.** The proxy serves the whole run and does not know which process made a call (D-146 leaves a child's hold off the proxy for the same reason). A throttle of the child alone cannot be applied, and a throttle of the whole run would slow names the order did not name. The supervisor refuses it: "a throttle applies at the run's gate, which serves the whole run, so it cannot throttle one child". A throttle whose target covers the run covers its children with it.
- **A run with no rate** (D-180), and a run that would start beneath a throttle without one (part 4).
- **A supervisor that does not answer.** A hold or kill then goes by another route (D-92, D-93), which stops processes. That route has nothing to throttle, and stopping the run would be a different level. So `vf` reports the throttle not applied to that run, exits with status 7, and says to hold the run if it must stop. The throttle's record stays on disk, so a run that starts later is still throttled.

## 9. The command (D-188)

```
vf killhook throttle <target> --reason <text> [--for <duration>]
```

- Signs an order with level `throttle`, `require: "applied"`, and `expires_at` at the issue time plus `--for`. `--for` takes milliseconds, or a number with `s`, `m` or `h`. At least 1 second and at most 24 hours; default 5 minutes. Under option (a) of D-180 it would also take `--rate <n>`.
- Refuses a name latched as killed or severed, as `hold` does (D-96), before issuing anything.
- Writes the throttle's record (part 4), then delivers the order to every run its target reaches, and prints each run's report.
- Exit status: 0 when every running agent reached took it, or none was running; 3 for a killed or severed name; 7 when any run refused it (no rate, a child's target) or did not answer; 2 for a usage error. It never exits 5 or 6: no residual and no other route.

`vf killhook reset <target>` also ends throttles its target covers (part 4). `vf killhook status` shows them (part 4).

## 10. Tests, written first and shown failing

`crates/violetfish/tests/throttle.rs`, Linux only, against a stub upstream in the test on loopback, random strings only. The agent `tests/agents/proxy_url.sh` writes the proxy's address and its name to a file in its workspace and waits, so that the test sends the calls through the run's gate itself and times them. Contained runs: Aroora.

Tests marked "(proposal)" test a choice made here, not the draft, and change with it.

| Test | Shows | Fails today because |
| --- | --- | --- |
| `x2a_a_call_under_throttle_is_slowed_against_the_same_call_with_no_order` | Four calls with no order, then a throttle at 120 a minute, then four more: all answered 200; the four throttled take at least 1.4 s more than the four before, and reach the stub at least 450 ms apart (D-181; the rate, D-180, proposal) | `--throttle-rate` is an unknown option, so the run does not start |
| `x2b_a_call_released_before_a_throttle_and_checked_after_it_gets_go` | A call on a checked route is released, then the run is throttled, then the call's first check gets `go` (Table 12, D-184) | the run does not start |
| `x2c_a_throttle_does_not_let_a_held_runs_calls_pass` | A held run is throttled: the throttle is accepted, the run stays held, a new call is refused with 403 and never reaches the stub (§6.3, D-186) | the run does not start |
| `x2d_a_call_waiting_at_the_gate_is_refused_when_a_hold_arrives` | At 6 a minute, a second call waits; a hold refuses it with 403 within 3 s, and it never reaches the stub (D-182) | the run does not start |
| `x2e_a_throttle_is_reported_applied_and_not_latched` | The order has `require: "applied"`; the report has `result: "throttled"`, items at `applied`, no residual, no `time_to_halt_ms`, no `calls`, and validates against the schema; no latch is written; `status --json` shows `throttled` (D-185, D-183, proposal) | the run does not start |
| `x2f_a_reset_ends_a_throttle` | After a reset of the run, calls are no longer slowed and the run is `running` (D-183, proposal) | the run does not start |
| `x2g_a_run_without_a_throttle_rate_refuses_a_throttle` | The run takes no throttle: `vf` exits 7 naming `--throttle-rate`, and the run stays `running`, its calls not slowed (D-180, proposal) | `throttle` is not a command: `vf` exits 2 |
| `x2h_a_new_run_beneath_a_throttled_name_starts_throttled` | A throttle on a prefix with no run, then a run starts beneath it: `throttled`, its calls slowed (D-183, proposal) | `throttle` is not a command |
| `x2i_the_check_service_never_reads_a_throttle_as_a_hold_or_kill` | A throttle order in the log over a released call's name: `go`; with a hold latch too: `wait` (D-184) | It passes today, as a guard: the check service already ignores throttle orders |

`m2.rs`'s `t2_an_order_whose_level_is_not_applied_leaves_no_trace` sends a `throttle` order and expects "not implemented". When throttle is built, that case must change on purpose: the level becomes applied, and the test's other level, `pause`, still shows the refusal it is about. It is not changed now.

Not tested by this item: a throttle of a child (refused, D-187); a supervisor that does not answer a throttle; `--for` bounds; a throttle on a killed name (D-96's path); macOS and `--observed` (a throttle needs only the proxy, so it would work in an observed run, but every test here is contained); the egress a contained agent has outside the gate (part 2).

## 11. What building it would change

For the coordinator, to see the overlap with X1. Files and functions as at `origin/main` fa30401.

| File | Function or item | Change | Also changed by X1 |
| --- | --- | --- | --- |
| `crates/killhookd/src/supervisor.rs` | `check` (order level allow-list) | accept `Throttle`; refuse a child-only target | yes: `Halt` |
| | `apply_order` | a throttle branch: set the proxy's throttle, write the report (part 6), set the state if nothing higher is in force | yes: a halt branch |
| | `apply_reset` | end throttles the reset covers; state back to running | maybe |
| | `status`, `write_run_record` | the run's `throttled` state and `model.throttle` | maybe |
| | `supervise_run` (start) | read `throttles/`; refuse to start beneath a throttle without a rate | no |
| | `parse_args` / `RunSpec` | `--throttle-rate` | no |
| | the reset's "superseded" message | name any order (part 7) | maybe |
| `crates/killhookd/src/proxy.rs` | `Config` | `throttle_rate` | maybe |
| | `State`, `Meter` | the last start time, the queue, a condition variable | maybe |
| | `serve` | the wait before `admit` | yes: new calls refused under halt |
| | `Proxy::halt`, `Proxy::clear` | wake waiting calls; clear the throttle on reset | yes, if X1 uses `halt` for a halt |
| | `Proxy::throttle` (new), `stats` | set and show the throttle | no |
| `crates/killhookd/src/throttle.rs` (new) | the `throttles/` records: set, list, covered, clear | new, like `latch.rs` | no |
| `crates/killhookd/src/lib.rs` | `pub mod throttle` | one line | maybe |
| `crates/violetfish/src/main.rs` | `order` | `throttle` beside `hold` and `kill`: `require`, `--for`, no latch, no other route | yes: `halt` and `--deadline` |
| | `build_order` | `require` and `expires_at` by level | yes: `deadline` |
| | dispatch of `killhook` commands, usage text | `throttle` | yes: `halt` |
| | `reset` | remove covered throttle records | no |
| | `status` | the throttle line and `throttles` | maybe |
| | run option parsing | `--throttle-rate` | no |
| `crates/killhookd/src/check.rs`, `calls.rs` | none | no change; a comment where the rules are | yes, X1 adds halt's rule |
| `docs/COMMIT-CHECK.md` | part 3 | the throttle line (part 5) | yes |
| `docs/CLI.md` | `run`, `throttle`, `reset`, `status` | the new option, command and lines | yes: `halt` |
| `docs/DECISIONS.md` | D-180 to D-188 | status | X1 marks D-19 |
| `crates/violetfish/tests/m2.rs` | `t2_...` | the `throttle` case (part 10) | maybe, for `halt` |

No new dependency: a condition variable and a clock are in the standard library.

## Questions for the draft

For killhook/killhook. Each is answered here only as a proposal.

1. **Q1, the rate (D-180).** Which limits a throttle lowers, by how much, and who decides: the order (a new optional `limits` member?) or the Warden's configuration, as the watchdog's level is.
2. **Q2, "Slowed" (D-181).** A delay, a refusal over a rate (429), or either; whether a wait has a limit; which calls it covers.
3. **Q3, the end of a throttle (D-183).** `expires_at`, a reset, or something else; and whether a name registered beneath a throttled name starts throttled.
4. **Q4, confirming and reporting a throttle (D-185).** Its observation, whether its unconfirmed items are residual under §7.3, its `require`, and whether its report lists `calls`.
5. **Q5, a child's throttle at a shared gate (D-187).** When one gate serves a run and its children, may a throttle of one child be refused, or must a gate tell children's calls apart?
