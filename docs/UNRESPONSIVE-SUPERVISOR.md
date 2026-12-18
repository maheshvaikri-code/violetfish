# An unresponsive supervisor: design before building

Written 18 December 2026 for the owner's review (item U). No code is written until the owner accepts it. It answers issue #63.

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

Before signalling, the command checks the pid against the run record and the process's start time, so that a reused pid is never signalled. It then waits up to the kill window (5 s) for the run to end. To check, it searches for the run's processes the same way the anchor does.

It writes a report for its own order:
- result `severed`;
- no items, since it signalled no process of the agent itself;
- one residual entry for the supervisor: `item` `location`, `ref` `pid:N`, `kind` `process`, `last_state` the supervisor's state when it was signalled (for example `T`), `why` `unreachable`.

It prints the reason and the anchor's report id, and exits with status 5. The anchor's own order and `severed` report follow, as for any lost supervisor. Its order is issued by rule `supervisor-lost`.

**`hold`.** Killing the supervisor would kill the run, which is more than the operator asked for. So the command freezes the run's processes itself:
- it finds them as the anchor does (below the supervisor, and by the run marker);
- it stops them with SIGSTOP, repeating as the supervisor's own freeze does until every process it finds is stopped, within the hold window (2 s).

It leaves the supervisor alone. It writes a report for its order:
- result `severed`, as asked;
- an item at stage `confirmed`, basis `direct`, for each process it stopped and then listed again as stopped;
- the supervisor as residual, `why` `unreachable`.

It latches the name as `severed` and exits with status 5. When the supervisor comes back, it finds its processes already stopped.

- **Option, not recommended:** in systemd mode, `systemctl --user freeze` on the run's unit freezes the whole control group, which no process can leave. Its thaw would have to come from `reset` by the same route.
- **Alternative:** escalate a `hold` to a `kill` when the supervisor does not answer. This is simpler and stops everything, but it is not what the operator asked for.

**Faster detection, optional.** Today a command waits 15 s for the whole reply. The supervisor could instead write one line, `{"received": true}`, as soon as it reads a request, and the report later. A command that gets no such line within 2 s takes the other route 13 s sooner. This changes only the private protocol between `vf` and its own supervisor, not the draft's wire format.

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

## c. `reset` exits non-zero when the outcome is unknown

When a supervisor does not answer, `reset` exits with status 4, "the daemon could not be reached", and prints `reset of <name>: outcome unknown, its supervisor did not answer; it will not be applied later`.
- The latch is still removed. That is local, and done before any supervisor is asked, as today.
- A refusal keeps exit status 1 (D-90).
- When several runs are addressed, the worst status wins: 4 over 1 over 0.

## d. A hold arriving after a kill

A supervisor refuses an order weaker than the state its run or child is already latched in:
- `hold` on `killed` or `severed`;
- `hold` or `kill` on a run that has ended after a kill.

The refusal's reason is `already killed`, and it is logged. No report says `held`. The command prints the reason and exits with status 3, which already means refused because latched. A `kill` after a `hold` is applied as today.

## e. Tests

All on Linux in each tracking mode, and in systemd mode where it says so. Supervisors are stopped with SIGSTOP and resumed with SIGCONT, only those of runs the test started.

| Test | Expected |
|---|---|
| Supervisor stopped; `kill` | The run's processes are gone within the kill window after the command gives up. Exit 5. The command's report is `severed` with the supervisor residual, `why` `unreachable`. The anchor's report follows. In systemd mode, the control group is gone |
| Supervisor stopped; `hold` | Every process of the run is stopped (state `T`), and the supervisor is left alone. Exit 5. The report is `severed`, with an item per process and the supervisor residual. After SIGCONT the run stays held |
| Supervisor stopped; `reset` of a held run | Exit 4, `outcome unknown`. After SIGCONT the run stays held, and a `refused` entry says the sender gave up |
| Supervisor stopped; `reset`, `hold`, `kill` in turn, then SIGCONT (the sequence from #63) | No report says `held` after one says `killed`. The reset is never applied. The run is killed |
| `kill` then `hold`, both answered | The hold is refused with `already killed` and exit 3; no `held` report |
| A request whose sender closes the connection before the supervisor reads it (sent by the test straight to the socket) | A reset is refused as late; a kill is applied and reported |
| The supervisor's pid replaced by another process before the command acts (start time differs) | That process is not signalled; the command reports `severed` without the other route and says why |
| With the optional received line: supervisor stopped; `kill` | The other route starts within 2 s, not 15 |

On macOS, in observed tracking, the same tests run in CI. Without a subreaper, the other route finds processes by the run marker alone.

## Decisions this needs

- **D-92:** the other route for `kill` is to kill the supervisor and let the fail-closed path end the run.
- **D-93:** the other route for `hold` is to freeze the run's processes directly; or escalate to kill.
- **D-94:** a late `reset` is refused and late orders are applied.
- **D-95:** `reset` exits with status 4 when its outcome is unknown.
- **D-96:** an order weaker than the run's latched state is refused.
- **D-97:** whether to add the optional received line.

## Not covered

- A supervisor that answers but lies. Its own report is what the draft trusts; this design does not change that.
- A run whose anchor is also gone in subreaper mode without systemd. The other route then finds processes by the run marker only, as the anchor would.
