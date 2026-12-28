# An unresponsive supervisor: design before building

Written 18 December 2026 for the owner's review (item U), and amended the same day after it. The owner accepted the design with changes: the kill route gets a last step of its own (part a), every exit status has one meaning (part f), an unanswered reset changes nothing (part c), the received line is required (D-97), and a hold is never escalated to a kill (D-93). It answers issue #63.

Built on 19 December 2026 as designed (STATUS, item U). Two details were added while building, both about finding the run's processes:
- In observed tracking, the supervisor's children other than the agent's own process are its `ps` helpers, and are left out. A helper stopped mid-reading would leave the supervisor waiting on it for ever.
- A process found before acting counts as left until it is gone by its pid and start time, not only until it can no longer be found by its marker.

CI on macOS then showed three more things, handled the same day:
- **Late records are lost on macOS.** macOS drops a connection its sender closed before the supervisor accepted it. There, a late record is never read, so it is neither applied nor logged. On Linux it is read, and handled as part b says. A late reset is therefore never applied on either system.
- **A reset continues a run held by the other route.** If the supervisor never read the hold, it still shows the run as running. So a reset that removes a `held` or `severed` latch on the run continues the run's processes even when the supervisor's own state is `running`.
- **A child's name acts on the whole run.** Only the supervisor knows which processes are a child's. So when the target is a child, the other route acts on the whole run and latches the run's name `severed` as well, and only a reset of the run lets it continue.

The second CI run, on Linux, showed one more:
- **Two writers of one latch.** When the kill route ends the supervisor, the anchor fails the run closed and latches its name, while the command latches the same name. Both wrote one temporary file and renamed it, so the second rename found nothing and the command exited 1. Each write now has its own temporary file.
- **A reset removed a latch set while it waited.** A run the reset has resumed can be held again by a rule while the reset waits for another supervisor. The reset now removes only the latches it saw before asking, if they are still set by the same order.

## What happens today

These results come from a check on Aroora on 18 December 2026, at c572857. One contained run's supervisor was stopped with SIGSTOP, and `reset`, `hold` and `kill` were sent to the run one after another.

| Command | Exit status | What it says |
|---|---|---|
| `reset` | 0 | `supervisor did not answer` |
| `hold` | 5 | `order NOT applied`; latch `held` |
| `kill` | 5 | `order NOT applied`; latch `severed` |

Each command gave up after 15 seconds, the CLI's `REPLY_TIMEOUT`. When the supervisor was resumed, it read the three queued requests and acted on them, in a different order from the one they were sent in:
- it applied the kill and reported `killed`;
- it applied the hold to the already-killed run and reported `held`;
- it refused the reset as superseded.

So "NOT applied" was untrue, and a reset sent on its own would have resumed the run after the operator had been told it was not done.

"Does not answer" covers a supervisor that is stopped, hung, or too slow. The command cannot tell these apart, and this design does not try to.

## a. `kill` and `hold` when the supervisor does not answer

The command takes another route to the run's processes. It reports the result as `severed`, because part of the run, its supervisor, did not answer and could not confirm anything.

**`kill`.** The command kills the run's supervisor with SIGKILL. That hands the run to the fail-closed path that already exists and is tested:
- the anchor kills what it finds of the run (D-59), using the run marker as well as the processes below the supervisor (D-71);
- in systemd mode, the user manager kills the service's control group, and the stop command records the loss (D-60).

Before signalling, the command checks the pid against the run record and the process's start time, so that a reused pid is never signalled. It notes the supervisor's parent, the anchor, at the same time.

It then waits up to the kill window (5 s) for the run's processes to end. It searches for them the same way the anchor does:
- the processes below the supervisor, and once the supervisor is gone, below the anchor;
- every process whose environment holds the run's marker (D-71).

**The last step: the command's own.** Some processes may remain at the end of the window: the anchor may be gone or stopped too, or the fail-closed path may be slow. The command then kills them itself, with the supervisor's kill loop, for up to another kill window. It lists them again, and anything still alive is residual with `why` `window-elapsed`.

It writes a report for its own order:
- result `severed`;
- an item at stage `confirmed`, basis `direct`, for each process it killed itself and then no longer found;
- one residual entry for the supervisor: `item` `location`, `ref` `pid:N`, `kind` `process`, `last_state` its state when signalled (for example `T`), `why` `unreachable`;
- a residual entry for each process still alive.

It prints the reason and, if the anchor's report is already on record, its id. It exits with status 6 if nothing of the run is left running, and 5 otherwise (part f). The anchor's own order and `severed` report follow, as for any lost supervisor, unless the anchor is stopped or gone. Its order is issued by rule `supervisor-lost`.

**`hold`.** Killing the supervisor would kill the run, which is more than the operator asked for. So the command freezes the run's processes itself:
- it finds them as the anchor does (below the supervisor, and by the run marker);
- it stops them with SIGSTOP, repeating as the supervisor's own freeze does until every process it finds is stopped, within the hold window (2 s).

It leaves the supervisor alone. It writes a report for its order:
- result `severed`, as asked;
- an item at stage `confirmed`, basis `direct`, for each process it stopped and then listed again as stopped;
- the supervisor as residual, `why` `unreachable`.

Any process it could not stop is residual with `why` `window-elapsed`. It latches the name as `severed`, and exits with status 6 if every process it found is stopped, and 5 otherwise (part f).

A hold is never escalated to a kill (D-93): a hold is for pausing and inspecting, and a kill would destroy what the operator wanted to look at.

**After the hold, the supervisor resumes, then the operator resets.** The hold the command sent is still queued on the supervisor's socket. When the supervisor resumes, it reads it as a late record and applies it (part b). Its processes are already stopped, so it records the run as `held` and writes a report. A `reset` is then answered as usual. The supervisor continues every process of the run, `status` shows it `running`, and the latch is removed. The test in part e asserts this.

**The received line (D-97, required).** A supervisor writes one line, `{"received": true}`, as soon as it has read an order or reset, before it waits for the operation lock. It writes the reply later, as now. A command that gets no received line within 2 s takes the other route then. One that gets the line but no reply within 15 s takes it then. This changes only the private protocol between `vf` and its own supervisor, not the draft's wire format. `client::request`, which tests and `status` use, skips a received line, so they are unchanged.

## b. Records that arrive after the command has given up

Before it acts, and while it holds the operation lock, the supervisor checks whether the connection the record came on is still open. If the sender has closed it, the sender has given up. A command closes its connection when it gives up or ends; a `recv` with `MSG_PEEK` returning 0 shows it.

| Record arriving late | Applied? | Why |
|---|---|---|
| `kill` | Yes | It only stops. The latch the command set already says `severed`. Applying it ends anything the other route missed |
| `hold` | Yes, unless the run is already killed (d) | It only stops |
| `reset` | No: refused, reason `the command that sent it has given up` | The operator was told the reset's outcome is unknown (c). Resuming the run later, unseen, would be a result nobody reported |

The supervisor writes every late result to the audit log as usual: a report for an order applied late, or a `refused` entry for a reset. The operator learns of it from `vf killhook report <order id>`, which shows every report on the order, the command's `severed` one and then the supervisor's late one.

A command never reports a result it does not know. When it gives up waiting, it prints:
- what it did by the other route, and with what result;
- that the supervisor did not answer;
- for an order, that the order may still be applied until its `expires_at`, and the command that will show it.

There is one race left. If the command gives up just after the supervisor checked the connection, the record is applied while the command says its outcome is unknown. That is the true state of what the command knows.

## c. An unanswered `reset` changes nothing

`reset` asks each supervisor first. It removes the latches the target covers only when every supervisor asked has accepted, or when no run exists at or beneath the target. Otherwise it changes nothing:
- **A supervisor did not answer:** exit status 4. It prints `reset of <name>: outcome unknown, its supervisor did not answer; it will not be applied later, and nothing was changed`. The latch stays, so the failure is on the safe side.
- **A supervisor refused:** exit status 7 (part f). The latch stays.

So that a supervisor can accept a reset while the latch is still in place, it no longer waits for that latch to be gone. It continues work unless a latch the reset does **not** cover still covers that work: a latch above the target. Before, `vf` removed the latch first, and a supervisor declined to resume while any latch covered the run.

One thing is kept even when nothing else changes: `vf` still stamps the reset as accepted on this machine before it asks (`sign::accept_record`, as today), so an order issued before it cannot be delivered afterwards. The latch, the runs and the audit log's reports are unchanged.

## d. A hold arriving after a kill

A supervisor refuses an order weaker than the state its run or child is already latched in:
- `hold` on `killed` or `severed`;
- `hold` or `kill` on a run that has ended after a kill.

The refusal's reason is `already killed`, and it is logged. No report says `held`. The command prints the reason and exits with status 3, which already means refused because latched. `vf` makes the same check before it sends anything: a `hold` on a name latched `killed` or `severed` is refused at once with status 3, and the latch is not changed to `held`. A `kill` after a `hold` is applied as today.

## e. Tests

All on Linux in each tracking mode, and in systemd mode where it says so. Supervisors are stopped with SIGSTOP and resumed with SIGCONT, only those of runs the test started.

| Test | Expected |
|---|---|
| Supervisor stopped; `kill` | The other route starts within 2 s of the command sending the order (the received line). The run's processes are gone within the kill window. Exit 6. The command's report is `severed` with the supervisor residual, `why` `unreachable`. The anchor's report follows. In systemd mode, the control group is gone |
| Supervisor and anchor both stopped; `kill` | The command kills the run's processes itself after the kill window: each is an item at stage `confirmed`. Exit 6, nothing of the run left alive |
| Supervisor stopped; `hold` | Every process of the run is stopped (state `T`), and the supervisor is left alone. Exit 6. The report is `severed`, with an item per process and the supervisor residual |
| Supervisor stopped; `hold`; SIGCONT to the supervisor; then `reset` | After SIGCONT, the late hold is applied and `status` shows the run `held`. The reset exits 0, every process of the run runs again (none in state `T`), `status` shows it `running`, and the latch is gone |
| Supervisor stopped; `reset` of a held, latched run | Exit 4, `outcome unknown`. The name is still latched `held`. After SIGCONT the run stays held, and a `refused` entry says the sender gave up |
| Supervisor stopped; `reset`, `hold`, `kill` in turn, then SIGCONT (the sequence from #63) | No report says `held` after one says `killed`. The reset is never applied. The run is killed |
| `kill` then `hold`, both answered | The hold is refused with `already killed` and exit 3, by `vf` before sending; and, sent straight to the socket, by the supervisor. No `held` report; the latch stays `killed` |
| Reset refused by a supervisor | Exit 7; the latch stays |
| Every report `vf` writes itself | Validates against the upstream schema, through the S3 check in every test's cleanup, the residual entry with `why` `unreachable` included |
| A request whose sender closes the connection before the supervisor reads it (sent by the test straight to the socket) | A reset is refused as late; a kill is applied and reported |
| The supervisor's pid replaced by another process before the command acts (start time differs) | That process is not signalled; the command reports `severed` without the other route and says why |

On macOS, in observed tracking, the same tests run in CI. Without a subreaper, the other route finds processes by the run marker alone. On a Mac with SIP on it therefore misses a process that left the tree unseen and runs one of Apple's own programs, whose environment the system hides; GitHub's macOS runners have SIP off (D-71, corrected 22 December 2026).

## f. Exit statuses of `hold`, `kill` and `reset`

Each number has one meaning for these three commands. `run` keeps its own (its 5, a run failed closed, and the agent's own status).

| Status | Meaning |
|---|---|
| 0 | Done and confirmed. `hold` and `kill`: every run addressed confirmed it through its supervisor, or nothing was running at or beneath the target. `reset`: every supervisor asked accepted, or no run exists; the latches the target covers are removed |
| 1 | The command failed before asking any run, for example the state directory or the key could not be used |
| 2 | Usage error |
| 3 | Refused because the name is latched: a `hold` on a name latched `killed` or `severed`, by `vf` or by a supervisor |
| 4 | `reset` only: a supervisor did not answer. The outcome is unknown, and nothing was changed |
| 5 | `hold` and `kill`: applied, by the supervisor or by the other route, but at least one process of the run is still running (`kill`) or not stopped (`hold`). The agent may still be active |
| 6 | `hold` and `kill`: a supervisor did not answer. `vf` took the other route and nothing of that run is left running (`kill`) or unstopped (`hold`). The result is `severed`, because the supervisor could not confirm |
| 7 | A supervisor refused the record. `hold` and `kill`: that run did not take the order and is still running. `reset`: that run is unchanged, and the latch stays |

When several runs are addressed, the status needing most from the operator wins: 7, then 5, then 4, then 6, then 3, then 0. This changes two statuses in use today:
- `hold` or `kill` refused by a supervisor exits 7, not 5;
- `reset` refused exits 7, not 1 (D-90).

## Decisions

All accepted by the owner on 18 December 2026, D-93, D-95 and D-97 with the changes above:

- **D-92:** the other route for `kill` is to kill the supervisor and let the fail-closed path end the run, with the command's own kill as the last step.
- **D-93:** the other route for `hold` is to freeze the run's processes directly, never to escalate to a kill.
- **D-94:** a late `reset` is refused and late orders are applied.
- **D-95:** an unanswered `reset` exits with status 4 and changes nothing.
- **D-96:** an order weaker than the run's latched state is refused.
- **D-97:** the received line, required, with the other route after 2 s.
- **D-98:** the exit statuses in part f.

## Not covered

- A supervisor that answers but lies. Its own report is what the draft trusts; this design does not change that.
- A run whose anchor is gone, not stopped, in subreaper mode without systemd: an orphan that has dropped the run marker is then beneath the init process, and the command cannot find it. It is not listed, so the command cannot report it either. A stopped anchor keeps its orphans, and the test above covers that.
