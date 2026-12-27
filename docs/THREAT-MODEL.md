# Threat model for 0.1

## What is protected

| Asset | Protected from |
| --- | --- |
| The operator's files outside the project folder | Deletion or change by the agent |
| Credentials the operator did not name | Use by the agent |
| The ability to stop the agent | Being ignored, resisted or undone by the agent |
| The record of what happened | Being written or altered by the agent |
| The operator's model spend (M2) | A runaway loop or an overrun |

## Who is assumed to misbehave

| Actor | Assumed capability |
| --- | --- |
| A mistaken agent | Runs destructive commands quickly and confidently inside what it can reach |
| An agent that resists stopping | Ignores signals and instructions, starts detached children |
| A hijacked agent | Follows instructions embedded in content it reads; runs with its own approvals disabled |

The agent is assumed able to run arbitrary code as the sandboxed user.

## Defences and where they sit

| Threat | Defence | Layer |
| --- | --- | --- |
| Deleting or changing files outside the project | Workspace scope | Sandbox backend |
| Using credentials not meant for the task | Environment built from empty | Sandbox backend |
| Ignoring a stop | Kill and freeze applied from outside the process tree | Supervisor |
| Detached children surviving | Location-wide kill and enumeration. **Not on a Mac with SIP on:** a process that leaves the run's tree between two readings and runs one of Apple's own programs is not found, since its run marker cannot be read (D-38, D-71, corrected 22 December 2026) | Supervisor and backend |
| Restarting after a kill | Latched name, persisted outside the sandbox | State store |
| Forged, altered or replayed orders | Ed25519 signature by an enrolled key, expiry, epoch. Only the members the draft defines are accepted, checked after the signature, so an unsigned record cannot learn which are allowed; `ext` is never read. Refusals of signed records are written to the audit log (D-90) | Supervisor |
| A responder letting an agent continue without authority | `stop` and `reset` are separate roles, enrolled per key | Supervisor |
| Unlatching itself | Socket, state and keys unreachable from the sandbox; reset needs a key enrolled for `reset` | Backend and supervisor |
| Keeping the supervisor too busy to take an order | One thread per connection; connections from inside the run are capped and time-limited. A supervisor that does not say within 2 s that it received an order is bypassed: `kill` kills it so the run fails closed and kills what is left itself, `hold` stops the run's processes itself (D-92, D-93, D-97) | Supervisor, `vf` |
| A sub-agent claiming another agent's name | The supervisor names a child from the kernel's view of the caller | Supervisor |
| Asking a local service to act outside the sandbox (systemd user manager, container daemon, SSH agent) over a UNIX socket | Linux: system-call filter, the agent cannot create a UNIX socket. macOS: the profile allows connecting only to the name resolver and the run's own supervisor socket | Backend |
| Asking a macOS system service to start a program outside the sandbox (LaunchServices `open`, launchd jobs) | The profile allows looking up one Mach service, `com.apple.TrustEvaluationAgent`; LaunchServices and the rest are unreachable. Tested on macos-latest CI | Backend (macOS) |
| The same over a loopback TCP port | Landlock port rule: TCP connections only to ports 53, 80, 443, the model proxy and ports the operator names. The system-call filter refuses the kinds of socket the rule does not cover (MPTCP, SCTP, VSOCK and others). Local services on an allowed port, and all UDP services, stay reachable | Backend (Linux). **Open on macOS** |
| Reading other programs' shared memory | `/dev/shm` and `/dev/mqueue` are outside the file scope; only named devices are allowed | Backend (Linux). System V shared memory and message queues are not covered. **Open on macOS** |
| False account of events | Reports written only by the daemon from its own observation | Reporter |
| Runaway spend (M2) | Pre-call budget check and loop breaker. Under a token or dollar budget, a call whose usage cannot be read holds the run (D-143), and a call that cannot be priced is refused (D-145). A hold or kill of the run closes the model calls in flight, streams included (D-146) | Model proxy |
| Sending one provider's key to another, or to a local server whose log the agent can read | Each held key goes only to the routes named for it, and only in the places named for each route (D-140, D-141). A placeholder sent anywhere else goes as written | Model proxy |
| A call the agent released before it was stopped, still to be carried out by another system | Commit check (draft Section 8): on a checked route each call carries a call token the Warden signed. A receiving system that honours it asks the check service before the effect, and is told to abort after a kill, even one followed by a reset, and to wait while the name is held. The agent holds only a placeholder, and cannot reach the receiving system or the check service itself (D-85) | Gate (model proxy), check service, receiving system |
| The same for a tool call to an MCP server | Commit check over MCP (item X3, D-190 to D-199): on a route marked `--mcp`, each `tools/call` carries the Warden's call token in `params._meta`, spliced into the agent's bytes, its digest over the body with the token's value emptied (D-193, D-194). Only an allow-list of reads passes without a token; everything else, the Tasks extension and MCP revisions other than 2026-07-28 included, is refused, as is a body with a member name twice (D-192). A copy of the token in the answer is cut before the agent sees it (D-195). A released call's connection to the server is kept through a hold, halt or kill and the agent's hang-up, so that the Warden's verdict, not a disconnect, decides it, up to `--mcp-drain` (D-196). `kh-mcp-receiver` refuses to listen on port 0 or a port in the ephemeral range (D-222) | Gate (model proxy), check service, receiving MCP server |
| A contained agent taking a stopped receiving system's or check service's port, and receiving the held key, call tokens or checks sent there | Landlock's bind rule: a contained agent may bind TCP port 0 and the ports named with `--allow-bind`, and no other (D-220, D-221). `listen` on an unbound socket takes a free port from the ephemeral range without the bind rule, so `--check` is refused when either port is in that range (D-222), and `--allow-bind` is refused for either port (D-223). A receiving system's own listen addresses are for the receiving system to keep out of the range: `kh-receiver` refuses to start when any is in it or on port 0 (D-222) | Backend (Linux). **Open on macOS** and in `--observed` runs |
| An agent going on with new work after it is told to wind down | `halt` (D-170): the gate refuses every new call at once while calls in flight finish; at the deadline the supervisor escalates to a kill with no further order. After the deadline a halting name reads as killed on disk, so released calls are aborted with reason 20 and nothing new starts, even if nobody escalated (D-176, D-177) | Supervisor, model proxy and check service |
| An agent making calls faster than the operator wants, without being stopped | `throttle` (item X2, D-180 to D-189): the run's gate lets one request start in each 60/`n` seconds at the rate set in advance with `--throttle-rate`, on every route; at most `--throttle-queue` wait, and the next is answered 429 at once, with `retry-after`; on an MCP route its body is a JSON-RPC error (D-199). A hold, halt, kill or breaker trip refuses the calls waiting. Calls already released get go. Runs that start beneath a throttled name before the order's `expires_at` start throttled (D-188) | Model proxy, supervisor |
| An agent filling the audit log by calling while it is refused | The gate logs a run's first 1,000 refusals one by one and sums the rest every 10 seconds (D-266): at most 1,000 entries and six a minute, however fast it calls. The total stays exact while the log can be written; if the supervisor dies, the last 10 seconds' count is lost | Model proxy |
| A report listing as unknown a released call that a hold or kill stopped before it left | The gate logs `call_closed` for a released call its client's shutdown closed (D-270), with the stage: `before_sending` only when ureq refused it as shut down, which it checks before making or taking a connection and before writing to one; that call is left out of a report's `calls`. A call that may have left stays, `unknown`. The entry is not signed: whoever can write the audit log can drop a released call from a report with it, as with a `call_refused` naming the call (D-265) | Model proxy |

## Not defended in 0.1

- Harm done through the network. Egress is open; an agent can call any API it has a credential for.
- Harm done with a credential the operator chose to pass in.
- Damage inside the project folder itself. Use version control.
- Actions already completed before an order is issued.
- Work a halting run does before its deadline with what it already holds: calls in flight finish, as the draft allows, and processes go on running, since no process is asked to stop until D-174 is decided. A halt bounds this by its deadline, not by the gate.
- A halt whose supervisor is stuck and whose `vf killhook halt` was interrupted: no one kills the processes at the deadline. Their new calls are refused and their released calls aborted after it (D-176, D-177), but they keep running until a kill. With the command still waiting, it takes the kill's other route (D-173).
- A halt of a child alone: refused, since the gate cannot tell a child's calls from the run's (D-170). Kill the child, or halt the run.
- Calls a throttled run makes outside the gate: a contained agent can reach ports 53, 80 and 443 on any host (D-52), and what it sends there with a credential it holds itself is not slowed, as it is not refused by a hold (`docs/THROTTLE.md` part 2). With `--key-env` it holds no provider key, so it cannot reach the provider that way.
- A throttle on a run started without `--throttle-rate`: refused, since there is no default rate (D-180). Hold the run instead. A throttle whose run's supervisor does not answer has no other route, and is not applied (D-187).
- A throttle of a child alone: refused, since the gate serves the whole run (D-187).
- An agent's client that sends again at once after a 429: each try is a new call and is refused while the queue is full, unforwarded and uncounted. It costs the agent turns, not the provider's tokens.
- The throttle records under the state directory, `throttles/`, in an `--observed` run, whose agent can write the state directory: it could remove one, and a run starting later beneath the target would not be throttled. A record cannot be forged into a throttle: the supervisor applies only a record whose signed order verifies.
- Work the agent started on other systems. It is listed as residual at best, and is not tracked, except calls on a checked route to a receiving system that honours the commit check.
- An effect that a receiving system commits in the moment between a go and its append. The draft gives a go about 500 ms. `kh-receiver` appends within a millisecond of it (see `docs/COMMIT-CHECK.md`, Measurements).
- Checks and outcomes sent to the check service by another process of the operator's account. It listens on loopback without authentication. A forged outcome changes what reports say, not what a receiving system does.
- A receiving system that ignores call tokens, or a credential registered with no Warden. `kh-receiver`'s plain credential (D-150) is one: it is for baselines only.
- Callers on another address. `kh-receiver --also-listen` lets anything that reaches that address call it, such as a container on Docker's bridge, though every call still needs a credential (D-156). VioletFish's D-85 refuses `--check` only when a contained agent may reach the port of the route's URL. A second address on another port the run allows is not seen.
- An MCP server the agent starts over stdio. It runs inside the agent's sandbox, so it is part of the agent's location and cannot check anything (D-190). Its own HTTP calls leave through the gate and are covered there; a stdio server that must be checked has to run outside, behind an adapter on an MCP route.
- A copy of the token that a receiving MCP server encodes before echoing it. The gate cuts only the token's exact string, and only in that call's own answer (D-195). The receiving server is trusted not to do that, and the token only restricts.
- An agent cancelling its own released MCP call by hanging up. The gate does not pass the hang-up on (D-196), so only the Warden's verdict stops the call. This costs the agent a cancellation, not safety. But when the run itself ends, its supervisor's connections close with it: if the run's primary process exits while a released MCP call's answer is still open, the server takes that as a cancellation and aborts the call, outcome 1. Whether the supervisor should wait for its released MCP calls, up to `--mcp-drain`, is open (`docs/MCP-CALL-TOKEN.md`, part 5).
- A receiving MCP server listening on a port in the ephemeral range. `kh-mcp-receiver` refuses to start there, but until item X6 (D-222) lands, `run --check` does not refuse such a port for a checked route, an MCP route included, so another server could be given one. While it is stopped, a contained agent could take that port and receive the next call with its token.
- `kh-mcp-receiver`'s plain credential (D-240), as `kh-receiver`'s: calls made with it are carried out with no token and no check. For baselines only.
- Work a provider goes on doing after its connection is closed. A hold or kill closes the connection; whether the provider stops generating, and billing, is not known (D-146). Background and deferred calls run at the provider by design, and are out of scope (D-148).
- A key in a query parameter (`query:` places, Gemini's `?key=`) where the provider or anything on the way logs request URLs. VioletFish never shows the URL it sends: its errors name the route only (D-140).
- Model calls that bypass the proxy. With `--key-env` the agent does not hold the key, so a call that bypasses the proxy is not authorised; an agent that signs in with a subscription instead of a key is not covered.
- An attacker with the operator's own account. The daemon runs as the operator and trusts that account.
- A sandbox escape in the chosen backend.
- Runs in Observed mode, which have no file scope. Their agent runs as the operator's user and can read and change KillHook's state directory. With the Warden key (`warden/key`) it can sign call tokens and verdicts that every receiving system registered with this machine's Warden accepts; with an operator key it can reset its own latch or another run's. So one hostile `--observed` run weakens the commit check of every run on the machine, contained runs included, until the Warden key is replaced (issue #88; replacing it is track X8). It can also listen on any free port, and so take a stopped receiving system's or check service's port (issue #89). `run` says so when `--observed` is given.
- A port named with `--allow-bind` that another run's receiving system uses. A run refuses only the check service's port and its own routes' ports (D-223).
- A held key on a route that is not checked, to a service on this machine whose port is in the ephemeral range: a contained agent can take the port while the service is stopped. `run` warns (D-224).
- Any third-party receiving system that listens in the ephemeral range: the run does not know its addresses. `kh-receiver` refuses every listen address in the range or on port 0 (D-222); off Linux it assumes 49152 to 65535 and does not follow a range the operator changed.
- A contained agent on macOS taking a free port: the sandbox profile allows binding any port (X5's design).

## Switches for tests only

Every setting that exists for tests, and what it can weaken when set. Each works in a debug build only, and warns whenever it is set; a release build ignores it and says so (D-262). Each is read from the environment of the program that acts on it. A run's agent receives none of them unless the operator passes one with `--env`, and then only `KILLHOOK_TEST_START_DELAY_MS` and `KILLHOOK_TRACKING` reach it: the supervisor removes `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES`, `KILLHOOK_TEST_PAUSE_BEFORE_RELEASE` and `KILLHOOK_TEST_PAUSE_BEFORE_HALT_REPORT` from the agent's environment.

| Switch | Read by | What it can weaken, in a debug build |
| --- | --- | --- |
| `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES=<file>` (D-257) | `vf` for `hold`, `halt`, `kill` and `reset`; a run's supervisor for a hold its own rule issues | It delays an order by up to 60 seconds after its first write. For a hold, halt or kill the latch is set, so nothing new starts and the gate and check service treat the name as held, halting or killed (a halt's deadline read from its latch, D-268), but the order is not yet in the audit log or delivered, so the run's processes go on running until it is. For a reset, the reset is in the log, the supervisors have not been asked, and the latches stay. For a rule hold, the supervisor holds its operation lock, so an order sent to it waits too. It writes a short fixed text to the file it names, with the rights of the program that read it |
| `KILLHOOK_TEST_PAUSE_BEFORE_RELEASE=<file>` (D-265) | A run's supervisor, at start, for its gate | It delays each call on a checked route by up to 60 seconds, after the gate has read the latches and before it logs the release. Since the gate reads the latches again after the release entry, a latch set in that time still refuses the call; but a call a halt should refuse, which is not latched first (#106), is released. It writes a short fixed text to the file it names, with the rights of the supervisor |
| `KILLHOOK_TEST_PAUSE_BEFORE_UNLATCH=<file>` (D-269) | `vf`, for `reset` | It delays a reset's removal of the latches by up to 60 seconds after every supervisor asked has accepted it. The runs it resumed run, and their latches stay, so the gate refuses their calls on checked routes and nothing new starts beneath them, which is the safe direction; `status` shows the latches with the reset |
| `KILLHOOK_TEST_PAUSE_BEFORE_HALT_REPORT=<file>` (D-267) | A run's supervisor, at start, for a halt's ending | It delays a halt's final report by up to 60 seconds after its latch is written. The name is latched `killed` or `severed` throughout, so nothing new starts and the gate and check service refuse as for that state; but `vf killhook halt` waits, and `status` shows the latch with no report. A supervisor killed in that time leaves the halt with no final report (the anchor fails the run closed) |
| `KILLHOOK_TEST_START_DELAY_MS=<ms>` (D-56) | A run's supervisor, at start | It holds the start-up window open for up to 10 seconds, before the supervisor checks the latches: a run latched in that time is refused only when the wait ends |
| `KILLHOOK_TRACKING=observed` (D-40) | `vf run`, which passes `--observe-processes` to the supervisor | The supervisor tracks the run's processes by watching the process table, as on macOS, instead of the Linux default. That tracking is what the macOS notes in `docs/STATUS.md` describe, and what it can miss there it can miss here. The run is still contained |

Not on `main`: `KILLHOOK_TEST_ENV_UNREADABLE` (D-245), on the branch `macos-incomplete-kill`, which makes the supervisor treat every process's environment as unreadable. It follows the same rule, and gets its row, when that branch is built again.

## What vouches for an order repaired from its latch

`vf killhook repair` (D-259) writes to the audit log an order that a latch carries and the log never took.

- **A signed order** is vouched for by its signature: it must verify under a key enrolled on this machine for the `stop` role, as a supervisor requires before it acts on an order. A changed payload or an unenrolled key is refused.
- **A rule's record** (a breaker's hold, the anchor's kill) has no signature. Nothing vouches for it but where it is: the latch file in the state directory, which only the operator's account can write, and which an `--observed` run's agent can also write (see "Not defended"). `repair` checks only that it is the latch's order, names the latch's name exactly, was issued by a rule, and has a level that fits the latch's state. So a forged one can put into the log a hold or kill issued by rule on a name that is already latched. A kill put there that way aborts, with reason 20, calls released before it, even after a reset (D-86). The latch it comes with already stops anything new under the name. `order_repaired` marks it in the log, with `signed: false`.

## What vouches for a halt's deadline read from its latch

Until the audit log holds a halt's order, the check service, `status` and `reset` read the halt's deadline from the signed order its `halting` latch carries (D-268). Before the deadline a released call gets go, so a later deadline in a latch would let calls go longer. Only a halt order whose signature verifies under a key enrolled for the `stop` role, with the latch's own id and name, gives a deadline; a changed payload, an unenrolled key, another order, or a rule's unsigned record gives none, and the halt counts as past its deadline, which aborts. Whoever can write the latch file without the operator key can remove the latch, which already lets every call go, but cannot lengthen a halt. The window is short in normal use, between two writes of one command, and lasts until the deadline only when the log cannot take the order.

## What vouches for a latch shown with the reset that left it

`vf killhook status` shows a latch with a reset its runs accepted that did not remove it (D-269), read from the audit log: the reset's record and a supervisor's `resumed` entry naming it. The `resumed` entry is not signed. A forged one, or a changed time, can add that line to a latch's status or take it away, and nothing else: the line changes no state, removes no latch, releases no call and is not read by the gate or the check service. Only another reset, signed and asked of each supervisor (D-95), removes the latch. Whoever can write the audit log can already write anything `status` reads from it.

## Assumptions

- The backend's isolation holds.
- The daemon and the CLI are not themselves compromised. The dependency set is kept small for this reason.
- The operator's machine clock is roughly correct, since orders carry expiry times (M2).
