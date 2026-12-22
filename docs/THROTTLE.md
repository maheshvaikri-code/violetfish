# Throttle (item X2)

**Built on 21 December 2026**, as this note and D-180 to D-189 describe, after X1's halt landed. Part 12 says what was built, where, what was learned, and what was not tested. The parts before it are the design as written and amended before the build; where the build settled a detail they left open, part 12 says so.

Written 20 December 2026 for the owner, before any code. It designs the `throttle` level of the KillHook draft, as it stands at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), draft 00. Section numbers below are that commit's. Decisions D-180 to D-189 are this item's.

Amended the same day after the owner's answers. D-180, D-181, D-182, D-185 and D-187 are accepted as proposed, provisional until draft 01. D-183 is changed by the owner: a throttle does not end at its order's `expires_at` (part 4). The owner asked for one addition, the most calls that may wait at the gate and what happens to the next one (part 2, D-189, proposed). The owner confirmed that a reset issued before a throttle and arriving after it is rightly discarded under Section 9; only the refusal's text is fixed (part 7). D-184, D-186, D-188 and D-189 are proposed.

The owner's words: "X2 throttle: new calls slowed at the gate, released calls get go. The draft doesn't say how the rate is set. Propose it and record it as a question for the draft; do not choose silently."

Amended again on 21 December 2026: the owner accepted D-184, D-186, D-188 and D-189 as proposed, and X2 was built ahead of X6.

The tests were written and shown failing before the build (part 10), and pass after it. They test the proposals, not the draft, where the draft is silent; each such test says so.

## Where each decision stands

| # | In short | Status |
| --- | --- | --- |
| D-180 | The rate is set in advance per run, `run --throttle-rate <calls a minute>`; no rate in the order; no default, so a run without it refuses a throttle (part 1) | Accepted, provisional until draft 01 |
| D-181 | Slowed is a delay, not a 429 for the rate; every request on every route of the run's gate, one rate per run (part 2) | Accepted, provisional until draft 01 |
| D-182 | A call waiting at the gate is refused by a hold, halt, kill or breaker trip; a final call waits, then its final hold (part 3) | Accepted, provisional until draft 01 |
| D-183 | A throttle ends at a reset, at the end of the run, or when a higher level replaces it; not at its order's `expires_at` (part 4) | Changed by the owner |
| D-184 | The check service gives go under a throttle, with no new rule (part 5) | Accepted by the owner on 2026-12-21, built as proposed |
| D-185 | The report: items at `applied`, no residual, no `time_to_halt_ms`, no `calls`; `require: "applied"` (part 6) | Accepted, provisional until draft 01 |
| D-186 | With higher levels: a higher level replaces a throttle; the reset's refusal text names any order (part 7) | Accepted by the owner on 2026-12-21, built as proposed |
| D-187 | A child-only target is refused; no other route when a supervisor does not answer (part 8) | Accepted, provisional until draft 01 |
| D-188 | The command, and the record that throttles runs starting beneath the target before the order's `expires_at` (parts 4 and 9) | Accepted by the owner on 2026-12-21, built as proposed |
| D-189 | At most the rate rounded up may wait, or `--throttle-queue <n>`; the next call gets 429 at once (part 2) | Accepted by the owner on 2026-12-21, built as proposed |

## Open for the owner

1. **No time limit (D-183).** The owner allowed one as a `run` option. None is proposed or built: see part 4.

D-188 and D-189, open here before, were accepted on 21 December 2026.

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

## 1. How the rate is set (D-180, accepted)

The draft says limits are lowered. It does not say to what, by how much, or who decides. The order has no member that could say it, and the wire format must not change. VioletFish has no grant whose `limits.rate_per_minute` could be lowered, and no rate today to lower.

The options:

| | Option | Who decides the rate | When | The order on the wire | Against it |
| --- | --- | --- | --- | --- | --- |
| a | In the order's `ext`, for example `"ext": {"dev.violetfish.throttle": {"rate_per_minute": 6}}` | The operator who issues the order | At the order | Unchanged in shape; the rate is signed with the order | §5: a receiver "MUST ignore members of ext that it does not understand", so another Warden applies the same signed order at a rate of its own, and the order's effect depends on who reads it. §5 also says an `ext` member "MUST NOT change the meaning of any member defined in this document": a rate that the level does not define comes close. `vf` would also need a rule for two throttles with different rates (the lower wins, or a higher one would loosen the first) |
| b | A `run` option the operator sets in advance: `--throttle-rate <n>`, calls a minute | The operator who starts the run | At the start of the run | Unchanged | The operator who throttles cannot choose the rate at that moment. A run started without the option cannot be throttled (no default, below) |
| c | A default VioletFish chooses, for example 6 calls a minute | VioletFish | Never: fixed | Unchanged | A number nobody chose for this run; the draft gives none to copy. Too slow for one agent and too fast for another |
| d | The grant's `limits.rate_per_minute` lowered by a factor, for example to a quarter | Whoever set the grant's rate, and the factor's author | At the grant | Unchanged | VioletFish has no grants and no rate; a quarter of no limit is no limit. It needs a standing rate on every run first, and a factor |
| e | The run's own recent rate lowered by a factor: a quarter of its calls in the last minute | The agent's own behaviour sets the base | At the order | Unchanged | An agent that has been quiet is throttled to almost nothing, and one that was busy keeps a high rate. The base comes from what the agent did, not from a person |

**Accepted by the owner, provisional until draft 01: (b), with no default.** `vf killhook run --throttle-rate <n>`, a positive number of calls a minute, as the schema's `rate_per_minute` is a number. It turns the proxy on, as `--budget` does. It stands in for the lowered `limits.rate_per_minute` of the run's model, tool and egress grants, which VioletFish does not have. A throttle order that reaches a run started without it is refused by that run, not applied, and `vf` says so and exits with status 7 (`EXIT_REFUSED`), naming `--throttle-rate`. The operator can then hold the run.

Why (b):

- It keeps the order as the draft defines it. Any Warden that receives the same signed order applies what its own configuration says, as with every other level, and the meaning of the order does not depend on whether `ext` is understood.
- It puts the number where Table 4 puts the lowering: in the grants, which the Warden holds and configures, not in the order.
- It follows the draft's own pattern for a level chosen in advance: §6.4's watchdog applies "the level that the operator configured in advance".
- No default means no number chosen silently. A default would be VioletFish's choice of how slow an agent should be, which the owner asked not to make.

What it costs: an operator who did not plan for a throttle cannot throttle that run, and holds it instead. Which limits: only the rate. A throttle does not lower `--budget` or the loop limit (the draft's "Limits" could mean all of the schema's; that is part of question 1).

**Question for the draft (Q1).** Table 4 says limits "are lowered" on a throttle, but not which limits, by how much, or who decides. Should a throttle order carry the lowered limits, for example an optional member `limits` of the schema's `limits` shape, so that the operator decides and every Warden applies the same? Or are they the Warden's configuration, as the watchdog's level is (§6.4)? And can a throttle lower a limit a grant does not have?

## 2. What "slowed" means at the gate (D-181, accepted; D-189, proposed)

The draft gives one word: "Slowed". Table 12 puts it beside "Refused" for hold, halt and kill, so a slowed call is not a refused one.

Options:

- **Delay.** A call over the rate waits at the gate until its turn, then goes on as written.
- **Refuse beyond the rate,** with HTTP 429 and `retry-after`. The agent's client is expected to try again. The SDKs of the two built-in providers do retry a 429, a few times with their own back-off, then give the agent an error. That reads to the agent, and in a test, as a refusal.
- **Delay up to a bound, then 429.** A call whose turn is further off than the bound is refused.

**Accepted by the owner, provisional until draft 01: a delay (D-181).** The wait is bounded by the number of calls that may wait (D-189, proposed, below).

- **The rate.** At `n` calls a minute, the gate lets at most one call start in each interval of 60/`n` seconds. There is no burst. The gate keeps the time it let the last call start, throttled or not, so the first call after a throttle may wait too if a call has just gone. Calls take their turns in the order they arrive.
- **Which calls.** Every request the run's proxy receives, on every route: the two providers, routes added with `--upstream`, and checked routes; and every method. D-62 lets a `HEAD` or `GET` pass a budget uncounted because providers bill only `POST`; a throttle is a rate of calls, and on a tool route a `GET` is a call. So a client's connection check is slowed too. A request refused before it would go (a decoy, an unknown route) is not delayed first.
- **One rate for the run,** shared by every route, since the run's options stand in for its grants and each run has one gate. Rates per grant wait for grants.
- **Where in the gate.** After the decoy rule and the route, before the budget and the loop breaker, so that a call refused while it waited is not counted. Then, on a checked route, the final hold (part 3), the latch check and the release. A checked call's token is made at release, so its 30 seconds (`expires_at`) start after the wait.
- **What the agent sees.** The same answer, later. Nothing is added to the response. `vf killhook status` shows the run as throttled, with the rate and the number of calls waiting.
**How many calls may wait, and the next one (D-189, proposed).** The owner asked for this. The draft says nothing about it. Without a bound, an agent that sends many calls at once makes a queue as long as its burst, and the last of them waits for all the others, longer than its client waits.

The options:

- **No bound,** as first proposed. A burst of 50 calls at 6 a minute makes the last wait over 8 minutes.
- **A fixed number,** for example 10. A number the draft does not give, the same for every rate.
- **A number from the rate.** At `n` calls a minute, `ceil(n)` calls may wait, so the last of them waits about one minute: the rate's own unit. No new number is chosen.
- **A `run` option,** set in advance with the rate.

What happens to the next call:

- **Refused with HTTP 429** (Too Many Requests) and `retry-after`. The call is not forwarded, so it can be sent again. The two built-in providers' SDKs retry a 429 with their own back-off.
- **Refused with 403,** as a hold refuses. That reads as a stop, which a throttle is not.
- **The run is held,** as a breaker holds it. A higher level than the order asked for.
- **The oldest waiting call is dropped** for the new one. A call that waited its turn would lose it.

**Proposal.** By default, `ceil(n)` calls may wait at `n` a minute, and at least 1. `vf killhook run --throttle-queue <n>`, a whole number of at least 1, sets another number, in advance as the rate is. It needs `--throttle-rate`. The call that would make one more waiting is refused at once:

- HTTP 429, with `retry-after` set to the whole seconds until the first waiting call's turn, when a place frees, at least 1;
- a body shaped as the gate's other refusals are, with a message starting `KillHook:` that says the run is throttled at `n` calls a minute and `k` calls are already waiting;
- not forwarded, not counted against a budget, not released (no token, no release record), and the run is not held. The refusals are counted in the proxy's `refused`, as other refusals are.

This bounds D-181's "no limit on the wait": a call waits at most about `queue / n` minutes. A call that passes the gate at once does not count as waiting. Calls the agent's client sends again after a 429 take their turn as new calls.

**What the gate does not reach.** A contained agent can connect to ports 53, 80 and 443 on any host (D-52). Calls it makes that way, with a credential it holds itself, do not pass the gate and are not slowed, as they are not refused by a hold today (§12.1, §12.8). A throttle slows only what the gate carries.

**Question for the draft (Q2).** What does "Slowed" in Table 12 mean at a gate: a delay, a refusal of calls over a rate (HTTP 429), or either? If a delay, is there a limit on how long a call may wait, or on how many may wait, and what happens to a call beyond it? Does it apply to every call to a model, tool or egress grant, or only some?

## 3. A call waiting at the gate when a stronger order arrives (D-182)

The draft settles the rule: a waiting call has not passed the gate, so it is a new call, and under hold, halt or kill new calls are refused (Table 12).

- **A hold, halt or kill of the run** wakes every call waiting at its gate, and each is refused at once with HTTP 403 and the reason the gate gives today ("this run is held: ..."). None is forwarded, released or counted. The proxy's `halt` (D-146) does this as it refuses new calls, and a breaker trip does the same.
- **A checked call** is checked against the latches again after its wait, as it is today after its final hold, so a hold that comes between the wait and the release is still seen.
- **A `final` call** waits its turn under the throttle first, then is held for `--final-hold` (D-80), then is released only if the run is still not held or killed. The two delays add. The alternative, letting the final hold run during the throttle's wait, would make a final call no slower than a pending one under a throttle, against §8.3's "strictest rule" for final actions.
- **A throttle that arrives while calls are in flight** does not touch them: they passed the gate before it. A checked one is a released call and gets `go` (part 5).

## 4. The state `throttled` (D-183, changed by the owner; D-188, proposed)

The draft settles that `throttled` is a state and that it is not latched. It does not say what ends it. §9's reset "removes a latched state"; a throttle has none.

**The owner's rule (D-183, changed on 20 December 2026).** An order's `expires_at` is "the time after which the order is not to be applied" (Table 3), not the length of its effect. A throttle does not end there. It ends:

- **at a reset** whose target covers the run, whether or not the reset clears a latch;
- **at the end of the run**: the throttle is the run's state, held by its supervisor, and goes with it;
- **when a higher level replaces it**: a hold, halt or kill of the run. After the hold is reset, the run is `running`, not `throttled` (part 7).

The first proposal, that a throttle ended at its order's `expires_at`, set with `vf killhook throttle --for`, is withdrawn, and `--for` with it.

**A time limit.** The owner allowed one, as a `run` option like the rate. None is proposed: a reset ends a throttle at any time, and a limit set at the start of a run is a guess at how long a throttle no one has ordered yet should last. If one is wanted, it would be `run --throttle-for <duration>`, counted from each throttle's acceptance, and would need a decision number of the owner's; X2's range is used.

**Runs that start beneath a throttled name (D-188, proposed).** "An order on a name applies to every name beneath it" (§4), and until its `expires_at` an order may still be applied. So:

- `vf killhook throttle` writes a record of the order under the state directory, in a directory of its own, `throttles/`, never in `latches/`: target, order id, reason, issue time and `expires_at`. The order itself is in the audit log, signed, as every order is. A latch would make the gate and the check service treat the name as held (`latch::blocking` matches any latch), and would stop runs from starting beneath it.
- A run that starts beneath the target before the order's `expires_at` is applied the order at its start, writes its own report for it, and is throttled until a reset, its end or a higher level, as any throttled run is.
- A run that starts after `expires_at` is not throttled: the order may no longer be applied. The record is then ignored, and removed by the next command that reads it. `expires_at` is the 5 minutes `vf` gives every order.
- A run that would start throttled without `--throttle-rate` refuses to start, saying which throttle covers it and that `--throttle-rate` is needed (D-180: no default rate). It does not start unthrottled, which would loosen the order.
- `vf killhook reset` removes the records its target covers, as it removes latches.

The alternative is that a throttle reaches only the runs that are running when it arrives. Then an agent started again beneath the same name a second later runs at full speed.

**Children.** A child registered beneath a throttled run is throttled with the run, since its calls pass the run's gate.

**What `vf killhook status` shows.** A throttled run has state `throttled`, and a line `throttled: <n> calls a minute (order <id>), <k> calls waiting, at most <q>`. `--json` adds `model.throttle`, `{"rate_per_minute", "order", "waiting", "queue"}`, to the run, and a top-level `throttles` array beside `latches`, with the records of part 4 still within their `expires_at`. A held run shows `held` and no throttle: the hold replaced it.

**Question for the draft (Q3).** What ends a throttle? `throttled` is not latched, and §9's reset removes only latched states. The owner's reading here is that a throttle lasts past its order's `expires_at` and ends at a reset, at the run's end, or when a higher level replaces it: does the draft mean that? Does a name registered beneath a throttled name, before the order's `expires_at`, start throttled?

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

`vf` prints, for each run: `<name>  throttled  <n> calls a minute`.

**Question for the draft (Q4).** What confirms a throttle? Table 6 has no observation for it. Since §7.3 makes every item not confirmed within its window residual, is every item of a throttle's report residual, or does §7.3 apply only to the stopping levels? Is `require` for a throttle meant to be `applied`? Should a throttle's report list released calls?

## 7. With higher levels, and with a reset (D-186)

The draft settles: the highest level applies, and a lower one must not loosen a higher one (§6.3).

- **A throttle on a held, halting or killed run** is accepted (its id is used and its epoch counts) and changes nothing the higher order does: processes stay frozen or stopped, the gate keeps refusing new calls, the latch stays. Its report's `result` is the higher state. Under D-183 the higher level replaces it at once: once that order is lifted the run is `running`, not `throttled`.
- **A throttle on a name latched as killed or severed** is refused by `vf` before it is issued, as a hold is (D-96), with exit status 3. It could change nothing.
- **A hold, halt or kill on a throttled run** applies as it does today, refuses the calls waiting at the gate (part 3), and replaces the throttle (D-183). After a reset of the hold the run is `running`, and its calls are not slowed.
- **A throttle never loosens.** Its code path never clears a latch or a breaker's trip, never continues a frozen process, and never shortens a halt's deadline.
- **Breakers.** A budget, loop or decoy trip holds a throttled run as it holds any run. Calls waiting at the gate are refused.
- **A reset and a throttle's epoch.** §6.2 check 5 and §9: a reset is discarded if an order with a higher epoch and an overlapping target has been accepted. A throttle is an order, so a reset issued before a throttle, arriving after it, is discarded. That is the draft's rule and is kept: the owner confirmed on 20 December 2026 that it is correct under §9. Only the refusal's text changes, at build time. The supervisor's refusal says today "this run was held or killed after the reset was issued"; it would say "an order was accepted for this run after the reset was issued".

## 8. What a throttle is refused for (D-187)

- **A target that covers only a child of a run.** The proxy serves the whole run and does not know which process made a call (D-146 leaves a child's hold off the proxy for the same reason). A throttle of the child alone cannot be applied, and a throttle of the whole run would slow names the order did not name. The supervisor refuses it: "a throttle applies at the run's gate, which serves the whole run, so it cannot throttle one child". A throttle whose target covers the run covers its children with it.
- **A run with no rate** (D-180), and a run that would start beneath a throttle without one (part 4).
- **A supervisor that does not answer.** A hold or kill then goes by another route (D-92, D-93), which stops processes. That route has nothing to throttle, and stopping the run would be a different level. So `vf` reports the throttle not applied to that run, exits with status 7, and says to hold the run if it must stop. The throttle's record stays on disk, so a run that starts beneath the target before the order's `expires_at` is still throttled (part 4).

## 9. The command (D-188, proposed)

```
vf killhook throttle <target> --reason <text>
```

- Signs an order with level `throttle`, `require: "applied"`, and the same `expires_at` as every `vf` order, 5 minutes after issue: the time until which it may be applied, not how long it lasts (D-183).
- Refuses a name latched as killed or severed, as `hold` does (D-96), before issuing anything.
- Writes the throttle's record (part 4), then delivers the order to every run its target reaches, and prints each run's report.
- Exit status: 0 when every running agent reached took it, or none was running; 3 for a killed or severed name; 7 when any run refused it (no rate, a child's target) or did not answer; 2 for a usage error. It never exits 5 or 6: no residual and no other route.

`vf killhook run` takes `--throttle-rate <n>` (D-180) and `--throttle-queue <n>` (D-189). `vf killhook reset <target>` also ends the throttles of the runs its target covers and removes the records it covers (part 4). `vf killhook status` shows them (part 4).

## 10. Tests, written first and shown failing

`crates/violetfish/tests/throttle.rs`, Linux only, against a stub upstream in the test on loopback, random strings only. The agent `tests/agents/proxy_url.sh` writes the proxy's address and its name to a file in its workspace and waits, so that the test sends the calls through the run's gate itself and times them. Contained runs: Aroora.

Each test names the decision it checks and its status: accepted by the owner (provisional until draft 01), changed by the owner, or proposed. Those on a proposal change with it.

Amended after the owner's answers: `x2f` no longer tests a reset only, but a throttle that lasts past its order's `expires_at` and ends at a reset (D-183 changed); `x2c` also resets the held run and finds it running, not throttled; `x2j`, `x2k` and `x2l` are new.

| Test | Shows | Fails today because |
| --- | --- | --- |
| `x2a_a_call_under_throttle_is_slowed_against_the_same_call_with_no_order` | Four calls with no order, then a throttle at 120 a minute, then four more: all answered 200; the four throttled take at least 1.4 s more than the four before, and reach the stub at least 450 ms apart (D-180, D-181) | `--throttle-rate` is an unknown option, so the run does not start |
| `x2b_a_call_released_before_a_throttle_and_checked_after_it_gets_go` | A call on a checked route is released, then the run is throttled, then the call's first check gets `go` (Table 12, D-184) | the run does not start |
| `x2c_a_throttle_does_not_let_a_held_runs_calls_pass` | A held run is throttled: the throttle is accepted, its report's result is `held`, the run stays held, a new call is refused with 403 and never reaches the stub; after a reset the run is `running` (§6.3; D-183, D-186) | the run does not start |
| `x2d_a_call_waiting_at_the_gate_is_refused_when_a_hold_arrives` | At 6 a minute, a second call waits; a hold refuses it with 403 within 3 s, and it never reaches the stub (D-182) | the run does not start |
| `x2e_a_throttle_is_reported_applied_and_not_latched` | The order has `require: "applied"`; the report has `result: "throttled"`, items at `applied`, no residual, no `time_to_halt_ms`, no `calls`, and validates against the schema; no latch is written; `status --json` shows `throttled` (D-185, D-183) | the run does not start |
| `x2f_a_throttle_lasts_past_its_orders_expires_at_and_ends_at_a_reset` | A throttle order with `expires_at` 2 s after issue, signed with the operator's key and sent to the supervisor: 3 s after issue the run is still `throttled` and its calls still slowed; after a reset it is `running` and they are not (D-183, changed by the owner) | the run does not start |
| `x2g_a_run_without_a_throttle_rate_refuses_a_throttle` | The run takes no throttle: `vf` exits 7 naming `--throttle-rate`, and the run stays `running`, its calls not slowed (D-180) | `throttle` is not a command: `vf` exits 2 |
| `x2h_a_new_run_beneath_a_throttled_name_starts_throttled` | A throttle on a prefix with no run, then a run starts beneath it before the order's `expires_at`: `throttled`, its calls slowed (D-188, proposed) | `throttle` is not a command |
| `x2i_the_check_service_never_reads_a_throttle_as_a_hold_or_kill` | A throttle order in the log over a released call's name: `go`; with a hold latch too: `wait` (D-184) | It passes today, as a guard: the check service already ignores throttle orders |
| `x2j_a_hold_replaces_a_throttle` | Throttle, hold, reset: the run is `running` and its calls are not slowed (D-183, changed by the owner; D-186) | the run does not start |
| `x2k_calls_beyond_the_default_queue_are_refused_with_429` | At 2 a minute, one call passes and two wait; the next is answered 429 within 2 s with a `retry-after` of at least 1, is never forwarded, and the run stays `throttled`; a hold then refuses the two waiting with 403 (D-189, proposed) | the run does not start |
| `x2l_throttle_queue_sets_the_most_calls_that_may_wait` | The same with `--throttle-queue 1` at 6 a minute: one waits, the next gets 429 (D-189, proposed) | the run does not start |

`m2.rs`'s `t2_an_order_whose_level_is_not_applied_leaves_no_trace` sends a `throttle` order and expects "not implemented". When throttle is built, that case must change on purpose: the level becomes applied, and the test's other level, `pause`, still shows the refusal it is about. It is not changed now.

Not tested by this item: a throttle of a child (refused, D-187); a supervisor that does not answer a throttle; a run that starts beneath a throttled name after the order's `expires_at` (`vf` gives every order 5 minutes, and has no option to shorten it); the end of a throttle at the end of its run, which leaves nothing to observe; a throttle on a killed name (D-96's path); macOS and `--observed` (a throttle needs only the proxy, so it would work in an observed run, but every test here is contained); the egress a contained agent has outside the gate (part 2).

## 11. What building it would change

For the coordinator, to see the overlap with X1. Files and functions as at `origin/main` fa30401. Part 12 says what the build did change.

| File | Function or item | Change | Also changed by X1 |
| --- | --- | --- | --- |
| `crates/killhookd/src/supervisor.rs` | `check` (order level allow-list) | accept `Throttle`; refuse a child-only target | yes: `Halt` |
| | `apply_order` | a throttle branch: set the proxy's throttle, write the report (part 6), set the state if nothing higher is in force; a hold, halt or kill ends the throttle (D-183) | yes: a halt branch |
| | `apply_reset` | end throttles the reset covers; state back to running | maybe |
| | `status`, `write_run_record` | the run's `throttled` state and `model.throttle` | maybe |
| | `supervise_run` (start) | read `throttles/`; refuse to start beneath a throttle without a rate | no |
| | `parse_args` / `RunSpec` | `--throttle-rate`, `--throttle-queue` | no |
| | the reset's "superseded" message | name any order (part 7) | maybe |
| `crates/killhookd/src/proxy.rs` | `Config` | `throttle_rate` | maybe |
| | `State`, `Meter` | the last start time, the queue, a condition variable | maybe |
| | `serve` | the wait before `admit`; 429 beyond the queue (D-189) | yes: new calls refused under halt |
| | `Proxy::halt`, `Proxy::clear` | wake and refuse waiting calls and end the throttle on a hold, halt or kill; end it on a reset | yes, if X1 uses `halt` for a halt |
| | `Proxy::throttle` (new), `stats` | set and show the throttle | no |
| `crates/killhookd/src/throttle.rs` (new) | the `throttles/` records: set, list, covered, clear | new, like `latch.rs` | no |
| `crates/killhookd/src/lib.rs` | `pub mod throttle` | one line | maybe |
| `crates/violetfish/src/main.rs` | `order` | `throttle` beside `hold` and `kill`: `require`, the `throttles/` record, no latch, no other route | yes: `halt` and `--deadline` |
| | `build_order` | `require` and `expires_at` by level | yes: `deadline` |
| | dispatch of `killhook` commands, usage text | `throttle` | yes: `halt` |
| | `reset` | remove covered throttle records | no |
| | `status` | the throttle line and `throttles` | maybe |
| | run option parsing | `--throttle-rate`, `--throttle-queue` | no |
| `crates/killhookd/src/check.rs`, `calls.rs` | none | no change; a comment where the rules are | yes, X1 adds halt's rule |
| `docs/COMMIT-CHECK.md` | part 3 | the throttle line (part 5) | yes |
| `docs/CLI.md` | `run`, `throttle`, `reset`, `status` | the new option, command and lines | yes: `halt` |
| `docs/DECISIONS.md` | D-180 to D-188 | status | X1 marks D-19 |
| `crates/violetfish/tests/m2.rs` | `t2_...` | the `throttle` case (part 10) | maybe, for `halt` |

No new dependency: a condition variable and a clock are in the standard library.

## 12. As built (21 December 2026)

**Where.** The gate is `crates/killhookd/src/proxy.rs`: `take_turn` is the wait (D-181, D-189), called in `serve` after the decoy rule and the route and before the budget and the loop breaker; `Proxy::throttle`, `end_throttle`, `throttle_rate` and `route_kinds` are new; `halt`, `refuse_new` and `clear` now also end a throttle and wake the calls waiting. The supervisor (`supervisor.rs`) accepts level `throttle` (`check_throttle`, `apply_throttle`, `throttle_report`), ends a throttle on a reset that covers the run (`apply_reset`), holds a throttled run on a breaker trip (`breaker_hold`), lets a child register beneath a throttled run, and applies at start the throttle records that cover the run (`start_throttles`, `apply_start_throttles`). The records are `crates/killhookd/src/throttle.rs`, in `throttles/` under the state directory. `vf` (`main.rs`) has `killhook throttle`, `run --throttle-rate` and `--throttle-queue`, the throttle lines in `status`, and the records' removal in `reset`. The check service (`check.rs`, `calls.rs`) is unchanged but for a comment: `x2b` and `x2i` show it gives go (D-184).

**Details the build settled within the decisions:**

- *Refused before acceptance.* A throttle the run cannot apply, one whose target is a child alone (D-187) or one for a run without `--throttle-rate` (D-180), is refused in the supervisor's checks, before the order is accepted, as a level not applied was before (D-91): its id stays unused and the run's epoch does not rise. This check comes before the run's state is looked at, so a held run without a rate refuses a throttle rather than accepting it with no effect (D-186). Either way nothing changes for the run; only the reply and `vf`'s exit status (7, not 0) differ. See "Ambiguities" below.
- *The rate is a number.* `--throttle-rate` takes any finite number above 0, `0.5` included; the default queue is then `ceil(0.5)` = 1. `--throttle-queue` takes a whole number of at least 1 and needs `--throttle-rate`.
- *The wait.* Each request is given the turn 60/`n` seconds after the last start, or now if that has passed, and the last start moves to that turn; so turns are taken in the order of arrival with no burst. The time of the last start is kept with or without a throttle. A request finds the run already held, halting or killed: it is not made to wait, and the gate refuses it as before. A waiting request woken by a hold, halt, kill or trip is refused with 403 and the gate's usual reason; one woken by a reset goes on at once.
- *The 429.* Status `429 Too Many Requests`, header `retry-after`, and a body shaped as the gate's other refusals, `error.type` `killhook_refused`, message `KillHook: this run is throttled at <n> calls a minute, and <k> calls are already waiting at the gate, the most that may wait; this call was not sent. Try again in <s> s`.
- *A second throttle* on a throttled run is accepted and reported `throttled`; the run keeps the first order's id in `status`, since the rate is the run's (D-181).
- *The record.* Each record is a file named by the order's id and holds the target, order id, reason, `issued_at`, `expires_at` and the order as signed. A starting supervisor verifies the signed order as it verifies any order it receives, and applies only one that verifies, of level `throttle`, matching the record. It throttles the gate before the agent starts, then accepts each order with the time it found it and writes its report; if none is accepted, the throttle ends. The order is accepted through the same checks as a delivered one, so draft Section 6.2 check 5 applies: a reset with a higher epoch whose target overlaps the throttle's, a narrower one included, supersedes it for runs starting after that reset.
- *Delivered and found at start.* A run that starts while `vf killhook throttle` is delivering may both find the record and receive the order: the supervisor answers the delivery with the report it wrote at start, not as a replay.
- *A refused start* beneath a throttle without a rate exits with status 3, as a start refused because of the name's state does.
- *The reset's text* (D-186): `superseded: an order was accepted for this run after the reset was issued`.
- *The reply* to a throttle carries `rate_per_minute` beside the reports, for `vf` to print; the report itself has only the schema's members.

**Learned.** A child cannot register beneath a run that is not `running`, and a breaker held only a `running` run: both would have changed with a new state. A throttled run is still running for both, so both accept `throttled` too. The clippy lint `single_element_loop` made the change to `m2.rs`'s `t2` keep its throttle case, now refused for the missing rate, rather than drop it.

**Ambiguities met.** One combination is not settled by the decisions: a throttle on a held run that has no `--throttle-rate`. D-180 says such a run refuses a throttle; D-186 says a throttle on a held run is accepted and changes nothing. The build refuses it (D-180's check comes first), which is also what not building the combination would do: the run stays held either way. For the owner to confirm.

**Not tested** (beyond part 10's list): a second throttle on a throttled run; a throttle on a halting run (accepted, result `halting`, by D-186), and a halt of a throttled run; a breaker trip on a throttled run (the hold path is the same as for any run, and `x2d` and `x2k` show a hold refusing the waiting calls); a child registering beneath a throttled run; a run started while `vf killhook throttle` is delivering (the replay answer); a record whose signed order does not verify; a narrower reset superseding a record; `status`'s text lines; macOS and `--observed`; the 429 against a real provider SDK's retries.

## Questions for the draft

For killhook/killhook. Each is answered here only as a proposal.

1. **Q1, the rate (D-180).** Which limits a throttle lowers, by how much, and who decides: the order (a new optional `limits` member?) or the Warden's configuration, as the watchdog's level is.
2. **Q2, "Slowed" (D-181, D-189).** A delay, a refusal over a rate (429), or either; whether a wait, or the number of calls waiting, has a limit, and what happens beyond it; which calls it covers.
3. **Q3, the end of a throttle (D-183, D-188).** Whether a throttle lasts past its order's `expires_at` and ends at a reset, the run's end or a higher level, as the owner reads it; and whether a name registered beneath a throttled name before the order's `expires_at` starts throttled.
4. **Q4, confirming and reporting a throttle (D-185).** Its observation, whether its unconfirmed items are residual under §7.3, its `require`, and whether its report lists `calls`.
5. **Q5, a child's throttle at a shared gate (D-187).** When one gate serves a run and its children, may a throttle of one child be refused, or must a gate tell children's calls apart?
