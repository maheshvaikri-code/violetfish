# Decision log

Newest entries go at the end. "Proposed" entries need the maintainer's confirmation.

| # | Date | Decision | Status |
| --- | --- | --- | --- |
| D-01 | 2026-11-26 | Wire encoding is JSON with published JSON Schemas | Decided |
| D-02 | 2026-11-26 | Signatures use Ed25519 in a JWS envelope; operator keys are pinned when a daemon enrols | Decided |
| D-03 | 2026-11-26 | Starting lease values: 60 seconds for grants the daemon enforces, 5 minutes for credentials, 10-second heartbeat. To be replaced by measured values | Decided |
| D-04 | 2026-11-26 | Starting verify windows: 5 seconds local; 10 seconds for model, tool, egress and intake; 60 seconds for remote; token lifetime for credentials. To be replaced by measured values | Decided |
| D-05 | 2026-11-26 | Destructive actions are defined by property: irreversible, or leaving the owner's boundary | Decided |
| D-06 | 2026-11-26 | Single-use grants need human approval unless the operator wrote a rule for that action class | Decided |
| D-07 | 2026-11-26 | "Starts with nothing" has two tiers: Contained and Observed | Decided |
| D-08 | 2026-11-26 | A parent registers its child with a delegation token | Decided |
| D-09 | 2026-11-26 | Any operator may stop; only an admin for the prefix may reset | Decided |
| D-10 | 2026-11-26 | Conformance levels: Hookable, Granted, Contained | Decided |
| D-11 | 2026-11-26 | Apache-2.0 for code; openly licensed spec; public conformance suite | Decided |
| D-12 | 2026-11-26 | Product is VioletFish, protocol is KillHook, daemon is `killhookd` | Decided |
| D-13 | 2026-11-26 | Command is `violetfish killhook ...` with `vf` as the short form | Decided |
| D-14 | 2026-11-26 | First build is scope and stop, tested by replaying documented incidents; the wider spec is parked until after release 0.1 | Decided |
| D-15 | 2026-11-30 | The protocol is submitted to the IETF as an individual draft, separate from any working group | Decided |
| D-16 | 2026-11-30 | In the draft, a result is "killed" when nothing is residual and "severed" otherwise. The spec document still uses the older definition | Proposed |
| D-17 | 2026-12-01 | M1 orders are unsigned and trusted by local socket ownership; signing arrives with IN-34 in M2. Superseded on 1 December by IN-34: unsigned orders are now refused | Superseded |
| D-18 | 2026-12-01 | IN-34 (signed orders) is added to M2 so the reference implementation matches the draft before release | Proposed |
| D-19 | 2026-12-01 | Release 0.1 implements hold and kill only. Throttle and halt, which the draft lists under Hookable, are deferred | Proposed |
| D-20 | 2026-12-01 | `vf` is an optional alias; `violetfish` is the installed binary, because the short name may clash with other tools; to be checked | Proposed |
| D-21 | 2026-12-01 | One supervisor process per run, in place of one daemon per user. It keeps the terminal with the agent and needs no file-descriptor passing | Proposed |
| D-22 | 2026-12-01 | In M1 the CLI writes latches and coordinates an order across runs; each supervisor applies it to its own run and writes the report | Proposed |
| D-23 | 2026-12-01 | A latch applies to the order's target as given. Killing one run does not block later runs of the same agent; killing the agent name does | Proposed |
| D-24 | 2026-12-01 | On Linux, descendants are kept beneath the supervisor by making it the adopter of orphaned processes; kill and hold work by enumeration and signals, with no control groups | Proposed |
| D-25 | 2026-12-01 | On Linux the default sandbox is Landlock, applied in-process: file scope, signal scope and abstract-socket scope together. Requires Landlock version 6; older kernels are refused, never partially enforced | Proposed |
| D-26 | 2026-12-01 | Runs are contained by default. `--observed` must be asked for and prints a warning | Proposed |
| D-27 | 2026-12-01 | A contained agent gets a private home per agent label, with its own temporary directory. The caller's home is out of scope unless paths are allowed explicitly | Proposed |
| D-28 | 2026-12-01 | A supervisor refuses control requests from processes inside its own run, and `run` refuses any scope that would expose KillHook's state | Proposed |
| D-29 | 2026-12-01 | The JWS `alg` is `Ed25519` (RFC 9864). `EdDSA` (RFC 8037, deprecated by RFC 9864) and unsigned tokens are refused. The draft is updated to say so | Proposed |
| D-30 | 2026-12-01 | Keys are enrolled per machine with roles `stop` and `reset`. The first order creates an operator key and enrols it for both. The epoch is the issue time in milliseconds, raised above the last accepted epoch if the clock has not passed it; one counter per key covers orders and resets | Proposed |
| D-31 | 2026-12-01 | A child agent registers itself over the run's socket. The supervisor names it from the kernel's view of the caller: `<name of the deepest child the caller is in, else the run>/<label>`. A child's processes are the registering process and its descendants | Proposed |
| D-32 | 2026-12-01 | An order on a child name is applied to that child's processes and reported under the child's name. An order on a run name is reported once, under the run. A reset beneath a held run resumes nothing | Proposed |
| D-33 | 2026-12-01 | The model proxy is opt-in per run until it has been run with real agents. When it is on, the loop breaker is on with N = 3 unless turned off | Proposed |
| D-34 | 2026-12-01 | Budgets are per run, in calls, tokens or dollars. The check is "spend so far has reached the cap", made before each call. Dollars use a price table the operator supplies; none is built in; an unpriced model is refused | Proposed |
| D-35 | 2026-12-01 | The loop breaker counts consecutive requests with an identical method, URL and body, and only when the previous identical one succeeded | Proposed |
| D-36 | 2026-12-01 | A breaker trip is an order issued by a rule (`budget` or `loop`), written by the supervisor with its report and latch. It is logged unsigned, since it is never sent to anything | Proposed |
| D-37 | 2026-12-01 | The proxy runs inside the per-run supervisor and stores no keys | Proposed |
| D-38 | 2026-12-01 | Where orphans cannot be kept beneath the supervisor (macOS), the run is the set of processes the supervisor has observed, by id and start time, plus any process carrying the run's marker variable. The supervisor's own helper processes are excluded | Proposed, unverified on macOS |
| D-39 | 2026-12-01 | macOS containment is `sandbox-exec` with a generated allow-by-default profile whose file rules each name their own exceptions. Reading is denied by location rather than allowed by list, unlike Linux | Proposed, unverified on macOS |
| D-40 | 2026-12-01 | `landlock` is a Linux-only dependency. `KILLHOOK_TRACKING=observed` selects the macOS-style tracking on any system, for testing | Proposed |
| D-41 | 2026-12-02 | Replay rule replaced. Epochs order records in time and need not increase or be unique. A Warden refuses a record it has already acted on, an order older than an accepted later reset with an overlapping target from the same issuer, and a reset older than such an order or than any hold or kill it has applied since. Resets carry `expires_at`. Supersedes the epoch part of D-30. Changes the draft and the schema | Proposed |
| D-42 | 2026-12-02 | A supervisor refuses, unread, any caller that belongs to a run: its own (except to register a child) or another's, recognised by the run marker or by a registered supervisor among its ancestors | Proposed |
| D-43 | 2026-12-02 | The operator key file is created atomically; one first-use command wins and the rest use its key | Proposed |
| D-44 | 2026-12-02 | A supervisor registers its run and then checks the latch before starting the agent, and exits with status 3 if the name is latched | Proposed |
| D-45 | 2026-12-02 | An order that a running agent's supervisor refuses or does not answer is reported as "NOT applied" and the command exits with status 5. The latch stays, so nothing new starts | Proposed |
| D-46 | 2026-12-02 | A design assumption was false: file scope does not stop an agent reaching services on UNIX sockets, and such a service can act outside the sandbox. Contained runs on Linux now also run under a system-call filter: no UNIX socket creation, no datagram UNIX socket pairs, no io_uring, no foreign system-call table. `--allow-unix-sockets` removes it. Containment fails to start on a processor type the filter is not written for | Proposed |
| D-47 | 2026-12-02 | In contained runs on Linux a child agent registers through a named pipe in the agent's private home and is answered by a signal carrying a code. The supervisor accepts a request only from a process of the run that holds the pipe open. Replaces the control socket for this purpose there; D-31 otherwise stands | Proposed |
| D-48 | 2026-12-02 | Loopback TCP, macOS Mach services, shared memory and inherited descriptors are recorded as open routes out of containment. "Contained" must not be described as complete while they are open | Proposed |
| D-49 | 2026-12-02 | A latch file that cannot be read or parsed still latches the name its file name encodes, as killed, until a reset removes it. Before, it counted as no latch | Proposed |
| D-50 | 2026-12-02 | The socket filter allows a UNIX socket pair only of type stream or sequenced-packet, and refuses every other type. Replaces "refuses datagram pairs" in D-46, which a raw pair got around | Proposed |
| D-51 | 2026-12-02 | The target of `/etc/resolv.conf`, when it is outside `/etc`, is readable in a contained run: the whole directory for the known resolver directories, otherwise the one file | Proposed |
| D-52 | 2026-12-03 | A contained agent on Linux may connect over TCP only to the allowed ports, on any address: 53, 80, 443, the model proxy's port when the proxy is on, and ports named with `--allow-port`. `--allow-all-ports` lifts the rule, with a warning. Binding is not restricted. The socket filter becomes an allow-list for `socket`: IPv4 and IPv6 of type stream or datagram with protocol 0, TCP or UDP, netlink, and UNIX only with `--allow-unix-sockets`; and for `socketpair`: UNIX only. The filter now applies with `--allow-unix-sockets` too. Closes the loopback TCP part of D-48 | Proposed |
| D-53 | 2026-12-03 | A contained agent on Linux gets from `/dev` only `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random`, `/dev/urandom`, `/dev/tty`, `/dev/ptmx` and `/dev/pts`, not the whole directory. `/dev/fd`, `/dev/stdin`, `/dev/stdout` and `/dev/stderr` work through `/proc` and are deliberately not listed: a rule follows a link where it is built, in the supervisor. Closes the `/dev/shm` part of D-48 | Proposed |
| D-54 | 2026-12-03 | With `run --key-env NAME` the proxy holds a provider key. The command reads it from the caller and passes it to the supervisor in the supervisor's environment, never on its command line; the agent gets the placeholder `killhook-held` (`killhook-held-NAME` when several keys are held). The proxy puts the key in on the `anthropic` route's `x-api-key` and the `openai` route's `authorization: Bearer` header when the agent sent the placeholder there, and forwards any other value as written. It implies `--proxy`, and is refused with `--observed` and off Linux, where the agent could read its supervisor's environment. Amends D-37 | Proposed |
| D-57 | 2026-12-03 | A supervisor classifies a caller without reading the whole process table. A caller is inside if the tracker already counts it as a member (observed mode) or the supervisor is among its parents (subreaper mode), or, in observed mode only, if it carries this run's marker. It is another run if it carries any other marker, or this run's marker without being beneath the supervisor in subreaper mode, or if a registered supervisor is among its parents. Anything else is the operator. `status` reports `process_table_reads` and `process_table_reads_for_callers`. Numbered after D-56 because D-55 and D-56 were set aside for items E and F | Proposed |
| D-58 | 2026-12-03 | The macOS profile allows a contained agent to connect only to these UNIX sockets: the name resolver (`/private/var/run/mDNSResponder`) and its own run's supervisor socket. It may look up only one Mach service, `com.apple.TrustEvaluationAgent`, which certificate checks need. Each entry is kept because a tool or a test failed without it on the macos-latest CI job. `--allow-unix-sockets` lifts the socket rule only. Amends D-39 | Proposed, tested on macos-latest CI only |
| D-55 | 2026-12-03 | `violetfish` and `killhookd` carry a build identifier: the git commit, with `-dirty-` and a hash of the uncommitted changes (tracked diff and untracked files) when there are any; `v` and the version outside a git checkout; `KILLHOOK_BUILD_ID` at build time overrides it. Both print it in `--version`. Before `violetfish` starts a separate `killhookd` (beside it, or named by `KILLHOOKD_BIN`) it compares the identifiers and refuses to run on a mismatch, naming both. `KILLHOOKD_BIN=self` uses the built-in supervisor without a check. Recorded after D-58 because the work order set this number aside earlier | Proposed |
| D-59 | 2026-12-03 | A run does not outlive its supervisor; it fails closed and is not restarted. `vf killhook run` no longer replaces itself with the supervisor: it starts the supervisor beneath it and stays above it as an anchor. On Linux both hold the subreaper role; the supervisor is nearer the agent, so orphans go to it while it lives and to the anchor only once it is gone. The supervisor holds one end of a pipe from the anchor and, however the run ends, writes an explicit `finished` marker before it exits; in observed tracking (macOS) it also writes the run's processes, each with its start time, whenever the list changes. A pipe that closes without `finished` means the supervisor died: the anchor latches the name as killed, writes an order and a report that are both issued by rule `supervisor-lost`, kills everything beneath it and every reported process whose start time still matches (so a reused process id is never killed), reports result `severed`, because it cannot confirm a stop as a supervisor can, and exits with 5. The anchor ignores SIGINT, SIGQUIT, SIGHUP and SIGTERM as the supervisor does, so Ctrl-C, a SIGTERM to `vf`, the exit status and an interactive agent's terminal are as before. Running the supervisor as a systemd user service of its own (`KillMode=control-group`, `Restart=no`), which would also cover the anchor and the supervisor being killed together, is deferred to H2, after a spike on whether a service can carry the terminal, environment and working directory. Why: a restarted supervisor cannot recover the agent, whose processes it lost when it died (spike H on Ubuntu 26.04: four agent processes survived a SIGKILL of the supervisor and nothing could stop them by name). If KillHook later relies on systemd for this, any comparison with a systemd scope as a baseline must say so | Proposed |

## Open, awaiting a spike or a check

| # | Question | Decided by |
| --- | --- | --- |
| O-01 | Linux is settled by D-25. macOS has a proposal (D-39) that no Mac has run | Owner runs it |
| O-02 | Kill and freeze are settled for Linux without a sandbox (D-24). Still open: the lease when the supervisor dies. macOS has a proposal (D-38) that no Mac has run | Spike S2 |
| O-03 | Trademark and domain for VioletFish and KillHook | IN-03 |
| O-04 | Settled by D-29: `Ed25519` | Done |
| O-05 | Settled by D-21: one supervisor per run | Done |

## Template for a new entry

```
D-nn | date | what was decided, in one sentence | Decided or Proposed
Why: the reason, and what it replaces or departs from.
```
