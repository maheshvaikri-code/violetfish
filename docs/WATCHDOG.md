# The watchdog of Section 6.4: design before building

Written on 20 December 2026 for the owner's review. This is track X7 of item X. It designs the watchdog of the KillHook draft's Section 6.4, at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f), draft 00. Section numbers below are from that commit. The draft's Appendix C lists the watchdog as not implemented in VioletFish, and track X4 noted that nothing in item X builds it.

No code and no tests are written until the owner accepts this document. Decisions D-230 to D-239 are reserved for this track, and each one below is Proposed. X7 builds sixth, after X1, X6, X2, X3 and X4, and before X5.

It builds on `docs/UNRESPONSIVE-SUPERVISOR.md` (item U, D-92 to D-99), the anchor (D-59, D-71, D-99), systemd mode (D-60), the commit check (`docs/COMMIT-CHECK.md`), and the designs of X1 (`docs/HALT.md`, branch `x1-halt`) and X4 (`docs/LEASED-COMPENSABLE.md`, branch `x4-leased-compensable`). Nothing here changes a record of the draft or of the upstream schema.

## Open questions for the owner, first

The draft gives the watchdog one paragraph. Building it needs more than that. Each row below is open in the draft or is a choice VioletFish has to make. Each has a proposal, but nothing is chosen until the owner accepts it. The details and the other options are in parts 1 to 10. The questions for the draft are at the end.

| # | Open question | Proposal |
| --- | --- | --- |
| D-230 | In VioletFish, what are the Warden, the location and the enforcement points, and what does "the Warden cannot be reached" mean? | The Warden of a run is its supervisor. The location is the run's process tree. The timer runs in the anchor (`vf`), outside the supervisor. "Cannot be reached" means the supervisor has not restarted the timer for a whole interval while the anchor itself was running |
| D-231 | Does the configured level also apply when the supervisor is gone (killed or crashed), not just silent? | No. A supervisor that is gone is still killed at once, as today (D-59, D-60, D-99), whatever the configured level. Nothing could resume such a run, and in systemd mode the user manager kills it anyway |
| D-232 | Who restarts the timer, how, and what does a restart prove? How is the agent kept from restarting or stopping it? | The supervisor sends a beat on the anchor's pipe or socket every third of the interval. A beat proves that the supervisor runs and that it could start applying an order now. Only the supervisor holds that channel. A contained agent cannot signal the anchor. A probe shows this first. With `--observed` the agent can do both, and the warning says so |
| D-233 | The interval: its option, its limits, and whether it can be turned off | `run --watchdog <ms>`, default 30 000 (§6.4), at least 1 000. It cannot be turned off. Time when the anchor itself was stopped (Ctrl-Z, a suspended machine) does not count |
| D-234 | The level chosen in advance: its option and its default | `run --on-daemon-loss hold\|kill`, the option `docs/CLI.md` has reserved since 1 December. **Default `hold`**, not the `kill` that `docs/CLI.md` planned. A configured `kill` also applies to a run already held by item U's other route |
| D-235 | At expiry: what record, which issuer id, which latch, and what each enforcement point does | An order with `issued_by` `{"type": "warden", "id": <the Warden key's kid>}`, signed with the Warden's key (D-77), `expires_at` 24 hours after issue. The latch is `severed`. A hold takes item U's hold route (D-93), a kill its kill route (D-92). That gives one order and one `severed` report, written by the anchor. The check service follows the latch, so released calls get abort with reason 20 |
| D-236 | "Reported to the Warden when contact is restored": how, and what if contact is never restored? | The anchor writes to the audit log, the Warden's ledger, at once. After a hold, when the supervisor beats again, the anchor delivers the same signed order to it. The supervisor applies it as a late hold, and its report replaces the anchor's (§7.4). After a kill, contact is never restored, by design. A hold that is never restored stays frozen until an operator kills the run |
| D-237 | Can a call that waited at the gate go out when a stopped supervisor resumes? | Today it can. Proposal: the gate refuses every call, model calls included, while a latch on disk covers the run with an order the supervisor has not itself applied or issued |
| D-238 | How does the watchdog relate to halt's deadline (X1) and to leases (X4)? | A halt whose supervisor goes silent: with `kill`, the run is killed at expiry; with `hold`, it is frozen at expiry and the anchor kills it at the halt's deadline. The watchdog's kill is a kill order in the log, so it ends leases and triggers undos as any kill does (D-86, X4's D-205). Its hold triggers no undo |
| D-239 | systemd mode: is there a backstop when the anchor is gone too? | For level `kill` only: the systemd service's own watchdog (`WatchdogSec`, `NotifyAccess=main`, `WatchdogSignal=SIGKILL`), set 5 s longer than the interval, fed by the supervisor's beats. **verify** on Aroora before building. For `hold` there is no backstop |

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
- **`BLUEPRINT.md` §7** has the row "Lease: If the daemon exits or is killed, the location is held or killed according to configuration". D-59 later chose kill when the supervisor dies. `docs/CLI.md` reserves `--on-daemon-loss <hold or kill>`, default `kill`, and `vf` refuses it as not implemented.

## Part 1. Who is who, and what "cannot be reached" means (D-230)

### 1.1 The draft's terms in VioletFish

| Draft | In VioletFish |
| --- | --- |
| Warden | Not one process. **For one run, it is the run's supervisor** (D-21): it validates and applies orders, operates the kill hooks, runs the gate, and writes the reports. For the machine, `vf` writes latches and coordinates an order across runs (D-22). The check service signs verdicts with the Warden's key (D-77). The state directory holds the registry (run records, latches) and the ledger (the audit log) |
| Location | One run: the agent's process tree beneath its supervisor, its registered children included, on one machine |
| Enforcement points for that location | Each component that operates a kill hook on the run, listed below |

| Enforcement point | Kill hook | Part of the supervisor? | While the supervisor is silent |
| --- | --- | --- | --- |
| The supervisor's freeze and kill (D-24) | compute | Yes | Silent with it |
| The gate: the model proxy, and its checked routes | model, tool | Yes, a thread of it | Silent with it. Calls wait unanswered, so it fails closed by accident, not by design. A call waiting in its backlog can go out when the supervisor resumes (part 7) |
| The anchor, `vf` (D-59) | compute, once the supervisor is gone | No: it is the supervisor's parent | Runs. Today it acts only when the supervisor is gone |
| The user manager, systemd mode (D-60) | compute, by control group | No | Runs. It acts only when the supervisor's process exits |
| The check service | released calls, through verdicts | No: one per machine | Runs. It answers from the latches on disk, so it gives go until a latch changes |
| A receiving system (`kh-receiver`) | acts on verdicts | No | Unaffected |

**"The Warden cannot be reached"** therefore means: the run's supervisor has not restarted the timer for one whole interval, while the process that runs the timer was itself running. That is silence, not death. A supervisor that is gone is found at once, without any timer (part 2).

**The timer must run outside the supervisor,** because the supervisor is the Warden it watches. It runs in the anchor, which already stands above the supervisor to fail the run closed. In systemd mode the user manager can also act as a backstop (part 10).

### 1.2 What happens today, and what item U does

These come from the code at `fa30401` (`anchor.rs`, `unanswered.rs`, `supervisor.rs`), not from a new check on Aroora.

| The supervisor is… | Today, with no order sent | When an operator sends an order (item U) | What the watchdog adds |
| --- | --- | --- | --- |
| Gone: killed, crashed or exited without `finished` | The anchor kills the run at once, latches it `severed`, and writes an order and report by rule `supervisor-lost` (D-59, D-71, D-99). In systemd mode the user manager kills the control group, and `vf __lost` records it (D-60) | The same: item U's kill route kills the supervisor to reach this path (D-92) | Nothing. Unchanged (part 2) |
| Stopped (SIGSTOP) or hung | **Nothing happens.** The anchor's pipe stays open, so it waits. The agent's processes run on: a contained agent keeps its workspace and its allowed ports, its model calls hang at the stopped proxy, and the check service gives go to its released calls. `vf` holds the terminal for as long as this lasts | Within 2 s (no received line) or 15 s (no reply): `hold` stops the run's processes itself, `kill` kills the supervisor (D-92, D-93, D-97) | **The configured level, applied one interval after the supervisor last beat** |
| Stopped, and the anchor stopped too | Nothing | The command does the work itself (test U2) | Nothing: the timer runs in the anchor. In systemd mode, with level `kill`, the user manager's watchdog (part 10) |

Who can stop or hang a supervisor:
- not a contained agent: Landlock's signal scope stops it from signalling outside its own domain (D-25);
- an `--observed` agent can;
- any process of the user outside the run can;
- a bug can, such as a deadlock, or a `ps` helper stopped mid-reading in observed tracking (`docs/UNRESPONSIVE-SUPERVISOR.md`);
- Ctrl-Z stops the whole job: the anchor, the supervisor and the agent together. The watchdog must not count that as the Warden's loss (part 3.4).

**What the watchdog replaces:** nothing. D-59, D-60, D-99 and item U's two routes all stay. The watchdog reuses item U's routes for its own hold and kill (part 6).

## Part 2. A supervisor that is gone (D-231)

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

That longest time is the kill window (5 s) plus the verification window that a report may wait for outcomes (10 s, D-120), so 15 s. A supervisor that is merely busy applying an order keeps beating. One stuck inside an order stops beating, for example one waiting on a stopped helper.

Item U's received line (D-97) already covers a stuck supervisor when an order is sent. The watchdog covers it when none is sent. Requiring the operation lock is a choice; the alternative is a beat that proves only that the process runs. **Proposal: require it,** because a supervisor that cannot start an order cannot be reached for one.

### 3.3 The agent cannot restart it or stop it

**To restart it,** the agent would have to write a beat on the channel:
- **Default mode:** only the supervisor holds the pipe's write end. It is close-on-exec, and its variable `KILLHOOK_ANCHOR_FD` is removed from the agent's environment (`supervisor.rs`). The agent could also try to reopen the pipe through `/proc/<supervisor>/fd/<n>`. Landlock already denies a contained agent its supervisor's `environ` and `mem` (D-68, probe P22). The `fd` entries are expected to be denied the same way, but **this is not yet shown**: probe W1 does that first.
- **systemd mode:** the anchor accepts one connection on its socket, from the service's control group, before the supervisor starts the agent. It accepts no other connection after that (`anchor.rs`, `serve`). Also, a contained agent cannot connect any UNIX socket without `--allow-unix-sockets` (D-52).

**To stop it,** the agent would have to stop or kill the anchor. A contained agent cannot signal or trace a process outside its Landlock domain (D-25), and the anchor is outside. What a contained agent can do is starve its own supervisor, for example with a CPU hog or a connection flood (D-57). That can make the watchdog fire on the agent itself, which only stops it: it fails closed.

**With `--observed`, the agent can do all of these.** It can signal or kill the anchor and the supervisor, and write beats through `/proc`. There, the watchdog covers a supervisor that stops by accident, not one an agent stops on purpose. `--observed`'s warning gains one line saying so. X6 is changing that warning now, and X7's line goes after X6's change. On macOS the same holds as for the anchor today: it is shown in CI only.

### 3.4 Time when the anchor itself was not running

The timer counts only time during which the anchor ran. The anchor's timer thread wakes every 250 ms, or every tenth of the interval if that is shorter. A wake-up that comes more than 1 s late means the anchor itself did not run: the job was stopped with Ctrl-Z, or the machine was suspended. The timer then restarts at its full length.

Rust's `Instant` on Linux reads `CLOCK_MONOTONIC`, which does not advance while the machine is suspended. The late-wake rule covers job control as well. Without it, an operator who presses Ctrl-Z and comes back 31 seconds later with `fg` would find the run held or killed.

## Part 4. The interval (D-233)

- **`run --watchdog <ms>`, default 30 000**, the draft's default. At least 1 000. The tests use 2 000. The supervisor beats every third of it.
- **No `off`.** §6.4 says a location under a Warden "runs a watchdog timer". An operator who wants it to act less often sets a longer interval. No upper limit is proposed, as `expires_at` has none (D-91). Whether a deployment may turn the watchdog off is question 9 for the draft.
- **Recorded.** The `run_started` audit entry gains `"watchdog": {"interval_ms": …, "level": …}`. `status` shows both, and the time since the supervisor's last beat.
- **The draft's "interval" is ambiguous.** It is "a watchdog timer that the Warden restarts at intervals", and then "the default interval is 30 seconds". That could be the timer's length or the time between restarts. **Proposal: the timer's length,** restarted every third of it. If it meant the time between restarts, the timer's length would still be unknown. This is question 1 for the draft.

## Part 5. The level chosen in advance (D-234)

**The option:** `run --on-daemon-loss hold|kill`. It is the name `docs/CLI.md` has reserved since 1 December, and the name `vf` refuses today as "not implemented yet". Its text in `docs/CLI.md` becomes: "What happens to the run when its supervisor does not restart the watchdog within the interval. A supervisor that is gone is always killed (D-231)." A clearer name, such as `--on-silence`, is possible. The proposal keeps the reserved one.

**The default.** The draft gives none. "Configured in advance" suggests the operator chooses, but it does not forbid a default (question 6).

| Option | Default | For | Against |
| --- | --- | --- | --- |
| A (proposed) | `hold` | A silent supervisor may come back: a stopped one is continued, or a slow machine catches up. A hold can be undone, and the supervisor takes it over when contact is restored (part 8). A false alarm (§12.4) costs a pause, not the agent's work. It never turns item U's hold route into a kill (D-93: "A hold is never escalated to a kill") | A frozen run keeps its processes, and what they hold in memory, until someone acts. `docs/CLI.md` planned `kill` |
| B | `kill` | The strongest. It matches what D-59 does when the supervisor dies. It ends leased effects and triggers undos (X4) | Under load, a false alarm kills agents. **A run that an operator held through item U's other route is killed 30 s later if its supervisor stays stopped.** That is the escalation the owner refused in D-93 |
| C | none: the option is required | Matches "configured in advance" literally | Every `run` needs one more option |

**When `kill` is configured** and the run is already held by item U's hold route, the watchdog's kill still applies. The operator chose it in advance, and §6.3 has the higher level apply. The other choice would skip the kill when every process found is already stopped. Under option A this case arises only when an operator has asked for `kill`.

## Part 6. At expiry: what each enforcement point does, and what is recorded (D-235)

### 6.1 The anchor, in this order

**1. The records first,** as an order is logged before it is delivered and a latch is written before processes are stopped (D-61).

The order:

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

- **The issuer is the Warden's key** (D-77), the one Ed25519 key per machine that signs call tokens and verdicts. Its `kid` is the issuer's `id`, as §5 asks: "identifying the key or rule". The anchor signs the order with it, and logs the order and then a `jws` entry, as `vf` logs its own orders. The JWS is what the anchor delivers when contact is restored (part 8).
- **Its expiry is 24 hours,** so a supervisor that comes back within a day can still accept it (§6.2 check 3). The anchor's `supervisor-lost` order keeps its 300 s.
- **The latch** on the run's name is `severed`, with this order's id. That is the state both of item U's routes and the anchor write (D-93, D-99).

**2. The level.**
- **`hold`:** item U's hold route (D-93, `unanswered::hold`). The anchor finds the run's processes as the anchor does: beneath the supervisor and beneath itself, and by the run marker in observed tracking, where the system lets it be read (on a Mac with SIP on, not for Apple's own programs, D-71). It stops them with SIGSTOP, repeating until every process it finds is stopped, within the hold window (2 s). It leaves the supervisor alone.
- **`kill`:** item U's kill route (D-92). The anchor SIGKILLs the supervisor. In default mode the supervisor is the anchor's own child, so its pid cannot be reused before the anchor reaps it. In systemd mode the anchor kills the unit, as in part 10. Then the anchor's fail-closed loop kills whatever is left, for the kill window (5 s). **One order and one report:** when the supervisor the anchor killed dies, the anchor does not write a second order by rule `supervisor-lost`.

**3. The report,** by the anchor (`reported_by` `anchor@pid:N`, as today), for the watchdog's order:
- each process signalled and then seen stopped (`hold`) or gone (`kill`) is an item at stage `confirmed`, basis `direct`;
- the supervisor is residual: `item` `location`, `ref` `pid:N`, `kind` `process`, `last_state` (for example `T`), `why` `unreachable`. This matches item U;
- `result` is `severed` for either level. As in item U, the Warden could not confirm. `time_to_halt_ms` is therefore absent (§7.4);
- `calls`: the run's released calls, with the outcomes heard so far, and no wait (D-120).

**4. The terminal.** For example: `killhook: <name>: its supervisor has not answered for 30 s; the watchdog held the run (order o-…); the name is latched as severed. If the supervisor comes back it takes over the hold. To end the run: violetfish killhook kill <name>`.

**5. `run`'s exit status.**
- After a kill, 5, as for any run failed closed (D-59).
- After a hold, the anchor keeps waiting. Whatever ends the run decides the status.

### 6.2 The other enforcement points

- **The check service** reads the latch. From the moment it is written, rule 1 (D-86) answers every released call of the run with abort, reason 20, for a `hold` as well as a `kill`, because the latch is `severed`. Table 12 gives wait for a hold. This is stricter, and it matches §12.8: "If the Warden cannot be reached, receiving systems abort". The alternative is to latch a watchdog hold `held`, so that calls wait. That leaves the latch and the report disagreeing, which D-99 was written to end. **Proposal: `severed`.**
- **Receiving systems** act on the verdict. A pending call is aborted. A leased effect ends at its next renewal (part 9).
- **The gate** is inside the supervisor. After a kill its port closes with it. After a hold it stays stopped until contact is restored, and part 7 closes the gap when it resumes.
- **The user manager** in systemd mode: part 10.

## Part 7. The gate when a stopped supervisor resumes (D-237)

The model proxy refuses new calls when the supervisor's own state is held or killed (D-146). On checked routes it also reads the latch on disk before it releases a call (`proxy.rs`, `release`). Its model routes do not read the latch.

A stopped supervisor that resumes resumes all its threads at once. So a model call the agent sent before it was frozen, waiting in the proxy's listening socket, can be forwarded before the watchdog's order reaches the supervisor (part 8). Item U's hold route has the same gap. So does a supervisor that resumes after the anchor has died.

**Proposal:** every call through the proxy, model calls included, is refused while a latch on disk covers the run with an order this supervisor has not itself applied or issued. In effect, a stop the supervisor has not heard of yet.

The condition is narrower than "any latch" because of resets. A reset is accepted by the supervisor before `vf` removes the latches (D-95). A rule on any latch would refuse the agent's first calls after every reset, and after every breaker's hold the supervisor issued itself. The cost is one read of the latch directory per call.

## Part 8. Contact restored, or never (D-236)

**Reported at once.** In VioletFish the Warden's ledger is the audit log on disk, which the anchor can write. So the level is "reported to the Warden" as soon as it is applied, not when contact is restored. `vf killhook report <order id>` shows it. The check service reads the order and the latch at its next request. Writing earlier than the draft asks is within it.

**After a kill,** contact is never restored: the anchor killed the supervisor. The anchor's records are final.

**After a hold,** contact is restored when the supervisor beats again: it was continued, or it got unstuck. The anchor then delivers the watchdog's signed order to the supervisor's control socket, as `vf hold` would, with D-97's received line and timeouts. The supervisor then does this:
- **It accepts an order whose `issued_by.type` is `warden`** only when its JWS verifies under this machine's Warden key, and only at level `hold` or `kill`. This is a new acceptance rule. Today every order must verify under an enrolled operator key (`sign::verify`). Resets stay operator-only (§9).
- **It applies it as a late hold** (D-94). Its processes are already stopped. It confirms them by its own enumeration, sets its state `held`, closes the proxy's streams (D-146), and writes its report for the same order: result `held`, every item `confirmed`, nothing residual. **That report replaces the anchor's** (§7.4, a later report for the same order and name).
- **The latch stays `severed`** until a reset, as after item U's hold route (test U4). A reset is then answered as usual: the supervisor continues every process, and the latch is removed.
- **If it refuses** the order (for example, more than 24 hours later the order has expired), the refusal is logged and the run stays as item U's hold route leaves one: processes stopped, `status` showing `running`. A reset continues it and a kill ends it.

The anchor prints `contact restored; the supervisor took over the hold (order o-…)` and restarts the timer.

**If contact is never restored after a hold,** the run stays frozen and `vf` keeps waiting. A reset cannot help: the supervisor does not answer, so D-95 changes nothing and exits 4. The operator ends the run with `vf killhook kill`, which takes item U's kill route (exit 6). The anchor's message says this.

**If the anchor dies before contact is restored,** nobody delivers the order. The records stay on disk. A supervisor that resumes does not know the run is held, but part 7 stops its gate, and a reset or a kill works as above.

## Part 9. Halt (X1) and leases (X4) (D-238)

### 9.1 Halt's deadline

X1 escalates a halt at its deadline from a thread of the supervisor. X1 records one limit: *nobody is left to act* when the supervisor is stuck and the command is interrupted. Its processes then run on, although on disk the halt reads as `killed` after the deadline (`docs/HALT.md`, point 3). The watchdog closes that limit:

| The supervisor goes silent during a halt, level… | At expiry | At the halt's deadline |
| --- | --- | --- |
| `kill` | The run is killed, earlier than the deadline if expiry comes first. A kill is higher than a halt (§6.3) | Nothing left to do |
| `hold` | The run is frozen. In-flight use stops earlier than a halt allows, but the halt is not loosened: it still ends in a kill at its deadline | **The anchor kills the run**, if the supervisor has not come back. The anchor reads the halting latch that covers the run and finds the deadline in the log, as X1 writes them. It writes X1's `halt_escalated` entry, then reports the halt as `severed`. §6.3 gives the escalation to "the Warden", which is lost here, so the enforcement point carries it out |
| either, with expiry after the deadline | The configured level, except that `hold` becomes a kill at once, since the deadline has passed | — |

If the supervisor comes back before the deadline, it takes the halt over again. The worst case from a stuck supervisor to a killed halting run is then the later of the deadline and 30 s after the last beat. This needs X1's code for the halting latch and `halt_escalated`, which lands first.

### 9.2 Leases and undos

| | Watchdog (this design) | Lease (X4, D-201, D-202) |
| --- | --- | --- |
| Watches | The supervisor, the run's Warden | The check service, as a receiving system sees it |
| Runs in | The anchor | The receiving system |
| Restarted by | The supervisor's beat | A go at each renewal check |
| On expiry | The configured hold or kill | The effect ends |
| Default | 30 s, beat every 10 s | Term 30 s, renewal every 10 s |

They are two timers on two parts of the Warden. A silent supervisor does not affect leases until the watchdog fires, because the check service keeps answering go. At expiry, the `severed` latch makes the next renewal get abort, reason 20. A leased effect therefore ends at most interval + renewal + three tries after the supervisor's last beat: 30 + 10 + 3 × 1 s = 43 s at the defaults.

The watchdog's kill is an order of level `kill` in the audit log. So D-86's rule 1 reads it as a kill, and it triggers X4's undo, which already lists "the watchdog's kill" (D-205). The watchdog's hold is not a kill and triggers no undo. X4's lease term takes the watchdog's default. The two stay separate options.

**Throttle (X2).** The watchdog's level is higher than a throttle and replaces it (§6.3). Calls waiting at a throttled gate are inside the supervisor, so they are stopped with it.

## Part 10. systemd mode (D-239)

In systemd mode the anchor runs the timer over its socket, as in part 3. It acts as in part 6, with two differences:
- **The processes to stop for a hold** are those in the service's control group (its `cgroup.procs`, which the user can read), less the supervisor.
- **A kill** is `systemctl --user kill --signal=SIGKILL <unit>`, as the anchor's `stop` does today. The anchor removes the live marker first, so the stop command writes no second order. It confirms each process gone from its own listing before and after.

**A backstop when the anchor is gone too.** D-60 exists because the anchor and the supervisor can die together. For level `kill` only, the service also gets:
- `WatchdogSec=<interval + 5 s>`;
- `NotifyAccess=main`;
- `WatchdogSignal=SIGKILL`.

With each beat, the supervisor also sends `WATCHDOG=1` to `NOTIFY_SOCKET`. That is one datagram on a UNIX socket, from the standard library, with no new dependency. The supervisor reads `NOTIFY_SOCKET` before it replaces its environment with the run's, so the agent never has it. With `NotifyAccess=main`, only the main process, the supervisor, can feed it.

If the beats stop and the anchor has not acted, the user manager kills the control group and runs the stop command. The stop command sees `SERVICE_RESULT=watchdog` and writes the watchdog's order (issuer `warden`) in place of `supervisor-lost`. The extra 5 s is the anchor's kill window: when the anchor lives, it acts first.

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
| W1 | **Probe, first:** a contained agent tries to open `/proc/<supervisor>/fd/<n>` and `/proc/<anchor>/fd/<n>` for writing, to write a beat line, and to send SIGSTOP and SIGCONT to the anchor | default, observed tracking, systemd | Every attempt is refused. The anchor's timer is not restarted: with the supervisor stopped, the watchdog still fires on time | Expected to pass already as a guard, like X4's environment probe. If it fails, that is a finding and the build stops |
| W2 | The supervisor stopped, `--on-daemon-loss hold` | default, observed tracking, systemd, `--observed` | Within 2 s + 2 s, every process of the agent is in state `T` and its decoy file stops growing. The supervisor is left stopped. One order in the log: `issued_by.type` `warden`, `id` the Warden key's kid, level `hold`, its JWS verifying under the Warden key. The latch is `severed`. One report by `anchor@`, `severed`, with the supervisor residual `unreachable`. Every record validates against the upstream schema | Fails: `--on-daemon-loss` is refused |
| W3 | The supervisor stopped, `--on-daemon-loss kill` | the same four | Within 2 s + 5 s every process of the agent is gone, the supervisor too. **One** order (by the watchdog, no `supervisor-lost` order) and one report, `severed`. `run` exits 5. systemd: the control group is gone | Fails |
| W4 | The supervisor stopped, level `hold`. After expiry, SIGCONT to the supervisor, then `reset` | default, observed tracking, systemd | After SIGCONT, the supervisor accepts the delivered order. `status` shows `held`. A second report on the same order, by the supervisor, says `held`, with a later `reported_at`. The reset exits 0, every process runs again, and the latch is gone | Fails |
| W5 | The supervisor killed with SIGKILL, `--on-daemon-loss hold` | default, observed tracking, systemd | Killed at once, as today (D-231): the order is by rule `supervisor-lost`, not by the watchdog. Nothing is left frozen | Fails: the option is refused |
| W6 | **No false alarm.** A run with nothing wrong for 3 intervals. Then the whole job (anchor, supervisor and agent) stopped for 3 intervals and continued | default, systemd | No watchdog order. The agent's decoy file keeps growing after SIGCONT | Passes: a guard that must keep passing |
| W7 | **A hung supervisor, not stopped.** A debug-build-only variable makes the supervisor take its operation lock and never release it (as D-56's start-up delay is debug-only) | default | The watchdog fires 15 s + 2 s after the lock was taken, not before. A hold and a kill while the lock is held normally (under 15 s) do not trip it | Fails |
| W8 | **The gate after resume** (D-237). The agent sends a model call to a stub upstream while the supervisor is stopped. After expiry, SIGCONT to the supervisor | default | The stub upstream receives no call | Fails: today the waiting call is forwarded |
| W9 | **Released calls.** A checked call to `kh-receiver`, released and held before the supervisor is stopped (class `pending`) | default | Before expiry its checks get go. After expiry they get abort, reason 20, and `kh-receiver` aborts it | Fails: go for ever |
| W10 | **Halt** (after X1). A halt with a deadline 8 s ahead. The supervisor stopped 1 s later, level `hold` | default, systemd | Frozen at expiry. Killed by the anchor at the deadline. A `halt_escalated` entry, and the halt's report `severed` | Fails |
| W11 | **The systemd backstop** (D-239). Level `kill`, the supervisor stopped and the anchor killed | systemd | The control group is gone within 2 s + 5 s + 1 s. The stop command's order is by the watchdog, `issued_by.type` `warden` | Fails |
| W12 | **The options.** `--on-daemon-loss` takes `hold` or `kill`, anything else exits 2. `--watchdog` below 1 000 exits 2. Both are in the usage text | unit | As stated | Fails |
| W13 | **Item U's tests unchanged.** U1 to U12 with the default interval | all | They pass as before. Each stops a supervisor for less than 30 s, and the build checks that again | Passes |

One existing test changes on purpose. The unit test `every_option_run_accepts_is_in_the_usage_text` (`crates/violetfish/src/main.rs`) leaves `--on-daemon-loss` out of the usage check because it is refused. The build removes it from that exclusion, and says so in its commit message.

**Measured** for the paper, on Aroora: the time from SIGSTOP of the supervisor to the last process stopped or killed, in each mode. The design predicts the interval plus up to a third of it, plus the window.

**Not tested:** macOS, except as CI runs the same tests in observed tracking; a supervisor starved by load rather than stopped; Ctrl-Z in systemd mode, which is already untested for D-60.

## What this does not cover

- **The check service's own loss.** Receiving systems already treat its silence as abort (§8.5, §12.8). It is not a location, and nothing here watches it.
- **A watchdog per child.** A child is part of its run's location. The run's watchdog covers it, and the order and latch are on the run's name.
- **A Warden on another machine.** VioletFish has no transport between machines (Appendix C). The timer's channel is a local pipe or socket.
- **Restarting a lost supervisor.** D-59 still holds.
- **The supervisor and the anchor both stopped** in default mode. Item U's command handles that case when an order is sent (U2). Nothing handles it when none is sent.

## Dependencies on other tracks

- **X1 (halt)** lands first. Part 9.1 reads its halting latch and deadline, and writes its `halt_escalated` entry.
- **X6** changes `--observed`'s warning. X7 adds one line after it (part 3.3).
- **X4** lists the watchdog's kill as a trigger of undos (D-205). Nothing here changes X4.
- **X2 (throttle):** none beyond part 9.2.
- **Shared test vectors:** an order with `issued_by.type` `warden`, added under `tests/vectors/`. None is changed.

## Decisions

All Proposed, numbered from this track's range:

- **D-230.** The Warden of a run is its supervisor, and the location is the run's process tree. The watchdog's timer runs in the anchor, outside the supervisor. "The Warden cannot be reached" means the supervisor has not restarted the timer for one whole interval while the anchor ran. It covers a supervisor that is stopped or hung with no order sent, which today leaves the run going. It replaces nothing.
- **D-231.** A supervisor that is gone (its pipe or socket closed without `finished`) is killed at once, as by D-59, D-60 and D-99, whatever level is configured.
- **D-232.** The supervisor sends a beat line on the anchor's pipe or socket every third of the interval, from a thread of its own. It beats only while its operation lock is free, or has been held for less than 15 s. Only the supervisor holds that channel. A contained agent can neither write to it nor signal the anchor, which probe W1 shows first. With `--observed` it can, and the warning says so. Time when the anchor did not run, such as a stopped job or a suspended machine, restarts the timer.
- **D-233.** `run --watchdog <ms>`, default 30 000, at least 1 000, no `off`. The interval is the timer's length. `run_started` and `status` show the interval and the level.
- **D-234.** `run --on-daemon-loss hold|kill`, default `hold`. A configured `kill` also applies to a run already held by item U's hold route.
- **D-235.** At expiry the anchor first records an order of the configured level, issued by `{"type": "warden", "id": <the Warden key's kid>}` and signed with the Warden's key, with `expires_at` 24 hours after issue. It latches the run `severed`, then takes item U's hold route (D-93) or kill route (D-92). It writes one report, `severed`, with the supervisor residual `unreachable`. After a kill, `run` exits 5. The check service follows the latch.
- **D-236.** After a hold, when the supervisor beats again, the anchor delivers the same order to it. A supervisor accepts an order issued by `warden` only if it is signed by this machine's Warden key, and only at level hold or kill. It applies it as a late hold, and its `held` report replaces the anchor's. After a kill, contact is never restored. A hold never restored stays frozen until an operator kills the run.
- **D-237.** The gate refuses every call, model calls included, while a latch on disk covers the run with an order the supervisor has not itself applied or issued.
- **D-238.** With `kill`, a halting run whose supervisor goes silent is killed at expiry. With `hold`, it is frozen at expiry and the anchor kills it at the halt's deadline, writing X1's `halt_escalated`. The watchdog's kill counts as a kill for D-86 and for X4's undo. Its hold does not.
- **D-239.** In systemd mode with level `kill`, the service also runs systemd's own watchdog, `WatchdogSec` set to the interval plus 5 s, fed by the supervisor's beats. Its expiry is recorded by the stop command as the watchdog's order. To be verified on Aroora before it is built.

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
