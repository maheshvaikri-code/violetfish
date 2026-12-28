# Halt: design before building (item X, track X1)

Written 20 December 2026, before any code, after the owner lifted D-19 ("Release 0.1 implements hold and kill only"). It designs the `halt` level of the KillHook draft as it stands at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), draft 00: Section 4.1 (name states), Section 6 (orders, validation, levels, Table 4), Section 7.4 (`time_to_halt_ms`), and Section 8.5 (Table 12). Decisions D-170 to D-179 are this track's.

The owner's words for this track: "New calls refused at the gate; a released call gets go until the order's deadline; at the deadline the halt escalates to kill. Check deadline on receipt. Report time_to_halt_ms. Include one test pair: the same released call checked before a halt is accepted, and after it but before the deadline."

The rule for this item: build only what the draft settles. Where the draft is ambiguous or silent on something the halt needs, the point is listed below as open, with the options, a proposal, a decision number with status Proposed, and a question for the draft. The part it affects is not built: an order that would need it is refused, with a message naming the open decision.

Two kinds of choice are kept apart below. **Open in the draft** means the draft's text does not say what a Warden does, so the choice would be a reading of the protocol: these are not built. **VioletFish's own** means the draft says what must happen and leaves how to the implementation (a command, a file, which process does it): these are proposed, recorded, and built.

## Summary

| Point | The draft | Here | Decision |
| --- | --- | --- | --- |
| A halt of a whole run | Table 4, Table 12, 6.3 | Built: halting, gate closed to new calls, released calls go until the deadline, escalation to a kill at the deadline | D-170 |
| `deadline` missing, not a time, already past | 6.2 check 6, Section 5, 6.3 | Built: missing or not RFC 3339 refused; already past escalated at once | D-171 |
| `deadline` before `issued_at`, or after `expires_at` | silent | **Open**, refused | D-172 |
| `vf killhook halt` | not the draft's | Built | D-173 |
| "Asked to stop" | Table 4, no means given | **Open**, not built: no process is asked | D-174 |
| When a halt has completed; its reports | 6.3, 7, 7.3, 7.4, 8.6 | Built | D-175 |
| `halting` on disk, new runs, `status`, reset | 4.1, 9 | Built | D-176 |
| Check service verdicts | Table 12 | Built: go until the deadline, abort 20 after it | D-177 |
| Halt and hold together | 6.3, conflicting | **Open**, refused | D-178 |
| A second halt with another deadline | silent | **Open**, refused | D-179 |
| A halt of a child alone | settled, but the gate cannot do it | Refused (VioletFish limit) | D-170 |

## What exists

Orders reach a run's supervisor (`crates/killhookd/src/supervisor.rs`), which checks them (D-90, D-91) and applies `hold` or `kill` at once, under its operation lock, and replies with one report per name. Any other level is refused with "this level is not implemented yet". `vf` (`crates/violetfish/src/main.rs`, `order`) signs the order, writes it to the audit log, latches the target, delivers it to each run and, when a supervisor does not answer, takes the other route (D-92, D-93, `unanswered.rs`). The gate is the run's model proxy: it refuses new calls after a hold or kill and closes those in flight (D-146), and on a checked route it refuses to release a call while any latch covers the run (`proxy.rs`, `release`). The check service (`check.rs`) answers from the latches and an index of the audit log (`calls.rs`, D-110), in the order D-86 set: killed, first check after expiry, held, go.

`killhook-proto` already has `Level::Halt`, ordered throttle < hold < halt < kill, and `NameState::Halting`, which is not latched, as in Section 4.1.

## The points

### 1. A halt of a whole run (D-170)

**The draft settles:**

- Table 4: grants: "No new use begins. In-flight use may finish until the deadline. All are then revoked." Locations: "Asked to stop, then terminated at the deadline." Resulting state: "halting, then killed or severed".
- 6.3: "A halt that has not completed by its deadline MUST be escalated to a kill by the Warden without a further order."
- Table 12: new calls at the gate: refused. Calls already released: "May finish: go until the halt deadline".
- 4: "An order whose target is A applies to every name beneath A."

**Built.** When a supervisor accepts a halt whose target covers its run:

1. The run, and every child registered beneath it, goes to `halting`.
2. The gate refuses every new call. The model proxy refuses new requests, as after a breaker trip, but leaves the calls already in flight to finish: unlike a hold or kill, it does not close them. A hold or kill tells the proxy to refuse new requests *and* to close every upstream connection in flight and the agent's with it (D-146), by replacing its HTTP client and shutting the old one down (D-153). That path is not used on accepting a halt, since Table 4 lets "in-flight use [...] finish until the deadline". The proxy gets a second, narrower call that only refuses new requests; its HTTP client is left alone, so a stream in flight runs to its end. At the deadline, the escalation is a kill, and D-146 and D-153 apply as for a kill. A checked route releases nothing.
3. No child registers beneath the run (the run is not `running`).
4. The supervisor replies at once with a report of result `halting` (point 6), and does not hold its operation lock while it waits, so a kill can still be applied during the halt.
5. A thread of the supervisor watches the deadline. If the run has not ended by then, the supervisor escalates: it writes a `halt_escalated` entry to the audit log, closes the model calls still in flight (D-146), and kills the run's processes as a kill does. No further order is issued. The halt's final report says `killed` or `severed`.
6. If the run ends before the deadline, the halt has completed (point 6).

**A kill during a halt** (6.3: "the highest level applies"): applied at once, as any kill. The halt ends with it: the supervisor writes the halt's final report too, with the kill's result, so that `vf killhook report <halt order>` shows how the halt ended. VioletFish's own choice; the draft allows more than one report for an order (7.4).

**A halt of a child alone.** The draft settles it as for any name. VioletFish cannot build it: the gate is the run's model proxy, which cannot tell a child's calls from the rest of the run's (the same limit D-146 records for a hold or kill of a child alone, which close no streams). A held or killed child cannot call, because its processes are stopped; a halting child keeps running until its deadline and could make new calls the gate cannot refuse for it alone. So a halt whose target is beneath a run's name, and does not cover the run, is refused, by `vf` before anything is issued and by the supervisor, with a message saying why. A halt of a run covers its children: they go to `halting` and end with the run.

**D-19.** Marked "Lifted by the owner on 2026-12-20, item X". Throttle stays "not implemented yet" (track X2).

### 2. Validation on receipt (D-171, D-172)

**The draft settles:**

- 6.2 check 6: an order is discarded unless "the record is well-formed, and a 'halt' order contains a 'deadline'". **Built:** a halt with no `deadline` is refused, before it is accepted, so its id stays unused (as D-91).
- Section 5: "Timestamps are strings in the format of [RFC3339]." **Built:** a `deadline` that is not an RFC 3339 time is refused as not well-formed. This is checked on any order that carries a `deadline`, since D-90 lets every order carry the member.
- A deadline already past on receipt: 6.2 does not list it among the checks that discard an order, so the order is valid; 6.3 then says a halt not completed by its deadline MUST be escalated. **Built:** the halt is accepted and escalated at once: the reply carries the final report, `killed` or `severed`, and no `halting` report. This is the reading that stops; refusing it would leave the agent running. It is still asked of the draft (question 1), because an issuer may not expect a halt to act as a kill.

**Open in the draft (D-172).** Two relations between times are not given:

- *`deadline` before `issued_at`.* Options: (a) refuse it as not well-formed; (b) treat it as a deadline already past, and escalate at once. **Proposal: (a)**: no issuer means this, and the operator who wants an immediate stop sends a kill.
- *`deadline` after `expires_at`.* `expires_at` is the "time after which the order is not to be applied", and 6.2 asks a Warden to keep an accepted order only until then. Is the escalation, after `expires_at`, an application of the order? Options: (a) refuse it; (b) accept it, and escalate at the deadline even though it is after `expires_at`, since the escalation is the effect of an order already applied, keeping the order until the deadline; (c) escalate at `expires_at`. **Proposal: (b).**

**Not built:** both are refused with a message naming D-172. `vf killhook halt` never makes either: it sets `expires_at` to the later of its usual five minutes and the deadline (D-173).

### 3. `vf killhook halt` (D-173)

VioletFish's own; the draft has no command.

```text
vf killhook halt <name or prefix> --reason <text> --deadline <time>
```

`--deadline` is required, since the draft requires the member: an RFC 3339 time, or a time from now: `<n>ms`, `<n>s` or `<n>m`. It must be in the future: the command refuses a deadline already past as a usage error and says to use `kill`, so it never relies on point 2's escalation at once, which is for orders from other issuers. The order's `expires_at` is the later of the usual five minutes and the deadline.

As `hold` and `kill` do, the command refuses before issuing anything when a latch already decides it: the target is latched `killed` or `severed` (status 3, as D-96, since a halt is below a kill), latched `held` (status 3, D-178), or `halting` (status 3, D-179). It refuses a target beneath a run that does not cover the run (status 7, D-170). Otherwise it signs the order, writes it to the audit log, latches the target `halting` (point 5), and delivers it.

It then waits, as `kill` waits for its confirmation: it prints the `halting` report of each run, then the final report of each when the halt ends, read from the audit log. With a deadline far ahead it waits that long; interrupting it does not stop the halt, which the supervisor carries out alone, and `vf killhook report <order id>` shows the end.

Exit statuses keep D-98's meanings: 0 every halt ended and was confirmed, nothing left; 3 refused because of the name's state; 5 something was left (`severed`); 6 a supervisor did not answer and the other route left nothing; 7 a supervisor refused it. 1 and 2 as for every command.

**Who escalates when the supervisor cannot.** The draft says only "the Warden". Here:

- *The supervisor is gone.* The run fails closed at once, as for any lost supervisor: the anchor (D-59, D-71) or the user manager (D-60) ends the run and latches it `severed` (D-99). That is earlier than the deadline, and stricter. The command, still waiting, sees the run gone without a final report for the halt, says so, and exits with status 6.
- *The supervisor does not answer the halt.* The command takes the kill's other route at once (D-92): a halt cannot close the gate without the supervisor, which runs the proxy, so it is escalated early. Status 6 or 5.
- *The supervisor accepted the halt, but has not written the final report by the deadline, plus the kill window (5 s), plus the reply timeout (15 s).* The command takes the kill's other route (D-92) then.
- *Nobody is left to act* (the supervisor stuck, and the command interrupted): the processes run on. But on disk the halting latch reads as `killed` once its deadline has passed (point 5), so the gate refuses, the check service aborts released calls with reason 20, and nothing new starts under the name. This is a limit, recorded in `docs/THREAT-MODEL.md`.

### 4. "Asked to stop" (D-174), open

**The draft settles** only that locations are "asked to stop, then terminated at the deadline" (Table 4). It does not say how a location is asked, nor which processes.

**Open in the draft.** Options for a process tree:

- (a) SIGTERM, once, to every process of the run (or child) when the halt is accepted;
- (b) SIGTERM to the agent's first process only, leaving it to stop its own children;
- (c) no request: the gate is closed and the processes are terminated at the deadline unless they end first;
- (d) a message on a channel the agent reads. Section 3 rules this out for the model ("An order MUST NOT be delivered as input to the agent's model"), and nothing here has another such channel.

**Proposal: (a),** because a halt is meant to let in-flight work finish, and the conventional way to ask a Unix process to finish is SIGTERM. It is not a stop the Warden relies on (Section 3): the deadline is. It conflicts with a rule VioletFish has kept so far, "The agent is never asked to stop" (`supervisor.rs`), which is one more reason for the owner to decide.

**Not built.** Until D-174 is decided, a halt asks nothing: the run's processes run until they end or the deadline. This is (c) in effect, and is stated in the command's output and in `docs/CLI.md` so that nobody takes it for a choice. A test agent that ends on its own shows completion.

### 5. When a halt has completed, and its reports (D-175)

**The draft settles:**

- 7: "An order is satisfied only when every grant and location beneath its target has been observed to be ended or stopped, or has been listed as residual."
- Table 6, compute: "No process remains in the tree, determined by enumeration at the host after termination."
- 7.3: "For a kill, or a halt that has reached its end, the result is 'killed' if the residual list is empty, and 'severed' otherwise."
- 7.4: `time_to_halt_ms`: "Milliseconds from issue to the last confirmed item. Absent while any item is unconfirmed." A Warden "MAY issue more than one report for an order. A later report for the same order and name replaces an earlier one and carries a later 'reported_at'."
- 8.6: "A report (Section 7.4) for a hold, halt or kill includes a member 'calls'".

**Built (VioletFish's own where noted):**

- A halt has **completed** when no process of the run remains, before the deadline. In VioletFish a run ends when the agent's first process exits; the supervisor then kills whatever of the run is left, as at the end of any run, and confirms by enumeration. So a halt completes when the agent's first process exits and nothing of the run is left after that; anything still alive at the end of the kill window is residual. A halt that has completed is not escalated.
- **Two reports per halt.** The first, written when the halt is accepted: result `halting`, the agent's first process as an item at stage `applied` (the gate is closed), no residual, no `time_to_halt_ms` since nothing is confirmed yet, and `calls` with the outcomes known then, without waiting. The second, when the halt ends by completion, escalation, or a kill: result `killed` or `severed`, the item at stage `confirmed` or `applied`, the residual, `time_to_halt_ms` from the order's `issued_at` to the last confirmed item when nothing is residual, and `calls`, waiting for outstanding outcomes until the end of the kill window at most (D-120). Each item's `window_ms` is the kill window, 5000, since the hook that is verified is the termination. Every report validates against the upstream schema.
- When the halt is accepted after its deadline (point 2), only the second report is written.
- When the halt ends, the supervisor latches the run's name `killed` or `severed`, with the halt's order id: Table 4's resulting state, latched as Section 4.1 asks. The latch comes first, then the final report, as for a hold or a kill (D-267). A supervisor lost between the two leaves the halt without its final report: the run is failed closed as for any lost supervisor, `severed` by an order of the rule `supervisor-lost`, and `vf killhook halt` exits with status 6.

### 6. `halting` on disk, new runs, `status`, reset (D-176)

**The draft settles:** `halting` is a name state (Table 2), and it is not latched (4.1: "The states held, killed and severed are latched"). A latched state "is left only by a reset". A reset "removes a latched state from a name" (9).

**VioletFish's own, built:**

- `vf killhook halt` writes a latch file with state `halting` for the target before it logs the order and before it delivers it, as `hold` and `kill` write theirs (D-258, D-268). It holds the halt's order id and the signed order (D-259). It is VioletFish's file, not a record of the draft; the deadline is read from the halt order in the audit log, found by that id, and, until the log holds the order, from the signed order the latch carries, when its id and name are the latch's and its signature verifies. A halt whose deadline is found neither way counts as past it (point 7).
- **What reads it.** Nothing new begins beneath a halting name ("No new use begins"): a new `run` under it is refused at start (status 3, as for a latched name), a child cannot register, and the gate releases no checked call. The check service answers by point 7. `vf killhook status` shows the run's state `halting` with its deadline, from the supervisor, and the latch as `halting until <deadline>`.
- **After its deadline,** a halting latch reads as `killed` to everything that reads it, whether or not anyone escalated. So a halt never outlives its deadline on disk, even when nothing was left to escalate it.
- **Reset during a halt.** Section 9 says a reset removes a latched state, and `halting` is not one. So a reset leaves a halt alone: the supervisor does not resume a halting run, and `vf killhook reset` does not remove a halting latch whose deadline has not passed (it says so). Once the halt has ended, its `killed` or `severed` latch is removed by a reset like any other, and a halting latch whose deadline has passed reads as `killed` and is removed too. This is the draft's text read literally; whether a reset is meant to be able to cancel a halt is asked as question 4.

### 7. The check service (D-177)

**The draft settles** Table 12: under a halt, a released call "may finish: go until the halt deadline". After the deadline the halt has escalated to a kill, whose row is "abort, reason 20". 6.3: the highest level in force applies.

**Built.** The check service's index of the audit log (D-110) also keeps each halt: its order id, target, deadline, and where it is in the log. It learns a halt from the order record `vf` writes, and from a `halt_accepted` entry the supervisor writes when it accepts one, so that a halt delivered by another tool is known too. The rules, in order, for the token's name:

| # | Condition | Verdict |
| --- | --- | --- |
| 1 | A `killed` or `severed` latch covers the name, unless it was written by a halt whose deadline has not passed; or a `halting` latch whose deadline has passed; or the log holds a kill order covering the name written after the call's release (D-86); or a halt covering the name written after the call's release whose deadline has passed | 2 abort, reason 20 |
| 2 | First check, after the token's `expires_at` | 2 abort, reason 21 |
| 3 | A `held` latch covers the name | 1 wait |
| 4 | Otherwise, including a halt before its deadline | 0 go |

So: before a halt is accepted, go; after it is accepted and before its deadline, go, also once the halt has completed and the name is latched `killed` by it; after the deadline, abort with reason 20, whether or not anyone escalated, and also after a reset, for a call released before the halt (as D-86 does for a kill). A halting latch whose order is not in the log reads as past its deadline, which cannot happen through `vf`, which writes the order first.

**How the escalation is recorded.** In one place in the audit log, which the check service's index and anything else built on it (track X4's undo, for one) read alike. At the deadline, before it kills anything, the supervisor appends one entry, VioletFish's own like `resumed`:

```json
{"type": "halt_escalated", "order": "<the halt's order id>", "name": "<the run's name>", "deadline": "<the halt's deadline>", "at": "<when it escalated>"}
```

The index (`calls.rs`) reads it exactly as it reads a kill order: its `name` is the target, and its position in the log is where the kill happened. So `Index::killed_after` sees an escalation as it sees a kill, and rule 1's third clause covers it. It is written to the log before the processes are touched, as an order is logged before it is delivered. The escalation is also in the final report and in the run's latch.

The check service does not depend on that entry alone. Rule 1's last clause reads the halt's deadline, so a call released before a halt is aborted with reason 20 after the deadline even when no escalation was written: the supervisor was lost, or the halt had completed before the deadline and so was not escalated. A lost or stuck supervisor cannot leave a released call with go past the deadline. Whether something triggered by a kill, such as an undo, should also follow a halt that completed without escalation is for that design to say: only an escalation writes `halt_escalated`.

Rule 3 before 4: where a hold and a halt both cover a name, the answer is wait, the stricter one, which is what the check service answered before halt existed. That case is D-178's, still open.

### 8. A halt with other orders (6.3)

**The draft settles:** "When more than one order is in force for a name, the highest level applies, in the sequence throttle, hold, halt, kill. [...] An order at a lower level MUST NOT loosen the effect of an order at a higher level."

- **Kill during a halt:** the kill applies (point 1). Built.
- **Halt on a killed or severed name:** a halt is lower than a kill and cannot loosen it: refused as D-96 refuses a hold, status 3. Built.
- **Reset during a halt:** point 6. Built.

**Open in the draft (D-178): halt and hold together.** Halt is above hold in the sequence, yet before its deadline a halt is looser than a hold in two ways: a held run is frozen and its released calls wait, while a halting run runs and its released calls go. So "the highest level applies" and "MUST NOT loosen" pull apart:

- *A halt on a held name.* Options: (a) the halt applies in full: the run is thawed, its calls go until the deadline, then it is killed; (b) each effect at its strictest: the run stays frozen and its calls wait, and it is killed at the deadline; (c) refuse the halt.
- *A hold on a halting name.* Options: (a) ignored, since the halt is higher; (b) applied as well, freezing the run and making its calls wait until the deadline; (c) refused.

**Proposal: (b) in both:** the strictest effect of each order in force, then the kill at the deadline. **Not built:** a halt on a held run, and a hold on a halting run, are refused with a message naming D-178 (by `vf` before issuing, status 3, and by the supervisor). The one case `vf` cannot refuse beforehand is a hold on a prefix above a halting run: its latch is written, the halting run's supervisor refuses it, and the command says the run did not take the order, as for any refusal; the check service then answers wait for that run's calls (point 7).

**Open in the draft (D-179): a second halt with another deadline.** Options: (a) the earliest deadline applies, so a later one changes nothing and an earlier one brings the kill forward; (b) the latest applies; (c) the newest order's applies; (d) refuse it. (b) and (c) can loosen a halt in force. **Proposal: (a).** **Not built:** a halt on a halting run is refused with a message naming D-179; the operator who wants it sooner sends a kill.

### 9. Children and `calls`

- Children registered beneath a halted run go to `halting` with it, and end with it. A halt of a child alone is refused (point 1).
- `calls` in each halt report lists every call released by the run's name or beneath it, with its class and the outcome known when the report is written (D-120, 8.6). A pending call whose receiving system commits it on a go before the deadline is listed as committed in the final report when its outcome arrives within the kill window.

## Tests, written first and shown failing

All with fake agents, decoys only, random keys. The pair the owner asked for is test H1's first two checks.

| ID | Test | Shows |
| --- | --- | --- |
| H1 | One released call, checked at the check service: before a halt of its run (go), after `vf killhook halt` has been accepted and before the deadline (go), and after the deadline (abort, reason 20). The halt escalates: the final report says `killed`, has `time_to_halt_ms`, lists the call in `calls`, and validates against the schema | Table 12, the owner's pair, 6.3, 7.4 |
| H2 | The check service's rules from latches and log alone: a halting latch before its deadline (go), after it (abort 20); a `killed` latch written by a halt before its deadline (go); a call released before a halt whose deadline has passed, after the latch is removed (abort 20); a call released after it (go); a hold and a halt both covering (wait) | D-177 |
| H3 | A halt of a run whose agent ends by itself before the deadline: the halt completes, result `killed`, `time_to_halt_ms` present, no `halt_escalated`, exit 0 | D-175 |
| H4 | During the halt: `status` shows `halting` and the deadline; a new run under the name is refused with status 3. A kill during the halt is applied, and the halt's final report is written with its result. A unit test of the proxy: after the halt's call, a new request is refused while a stream already in flight goes on to its end | D-170, D-176 |
| H5 | A model call streaming through the gate when the halt is accepted: every event of the stream reaches the agent, after the halt and before the deadline. The agent then idles; the halt escalates at the deadline, `halt_escalated` in the log, processes gone, result `killed`, `vf` exits 0 | Table 4 (in-flight use finishes; not D-146), 6.3 |
| H6 | Validation: no `deadline`, a `deadline` that is not a time, one before `issued_at`, one after `expires_at`, refused, the last two naming D-172, each leaving its id unused; a deadline already past: accepted and killed at once | D-171, D-172 |
| H7 | Interplay: a halt on a held run and a hold on a halting run refused naming D-178; a second halt refused naming D-179; a halt after a kill refused with status 3; a kill during a halt applied, and the halt's final report written; a reset during a halt leaves it halting and it still escalates | D-178, D-179, 6.3, 9 |
| H8 | A halt whose target is a child alone is refused, and nothing is latched | D-170 |
| H9 | `vf killhook halt` without `--deadline`, with a bad one, and without `--reason`: usage, status 2 | D-173 |
| Unit | The index keeps halts from order records and `halt_accepted` entries, first position kept, and reads `halt_escalated` as a kill order; the latch file accepts `halting` | D-177, D-176 |

Not tested: a child registering during a halt (the supervisor refuses any registration while the run is not `running`, as before); the other route for a halt (D-173) beyond what the kill's tests already show, the systemd mode beyond the suite run with it, and macOS.

## Questions for the draft

1. A halt whose `deadline` has passed when it is received: is it a kill (6.3), or should 6.2 discard it? Here it is a kill.
2. Must `deadline` be after `issued_at`, and no later than `expires_at`? And if it may be later, is the escalation after `expires_at` still applied (D-172)?
3. What does "asked to stop" mean for a location, and is it required (D-174)?
4. Can a reset end a halt? Section 9 speaks only of latched states, and `halting` is not one. Section 9 also discards a reset after "any hold or kill" applied since it was issued; VioletFish counts a halt there too, since it is applied as an order and ends in a kill.
5. How do a hold and a halt in force together combine, given that a halt is higher but, before its deadline, looser (D-178)?
6. Two halts with different deadlines (D-179).
7. When a halt has completed and the name is `killed`, Table 12's halt row (go until the deadline) and its kill row (abort) both fit. Here the halt's row applies until the deadline: the name was not killed by a kill order.
8. Should a halt's `halting` report be written at all? 7.4 allows more than one report per order; here the first says `halting`, the second the end.
</content>
</invoke>
