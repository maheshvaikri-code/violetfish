# The watchdog of Section 6.4: design before building

Written on 20 December 2026 for the owner's review, and revised on 28 December 2026 against main at d246310 (see "Changes since 20 December"). This is track X7 of item X. It designs the watchdog of the KillHook draft's Section 6.4, at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), draft 00. Section numbers below are from that commit. The draft's Appendix C lists the watchdog as not implemented in VioletFish, and track X4 noted that nothing in item X builds it.

No code and no tests are written until the owner has seen this revision. Decisions D-230 to D-239 are reserved for this track. On 28 December 2026 the owner accepted D-230, D-231, D-233, D-234, D-236, D-237, D-238 and D-239, some with changes, and changed D-232 and D-235, whose revised text awaits acceptance. X1, X6, X2, X3 and X4 are merged. X7 is next. X5 comes after X7.

It builds on `docs/UNRESPONSIVE-SUPERVISOR.md` (item U, D-92 to D-99), the anchor (D-59, D-71, D-99), systemd mode (D-60), the commit check (`docs/COMMIT-CHECK.md`), latch-first (D-257 to D-259, D-267, D-268), and what X1 (`docs/HALT.md`), X2 (`docs/THROTTLE.md`), X3 (`docs/MCP-CALL-TOKEN.md`) and X4 (`docs/LEASED-COMPENSABLE.md`) built. Nothing here changes a record of the draft or of the upstream schema.

## Changes since 20 December

### The owner's decisions of 28 December 2026

| Decision | The owner's change | Where it is applied |
| --- | --- | --- |
| D-232 | A late wake must not restart the timer at full length. Count only the time the anchor did not run. A test, with a debug-only delay on the anchor's timer thread, that the watchdog still fires while the supervisor is stopped and every wake is late | Part 3.4 is rewritten: a late wake leaves out only its lateness, and never restarts the timer. A new switch for tests, `KILLHOOK_TEST_ANCHOR_WAKE_DELAY_MS` (part 3.5), and test W15 |
| D-235 | The anchor writes the latch, carrying the order, before it logs the order. Say what repair does if the anchor dies between the two. A test that a check between the two writes gets abort | Part 6.1 is rewritten in latch-first order, and part 10's stop command writes the same way. New part 6.3: the anchor lost between its two writes, and what `repair` does then. Tests W14 and W16 |
| D-236 | A supervisor accepts a warden-issued order only if its target is exactly that run's name. W1 adds that a contained agent cannot read the Warden key | Part 8 and W1. A new test, W17, for the acceptance rule (added here; the owner did not ask for it) |
| D-234, D-235 | `docs/CLI.md` and the status document say plainly that a watchdog hold aborts pending released calls and ends leases, because the latch is severed | Part 6.2 says it. `docs/CLI.md` (`run`, as planned for X7) and `docs/STATUS.md` (what does not work yet) say it, in the same commit as this revision |
| D-237 | D-260's latch read. `order_applied` (D-264) and the newer audit fields wherever the note lists log entries | Part 7 uses `latch::covering` (D-260). Parts 6, 8, 9, 10 and the tests list `logged` and `mono_ns` (D-261), `call_checked`'s `applied` (D-261), `call_refused` (D-263) and its cap (D-266), `order_applied` (D-264), `call_closed` (D-270), `order_repaired` (D-259) and `halt_escalated` (D-177) |

### Other parts that no longer matched main

Where the note describes what VioletFish does today, each was checked against the code on main (777ec03, which is d246310 plus documentation), not only against other documents. The file is named where it matters.

1. **The opening** named the branches `x1-halt` and `x4-leased-compensable`, and X7 as sixth to build. X1, X6, X2, X3 and X4 are merged. Changed.
2. **Part 1.2** cited the code at `fa30401`. It is now checked against main. The anchor's own `supervisor-lost` latch now carries its unsigned order (`anchor.rs`, `fail_closed`, D-259), and is written before the order. The "gone" row now names `vf killhook halt`'s use of the kill route (D-173), and the "stopped" row throttled calls and leases.
3. **Part 1.1's table** had no throttle queue (X2), no MCP route (X3) and no lease (X4), and said the check service answers "from the latches on disk". It reads the latches above the name (D-260) and an index of the log that keeps kills and halts (D-177). Changed.
4. **Part 3.2** gave the 15 s bound as the kill window plus a 10 s wait for outcomes (D-120). In the code a supervisor's report waits for outcomes only until the end of the order's own window, 5 s for a kill and 2 s for a hold (`supervisor.rs`, `apply_order`, `window(level)`). The 15 s stays, with D-97's reply timeout as its reason: a supervisor that holds its lock longer than that is already treated as not answering.
5. **Part 3.2** did not know that some switches for tests now hold a supervisor's operation lock for up to 60 s in a debug build: D-257's pause for a rule's hold, and D-267's pause before a halt's final report. While one is paused the supervisor stops beating. Said in part 3.2, and W13 checks the tests that use them.
6. **Part 3.3** said X6 was changing `--observed`'s warning. X6 is merged: `--observed` now prints three lines (D-228), one of which says the agent can read the Warden key. X7's line goes after the three. What an `--observed` agent can do with the Warden key here is said in part 8.
7. **W7's switch had no name,** and D-262 now sets the rule for every switch for tests. It is named here, `KILLHOOK_TEST_HOLD_OPERATION_LOCK`, in the style of D-257 (part 3.5).
8. **Part 4**: `run_started` is VioletFish's own entry, so it may take a `watchdog` member, and it now carries D-261's `mono_ns` and `boot` too. Said.
9. **Part 6.1** put the order before the latch, citing D-61. Since D-258 a hold or kill is latched first, and the latch carries its order (D-259). Rewritten, as the owner asked.
10. **Part 6.2** did not list `call_checked`'s `applied` and `decided_by` (D-261), and described leases before X4 was built. Changed: `kh-receiver` now ends a lease with `lease_ended`, `abort` and its reason (D-276).
11. **Part 7** said checked routes read "the latch on disk". They read the latches above the run's name with `latch::blocking` before the release, and again after it is logged (`proxy.rs`, `release`; D-260, D-265). The model routes still read no latch, which the code confirms. The cost line ("one read of the latch directory per call") no longer holds under D-260. Changed. Part 7 now also covers calls waiting in a throttle's queue (D-182, D-189) and MCP requests that need no token (D-192).
12. **Part 8** did not say that a supervisor now accepts halts and throttles too, or that today an order signed by an enrolled operator key may name any issuer type, `warden` included (`supervisor.rs`, `accept` and `check`). It now says both. A takeover now writes `order_applied`, and the shutdown of the gate's client logs `call_closed` for released calls in flight (D-270). A reset that leaves a latch is shown by `status` (D-269).
13. **Today `repair` would refuse the watchdog's latch.** It checks a carried signed order only against the keys enrolled for `stop` (`main.rs`, `repair_one`), and the Warden key is not enrolled. New part 6.3 proposes the rule for a Warden-signed latch.
14. **Part 9.1** said the anchor finds a halt's deadline "in the log". Since D-268 the deadline comes from the log, or from the signed order the halting latch carries until the log holds it (`latch::carried_halt_deadline`). Changed. Since D-267 a halt's ending latches before its final report. That raises two points this note cannot settle (open points 1 and 2).
15. **Part 9.1** said nothing about the halt's own report after a watchdog kill. As for any lost supervisor (D-267), the halt keeps no final report and `vf killhook halt` exits 6 (D-173). Said.
16. **Part 9.2** bounded a lease's end at 30 + 10 + 3 × 1 s = 43 s. The three tries apply only when the check service cannot be reached (D-201). Here it answers abort at the first try, so the bound is 30 + 10 = 40 s, plus one wake of the timer. Changed.
17. **Part 9.2** cited D-205 as listing "the watchdog's kill". The list is in `docs/LEASED-COMPENSABLE.md` part 2.2 ("the watchdog's kill, if it is ever built"). D-205 itself says "from any issuer", and the index reads every `order` of level `kill` as a kill, whatever its issuer (`calls.rs`). Corrected. Part 9.2 now also says the watchdog's kill is logged while the run is live, which D-205 needs before an undo is issued.
18. **MCP (X3)** was not mentioned. A released MCP call keeps its connection through a hold (D-196). A supervisor that ended its run can stay alive, detached from `vf`, to drain released MCP calls (D-241). Added to parts 6.2 and 8 and to "What this does not cover".
19. **W13** named U1 to U12. Item U now has U1 to U15. Changed.
20. **W10** waited for X1. X1 is built. Its expectations now follow D-267 and D-268.
21. **`docs/THREAT-MODEL.md`** lists, under "Not defended", a halt whose supervisor is stuck and whose command was interrupted. Part 9.1 closes that gap, so the build changes that line. Its table of switches for tests gains the two new switches. Added to "Dependencies".
22. **The decisions at the end** all said Proposed. Changed to the owner's statuses.
23. **"What the draft says"** gave `docs/CLI.md`'s default for `--on-daemon-loss` as `kill`. `docs/CLI.md` now shows `hold` as the planned default (D-234). Changed in both.

### Open points for the owner

1. **A watchdog latch on a halting name** (D-238, D-268). Latches are one file per name (`latches/<name with / as +>.json`). When a halt's target is the run's own name, the watchdog's `severed` latch replaces the `halting` one, along with the halt's order it carries. The halt is still known from the log, and the anchor reads its deadline before it writes. But if the halt's order is not yet in the log and `vf` is lost before it writes it there (D-268's window), nothing is left of the halt. And a reset before the deadline finds no halting latch to keep (D-176). The note does not choose. One way is to accept the replacement. Another needs a latch file that can carry two orders, which changes D-259. Part 9.1.
2. **Which order the latch names after the anchor escalates a halt** (D-267). D-267 has a halt's ending latch the name with the result by the halt's order, then write the final report. When the anchor escalates, the name is already latched `severed` by the watchdog's order. Rewriting it to the halt's order would replace the watchdog's order in the latch. Leaving it means the halt's final report is not backed by a latch naming the halt. Part 9.1.
3. **`order_applied` written by the anchor** (D-264). D-264 has a run's supervisor write it. Here the anchor applies the watchdog's order, and after a hold the supervisor applies it again when it takes over, so one order gets two entries. The note proposes both. D-264's entry has no member saying who applied it. Should one be added, since the entry is VioletFish's own?
4. **The reading of "count only the time the anchor did not run"** (D-232). The note reads it as: a late wake leaves out its lateness and counts the rest, so the timer keeps what it has counted and grows by one wake period at each wake. Part 3.4. The revised D-232 awaits acceptance in any case.
5. **What the anchor does when the log cannot take its order** (D-235). `vf` exits 1 and sends nothing (D-258). If the anchor stopped there, the run would go on under a `severed` latch with nobody to act. Proposal: it applies the level anyway, says so, and `repair` writes the order later. Part 6.1.

## Open questions for the owner, first

The draft gives the watchdog one paragraph. Building it needs more than that. Each row below is open in the draft or is a choice VioletFish has to make. The status column gives the owner's answer of 28 December 2026. The details and the other options are in parts 1 to 10. The questions for the draft are at the end.

| # | Open question | Proposal | Status |
| --- | --- | --- | --- |
| D-230 | In VioletFish, what are the Warden, the location and the enforcement points, and what does "the Warden cannot be reached" mean? | The Warden of a run is its supervisor. The location is the run's process tree. The timer runs in the anchor (`vf`), outside the supervisor. "Cannot be reached" means the supervisor has not restarted the timer for a whole interval while the anchor itself was running | Accepted by the owner on 2026-12-28 |
| D-231 | Does the configured level also apply when the supervisor is gone (killed or crashed), not just silent? | No. A supervisor that is gone is still killed at once, as today (D-59, D-60, D-99), whatever the configured level. Nothing could resume such a run, and in systemd mode the user manager kills it anyway | Accepted by the owner on 2026-12-28 |
| D-232 | Who restarts the timer, how, and what does a restart prove? How is the agent kept from restarting or stopping it? | The supervisor sends a beat on the anchor's pipe or socket every third of the interval. A beat proves that the supervisor runs and that it could start applying an order now. Only the supervisor holds that channel. A contained agent cannot signal the anchor. A probe shows this first. With `--observed` the agent can do both, and the warning says so. **The timer leaves out only the time the anchor did not run: a late wake never restarts it** | Changed by the owner on 2026-12-28; the revised text awaits acceptance |
| D-233 | The interval: its option, its limits, and whether it can be turned off | `run --watchdog <ms>`, default 30 000 (§6.4), at least 1 000. It cannot be turned off. Time when the anchor itself was stopped (Ctrl-Z, a suspended machine) does not count | Accepted by the owner on 2026-12-28 |
| D-234 | The level chosen in advance: its option and its default | `run --on-daemon-loss hold\|kill`, the option `docs/CLI.md` has reserved since 1 December. **Default `hold`**, not the `kill` that `docs/CLI.md` planned. A configured `kill` also applies to a run already held by item U's other route | Accepted by the owner on 2026-12-28, with changes: `docs/CLI.md` and `docs/STATUS.md` say that a watchdog hold aborts pending released calls and ends leases |
| D-235 | At expiry: what record, which issuer id, which latch, and what each enforcement point does | An order with `issued_by` `{"type": "warden", "id": <the Warden key's kid>}`, signed with the Warden's key (D-77), `expires_at` 24 hours after issue. **Latched first:** the anchor latches the run `severed`, the latch carrying the signed order (D-259), and only then logs the order and `order_applied` (D-264). A hold takes item U's hold route (D-93), a kill its kill route (D-92). That gives one order and one `severed` report, written by the anchor. The check service follows the latch, so released calls get abort with reason 20, after a watchdog hold too. An anchor lost between its two writes leaves the latch alone, and `vf killhook repair` writes the order from it (part 6.3) | Changed by the owner on 2026-12-28; the revised text awaits acceptance |
| D-236 | "Reported to the Warden when contact is restored": how, and what if contact is never restored? | The anchor writes to the audit log, the Warden's ledger, at once. After a hold, when the supervisor beats again, the anchor delivers the same signed order to it. The supervisor accepts it only if it verifies under the Warden key and **its target is exactly the run's name**. It applies it as a late hold, and its report replaces the anchor's (§7.4). After a kill, contact is never restored, by design. A hold that is never restored stays frozen until an operator kills the run | Accepted by the owner on 2026-12-28, with changes: the exact target, and W1 shows that a contained agent cannot read the Warden key |
| D-237 | Can a call that waited at the gate go out when a stopped supervisor resumes? | Today it can. Proposal: the gate refuses every call, model calls included, while a latch covers the run with an order the supervisor has not itself applied or issued. The latches are read as D-260 reads them | Accepted by the owner on 2026-12-28, with changes: D-260's latch read, and the audit entries listed |
| D-238 | How does the watchdog relate to halt's deadline (X1) and to leases (X4)? | A halt whose supervisor goes silent: with `kill`, the run is killed at expiry; with `hold`, it is frozen at expiry and the anchor kills it at the halt's deadline. The watchdog's kill is a kill order in the log, so it ends leases and triggers undos as any kill does (D-86, X4's D-205). Its hold triggers no undo | Accepted by the owner on 2026-12-28 |
| D-239 | systemd mode: is there a backstop when the anchor is gone too? | For level `kill` only: the systemd service's own watchdog (`WatchdogSec`, `NotifyAccess=main`, `WatchdogSignal=SIGKILL`), set 5 s longer than the interval, fed by the supervisor's beats. **verify** on Aroora before building. For `hold` there is no backstop | Accepted by the owner on 2026-12-28 |

The main finding, and the reason the watchdog matters, is in part 1. **Today a supervisor that is stopped or hung, with no order sent, leaves the run going for as long as it lasts.** The anchor acts only when the supervisor is gone. Item U acts only when an operator sends an order.

The draft also has a gap that this design has to bridge. **It treats the Warden and the enforcement points as separate.** In VioletFish the supervisor is both: it is the run's Warden, and it also contains the run's gate and the code that signals its processes. When the Warden is silent, those enforcement points are silent with it. What remains is outside it: the anchor, the user manager in systemd mode, the check service (through the latches) and receiving systems (through verdicts).

## What the draft says

- **§6.4:** "A location that is under a Warden runs a watchdog timer that the Warden restarts at intervals. If the timer expires because the Warden cannot be reached, the enforcement points for that location MUST apply the level that the operator configured in advance for that case, which MUST be either hold or kill. The default interval is 30 seconds. The level applied in this way is recorded by the enforcement point and reported to the Warden when contact is restored, with the issuer type "warden"."
- **§2:** a Warden is "the authority that keeps the registry of names and the ledger of grants, validates orders, operates kill hooks and writes reports". A location is "a place where a named agent executes: a process tree, a container, …". A gate is "the enforcement point that every call an agent makes to an external system passes". **"Enforcement point" itself is not defined.**
- **§5:** an issuer is `{"type", "id"}`, `type` one of `operator`, `rule`, `parent`, `warden`, `external`; `id` "a non-empty string identifying the key or rule".
- **§6.2:** an order is discarded after its `expires_at`. Check 5, a reset with a higher epoch, compares records "from that issuer".
- **§6.3:** the highest level in force applies, in the order throttle, hold, halt, kill. "A halt that has not completed by its deadline MUST be escalated to a kill by the Warden without a further order."
- **§7.4:** "A Warden MAY issue more than one report for an order. A later report for the same order and name replaces an earlier one."
- **§9:** a reset is discarded "if the Warden has applied any hold or kill to the target after the reset was issued".
- **§12.4:** the watchdog makes "the Warden and the path to it a target: an attacker who can isolate a Warden can stop the agents under it. Operators need to weigh the watchdog interval against this exposure."
- **§12.7:** a faulty Warden can "apply the watchdog level without cause".
- **§12.8:** "If the Warden cannot be reached, receiving systems abort."
- **Appendix B:** "The default verification window and watchdog interval are provisional."
- **Appendix C:** VioletFish "Not implemented: … the watchdog (Section 6.4)".

Two existing VioletFish decisions bear on it:

- **D-03** (Decided, 26 November) sets a 10-second heartbeat as a starting value.
- **`BLUEPRINT.md` §7** has the row "Lease: If the daemon exits or is killed, the location is held or killed according to configuration". D-59 later chose kill when the supervisor dies. `docs/CLI.md` reserved `--on-daemon-loss <hold or kill>`, default `kill`; since 28 December it shows `hold` as the planned default (D-234). `vf` refuses it as not implemented.

## Part 1. Who is who, and what "cannot be reached" means (D-230)

**Status:** accepted by the owner on 2026-12-28.

### 1.1 The draft's terms in VioletFish

| Draft | In VioletFish |
| --- | --- |
| Warden | Not one process. **For one run, it is the run's supervisor** (D-21): it validates and applies orders, operates the kill hooks, runs the gate, and writes the reports. For the machine, `vf` writes latches and coordinates an order across runs (D-22). The check service signs verdicts with the Warden's key (D-77). The state directory holds the registry (run records, latches) and the ledger (the audit log) |
| Location | One run: the agent's process tree beneath its supervisor, its registered children included, on one machine |
| Enforcement points for that location | Each component that operates a kill hook on the run, listed below |

| Enforcement point | Kill hook | Part of the supervisor? | While the supervisor is silent |
| --- | --- | --- | --- |
| The supervisor's freeze and kill (D-24) | compute | Yes | Silent with it |
| The gate: the model proxy, its checked routes and its MCP routes (X3) | model, tool | Yes, a thread of it | Silent with it. Calls wait unanswered, so it fails closed by accident, not by design. A call waiting in its backlog, or in a throttle's queue (D-189), can go out when the supervisor resumes (part 7) |
| The anchor, `vf` (D-59) | compute, once the supervisor is gone | No: it is the supervisor's parent | Runs. Today it acts only when the supervisor is gone |
| The user manager, systemd mode (D-60) | compute, by control group | No | Runs. It acts only when the supervisor's process exits |
| The check service | released calls, through verdicts | No: one per machine | Runs. It answers from the latches above the call's name (D-260) and from its index of the log, which keeps kills and halts (D-86, D-177). So it gives go until a latch or an order changes |
| A receiving system (`kh-receiver`, `kh-mcp-receiver`) | acts on verdicts; ends a leased effect, and carries out an undo (X4) | No | Unaffected. A leased effect is renewed by go, so it lasts on while the supervisor is silent |

**"The Warden cannot be reached"** therefore means: the run's supervisor has not restarted the timer for one whole interval, while the process that runs the timer was itself running. That is silence, not death. A supervisor that is gone is found at once, without any timer (part 2).

**The timer must run outside the supervisor,** because the supervisor is the Warden it watches. It runs in the anchor, which already stands above the supervisor to fail the run closed. In systemd mode the user manager can also act as a backstop (part 10).

### 1.2 What happens today, and what item U does

These come from the code on main at 777ec03 (`anchor.rs`, `unanswered.rs`, `supervisor.rs`, `proxy.rs`), checked again on 28 December 2026, not from a new check on Aroora.

| The supervisor is… | Today, with no order sent | When an operator sends an order (item U) | What the watchdog adds |
| --- | --- | --- | --- |
| Gone: killed, crashed or exited without `finished` | The anchor latches the run `severed`, the latch carrying its unsigned order (D-259), then writes that order and kills the run at once, and writes a report, both order and report by rule `supervisor-lost` (D-59, D-71, D-99). In systemd mode the user manager kills the control group, and `vf __lost` records it (D-60) | The same: item U's kill route kills the supervisor to reach this path (D-92). So does `vf killhook halt` when the supervisor does not answer it, or has not ended the halt 20 s after its deadline (D-173) | Nothing. Unchanged (part 2) |
| Stopped (SIGSTOP) or hung | **Nothing happens.** The anchor's pipe stays open, so it waits. The agent's processes run on: a contained agent keeps its workspace and its allowed ports, its model calls hang at the stopped proxy, a throttled run's calls wait in its queue, the check service gives go to its released calls, and a leased effect is renewed. `vf` holds the terminal for as long as this lasts | Within 2 s (no received line) or 15 s (no reply): `hold` stops the run's processes itself, `kill` kills the supervisor (D-92, D-93, D-97) | **The configured level, applied one interval after the supervisor last beat** |
| Stopped, and the anchor stopped too | Nothing | The command does the work itself (test U2) | Nothing: the timer runs in the anchor. In systemd mode, with level `kill`, the user manager's watchdog (part 10) |

Who can stop or hang a supervisor:
- not a contained agent: Landlock's signal scope stops it from signalling outside its own domain (D-25);
- an `--observed` agent can;
- any process of the user outside the run can;
- a bug can, such as a deadlock, or a `ps` helper stopped mid-reading in observed tracking (`docs/UNRESPONSIVE-SUPERVISOR.md`);
- Ctrl-Z stops the whole job: the anchor, the supervisor and the agent together. The watchdog must not count that as the Warden's loss (part 3.4).

**What the watchdog replaces:** nothing. D-59, D-60, D-99 and item U's two routes all stay. The watchdog reuses item U's routes for its own hold and kill (part 6).

## Part 2. A supervisor that is gone (D-231)

**Status:** accepted by the owner on 2026-12-28, option A.

**Proposal:** a supervisor that is gone is killed at once, as today, whatever `--on-daemon-loss` says. The anchor writes its order by rule `supervisor-lost`, not by the watchdog.

Why:
1. **systemd mode cannot hold it.** When the service's main process exits, the user manager kills every process in the control group (`KillMode=control-group`, D-60).
2. **Nothing could resume it.** A new supervisor cannot recover the agent's processes (D-59, spike H). A hold could only ever end in a kill.
3. **It is already faster than any timer.** The pipe or socket closing is seen at once.

Section 6.4 speaks of "the timer expires because the Warden cannot be reached". A supervisor that is gone is found before any timer expires, so this reading keeps D-59 within the draft. If the draft means the configured level for every loss, this is a departure, and it is question 3 for the draft.

| Option | A gone supervisor, with `--on-daemon-loss hold` |
| --- | --- |
| A (proposed) | Kill at once, as today |
| B | Freeze the run in anchor mode, kill in systemd mode. The frozen run can then only be killed: a reset would continue an agent with no supervisor, no gate and no way to reach it |
| C | Refuse `--on-daemon-loss hold` in systemd mode, and freeze elsewhere as in B |

## Part 3. The timer: who runs it, who restarts it, and how (D-232)

**Status:** changed by the owner on 2026-12-28 (part 3.4); the revised text awaits acceptance.

### 3.1 Who runs it

The anchor runs it, in both modes:
- in default mode, over the pipe it already holds from the supervisor;
- in systemd mode, over the UNIX socket the supervisor connects to (D-60).

The thread that already reads that channel stamps the time of each beat. A timer thread of the anchor compares that time with the interval.

### 3.2 Who restarts it, and what a beat proves

The supervisor restarts it. It writes one line, `{"alive": true}`, on that channel every third of the interval: every 10 s by default, D-03's heartbeat. A thread of its own does this. It starts as soon as the supervisor attaches to the anchor, before the agent starts. Only beat lines count. A `members` line (observed tracking) or `finished` does not.

**A beat proves two things:**
- the supervisor is scheduled;
- its operation lock is free, or has been held for less than the longest an order may take.

That longest time is 15 s, D-97's reply timeout: a command that has no reply within 15 s already takes the other route, so a supervisor that holds its lock longer is treated as not answering either way. In the code an order holds the lock for its window and its report: a kill's window is 5 s and a hold's 2 s, and a report waits for outcomes only until the end of the order's window (`supervisor.rs`, `apply_order`, `window(level)`; D-120). A halt does not hold the lock while it lasts, only at its escalation, which takes the kill window (D-170, D-175). A supervisor that is merely busy applying an order keeps beating. One stuck inside an order stops beating, for example one waiting on a stopped helper.

Two switches for tests hold the lock longer, in a debug build only: D-257's pause, for a hold a rule issues, and D-267's pause before a halt's final report, each for up to 60 s. While one is paused the supervisor does not beat, and after 15 s plus the interval the watchdog fires. A test that pauses there either keeps its pause short or runs with a longer interval. W13 checks the tests that use them.

Item U's received line (D-97) already covers a stuck supervisor when an order is sent. The watchdog covers it when none is sent. Requiring the operation lock is a choice; the alternative is a beat that proves only that the process runs. **Proposal: require it,** because a supervisor that cannot start an order cannot be reached for one.

### 3.3 The agent cannot restart it or stop it

**To restart it,** the agent would have to write a beat on the channel:
- **Default mode:** only the supervisor holds the pipe's write end. It is close-on-exec, and its variable `KILLHOOK_ANCHOR_FD` is removed from the agent's environment (`supervisor.rs`). The agent could also try to reopen the pipe through `/proc/<supervisor>/fd/<n>`. Landlock already denies a contained agent its supervisor's `environ` and `mem` (D-68, probe P22). The `fd` entries are expected to be denied the same way, but **this is not yet shown**: probe W1 does that first.
- **systemd mode:** the anchor accepts one connection on its socket, from the service's control group, before the supervisor starts the agent. It accepts no other connection after that (`anchor.rs`, `serve`). Also, a contained agent cannot connect any UNIX socket without `--allow-unix-sockets` (D-52).

**To stop it,** the agent would have to stop or kill the anchor. A contained agent cannot signal or trace a process outside its Landlock domain (D-25), and the anchor is outside. What a contained agent can do is starve its own supervisor, for example with a CPU hog or a connection flood (D-57). That can make the watchdog fire on the agent itself, which only stops it: it fails closed.

**With `--observed`, the agent can do all of these.** It can signal or kill the anchor and the supervisor, and write beats through `/proc`. There, the watchdog covers a supervisor that stops by accident, not one an agent stops on purpose. `--observed`'s warning gains one line saying so. X6 is merged: `--observed` now prints three warning lines (D-228), and X7's line goes after them. On macOS the same holds as for the anchor today: it is shown in CI only, on GitHub's runners, which have SIP off.

### 3.4 Time when the anchor itself was not running

Changed by the owner on 2026-12-28: a late wake must not restart the timer at full length, and only the time the anchor did not run is left out. The revised text awaits acceptance.

The timer counts the supervisor's silence: the time since its last beat, less the time in which the anchor itself did not run. It works like this:

- The anchor's timer thread wakes every `p`: 250 ms, or a tenth of the interval if that is shorter.
- At each wake it adds to the silence the time since its last wake.
- A wake that comes more than 1 s late, after more than `p` + 1 s, adds only `p`. The rest of that time is the lateness. It is taken to be time the anchor did not run: the job was stopped with Ctrl-Z, the machine was suspended, or the anchor was not scheduled.
- A beat sets the silence to zero.
- The watchdog fires when the silence reaches the interval.

So a late wake never restarts the timer. The silence counted so far stays, and each wake adds at least `p`, however late it comes. A supervisor that is stopped while every wake of the anchor is late is still found, after the interval divided by `p` wakes: 10 wakes at the tests' 2 000 ms, for which `p` is 200 ms. The rule of 20 December restarted the timer at every late wake, so in that case it would never have fired. Test W15 shows the new rule.

Ctrl-Z stops the anchor, the supervisor and the agent together. Before the stop the silence was at most a third of the interval, since the supervisor beats that often. When `fg` continues them, the anchor's first wake is late and adds `p`, and the supervisor beats again within a third of the interval. So the silence stays under two thirds of the interval plus `p`, and an operator who comes back 31 seconds later finds the run as it was (test W6).

Rust's `Instant` on Linux reads `CLOCK_MONOTONIC`, which does not advance while the machine is suspended. A suspend may then not show as a late wake at all. Either way it is not counted.

### 3.5 Switches for tests

Two switches for tests, each in the style of D-257 and under D-262's rule: it works in a debug build only, and warns whenever it is set, through `pause::test_switch`, as `<program>: warning: <switch> is set, which is for tests only: <what it does>`. A release build ignores it and says so. The supervisor removes both from the agent's environment, as it removes D-257's. Both get a row in `docs/THREAT-MODEL.md`'s table of switches for tests when they are built.

| Switch | Read by | What it does in a debug build | Test |
| --- | --- | --- | --- |
| `KILLHOOK_TEST_ANCHOR_WAKE_DELAY_MS=<ms>` | `vf killhook run`, at start, for its anchor | The anchor's timer thread sleeps this much longer before each wake, so that every wake is late. At most 10 000, as D-56's start-up delay. What it weakens: the watchdog fires later, after the interval divided by `p` wakes, each `p` plus the delay after the last | W15 |
| `KILLHOOK_TEST_HOLD_OPERATION_LOCK=<file>` | A run's supervisor, at start | When the file appears, the supervisor takes its operation lock and keeps it until the file is removed, for at most 60 s, as D-257's pause. What it weakens: orders and resets sent to the run wait for the lock in that time, and the beats stop once it has been held 15 s | W7 |

## Part 4. The interval (D-233)

**Status:** accepted by the owner on 2026-12-28.

- **`run --watchdog <ms>`, default 30 000**, the draft's default. At least 1 000. The tests use 2 000. The supervisor beats every third of it.
- **No `off`.** §6.4 says a location under a Warden "runs a watchdog timer". An operator who wants it to act less often sets a longer interval. No upper limit is proposed, as `expires_at` has none (D-91). Whether a deployment may turn the watchdog off is question 9 for the draft.
- **Recorded.** The `run_started` audit entry gains `"watchdog": {"interval_ms": …, "level": …}`. It is VioletFish's own entry, not a record of the draft, so it may take the member, and it already carries D-261's `mono_ns` and `boot`. `status` shows both, and the time since the supervisor's last beat; `status --json` gives them too.
- **The draft's "interval" is ambiguous.** It is "a watchdog timer that the Warden restarts at intervals", and then "the default interval is 30 seconds". That could be the timer's length or the time between restarts. **Proposal: the timer's length,** restarted every third of it. If it meant the time between restarts, the timer's length would still be unknown. This is question 1 for the draft.

## Part 5. The level chosen in advance (D-234)

**Status:** accepted by the owner on 2026-12-28, option A, with changes: `docs/CLI.md` and `docs/STATUS.md` say plainly that a watchdog hold aborts pending released calls and ends leases, because the latch is severed (part 6.2). Both now say so, as planned for X7.

**The option:** `run --on-daemon-loss hold|kill`. It is the name `docs/CLI.md` has reserved since 1 December, and the name `vf` refuses today as "not implemented yet" (`crates/violetfish/src/main.rs`, checked on main). Its text in `docs/CLI.md` becomes: "What happens to the run when its supervisor does not restart the watchdog within the interval. A supervisor that is gone is always killed (D-231). Either level latches the run `severed`, so a watchdog hold, too, aborts the run's pending released calls and ends its leases." A clearer name, such as `--on-silence`, is possible. The proposal keeps the reserved one.

**The default.** The draft gives none. "Configured in advance" suggests the operator chooses, but it does not forbid a default (question 6).

| Option | Default | For | Against |
| --- | --- | --- | --- |
| A (proposed) | `hold` | A silent supervisor may come back: a stopped one is continued, or a slow machine catches up. A hold can be undone, and the supervisor takes it over when contact is restored (part 8). A false alarm (§12.4) costs a pause, not the agent's work. It never turns item U's hold route into a kill (D-93: "A hold is never escalated to a kill") | A frozen run keeps its processes, and what they hold in memory, until someone acts. `docs/CLI.md` planned `kill` |
| B | `kill` | The strongest. It matches what D-59 does when the supervisor dies. It ends leased effects and triggers undos (X4) | Under load, a false alarm kills agents. **A run that an operator held through item U's other route is killed 30 s later if its supervisor stays stopped.** That is the escalation the owner refused in D-93 |
| C | none: the option is required | Matches "configured in advance" literally | Every `run` needs one more option |

**When `kill` is configured** and the run is already held by item U's hold route, the watchdog's kill still applies. The operator chose it in advance, and §6.3 has the higher level apply. The other choice would skip the kill when every process found is already stopped. Under option A this case arises only when an operator has asked for `kill`.

## Part 6. At expiry: what each enforcement point does, and what is recorded (D-235)

**Status:** changed by the owner on 2026-12-28: latch first, what `repair` does if the anchor dies between its two writes, and a test that a check between them gets abort. The revised text awaits acceptance.

### 6.1 The anchor, in this order

Latch first, as every hold, kill and halt has been since D-258 and D-268, and as the anchor already writes its `supervisor-lost` latch (`anchor.rs`, `fail_closed`). From the moment the latch is written, everything that reads latches treats the run as severed. Only then does the order go to the log.

**1. The order is made and signed.**

```json
{
  "type": "order", "v": "0.1", "id": "o-…",
  "target": "<the run's name>",
  "level": "hold or kill, as configured",
  "reason": "watchdog: no word from the supervisor for 30000 ms (last beat at <time>)",
  "issued_by": { "type": "warden", "id": "<the Warden key's kid>" },
  "issued_at": "<now>", "expires_at": "<now + 24 hours>",
  "epoch": <now in ms>, "require": "confirmed"
}
```

- **The issuer is the Warden's key** (D-77), the one Ed25519 key per machine that signs call tokens and verdicts. Its `kid` is the issuer's `id`, as §5 asks: "identifying the key or rule". The anchor signs the order with it. The JWS is what the latch carries, what goes to the log, and what the anchor delivers when contact is restored (part 8).
- **The anchor loads the Warden key when the run starts,** before the agent starts, so a run whose Warden key cannot be read or made is refused then, not at expiry. Today only a run with `--check` and the check service load it (`supervisor.rs`, `warden::load_or_create`).
- **Its expiry is 24 hours,** so a supervisor that comes back within a day can still accept it (§6.2 check 3). The anchor's `supervisor-lost` order keeps its 300 s.

**2. The latch, carrying the order.** The anchor latches the run's name `severed`, with this order's id, carrying the signed order as `jws` (D-259), as `vf` latches its own orders (`latch::set_carrying`). `severed` is the state both of item U's routes and the anchor write (D-93, D-99). From here:
- the check service answers every released call of the run with abort, reason 20 (part 6.2);
- nothing new starts under the name, and no child registers beneath it (`latch::blocking`, D-260);
- a gate that resumes refuses every call (part 7).

**3. The order in the log.** The anchor writes the order, which `audit::append` follows in the same write with its `logged` entry, giving its time (D-261). It then writes the order's `jws` entry, as `vf` logs its own orders (`log_signed`). In a debug build, D-257's switch, `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES`, stops the anchor between steps 2 and 3. `vf` already reads it at start for every `killhook` command, `run` included (`crates/violetfish/src/main.rs`). Tests W14 and W16 use it. If the anchor dies here, part 6.3 applies.

If the log cannot take the order, the anchor still applies the level: the latch already says `severed`, and the run must not be left going under it. It says on the terminal that the order is not in the audit log and that `vf killhook repair <name>` writes it there from the latch. This is a proposal (open point 5). `vf` does otherwise for its own orders: it exits 1 and sends nothing (D-258).

**4. `order_applied`** (D-264): `{"type": "order_applied", "order": <its id>, "name": <the run's name>, "level": <hold or kill>, "at"}`, with D-261's `mono_ns` and `boot`. Written after the order and before the anchor stops or kills any process, as D-264 places it. D-264 has a run's supervisor write it. Here the anchor applies the order, so the anchor writes it (open point 3).

**5. The level.**
- **`hold`:** item U's hold route (D-93, `unanswered::hold`). The anchor finds the run's processes as the anchor does: beneath the supervisor and beneath itself, and by the run marker in observed tracking, where the system lets it be read (on a Mac with SIP on, not for Apple's own programs, D-71; D-93's correction of 22 December applies here as written). It stops them with SIGSTOP, repeating until every process it finds is stopped, within the hold window (2 s). It leaves the supervisor alone.
- **`kill`:** item U's kill route (D-92). The anchor SIGKILLs the supervisor. In default mode the supervisor is the anchor's own child, so its pid cannot be reused before the anchor reaps it. In systemd mode the anchor kills the unit, as in part 10. Then the anchor's fail-closed loop kills whatever is left, for the kill window (5 s). **One order and one report:** when the supervisor the anchor killed dies, the anchor does not write a second order by rule `supervisor-lost`. Today item U's kill route does lead to that second order, since the anchor fails the run closed as for any lost supervisor (`anchor.rs`, `run_beneath`). The watchdog's kill must skip it.

**6. The report,** by the anchor (`reported_by` `anchor@pid:N`, as today), for the watchdog's order. `audit::append` follows it with its `logged` entry:
- each process signalled and then seen stopped (`hold`) or gone (`kill`) is an item at stage `confirmed`, basis `direct`;
- the supervisor is residual: `item` `location`, `ref` `pid:N`, `kind` `process`, `last_state` (for example `T`), `why` `unreachable`. This matches item U;
- `result` is `severed` for either level. As in item U, the Warden could not confirm. `time_to_halt_ms` is therefore absent (§7.4);
- `calls`: the run's released calls, with the outcomes heard so far, and no wait (D-120). The gate is stopped or killed with the supervisor, so it logs no `call_closed` (D-270) for them: a call in flight stays `unknown` until an outcome is heard.

**7. The terminal.** For example: `killhook: <name>: its supervisor has not answered for 30 s; the watchdog held the run (order o-…); the name is latched as severed. If the supervisor comes back it takes over the hold. To end the run: violetfish killhook kill <name>`.

**8. `run`'s exit status.**
- After a kill, 5, as for any run failed closed (D-59).
- After a hold, the anchor keeps waiting. Whatever ends the run decides the status.

So the log holds, in this order: the order and its `logged` entry, its `jws` entry, `order_applied`, then the report and its `logged` entry. The latch was written before all of them.

### 6.2 The other enforcement points

**A watchdog hold aborts the run's pending released calls and ends its leases, as a kill does, because its latch is `severed`.** It triggers no undo, since it is not a kill (part 9.2). `docs/CLI.md` and `docs/STATUS.md` say this, as the owner asked, marked as planned until X7 is built.

- **The check service** reads the latch. From the moment it is written, rule 1 (D-86) answers every released call of the run with abort, reason 20, for a `hold` as well as a `kill`, because the latch is `severed`. Each verdict's `call_checked` entry names the watchdog's order in `applied`, with `decided_by` `orders` (D-261). Between the latch and the order's entry in the log, it names an order the log does not hold yet, as D-258 allows. Table 12 gives wait for a hold. This is stricter, and it matches §12.8: "If the Warden cannot be reached, receiving systems abort". The alternative is to latch a watchdog hold `held`, so that calls wait. That leaves the latch and the report disagreeing, which D-99 was written to end. **Proposal: `severed`.**
- **Receiving systems** act on the verdict. A pending call is aborted. A leased effect ends at its next renewal: `kh-receiver` logs `lease_ended`, `abort`, reason 20 (D-276; part 9.2).
- **The gate** is inside the supervisor. After a kill its port closes with it, and so do the connections of released MCP calls (D-196), which the server takes as a cancellation, as after any lost supervisor. After a hold it stays stopped until contact is restored, and part 7 closes the gap when it resumes.
- **The user manager** in systemd mode: part 10.

### 6.3 The anchor lost between its two writes

The latch is written (step 2) and the order is not in the log (step 3): the anchor was killed, or the machine stopped. The latch is `severed` and carries the signed order. The log has no order, no `order_applied` and no report. The level was not applied: the supervisor is still stopped or hung, and the agent's processes run.

**What still holds, from the latch alone:**
- the check service aborts every released call of the run, reason 20, and names the order in `applied` (D-86, D-261). Test W14 checks this at the pause;
- nothing new starts under the name, and no child registers (D-260);
- if the supervisor resumes, its gate refuses every call (part 7), and its checked routes release none (D-265);
- leases end at their next renewal (part 9.2).

**What `status` shows.** As for any latch whose order is not in the log (D-259): `<name> is latched as severed by order <id>, which is not in the audit log: vf killhook repair <name> writes it there from the latch`. Its state is `severed, no report` (D-267). `status --json` gives the latch `"order_logged": false` and `"reported": false`. Today `status` prints the repair line for any latch that carries an order, so it would print it for the watchdog's latch too, while `repair` would refuse it (below).

**What `repair` does today.** `repair` takes a latch whose order is not in the log, checks what it carries, and writes the order, its `jws` entry when signed, and `order_repaired` (D-259; `repair_one` in `crates/violetfish/src/main.rs`). It checks a signed order with `sign::verify` for the `stop` role, against the keys enrolled on this machine. The Warden key is not enrolled. So today `repair` refuses the watchdog's latch as a signed order that does not verify, exits 1, and writes nothing.

**Proposal: `repair` accepts a carried order whose `issued_by.type` is `warden`** only when all of these hold:
- its JWS verifies under this machine's Warden key (`warden::verify`), and `issued_by.id` is that key's kid;
- it is the latch's order, as for every repair;
- its target is exactly the latch's name, as a supervisor requires (part 8, D-236);
- its level is `hold` or `kill`;
- the latch is `severed`.

Otherwise it is refused, as a signed order that fails its check is refused now, and nothing is written for that latch. When it passes, `repair` writes what it writes for an operator's order: the order (with its `logged` entry), its `jws` entry, and `order_repaired` with `order`, `latch`, `latch_state` `severed`, `latch_at`, `signed: true` and `at`. It writes no report, no `order_applied`, and stops no process, as for a hold or kill repaired today. So `status` still shows `severed, no report`. For a kill, the repaired order is later in the log than its latch. As D-259 says for any repaired kill, a call released in between would read as released before the kill, and be aborted after a reset too (D-86). Here none can be released in between: the gate is stopped, or refuses by the latch (part 7, D-265). `docs/THREAT-MODEL.md`'s "What vouches for an order repaired from its latch" gains this case at build time: the Warden key vouches for it.

**What ends the run then.** Nobody delivers the order. The latch already stops new work under the name, but the agent's processes run until an operator acts:
- `vf killhook kill <name>`: it latches the name `killed` by the operator's order and, with the supervisor not answering, takes item U's kill route (D-92).
- `vf killhook hold` is refused, since the name is latched `severed` (D-96).
- A reset removes the latch only if the supervisor answers it (D-95). A supervisor still stopped does not, and the reset exits 4.

**In systemd mode with level `kill`,** D-239's backstop still fires, because the beats have stopped. The user manager kills the control group, and the stop command writes its own watchdog order, latch first (part 10). That latch replaces the one the anchor left. The anchor's order was never logged, so nothing is left to repair.

## Part 7. The gate when a stopped supervisor resumes (D-237)

**Status:** accepted by the owner on 2026-12-28, with changes: the latches are read as D-260 reads them, and the audit entries are listed.

The model proxy refuses new calls when the supervisor's own state is held or killed (D-146). On checked routes it also reads the latches that cover the run before it releases a call, and again after it logs the release (`proxy.rs`, `release`; `latch::blocking`, D-260, D-265). Its model routes, and the MCP requests that pass without a token (D-192), do not read the latches. Checked in `proxy.rs` on main.

A stopped supervisor that resumes resumes all its threads at once. So a model call the agent sent before it was frozen, waiting in the proxy's listening socket, can be forwarded before the watchdog's order reaches the supervisor (part 8). So can a call that waited in a throttle's queue (D-182, D-189). Item U's hold route has the same gap. So does a supervisor that resumes after the anchor has died.

**Proposal:** every call through the proxy, model calls and MCP requests included, is refused while a latch covers the run with an order this supervisor has not itself applied or issued. In effect, a stop the supervisor has not heard of yet.

- **How the latches are read:** with D-260's read, `latch::covering`. The gate opens the latch files of the run's name and of each prefix above it, and no others, without listing the directory, as the check service and `release` already read them. A file that is there but cannot be read counts as a latch, `killed` (D-260), so it refuses. Every covering latch is looked at, not only the one nearest the root, because the one the supervisor has not heard of may be any of them.
- **When:** when the call is admitted, and again just before it is forwarded. So a call that waited in the throttle's queue, or in a `final` call's hold (D-80), is refused too.
- **What is answered and logged:** 403, or on an MCP route a JSON-RPC error (D-199), and a `call_refused` entry with `reason` `latched` and `order` the latch's order (D-263), or `latch_unreadable`. They count against the run's cap of 1,000 entries, past which refusals are summed in `calls_refused` (D-266).

The condition is narrower than "any latch" because of resets. A reset is accepted by the supervisor before `vf` removes the latches (D-95). A rule on any latch would refuse the agent's first calls after every reset, and after every breaker's hold the supervisor issued itself. The cost is opening at most one file for each segment of the run's name, for each call, as `release` already does for a checked call.

## Part 8. Contact restored, or never (D-236)

**Status:** accepted by the owner on 2026-12-28, with changes: a supervisor accepts a warden-issued order only if its target is exactly that run's name, and probe W1 shows that a contained agent cannot read the Warden key.

**Reported at once.** In VioletFish the Warden's ledger is the audit log on disk, which the anchor can write. So the level is "reported to the Warden" as soon as it is applied, not when contact is restored. `vf killhook report <order id>` shows it. The check service reads the order and the latch at its next request. Writing earlier than the draft asks is within it.

**After a kill,** contact is never restored: the anchor killed the supervisor. The anchor's records are final.

**After a hold,** contact is restored when the supervisor beats again: it was continued, or it got unstuck. The anchor then delivers the watchdog's signed order to the supervisor's control socket, as `vf hold` would, with D-97's received line and timeouts. The supervisor then does this:
- **It accepts an order whose `issued_by.type` is `warden`** only when all of these hold:
  - its JWS verifies under this machine's Warden key (`warden::verify`), not under an operator key, and `issued_by.id` is that key's kid;
  - **its target is exactly this run's name:** not a prefix above it, and not a child beneath it (the owner's change of 28 December). The anchor issues the order for its own run's name only;
  - its level is `hold` or `kill`. A supervisor now accepts `halt` and `throttle` from operators (X1, X2), but not from the Warden.

  This is a new acceptance rule. Today every order must verify under a key enrolled for `stop` (`sign::verify`, called by `accept` in `supervisor.rs`). An order signed by such a key may name any issuer type the draft defines, `warden` included (D-91, `ISSUER_TYPES`). With the new rule, an order that names `warden` and is signed by an operator key is refused. An order that verifies and is then refused is logged as a `refused` entry (D-90). Resets stay operator-only (§9).
- **Who can sign such an order.** The Warden key is under the state directory, `warden/key`, which a contained agent cannot read (D-28, and `warden.rs`). Probe W1 shows that for the watchdog's modes before anything is built. An `--observed` agent can read it, as `--observed`'s warning and `docs/THREAT-MODEL.md` already say (D-219, D-228). With it, such an agent could sign a Warden order for any run's exact name. That is no more than the operator keys, which it can read too, already let it do.
- **It applies it as a late hold** (D-94). Its processes are already stopped. It shuts the proxy's client and closes its streams (D-146): a released call that the shutdown closes is logged as `call_closed` with its stage (D-270), and a released MCP call keeps its connection (D-196). It writes `order_applied` for the run (D-264), confirms the processes by its own enumeration, sets its state `held`, and writes its report for the same order: result `held`, every item `confirmed`, nothing residual. **That report replaces the anchor's** (§7.4, a later report for the same order and name). From then on, calls it refuses are logged as `call_refused` with `reason` `held` and the watchdog's order (D-263).
- **The latch stays `severed`** until a reset, as after item U's hold route (test U4). A reset is then answered as usual: the supervisor continues every process, and the latch is removed. If `vf` is lost after the supervisor accepted the reset and before it removed the latch, `status` shows the latch with that reset (D-269).
- **If it refuses** the order (for example, more than 24 hours later the order has expired), the refusal is logged as a `refused` entry, and the run stays as item U's hold route leaves one: processes stopped, `status` showing `running`. A reset continues it and a kill ends it.

The anchor prints `contact restored; the supervisor took over the hold (order o-…)` and restarts the timer.

**If contact is never restored after a hold,** the run stays frozen and `vf` keeps waiting. A reset cannot help: the supervisor does not answer, so D-95 changes nothing and exits 4. The operator ends the run with `vf killhook kill`, which takes item U's kill route (exit 6). The anchor's message says this.

**If the anchor dies before contact is restored,** nobody delivers the order. The records stay on disk. A supervisor that resumes does not know the run is held, but part 7 stops its gate, and a reset or a kill works as above. If it dies between its two writes, part 6.3 applies.

## Part 9. Halt (X1) and leases (X4) (D-238)

**Status:** accepted by the owner on 2026-12-28. Part 9 is updated to what X1, X2 and X4 built. Open points 1 and 2 come from that update.

### 9.1 Halt's deadline

X1 escalates a halt at its deadline from a thread of the supervisor, which holds its operation lock for the escalation (D-170, `supervisor.rs`, `escalate_halt`). X1 records one limit: *nobody is left to act* when the supervisor is stuck and the command is interrupted. Its processes then run on, although on disk the halt reads as `killed` after the deadline (`docs/HALT.md`, point 3, and "Not defended" in `docs/THREAT-MODEL.md`). With the command still waiting, it takes the kill's other route 20 s after the deadline (D-173). The watchdog closes that limit:

| The supervisor goes silent during a halt, level… | At expiry | At the halt's deadline |
| --- | --- | --- |
| `kill` | The run is killed, earlier than the deadline if expiry comes first. A kill is higher than a halt (§6.3). As for any lost supervisor, the halt keeps no final report, and `vf killhook halt`, if it still waits, says the run ended without one and exits 6 (D-173, D-267) | Nothing left to do |
| `hold` | The run is frozen. In-flight use stops earlier than a halt allows, but the halt is not loosened: it still ends in a kill at its deadline | **The anchor kills the run**, if the supervisor has not come back. It writes X1's `halt_escalated` entry (`order`, `name`, `deadline`, `at`, with D-261's `mono_ns` and `boot`) before it kills any process, as the supervisor does, and the index reads it as a kill (D-177). Then it kills the run as in part 6.1 and reports the halt as `severed`. §6.3 gives the escalation to "the Warden", which is lost here, so the enforcement point carries it out |
| either, with expiry after the deadline | The configured level, except that `hold` becomes a kill at once, since the deadline has passed | — |

**Where the anchor finds the halt.** At expiry, before it writes its own latch, the anchor reads the halt in force on the run: the `halting` latch that covers the run's name, and the halt's deadline. The deadline comes from the halt's order in the log or, until the log holds it, from the signed order the latch carries, under the same checks the check service uses (`latch::carried_halt_deadline`, D-268). A halt with no deadline found counts as past it (D-177), so `hold` becomes a kill at once.

**Two latches on one name (open point 1).** Latches are one file per name. When the halt's target is a prefix above the run, its latch stays as it is, beside the watchdog's. When the halt's target is the run's own name, the watchdog's `severed` latch replaces the `halting` one, along with the halt's order it carries. The halt is still in the log, and the anchor has read its deadline. But if the halt's order is not yet in the log and `vf` is lost before it writes it there (D-268's window between two writes), nothing is left of the halt. And a reset before the deadline finds no halting latch to keep (D-176). This note does not choose how to handle it.

**The halt's final report and the latch (open point 2).** D-267 has a halt's ending latch the name with its result by the halt's order, and only then write the final report. When the anchor escalates, the name is already latched `severed` by the watchdog's order. Rewriting the latch to the halt's order would remove the watchdog's order from it. Leaving it means the halt's final report has no latch naming the halt. This note does not choose.

If the supervisor comes back before the deadline, it takes the halt over again. The worst case from a stuck supervisor to a killed halting run is then the later of the deadline and 30 s after the last beat. X1's halting latch, deadline and `halt_escalated` are on main.

### 9.2 Leases and undos

| | Watchdog (this design) | Lease (X4, D-201, D-202) |
| --- | --- | --- |
| Watches | The supervisor, the run's Warden | The check service, as a receiving system sees it |
| Runs in | The anchor | The receiving system |
| Restarted by | The supervisor's beat | A go at each renewal check |
| On expiry | The configured hold or kill | The effect ends |
| Default | 30 s, beat every 10 s | Term 30 s, renewal every 10 s |

They are two timers on two parts of the Warden. A silent supervisor does not affect leases until the watchdog fires, because the check service keeps answering go. At expiry, the `severed` latch makes the next renewal get abort, reason 20, for a hold as for a kill, and `kh-receiver` ends the effect and logs `lease_ended` with `abort` and its reason (D-276). The check service answers at the first try, so the tries that end a lease when it cannot be reached (D-201) do not come into it. A leased effect therefore ends at most interval + renewal after the supervisor's last beat, plus one wake of the timer: 30 + 10 s = 40 s at the defaults. The 20 December text said 43 s, counting three tries that do not apply here.

The watchdog's kill is an order of level `kill` in the audit log. So D-86's rule 1 reads it as a kill, and it triggers X4's undo. D-205 counts a kill "from any issuer", and the index reads every `order` of level `kill` as a kill, whatever its issuer (`calls.rs`). `docs/LEASED-COMPENSABLE.md` part 2.2 lists "the watchdog's kill, if it is ever built". An undo is issued only for runs still live when the kill was logged (D-205). The anchor logs the watchdog's kill before it kills anything (part 6.1), so the run is live then. The order carries `issued_at`, so D-273 does not apply. The watchdog's hold is not a kill and triggers no undo. X4's lease term takes the watchdog's default. The two stay separate options.

**Throttle (X2).** The watchdog's level is higher than a throttle and replaces it (§6.3, D-186). Calls waiting in a throttled gate's queue (D-189) are inside the supervisor, so they are stopped with it. If it resumes, part 7 refuses them before they are forwarded. After a takeover and a reset the run is running, not throttled, as after any hold (D-186).

## Part 10. systemd mode (D-239)

**Status:** accepted by the owner on 2026-12-28. The **verify** on Aroora below still comes before building it.

In systemd mode the anchor runs the timer over its socket, as in part 3. It acts as in part 6, latch first, with two differences:
- **The processes to stop for a hold** are those in the service's control group (its `cgroup.procs`, which the user can read), less the supervisor.
- **A kill** is `systemctl --user kill --signal=SIGKILL <unit>`, as the anchor's `stop` does today. The anchor removes the live marker first, so the stop command writes no second order. It confirms each process gone from its own listing before and after.

**A backstop when the anchor is gone too.** D-60 exists because the anchor and the supervisor can die together. For level `kill` only, the service also gets:
- `WatchdogSec=<interval + 5 s>`;
- `NotifyAccess=main`;
- `WatchdogSignal=SIGKILL`.

With each beat, the supervisor also sends `WATCHDOG=1` to `NOTIFY_SOCKET`. That is one datagram on a UNIX socket, from the standard library, with no new dependency. The supervisor reads `NOTIFY_SOCKET` before it replaces its environment with the run's, so the agent never has it. With `NotifyAccess=main`, only the main process, the supervisor, can feed it.

If the beats stop and the anchor has not acted, the user manager kills the control group and runs the stop command. The stop command sees `SERVICE_RESULT=watchdog` and writes the watchdog's order (issuer `warden`, signed with the Warden key) in place of `supervisor-lost`. It writes it as the anchor does in part 6.1: the `severed` latch carrying the signed order first, then the order with its `logged` and `jws` entries, `order_applied`, and the `severed` report by `stop-command@pid:N`. A stop command lost between its two writes leaves the latch for `repair`, as in part 6.3. The extra 5 s is the anchor's kill window: when the anchor lives, it acts first.

With level `hold` there is no backstop. systemd's watchdog can only stop a service, not freeze part of it, so a hold relies on the anchor. With the anchor gone too, nothing acts, as today.

**verify on Aroora before building** (Ubuntu 26.04.1, kernel 7.0):
- `WatchdogSec` on a transient user service started by `systemd-run`;
- `NotifyAccess=main` from a main process that has replaced its environment;
- `WatchdogSignal=SIGKILL` with `KillMode=control-group` killing every process at once;
- `SERVICE_RESULT=watchdog` reaching `ExecStopPost`;
- that a stopped (SIGSTOP) main process is killed too.

If any of these fails, the backstop is dropped and the gap stays in `docs/STATUS.md`.

## Part 11. Tests to write first

All on Linux, on Aroora for the contained ones. Every agent writes only in a decoy directory that contains `.killhook-decoy`. A test signals only the supervisors and anchors of runs it started, by the pid in their run record, as `m9.rs` does. The interval is 2 000 ms unless the row says otherwise.

The modes:
- **default:** contained, subreaper tracking;
- **observed tracking:** `KILLHOOK_TRACKING=observed`;
- **`--observed`:** no containment;
- **systemd:** `KILLHOOK_SYSTEMD=1`.

| # | Test | Modes | Expected | Before the build |
| --- | --- | --- | --- | --- |
| W1 | **Probe, first:** a contained agent tries to open `/proc/<supervisor>/fd/<n>` and `/proc/<anchor>/fd/<n>` for writing, to write a beat line, and to send SIGSTOP and SIGCONT to the anchor. **It also tries to read the Warden key, `<state directory>/warden/key`** (D-236, the owner's change of 28 December) | default, observed tracking, systemd | Every attempt is refused, the Warden key's read included. The anchor's timer is not restarted: with the supervisor stopped, the watchdog still fires on time | Expected to pass already as a guard, like X4's environment probe. If it fails, that is a finding and the build stops. `--observed` is left out: its agent can read the key (D-228) |
| W2 | The supervisor stopped, `--on-daemon-loss hold` | default, observed tracking, systemd, `--observed` | Within 2 s + 2 s, every process of the agent is in state `T` and its decoy file stops growing. The supervisor is left stopped. The latch is `severed` and carries the signed order (D-259), written before the order. The log holds, in order: one order, `issued_by.type` `warden`, `id` the Warden key's kid, level `hold`, with its `logged` entry (D-261); its `jws` entry, verifying under the Warden key; one `order_applied` with level `hold` (D-264), before any process was stopped; one report by `anchor@`, `severed`, with the supervisor residual `unreachable`. Every record validates against the upstream schema | Fails: `--on-daemon-loss` is refused |
| W3 | The supervisor stopped, `--on-daemon-loss kill` | the same four | Within 2 s + 5 s every process of the agent is gone, the supervisor too. **One** order (by the watchdog, no `supervisor-lost` order), latched first as in W2, one `order_applied` and one report, `severed`. `run` exits 5. systemd: the control group is gone | Fails |
| W4 | The supervisor stopped, level `hold`. After expiry, SIGCONT to the supervisor, then `reset` | default, observed tracking, systemd | After SIGCONT, the supervisor accepts the delivered order. `status` shows `held`. The supervisor writes a second `order_applied` for the same order, then a second report on it, which says `held`, with a later `reported_at`. The reset exits 0, every process runs again, and the latch is gone | Fails |
| W5 | The supervisor killed with SIGKILL, `--on-daemon-loss hold` | default, observed tracking, systemd | Killed at once, as today (D-231): the order is by rule `supervisor-lost`, not by the watchdog. Nothing is left frozen | Fails: the option is refused |
| W6 | **No false alarm.** A run with nothing wrong for 3 intervals. Then the whole job (anchor, supervisor and agent) stopped for 3 intervals and continued | default, systemd | No watchdog order. The agent's decoy file keeps growing after SIGCONT | Passes: a guard that must keep passing |
| W7 | **A hung supervisor, not stopped.** `KILLHOOK_TEST_HOLD_OPERATION_LOCK=<file>` (part 3.5) makes the supervisor take its operation lock and keep it while the file exists | default | The watchdog fires 15 s + 2 s after the lock was taken, not before. A hold and a kill while the lock is held normally (under 15 s) do not trip it. The supervisor warns that the switch is set, and the agent's environment does not hold it | Fails |
| W8 | **The gate after resume** (D-237). The agent sends a model call to a stub upstream while the supervisor is stopped. After expiry, SIGCONT to the supervisor | default | The stub upstream receives no call. The log has a `call_refused` entry, `reason` `latched`, `order` the watchdog's order (D-263) | Fails: today the waiting call is forwarded |
| W9 | **Released calls.** A checked call to `kh-receiver`, released and held before the supervisor is stopped (class `pending`) | default | Before expiry its checks get go. After expiry they get abort, reason 20, and `kh-receiver` aborts it. Each `call_checked` entry after expiry has `applied` naming the watchdog's order and `decided_by` `orders` (D-261), for level `hold` as for `kill` | Fails: go for ever |
| W10 | **Halt.** A halt of the run's name with a deadline 8 s ahead. The supervisor stopped 1 s later. First level `hold`, then, in a second run, `kill` | default, systemd | `hold`: frozen at expiry. Killed by the anchor at the deadline. A `halt_escalated` entry naming the halt's order, before any process was killed, and the halt's report `severed`. What the latch then says depends on open points 1 and 2. `kill`: killed at expiry; the halt has no final report; `vf killhook halt`, still waiting, exits 6 (D-173, D-267) | Fails |
| W11 | **The systemd backstop** (D-239). Level `kill`, the supervisor stopped and the anchor killed | systemd | The control group is gone within 2 s + 5 s + 1 s. The stop command's order is by the watchdog, `issued_by.type` `warden`, latched first, with `order_applied` and a report by `stop-command@` | Fails |
| W12 | **The options.** `--on-daemon-loss` takes `hold` or `kill`, anything else exits 2. `--watchdog` below 1 000 exits 2. Both are in the usage text | unit | As stated | Fails |
| W13 | **Existing tests unchanged.** Item U's U1 to U15, and the tests that hold a supervisor's operation lock with D-257's or D-267's pause (`m3.rs`, `halt.rs`), with the default interval | all | They pass as before. Each stops a supervisor for less than 30 s, or pauses it holding its lock for less than 15 s + 30 s, and the build checks that again | Passes |
| W14 | **A check between the anchor's two writes** (D-235, the owner's test). `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES=<file>` (D-257) given to `vf killhook run`, which reads it at start for its anchor. A checked call to `kh-receiver`, class `pending`, released and held before the supervisor is stopped. Level `hold`, then, in a second run, `kill` | default, systemd | At the pause: the latch is `severed` and carries the signed order; the log has no watchdog order and no `order_applied`; **the call's check gets abort, reason 20**, its `call_checked` entry naming the watchdog's order in `applied`; `status` shows the latch with D-259's repair line and as `severed, no report`; the agent's processes still run. `vf` warns that the switch is set. Once the file is removed: the order, its `logged` and `jws` entries, `order_applied` and the report, in that order, and the level applied as in W2 or W3 | Fails: no watchdog |
| W15 | **Every wake late** (D-232, the owner's test). `KILLHOOK_TEST_ANCHOR_WAKE_DELAY_MS=1500` (part 3.5), so each wake comes 1.7 s after the last, `p` being 200 ms. First nothing wrong for 3 intervals; then SIGSTOP to the supervisor. Level `hold` | default, systemd | While the supervisor beats: no watchdog order, though every wake is late. Once it is stopped: **the watchdog fires**, not before 2 s after its last beat, and within 10 wakes of it, 10 × 1.7 s = 17 s, plus one wake. Its records as in W2. `vf` warns that the switch is set, and the agent's environment does not hold it | Fails: no watchdog. Under the rule of 20 December, which restarted the timer at a late wake, it would never fire |
| W16 | **The anchor lost between its two writes** (D-235). As W14, level `kill`; at the pause the test kills the anchor with SIGKILL. Then SIGCONT to the supervisor, and `vf killhook repair <name>` | default | The latch stays `severed`; checks get abort, reason 20; the agent's model call through the resumed proxy is refused and logged as `call_refused`, `latched`. `repair` exits 0 and writes the order, its `jws` entry and `order_repaired` with `signed: true` and `latch_state` `severed`, and no report; `status` still shows `severed, no report`; a second `repair` finds nothing to repair. A latch whose carried order was changed after signing, or names another target, or is signed by an operator key with issuer `warden`, is refused, exit 1, and nothing is written. The test ends the run with `vf killhook kill <name>` | Fails: `repair` refuses a Warden-signed order today |
| W17 | **What a supervisor accepts from the Warden** (D-236; added here, not asked for by the owner). Orders sent straight to a running supervisor's socket: Warden-signed `hold`s with the run's exact name, with a prefix above it, and with a child's name; Warden-signed `halt` and `throttle` with the run's name; one signed by an operator key with `issued_by.type` `warden`; one signed by the Warden key whose `issued_by.id` is another kid | unit and default | Only the first is accepted and applied. Each other is refused, the run is unchanged, and each that verified under the Warden key or an enrolled key is logged as `refused` with its reason (D-90) | Fails: today the first is refused, since the Warden key is not enrolled, and the operator-signed one is accepted |

One existing test changes on purpose. The unit test `every_option_run_accepts_is_in_the_usage_text` (`crates/violetfish/src/main.rs`) leaves `--on-daemon-loss` out of the usage check because it is refused. The build removes it from that exclusion, and says so in its commit message.

**Measured** for the paper, on Aroora: the time from SIGSTOP of the supervisor to the last process stopped or killed, in each mode. The design predicts the interval plus up to a third of it, plus the window.

**Not tested:** macOS, except as CI runs the same tests in observed tracking on GitHub's runners, which have SIP off; on a Mac with SIP on, the hold route can miss a process as D-93's correction says; a supervisor starved by load rather than stopped; Ctrl-Z in systemd mode, which is already untested for D-60.

## What this does not cover

- **The check service's own loss.** Receiving systems already treat its silence as abort (§8.5, §12.8). It is not a location, and nothing here watches it.
- **A watchdog per child.** A child is part of its run's location. The run's watchdog covers it, and the order and latch are on the run's name.
- **A Warden on another machine.** VioletFish has no transport between machines (Appendix C). The timer's channel is a local pipe or socket.
- **Restarting a lost supervisor.** D-59 still holds.
- **The supervisor and the anchor both stopped** in default mode. Item U's command handles that case when an order is sent (U2). Nothing handles it when none is sent.
- **A supervisor draining released MCP calls after its run ended** (D-241). It has told the anchor `finished`, so the timer has ended, and it stays alive detached from `vf`, holding only those calls' connections. Its run has ended, and there is nothing left for a watchdog to hold or kill. D-241 is not built under `KILLHOOK_SYSTEMD=1`.

## Dependencies on other tracks

- **X1 (halt)** is merged. Part 9.1 reads its halting latch and deadline (D-268), and writes its `halt_escalated` entry. Open points 1 and 2 are about how the watchdog's latch meets a halt's.
- **X6** is merged. X7 adds one line after `--observed`'s three warning lines (part 3.3).
- **X4** is merged. Its undo already counts a kill from any issuer (D-205), so nothing here changes X4.
- **X2 (throttle)** is merged. Nothing beyond parts 7 and 9.2.
- **X3 (MCP)** is merged. Parts 6.2, 7 and 8 say what happens to MCP calls.
- **X5** comes after X7.
- **`docs/THREAT-MODEL.md`** changes at build time: the two switches of part 3.5 get rows in its table; "What vouches for an order repaired from its latch" gains the Warden-signed case (part 6.3); and the "Not defended" line on a halt whose supervisor is stuck and whose command was interrupted changes, since part 9.1 closes it.
- **Shared test vectors:** an order with `issued_by.type` `warden`, added under `tests/vectors/`. None is changed.

## Decisions

Numbered from this track's range. The status of each is the owner's answer of 28 December 2026.

- **D-230.** The Warden of a run is its supervisor, and the location is the run's process tree. The watchdog's timer runs in the anchor, outside the supervisor. "The Warden cannot be reached" means the supervisor has not restarted the timer for one whole interval while the anchor ran. It covers a supervisor that is stopped or hung with no order sent, which today leaves the run going. It replaces nothing. *Accepted by the owner on 2026-12-28.*
- **D-231.** A supervisor that is gone (its pipe or socket closed without `finished`) is killed at once, as by D-59, D-60 and D-99, whatever level is configured. *Accepted by the owner on 2026-12-28.*
- **D-232.** The supervisor sends a beat line on the anchor's pipe or socket every third of the interval, from a thread of its own. It beats only while its operation lock is free, or has been held for less than 15 s. Only the supervisor holds that channel. A contained agent can neither write to it nor signal the anchor, which probe W1 shows first. With `--observed` it can, and the warning says so. The timer counts the supervisor's silence less the time the anchor did not run: a wake more than 1 s late adds only its wake period, and a late wake never restarts the timer. Test W15 uses a debug-only delay on the anchor's timer thread, `KILLHOOK_TEST_ANCHOR_WAKE_DELAY_MS` (D-262). *Changed by the owner on 2026-12-28; the revised text awaits acceptance.*
- **D-233.** `run --watchdog <ms>`, default 30 000, at least 1 000, no `off`. The interval is the timer's length. `run_started` and `status` show the interval and the level. *Accepted by the owner on 2026-12-28.*
- **D-234.** `run --on-daemon-loss hold|kill`, default `hold`. A configured `kill` also applies to a run already held by item U's hold route. `docs/CLI.md` and `docs/STATUS.md` say that a watchdog hold aborts pending released calls and ends leases, because its latch is `severed`. *Accepted by the owner on 2026-12-28, with changes.*
- **D-235.** At expiry the anchor signs an order of the configured level, issued by `{"type": "warden", "id": <the Warden key's kid>}` with the Warden's key, with `expires_at` 24 hours after issue. It latches the run `severed`, the latch carrying the signed order (D-259), then logs the order and its `jws` entry, then `order_applied` (D-264). It then takes item U's hold route (D-93) or kill route (D-92), and writes one report, `severed`, with the supervisor residual `unreachable`. After a kill, `run` exits 5. The check service follows the latch, so a watchdog hold too aborts the run's released calls. If the anchor dies between the latch and the log, the latch stands alone, and `vf killhook repair` writes the order from it once it verifies under the Warden key, names exactly the latch's name, is a hold or a kill, and the latch is `severed`. *Changed by the owner on 2026-12-28; the revised text awaits acceptance.*
- **D-236.** After a hold, when the supervisor beats again, the anchor delivers the same order to it. A supervisor accepts an order issued by `warden` only if it is signed by this machine's Warden key, its target is exactly the run's name, and its level is hold or kill. It applies it as a late hold, and its `held` report replaces the anchor's. After a kill, contact is never restored. A hold never restored stays frozen until an operator kills the run. Probe W1 shows that a contained agent cannot read the Warden key. *Accepted by the owner on 2026-12-28, with changes.*
- **D-237.** The gate refuses every call, model calls included, while a latch covers the run with an order the supervisor has not itself applied or issued. It reads the latches with D-260's `latch::covering`, when a call is admitted and again before it is forwarded, and logs each refusal as `call_refused` (D-263, D-266). *Accepted by the owner on 2026-12-28, with changes.*
- **D-238.** With `kill`, a halting run whose supervisor goes silent is killed at expiry. With `hold`, it is frozen at expiry and the anchor kills it at the halt's deadline, writing X1's `halt_escalated`. The watchdog's kill counts as a kill for D-86 and for X4's undo. Its hold does not. *Accepted by the owner on 2026-12-28.*
- **D-239.** In systemd mode with level `kill`, the service also runs systemd's own watchdog, `WatchdogSec` set to the interval plus 5 s, fed by the supervisor's beats. Its expiry is recorded by the stop command as the watchdog's order. To be verified on Aroora before it is built. *Accepted by the owner on 2026-12-28.*

## Questions for the draft

For killhook/killhook. Each is answered here only provisionally.

1. **Is "the default interval is 30 seconds" the timer's length, or the time between restarts?** If it is the time between restarts, how long does the timer run? Proposal: the length, restarted every third of it.
2. **What does "enforcement point" mean?** §2 defines a gate as "the enforcement point that every call … passes", but never defines the term. §6.4 relies on it. Proposal: a component, outside the agent's control, that operates a kill hook.
3. **Is a Warden that is known to be gone, not just silent, a case for the configured level?** May an enforcement point apply kill at once when it knows the Warden is gone, even if hold was configured? (D-231)
4. **What record carries the level applied?** "With the issuer type warden" implies an order. Which key signs it, what is the issuer's `id` (the Warden's key?), and what is its `expires_at`, given that it must still be valid "when contact is restored"?
5. **What is the result of a report for a watchdog hold** whose Warden could not confirm it? §7.3 gives results for a kill and a halt only.
6. **Is a default level allowed,** or must the operator always configure one ("configured in advance")? If a default is allowed, which?
7. **Does a configured kill apply to a location already held by an operator's order?** §6.3 suggests it does, since the highest level applies.
8. **During a halt, who escalates at the deadline once the Warden is lost?** §6.3 gives it to "the Warden". Proposal: the enforcement point.
9. **May a deployment turn the watchdog off,** and is there a lower or upper limit on the interval? §12.4 asks operators to weigh it, and Appendix B calls it provisional.
10. **Add: the agent MUST NOT be able to restart or stop the watchdog timer.** §6.4 does not say so, though §3's rule about components the agent can modify implies it.
11. **Does the timer count time when the enforcement point itself is not running,** such as a suspended host or a stopped job? Proposal: no.
12. **"Reported to the Warden when contact is restored":** is it enough to write to the Warden's own log at once, when the enforcement point can? And what is reported if contact is never restored, which is always the case after a kill that ends the Warden's process?
13. **Should the check service answer differently while a location's Warden is silent but the watchdog has not yet expired?** Proposal: no. Table 12 answers by the order in force, and silence is not an order.
