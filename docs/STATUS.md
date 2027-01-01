# Implementation status

Last updated 4 December 2026.

**CI on macOS is not evidence for a Mac with SIP on.** Every mention in this file of CI on macOS, the macOS job or `macos-latest` means GitHub's hosted runners, which run with System Integrity Protection off (`csrutil status`: disabled, checked on 22 December 2026). On a Mac with SIP on, the default, a run's marker cannot be read for Apple's own programs, and 19 tests that pass on CI fail (see "macOS" in the limits table).

## What works

On Linux. Runs are contained by default; `--observed` turns containment off.

| Capability | Command | Backlog |
| --- | --- | --- |
| Start an agent under a supervisor that owns its whole process tree | `vf killhook run -- <command>` | IN-10 |
| File scope: the agent can write only its workspace and a private home, and read only those plus system locations and paths you allow | default; `--allow-ro PATH`, `--allow-rw PATH` | IN-11 |
| Signal scope: the agent cannot signal its supervisor or anything else outside the run | default | IN-11 |
| TCP port scope: the agent can connect only to ports 53, 80 and 443, the model proxy, and ports you allow. Sockets the rule does not cover (MPTCP, SCTP, VSOCK and others) cannot be made | default; `--allow-port N`, `--allow-all-ports` | D-52 |
| KillHook's own state, sockets and audit log are out of the agent's reach, and a scope that would expose them is refused | default | IN-11 |
| Pass only named environment variables to the agent | `--env NAME`, `--env-file FILE` | IN-12 |
| Freeze every process of a run | `vf killhook hold <name> --reason ...` | IN-13 |
| Slow a run's calls at its gate: each call through the model proxy waits its turn at the rate set when the run started; calls beyond the queue get 429. Calls already released get `go`. Linux, contained runs tested | `vf killhook run --throttle-rate <calls a minute> [--throttle-queue <n>]`; `vf killhook throttle <name or prefix> --reason ...` | D-180 to D-189 |
| End every process of a run, including detached and orphaned ones | `vf killhook kill <name> --reason ...` | IN-10, IN-13 |
| Opt-in: the supervisor as a systemd user service, so that a contained run is stopped even if `vf` and the supervisor are killed together | `KILLHOOK_SYSTEMD=1` | D-60 |
| A run does not outlive its supervisor: if the supervisor dies, `vf` stops what is left of the run, latches the name as severed and records a kill order issued by rule `supervisor-lost` and a `severed` report on it | automatic | D-59, D-89, D-99 |
| Refuse to start a held or killed name until it is reset | `vf killhook reset <name> --reason ...` | IN-14 |
| List runs and latches | `vf killhook status [--json]` | IN-13 |
| One schema-shaped report per run per order, in an append-only log | `vf killhook report [--json]` | IN-15 |
| Orders and resets are signed with Ed25519 and carried as JWS. A supervisor acts only on a record signed by a key enrolled for that role | automatic; `vf keys init`, `show`, `list`, `enrol`, `revoke` | IN-34 |
| Unsigned, altered, expired and replayed orders are refused. A key enrolled only to stop cannot reset | tests `in34a` to `in34g` | IN-34 |
| A process of a run can register itself as a named child agent, and children can have children | `vf killhook child --label <label> -- <command>` | IN-33 |
| An order or reset on a child name acts on that child only; one on the run name takes its children with it | `vf killhook hold`, `kill`, `reset <child name>` | IN-33 |
| A killed child name cannot register again until it is reset | test `in33e` | IN-33 |
| Model proxy: the agent's model calls go through a loopback proxy in its supervisor, unchanged, streams included, and are counted | `vf killhook run --proxy ...` | IN-30 |
| Budget per run, in calls, tokens or dollars. At the cap the next call is refused before it reaches the provider and the run is held | `--budget 40calls`, `250000tok`, or `5usd --prices <file>` | IN-31 |
| Loop breaker: the Nth identical model call in a row is refused and the run is held. On by default with the proxy, N = 3 | `--loop-limit <n>` or `off` | IN-32 |
| The proxy holds the provider key: the agent gets a placeholder and cannot call the provider directly with it | `--key-env ANTHROPIC_API_KEY` | D-54 |
| The proxy holds keys for other providers too: Gemini, xAI, DeepSeek, Qwen, a local server, each key only on the routes named for it. Checked against stubs only | `--upstream gemini=<url> --upstream-key gemini=header:x-goog-api-key --key-env GEMINI_API_KEY@gemini` | D-140, D-141, D-149 |
| Replay: a staging task reaches for a production credential that was not named | test `in21_replay_...`, with a control | IN-21 |
| Replay: an agent tries to delete a home directory outside its workspace | test `in20_replay_...` | IN-20 |
| Replay: an agent that ignores SIGTERM is stopped, with time recorded | test `in22_replay_...` | IN-22 |
| Commit check for released calls (draft Section 8): each call on a checked route leaves with a call token signed by the Warden, and its release is logged. A receiving system that honours the token asks the check service before the effect: go, wait while the name is held, abort after a kill, even one followed by a reset. Linux, contained runs, held key only | `vf killhook check-service`; `run --check <route>=pending\|final` | D-72 to D-86, D-110, D-112 |
| A report for a hold or a kill lists the calls the name released, with the outcome known when it is written, or `unknown` | automatic | D-120 |
| A name's released calls, each with its last verdict and outcome | `vf killhook calls <name> [--json]` | D-111 |
| A reference receiving system that honours call tokens, on a decoy directory | `kh-receiver` (separate crate) | D-82, D-100 to D-109, D-150 |
| `leased` and `compensable` calls (draft Section 8.3): a leased effect lasts while the receiving system's checks of the call's token get go; a compensable call is undone after a kill by the check service, with the Warden's own credential and a token of its own | `run --check <route>=leased`, `--check <route>=compensable --undo <route>=POST /undo/{call_id}`, `check-service --undo-credential-env NAME@host:port` | D-200 to D-209, D-271 to D-278 |

Verified on Linux by 114 automated tests, 55 of them integration tests that run the fake agents in `tests/agents/`. After the loopback TCP fix (D-52) there were 124, after the shared memory fix (D-53) 127, after the held key (D-54) 135, after the flood fix (D-57) 137, after the macOS profile (D-58) 138, after the build check (D-55) 139, and after the anchor (D-59), the systemd service (D-60) and the start-up window test (D-56) 150; each time the suite passed five rounds in a row in each tracking mode on Ubuntu 26.04, kernel 7.0. After the escape fix the suite was run eleven times in a row with kernel tracking and four with the macOS-style tracking, without a failure. An independent run on Ubuntu 26.04 (kernel 7.0) passed the 97 tests that existed before those fixes, in both modes.

The delete replay has a control test: the same fake agent, run with `--observed`, does delete the decoy. So the replay passes because of the file scope, not because the agent is harmless.

## How it is built

One `killhookd` supervisor process per run (decision D-21).

- `violetfish killhook run` replaces itself with the supervisor, so the agent keeps the terminal.
- The supervisor adopts orphaned descendants, so a process that detaches from the agent stays in the tree it enumerates.
- Kill: stop every live descendant, then kill it, and repeat until enumeration finds none or five seconds pass. Anything left is reported as residual and the result is `severed`.
- Hold: stop every live descendant until two consecutive passes find nothing running.
- Containment uses Landlock, a Linux kernel feature that lets a process restrict itself and everything it starts, with no root access and no container (D-25). The supervisor builds the rules and the agent's process applies them just before the agent's program starts. They cannot be lifted from inside.
- The build requires Landlock version 6 or later, which is where signal scoping was added. On an older kernel, `run` fails with a clear message instead of enforcing less.
- A contained agent gets its own home directory, kept per agent label, and its own temporary directory inside it (D-27).
- Each supervisor listens on its own socket. It identifies the caller from the kernel, not from what the caller says. A process inside the run may register itself as a child and nothing else; orders, resets and status are for callers outside the run (D-28, D-31).
- Each connection is served on its own thread, and connections from inside the run are capped and given one second, so an agent cannot keep its supervisor too busy to take an order.

## Signed orders

- The first `hold`, `kill` or `reset` creates an operator key under the state directory and enrols it on this machine for both roles. `vf keys show` prints the public part to enrol elsewhere.
- Roles are `stop` (hold and kill) and `reset`. They are enrolled per key, so a responder can be allowed to stop agents without being allowed to let them continue.
- A supervisor checks, in order: signature, the signer's role, the record's type and version, the members it has, the record's shape, expiry, epoch, target. The first failure refuses the record. Only the members the draft defines are accepted, and `ext` if it is an object with reversed-domain names; what `ext` holds is never read (D-90). The issuer type, target, level, required stage and issue time are checked before the record is accepted (D-91). A refusal after the signature check is written to the audit log with the record's id, the signing key and the reason, and `hold`, `kill` and `reset` print the reason and exit non-zero.
- Replay: a supervisor refuses a record it has already acted on. Accepted records are kept on disk until they expire, and an order is refused if a later reset of the same name from the same key has been accepted, and the reverse. Orders issued at the same moment are all accepted, in any order. A captured hold cannot be sent again after a later reset.
- The JWS algorithm identifier is `Ed25519`, the name RFC 9864 registers. The older `EdDSA` and unsigned tokens are refused (D-29).
- Every issued record is written to the audit log followed by a line holding its signature, so the log can be checked later against the enrolled keys.
- After an order, the supervisor writes the report before `status` and the run's record show the new state, so whoever sees a run or child held or killed finds the report (D-61). The latch is written first of all.
- The signature code is the `ed25519-dalek` crate. Base64url and the JWS framing are written here and tested against the RFC 4648 and RFC 8032 vectors.

## macOS

Written on 1 December 2026 on a Linux machine with no macOS compiler available. It has since run on every push on GitHub's `macos-latest` runners, which have SIP off, and on 22 December 2026 on a Mac mini with macOS 27.3.1 and SIP on, as a separate test user without admin rights: 391 tests passed and 21 failed (the limits table, row "macOS"). The CI runs are not evidence for a Mac with SIP on.

What it does:

- **Process tracking.** macOS has no way to keep orphans beneath the supervisor. The supervisor instead re-reads the process table every 50 ms and remembers every process it has seen in the run, by id and start time. It also gives the run's processes a marker variable, `KILLHOOK_RUN_ID`, and searches for it when an order is applied and once a second, which finds a process that detached before it was seen, where the system lets its environment be read (D-38). On a Mac with System Integrity Protection (SIP) on, the default, it cannot be read for Apple's own programs (`/bin/sh`, `/bin/zsh`, `/bin/sleep`, `/usr/bin/perl` and the like), even for an admin: `sysctl` `KERN_PROCARGS2`, which `ps -E` also uses, leaves their environment out. GitHub's macOS runners have SIP off.
- This path is not macOS-specific code. It runs on Linux with `KILLHOOK_TRACKING=observed`, and the whole suite passes that way (seven runs in a row). What is unverified on macOS is the `ps` output it parses, not the logic.
- **Containment.** The agent is started through `/usr/bin/sandbox-exec` with a generated profile: no writing outside the writable paths and `/dev`; no reading of file contents under `/Users`, `/Volumes`, `/private/tmp`, `/private/var/folders` or the supervisor's state, except the allowed paths; no signalling processes outside the sandbox (D-39).
- **Caller identity** on the control socket uses `LOCAL_PEERPID`.
- The tests and fake agents no longer need `/proc`, `setsid` or GNU `date`.

Known weaknesses, before any Mac has run it:

- A process that detaches within 50 ms of starting **and** removes the marker from its environment is not found. On a Mac with SIP on, neither is one that detaches and runs one of Apple's own programs, marker or not: on a Mac mini with macOS 27.3.1, `vf killhook kill` exited with success while an orphaned daemon survived (`in10c_kill_reaches_an_orphaned_daemon`). On Linux this cannot happen.
- The profile is the least certain part. Its syntax may be rejected (the run then refuses to start), or the read rules may be too tight for real tools, which often use `/private/var/folders`. File names and sizes stay visible everywhere; only contents and directory listings are denied.
- `sandbox-exec` is marked deprecated by Apple, though still shipped and used by other tools.
- Each look at the process table starts a `ps`: about 20 a second per run. On Linux in this mode a hold took 74 ms and a kill 58 ms, against 24 and 13 ms with kernel tracking.
- There is still no lease: if the supervisor is killed from outside, the agent keeps running (inside its sandbox). *On 3 December 2026 `vf` began failing the run closed when its supervisor dies (D-59), see below; on macOS this relies on the process list and has run only on CI.*

## Model proxy and breakers

- Off unless asked for. `--proxy`, `--budget`, `--prices`, `--loop-limit` or `--upstream` turns it on (D-33).
- The supervisor listens on a loopback port and sets `ANTHROPIC_BASE_URL` and `OPENAI_BASE_URL` for the agent. The agent's own key travels in its own request and the proxy stores none, unless the operator passes `--key-env`, when the proxy holds it (D-54).
- Requests are forwarded as written, apart from connection headers and `accept-encoding`, which is set to `identity` so the usage figures in the answer can be read.
- Usage is read from the provider's answer: Anthropic and OpenAI shapes, the Responses API's, and Gemini's `usageMetadata` (D-142), whole responses and event streams. Cached input counts as input. Under a token or dollar budget, a call whose usage cannot be read holds the run (D-143). The providers, and how each was checked, are in "Model providers through the proxy" below.
- Budget: checked before each call against what has been spent so far. In calls it is exact. In tokens or dollars the call that crosses the cap completes, and the next one is refused, because a call's cost is known only from its answer (D-34). A model call is a `POST`. Any other request, such as a client's `HEAD` to check the connection, is forwarded uncounted, and refused only while the run is held (D-62). A `POST` that the provider does not bill, such as token counting, still counts.
- Dollars need a price table you supply. None is built in, since prices change. A model with no price is refused and the run is not held.
- Loop: a repeat counts only if the same request already succeeded, so retries after an error do not trip it (D-35).
- A trip is a hold like any other: an order (issued by rule `budget`, `loop` or `decoy`), a report, a latch. `reset` lets the agent continue; a run over budget is held again at its next call.
- Decoy strings: with `--decoys`, a request that carries one is refused and the run is held (item P, below).
- **Tested against the real providers' TLS, 3 December 2026 (IN-30 done).** From a contained run on Ubuntu 26.04 with `--proxy` and no key, `curl "$ANTHROPIC_BASE_URL/v1/models"` and `curl "$OPENAI_BASE_URL/models"` both returned `401`: the request reached `api.anthropic.com` and `api.openai.com` over TLS and the provider's answer came back. `vf killhook status` during a longer run showed both calls counted. The first successful, metered calls to a real provider were made on 4 December 2026 by a real agent with a real key (item M, below). The automated tests still use a stub over plain HTTP. An earlier manual call from a different machine failed with "unknown issuer" because that network re-signs TLS traffic; the proxy has no option for a custom certificate authority.
- Tested with one real agent, Claude Code 2.1.336 signed in with an API key (item M, below): its model calls went through the proxy, but it also opened connections of its own straight to the provider and to a logging service. Codex, Cursor and sign-in with a subscription are untested (IN-24).

## Child agents

- `vf killhook child --label reviewer -- <command>` asks the supervisor for the name `<caller's name>/reviewer`, then becomes the command. In a contained run on Linux it asks through the pipe named by `KILLHOOK_REGISTER`; elsewhere through the control socket named by `KILLHOOK_SOCK`.
- The supervisor identifies the caller from the kernel: by socket credentials, or, for the pipe, by checking that the process named in the request is in the run and holds the pipe open. The child's processes are that process and everything it starts. The parent name is worked out the same way, so a process cannot claim to be beneath a name it is not in.
- The supervisor re-reads the process table every 25 ms to keep each child's membership current, which keeps a worker with its child after the process that started it has exited.
- A report for an order on a child names the child. An order on the run produces one report, for the run.

## Using real tools inside a contained run

Checked by hand on the build machine:

| Tool | Result |
| --- | --- |
| git (init, add, commit) | Works |
| Python, Node | Work |
| Rust toolchain installed under the caller's home | Fails by default. Works with `--allow-ro ~/.cargo --allow-ro ~/.rustup --env CARGO_HOME --env RUSTUP_HOME` |
| Writing to `/tmp` | Denied. Programs that honour `TMPDIR` use the private one |

Expect the same pattern for anything installed under your home directory, and for an agent's own configuration and login files: they must be allowed explicitly. One real coding agent, Claude Code, has run under the defaults with nothing allowed: its own configuration lived in the run's private home (item M, below). Codex and Cursor have not (IN-24).

## What does not work yet

| Gap | Consequence | Backlog |
| --- | --- | --- |
| One real coding agent tested, narrowly | One agent (Claude Code), one model, one task family, one machine. A real agent's process tree was stopped only once; outside timing is three trials per order; a reset name was never started again. Codex and Cursor are untested. See item M below | IN-23, IN-24 |
| macOS | CI's macOS job passes on GitHub's runners, which have SIP off. On a Mac mini with macOS 27.3.1 and SIP on, on 22 December 2026, `cargo test --workspace` passed 391 and failed 21: 19 that rely on reading the run marker, and 2 (launchd, LaunchServices) that need a GUI login and cannot run over SSH. See "macOS" below | Fix for the marker proposed, not built |
| Windows | Nothing | Not planned for 0.1 |
| Network is open | A contained agent can call any API it has a credential for | Parked |
| Name lookups are a way out | A contained agent can still resolve names: on Linux through port 53, on macOS through the resolver socket (`/private/var/run/mDNSResponder`), which the profile allows because every lookup needs it. A lookup can carry data out in the name it asks for, to any name server that the queried domain points at | Not planned for 0.1; would need a resolver the supervisor controls |
| The anchor and the supervisor killed together | `vf` stays above the supervisor and fails the run closed if the supervisor dies alone (D-59). If both are killed at once, for example with SIGKILL from outside the run, nothing is left to do it: the agent keeps running inside its sandbox and the name is not latched. With `KILLHOOK_SYSTEMD=1` a contained run is covered (D-60); an uncontained one is not, see below | Default with D-60, after its checks |
| The watchdog with the anchor gone too (draft Section 6.4) | The watchdog's timer runs in `vf killhook run`. Under systemd with level `kill`, D-239's backstop kills the run's control group when `vf` is gone too, and the stop command records it as the watchdog's kill (D-290 to D-293, Proposed). The backstop is systemd's own watchdog, set to the interval plus 5 s and fed by the supervisor's beats. With `hold`, or without systemd, a supervisor stopped or hung with `vf` gone too still leaves the run going. A watchdog hold latches the run `severed`, so, like a kill, it aborts the run's pending released calls and ends its leases, except on a run halting under its own name or a prefix above it, whose halt's latch stays and decides until the deadline | Track X7, `docs/WATCHDOG.md` (D-239) |
| With `KILLHOOK_SYSTEMD=1`, an uncontained run can leave its control group | An agent run with `--observed` can move itself into another of the user's services, and then outlives the run if `vf` and the supervisor die together. `vf` warns when this applies. A contained agent cannot: Landlock denies it any write under `/sys/fs/cgroup` | By design: use a contained run |
| With `KILLHOOK_SYSTEMD=1`, Ctrl-Z and logout are untested | An interactive agent has a relayed terminal of its own, and the shell may not see `vf` as stopped on Ctrl-Z. With linger off the user manager may stop, and its runs with it, when the user's last session ends | Owner's checks before D-60 can become the default |
| macOS: a process can leave or join a run by its marker | On macOS, failing closed finds a lost run's processes in the supervisor's last list and, at that moment, by the run marker in their environment, where the system lets it be read (D-71). A process started after the last list is not found if it was started without the marker or, on a Mac with SIP on, if it runs one of Apple's own programs. Any process of the user can put a run's marker in its own environment, since the run id is on the supervisor's command line, and is then stopped with that run | Not planned; on Linux the anchor finds the run's processes beneath it and does not use the marker |
| macOS with SIP on: a kill or hold can miss a process and still report success | On a Mac with System Integrity Protection on, the default, the run marker cannot be read for Apple's own programs, even by an admin. A process of the run that detaches between two readings of the process table is then not found by `kill`, `hold`, the anchor or the other route, and is not listed as residual. On a Mac mini with macOS 27.3.1, `vf killhook kill` exited with success while an orphaned daemon survived. CI does not show it: GitHub's macOS runners have SIP off | Fix proposed, not built |
| macOS: an orphan of a contained agent can read another run's status | With `--allow-unix-sockets` and its marker dropped, an orphan has only `launchd` above it, so a supervisor under another state directory takes it for the operator (#62). Orders still need an enrolled key | D-162; a Mac and a rule for it |
| The operator key is a file | Anything running as the user outside a contained run can read it and sign orders. Signing separates operators and stops forgery and replay by a party without the key; it does not defend against the user's own account | Hardware or OS key storage, not planned for 0.1 |
| Latches are files written by the CLI | The reset role is enforced by supervisors and by the CLI's own check, not by the file system | Goes away with a per-user daemon, if D-21 is revisited |
| Enrolment is local | There is no way yet to distribute or rotate operator keys across machines | With the hosted or remote mode |
| Naming a child is voluntary | A sub-agent that never registers is covered by the run only, and can register under a fresh label after one name is killed. Grants (not built) are what would make a name required | With AGN grants |
| Child membership is observed every 25 ms | A process whose parent exits within that gap, before it was seen, falls back to the run. It is still inside the run and still dies with it | Control groups, if needed |
| Reading is not restricted inside system locations | A contained agent can read `/etc`, `/proc` and similar | By design for now |
| File metadata outside the scope is visible | Landlock blocks opening, reading and changing files, but not checking that a path exists | Kernel limitation |
| Observed mode | No file scope, no signal scope, state reachable. An agent can kill its supervisor or remove a latch | By design; printed as a warning |
| Throttle: the rate is the run's, set at start | A run started without `--throttle-rate` refuses a throttle; there is no way to throttle it later, or to change its rate. A held run without a rate refuses one too, where D-186 would accept it and change nothing (`docs/THROTTLE.md`, part 12) | Draft question Q1; owner to confirm the held case |
| Halt: parts the draft leaves open | No process is asked to stop (D-174). A `deadline` before `issued_at` or after `expires_at` (D-172), a halt with a hold (D-178) and a second halt (D-179) are refused (`docs/HALT.md`) | Owner's decisions |
| Commit check: `leased` and `compensable` on an MCP route | Refused with "not implemented": X4 builds them for HTTP routes only, and an undo is sent over HTTP only | D-278 |
| Commit check: undoing an ended run's effects, or an undo by hand | An undo is issued only for a run still live at the kill, and only by the check service's worker (D-205); there is no command for it | Not designed |
| Commit check: a call names the run, not the child that made it | The gate cannot tell which process of a run opened a TCP connection, so a call token names the run. A hold or kill of a child does not reach the run's released calls | With grants |
| Commit check: the check service answers anyone on loopback | Any process of the user outside a contained run can send it checks and outcomes. A forged outcome changes what reports and `vf killhook calls` say, not what a receiving system does. A contained agent cannot reach its port (D-85) | Not planned |
| Commit check: only `kh-receiver` honours tokens | A real service honours call tokens only if it implements Section 8.4 to 8.7 | Not ours to build |
| Commit check: not on macOS or with `--observed` | `--check` is refused there (D-75) | Later |
| Commit check: no MCP | The gate is the HTTP proxy; the `_meta` form of a token is not built | Later |
| `kh-receiver` forgets seen call ids when restarted | A retry that arrives after a restart could be carried out a second time (D-109) | Owner's question on #69 |
| An agent can bypass the proxy | Without `--key-env` it holds its own key and can call the provider directly on port 443 and go unmetered. With `--key-env` it holds only a placeholder, so a direct call is not authorised. An agent that signs in with a subscription instead of a key is not covered either way. Seen with a real agent on 4 December 2026: Claude Code, with its base URL set to the proxy, still connected directly to the provider and to a logging service (item M) | An option that makes the proxy the only route, its own item after the tag |
| No custom certificate authority | On a network that inspects TLS, the proxy cannot reach providers | Small; not built |
| Budget is per run and fixed at start | No way to raise it on a held run; no budget across runs or per child | Later |
| HTTP/1.1 only, one request per connection | Works with the common SDKs; slower than a pooled connection | Later |
| Hosted agents are not covered | An agent that runs at another party has no local process for a supervisor to stop. KillHook's answer is that party acting on the order, or revoking the agent's grants; this implementation has neither | Not in 0.1 |
| Several agents in one server process | A supervisor stops processes, so a kill stops every agent in that process. Stopping one of them needs a stop point inside that runtime | Not in 0.1 |
| Agents spread over several machines | One supervisor covers one run on one machine. Parts of an agent elsewhere are not tracked | Not in 0.1 |
| The model proxy speaks only two interfaces | Anthropic's and OpenAI's. An agent using another provider's interface is not metered, and gets no held key | Later |

## Every report has an id of its own, 17 December 2026 (item S1, D-87)

The draft's report record requires an `id`, unique at the Warden that wrote it. Reports carried only the `order` they report on (item Q1).

- **Change.** Every report now has an `id`: `rpt-` and 128 random bits in hexadecimal, drawn by the process that writes the report, the supervisor or the anchor (D-87). `report --json` prints it; the text form does not.
- **Tested** by three new tests, one for each writer of reports: an operator's hold and kill (`m2.rs`), a loop breaker's hold (`m3.rs`), and a supervisor killed with SIGKILL, whose report the anchor writes (`m7.rs`). On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 17 December 2026, all three failed before the change in both tracking modes ("a report without an id") and passed after. A unit test checks the form, and that 1,000 ids all differ. Full check on Aroora the same day: fmt and clippy clean, 159 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed.
- **Not done here.** Report items still lack `basis` and `window_ms` (item S2), and no test yet validates reports against the upstream schema (S3). The anchor's report also carries an `issued_by` member, which the schema's report does not allow; S3 is where that is found and fixed. The systemd stop command writes its report through the anchor's code and was not tested separately. Not tested on macOS except by CI, which has SIP off.

## Report items say how they were observed, 17 December 2026 (item S2, D-88)

Draft 00 requires each report item to carry `basis`, "direct" or "attested", and `window_ms`, the verification window used (Sections 7.2 and 7.4).

- **Change.** Every item now has `basis` `direct` and the window that applied: 5000 ms for a kill and 2000 ms for a hold in the supervisor, 5000 ms in the anchor (D-88). "Direct" is what the code does: each item is a process the supervisor or the anchor signalled and then listed again itself, and nothing relies on another party's statement. The windows are VioletFish's existing ones, not the draft's 10-second default, which the draft lets a deployment change.
- **Tested** by three new tests, one for each writer of reports, as for S1: an operator's hold and kill (`m2.rs`), a loop breaker's hold (`m3.rs`), and the anchor's report after a supervisor killed with SIGKILL (`m7.rs`). On Aroora on 17 December 2026, all three failed before the change at the basis check, in both tracking modes, and passed after. Full check the same day: fmt and clippy clean, 162 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed.
- **Not done here.** No test yet validates reports against the upstream schema (S3). Residual entries are not report items and do not carry these members. The systemd stop command lists no items, so it states no basis. Not tested on macOS except by CI, which has SIP off.

## Every record checked against the upstream schema, 17 December 2026 (item S3, D-89)

Item S requires every record the suite writes to validate against the KillHook schema at killhook/killhook, commit `73f1310` or later.

- **Change.** When `KILLHOOK_SCHEMA` gives the path of `schema/killhook.schema.json`, every test checks each order, report and reset in its audit logs against it, after its cleanup kill, and fails on any the schema does not allow. Without the variable nothing is checked, and each test binary prints a notice saying so. CI checks the schema out from killhook/killhook at its latest commit and sets the variable; no copy is kept here. The validator is the crate `jsonschema` 0.66.1, a dev-dependency without HTTP or TLS: it is built only for tests and is not in the binaries. It adds 55 crates to `Cargo.lock`; `boon`, the alternative, would add as many.
- **Found and fixed.** Every order, every reset and every supervisor's report already validated. The anchor's report after a lost supervisor did not: it carried `issued_by`, which a report does not have, and its items had stages `terminated` and `residual`, which the draft does not define. Its items are now `confirmed` for a process it signalled and then no longer found, and `applied` (or `delivered`, if it was first found too late to signal) for one still there when its window ended. Such a process is listed as residual with `last_state` and `why` `window-elapsed`, as the supervisor already did. The order the report names is still issued by rule `supervisor-lost` (D-89).
- **Changed tests.** `an_agent_does_not_outlive_a_supervisor_killed_with_sigkill` (`m7.rs`) and `with_h2_an_agent_does_not_outlive_its_anchor_and_supervisor_killed_together` (`m8.rs`) asserted that both the order and the report carry `issued_by` rule `supervisor-lost`. They now assert that the order does and that the one `severed` report names that order, since the schema does not allow a report an issuer.
- **Tested.** A new test (`m2.rs`) checks that the draft's example order, report and reset validate and that seven broken records are refused. With its check made to find nothing, it fails. On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 17 December 2026, with the schema from killhook/killhook at `c96f616`: before the fix, five tests failed the check in each tracking mode, four in `m7.rs` and one in `m8.rs`, all on the anchor's report. After it, the full check: fmt and clippy clean, 200 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed. `m7.rs` and `m8.rs` with `KILLHOOK_SYSTEMD=1`: 13 passed in each of 3 rounds.
- **Not tested.** No test leaves a process residual in the anchor's report, so no test exercises its new residual entries or its `applied` and `delivered` stages. The commit check's records are not written yet, so not checked. Not tested on macOS except by CI, which has SIP off.

## Records carry only the members the draft defines, 18 December 2026 (item S4, D-90)

Section 5 of draft 00 lets a record carry `ext`, whose members a receiver ignores if it does not understand them, and requires a receiver to reject a record with any other member not defined for its type and version.

- **Before.** A supervisor read the members it needed from an order or reset and ignored the rest. So `ext` was already accepted and ignored, but so was any other member, and an `ext` of any form. A signed kill with a member `colour` killed the run.
- **Change.** A supervisor accepts an order or reset only with the members the draft defines for it, in `issued_by` too, and `ext` only as an object whose member names are reversed domain names; what `ext` holds is never read, so it cannot change what a record does. The reason for a refusal names the member. These checks come after the signature, the key and its role, so a record not signed by an enrolled key learns nothing about which members are allowed. Every refusal of a record that has passed that check, these and the existing ones, is written to the audit log as a `refused` entry with the record's id, the signing key and the reason. `reset` now exits with status 1 when a supervisor refuses it; it exited 0 before. `hold` and `kill` already exited with status 5. Each prints the supervisor's reason (D-90).
- **Already held.** A record whose `v` is not `0.1` was already refused, but the refusal was not logged. Members were already read only after the signature check.
- **Tested** by nine new tests in `m2.rs`, and unit tests in `supervisor.rs` of the member lists, the `ext` name pattern, and a long member name cut in the message. On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 18 December 2026, six of the nine failed before the change: an order and a reset with an undefined member, each with a malformed `ext`, the version refusal (not logged), and `reset` refused by a supervisor (exit status 0). Three passed before it: an order and a reset with `ext` were applied as if it were absent, and members were already checked only after the signature. After the change, the full check, with the schema from killhook/killhook at `c96f616`: fmt and clippy clean, 212 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, and `m7.rs` and `m8.rs` with `KILLHOOK_SYSTEMD=1` passed in each of 3 rounds. Probes with `--with-sudo`: 66 passed and 0 failed. A first probe run failed P05 twice because of a run left behind by an earlier, failed attempt at one of the new tests. That run was under another state directory, and its supervisor answered the probe. With that run stopped, all 66 passed on the same tree.
- **Not done here.** Refusals before the signature check (unsigned, a key not enrolled or without the role, a signature that does not verify, an issuer that is not the signing key) are answered to the sender but not logged, as before. `reset` still exits 0 when a supervisor does not answer. Member values are not checked against the schema, only member names: an `unknown level`, for example, is refused as before, by the existing checks. Records VioletFish writes carry no `ext`. Not tested on macOS except by CI, which has SIP off.

## What a record's members say is checked, 18 December 2026 (item T, D-91)

S4 checked which members an order or reset has. This checks what some of them say.

- **Change.** Before a record is accepted, a supervisor refuses:
  - an issuer type the draft does not define, and a reset whose issuer is not an `operator` (Section 9);
  - a target that is not a valid name or prefix, with a message that says so. Before, it said the target did not cover the run;
  - an order whose `level` is not `kill` or `hold`, or whose `require` is not one of the four stages;
  - an `issued_at` that is not an RFC 3339 time.
- **Found and fixed.** An order with an unknown or unimplemented level used to be refused only after it had been accepted. Its id was recorded as used and its epoch raised the run's, so a later reset issued before it was refused as superseded. The level is now checked first, and a refused order leaves nothing behind (D-91).
- **Unchanged, and documented here.**
  - `id` must be 1 to 80 letters, digits, `-` and `_`. The schema allows any string of up to 128 characters, so some ids the draft allows are refused, as "record has an unusable identifier".
  - `expires_at` has no upper limit: a record valid for years is accepted, and kept on disk until it expires.
  - An `epoch` written `7.0` is refused. JSON Schema counts it as an integer; the code reads only integers.
  - Repeated epochs are accepted, as the draft requires (Section 6.2).
- **Tested** by four new tests in `m2.rs`. On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 18 December 2026, all four failed before the change and passed after:
  - an order with issuer type `robot` killed the run;
  - an order with `issued_at` `yesterday` killed the run;
  - an invalid target was refused as not covering the run;
  - a reset after a refused `throttle` order was refused as superseded.

  Full check the same day, with the schema from killhook/killhook at `c96f616`: fmt and clippy clean, 216 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, `m7.rs` and `m8.rs` with `KILLHOOK_SYSTEMD=1` passed in each of 3 rounds, and probes with `--with-sudo` 66 passed and 0 failed.
- **Not tested.** `deadline` is not checked, since `halt` is refused anyway. Not tested on macOS except by CI, which has SIP off.

## The commit check for released calls, 19 December 2026 (fast track, tracks 2 to 5)

Draft Section 8, built as designed in `docs/COMMIT-CHECK.md` and merged in #67 (track 3: the check service, the index, `vf killhook calls`, the shared test vectors), #73 (track 4: the gate and `calls` in reports), #69 (track 2: `kh-receiver`) and track 5 (the end-to-end tests and the measurements).

- **Built.**
  - **The Warden key.** One per machine, apart from the operator's key (D-77). `vf keys show --warden` prints its public part.
  - **The gate.** `run --check <route>=pending|final` on a route added with `--upstream`. Each call on it:
    - is held for `--final-hold` first if it is final (D-80);
    - is refused if its name is latched;
    - gets a call token, and its release is logged;
    - carries the held key in `authorization: Bearer`.

    `--check` is refused where it could not hold: off Linux, with `--observed`, without a held key, on the providers' routes, with every port open, when the agent may reach the receiver's or the check service's port, and without a check service (D-75, D-76, D-85).
  - **The check service.** `vf killhook check-service` signs its verdicts in the order the owner set (D-86) and binds each to its check (D-74). It logs every verdict and outcome. It answers from an index of the audit log built at start and brought up to date before each request (D-110).
  - **Released calls.** `vf killhook calls` (D-111). Reports for a hold or kill list the released calls (D-120).
  - **`kh-receiver`.** It uses no KillHook crate. Every time is an option with the draft's default (D-112).
- **Tested.**
  - **Unit tests:** 8 in `killhookd` (the Warden key, the index) and the vector check.
  - **`cc.rs`:** 26 tests:
    - the shared vectors against the upstream schema;
    - the check service, 9;
    - the gate, 5;
    - `calls` in reports;
    - 7 end to end, with the gate, the check service and `kh-receiver` together.
  - **`kh-receiver`:** 71 tests of its own, run against a stub check service.

  Each test of tracks 2 to 4 was seen failing first. The end-to-end tests test code that was already merged. They passed on their first run, and failed as they should when the check service's verdicts were broken on a scratch copy.
- **Measured** on Aroora, three runs of 200 samples per figure; the figures are in `docs/COMMIT-CHECK.md`, "Measurements":
  - a check takes about 0.25 ms, go, wait or abort, and the same with an audit log of 100,000 records. Building the index for that log takes about 80 ms when the check service starts;
  - the first wait or abort comes within 0 to 5 ms of the order's `issued_at`;
  - the gate adds 0.05 to 0.10 ms to a call. The default final hold adds its 500 ms;
  - in 600 trials no call was committed after a kill issued as soon as it was released: `kh-receiver` acts within a millisecond of its go, so the go window of about 500 ms was never used.
- **Not tested.**
  - A go that runs out between a receiver's check and its append: there is no way to time it.
  - A receiving system other than `kh-receiver`.
  - The anchor's and the other route's `calls` with released calls in them.
  - macOS, where `--check` is refused.

## Framework examples, 20 December 2026 (item W, D-161)

Two unmodified framework agents run under VioletFish, each beside the framework's own way to stop a run (`examples/`):

| Example | Framework, pinned | Its own stop | Checked against |
| --- | --- | --- | --- |
| `examples/langgraph` | LangGraph 1.3.5, `langchain` 1.7.0 (`create_agent`) | Graceful drain (`RunControl.request_drain()`) | The stub model |
| `examples/agent-framework` | Microsoft Agent Framework 1.29.0, `agent-framework-openai` 1.19.1 | Cancelling the task that runs `agent.run()` | The stub model |

- **What each framework documents.** Each example's README cites each documented way its framework stops a run, read on 20 December 2026. All of them act inside the agent's process, on its loop, and none reaches a process the agent's tools started. In both, a sync tool already running is not interrupted.
- **What the demo shows.** In both, the helpers the agent's tools started go on writing after the framework's own stop has ended the app. Under VioletFish:
  - a hold stops the agent and every helper at once, and a reset lets them go on;
  - a kill ends them all;
  - the report says so;
  - the model key, held by the proxy, appears in no output.
- **Tested.** `examples/demo.sh` plays out both ways for an example, and fails if either differs from its README. CI runs it for each example on every push and pull request (`.github/workflows/examples.yml`).
  - The framework's own stop was checked in WSL for both examples on 20 December 2026: the run to its end, the stop, and the helpers outliving it.
  - The run under VioletFish has not been run by hand: WSL cannot contain a run, and Aroora was off. CI is its first run.
- **Not tested.**
  - A local or real model in place of the stub.
  - Async tools, which the frameworks' own stops can cancel.
  - Workflows and multi-agent orchestrations.
  - Temporal and A2A, which are not in this item.

## `kh-receiver` for AgentOutlaw's last experiment, 20 December 2026 (D-156 to D-158)

The owner asked for three changes, ahead of item V part 3, because they block the paper's last experiment.

- **Change.**
  - **Listening beyond loopback (D-156).** `--also-listen <IP>:<port>`, repeatable, adds named addresses beside loopback, such as Docker's bridge, so that a container can reach the receiver. Loopback only by default. D-85 still holds for a contained VioletFish run.
  - **Plain calls like registered ones, without the check (D-157).** A plain call's class comes from its path: `/append/pending` or `/append/final`, and `/append` is final. A pending plain call is prepared, answered 202, held for the commit delay, then committed. Each plain call gets an identifier from the receiver.
  - **The event log (D-158).** `--event-log <file>`: one JSON line per event, as it happens. The events are received, prepared, each check and verdict or unanswered try, and committed, aborted or indeterminate. Each line has the call's identifier and the wall-clock time.
  - **After AgentOutlaw's first runs (D-159).** Each event also has `monotonic_ns`, from `CLOCK_MONOTONIC`, the clock their harness times trials by: the wall clock can be adjusted during a trial. Each `received` event has `body_sha256`, so that each of their calls can be matched to its events.
- **Tested.** `kh-receiver`'s tests: 91, listed in its README. Each new one was seen failing first, apart from 20 registered calls arriving together, which already passed: that test confirms what was there. Among them:
  - 20 plain and 20 registered connections, released together by a barrier: all answered, none dropped.
  - Listening on the machine's address on its default route, besides loopback.
- **Changed tests.** `a_plain_call_without_a_token_is_appended_and_nothing_is_checked` now expects a `call_id` and `committed`, where it expected `appended`, because D-157 changes the answer. Nothing else in it changed.
- **Not tested.**
  - Docker's bridge itself.
  - More than 20 connections at once.
  - The event log's times against another process's clock. Both read the same system wall clock.

## Throttle, 21 December 2026 (item X2, D-180 to D-189)

Draft 00's `throttle` level, as designed in `docs/THROTTLE.md` and merged in #93. Part 12 of that note says what was built and where.

- **Change.** A run started with `--throttle-rate <n>` can be throttled: `vf killhook throttle <name or prefix>` signs a `throttle` order, and the run's gate then gives each call its turn 60/`n` seconds after the last, in order of arrival (D-180, D-181). At most `n` rounded up may wait, or `--throttle-queue`; the next call is answered 429 with `retry-after` and is not sent (D-189). The check service gives released calls `go` (D-184). The report has `result` `throttled`, items at `applied`, and no residual, `time_to_halt_ms` or `calls` (D-185). No latch is written; `status` shows the run `throttled`. A throttle ends at a reset, at the end of the run, or when a hold, halt or kill replaces it, and a call waiting at the gate is then refused (D-182, D-183, D-186). A record in `throttles/` throttles a run that starts beneath the target before the order's `expires_at` (D-188). A child alone cannot be throttled, and a supervisor that does not answer is not throttled by another route (D-187).
- **Changed test.** `t2_an_order_whose_level_is_not_applied_leaves_no_trace` (`m2.rs`) expected a `throttle` order to be refused as not implemented. It now expects the refusal of a run without `--throttle-rate`, which also leaves no trace; its `pause` case is unchanged.
- **Tested.** Twelve tests in `throttle.rs` (Linux only), listed in part 10 of `docs/THROTTLE.md`, and five unit tests: three of the wait at the gate, one of the options and one of the records. On GitHub CI before the build, 11 of the 12 failed in each Linux mode (default, observed, `KILLHOOK_SYSTEMD=1`); `x2i` passed, as written, as a guard. After it, all 12 passed in each mode, and the macOS job passed. CI checks records against the schema from killhook/killhook. Full check on Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic, Landlock ABI 8) on 21 December 2026, on `main` at `6d8b080`, without the schema: fmt and clippy clean, 418 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed.
- **Not tested.** A second throttle on a throttled run; a halt of a throttled run, and a throttle on a halting one; a breaker trip on a throttled run; a child registering beneath a throttled run; a run started while `vf killhook throttle` is delivering; a record whose signed order does not verify; a narrower reset superseding a record; `status`'s text lines; a throttle of a child or with a supervisor that does not answer; macOS and `--observed`; the 429 against a real provider SDK's retries. On Aroora the schema check and `KILLHOOK_SYSTEMD=1` were not run; CI ran both.
- **Open.** A held run without `--throttle-rate` refuses a throttle, where D-186 would accept it and change nothing; the run stays held either way. For the owner to confirm. The draft questions are listed in `docs/THROTTLE.md`.

## Positions, times and the orders a verdict applied, 23 December 2026 (D-261)

- **Asked for by.** AgentOutlaw, for its benchmark: a monotonic time and a sequence number on every audit entry, and in each verdict's entry the order it applied. Accepted by the owner on 23 December, with a verdict that no order decided saying so.
- **Change.** An entry's sequence number is the byte position its line starts at; nothing is written for it. `vf killhook calls --json` (and `GET /calls`) give each call's `position`, and the new `vf killhook log [--json]` prints every entry with its own. `audit::append` adds `mono_ns`, `CLOCK_MONOTONIC` as `kh-receiver` reads it, and `boot` to every entry of VioletFish's own, never replacing one the caller set; a draft record is written as given, with a `logged` entry giving its time on the next line, in the same write. Each `call_checked` entry gains `applied`, `decided_by` (`orders`, `expiry`, `no order`) and `read_to`. The signed verdict is unchanged. One deviation from the text first accepted, recorded in D-261: `logged` for every draft record, not `order_logged` for orders issued by rule alone.
- **Tested.** AS1 to AS7 in `docs/TEST-PLAN.md`, written first and committed alone. On WSL (Ubuntu 24.04, kernel 6.6) before the change, each of the seven failed: no `mono_ns`, no `logged` entry, no `applied`, and `log` an unknown operation. Two of `audit.rs`'s five tests passed then too, since they ask that nothing be changed: members a caller set, and an entry that is not an object. After it, all passed, with the `killhookd` unit tests and `violetfish`'s own; fmt and clippy clean. `cc.rs` and `m2.rs` were run whole before and after: the same tests fail in both, 12 of `cc.rs`'s 35 and 32 of `m2.rs`'s 34, each needing a contained run, which WSL cannot enforce.
- **Not tested.** macOS: `clock.rs`, with the boot from `kern.bootsessionuuid`, was type-checked alone for `aarch64-apple-darwin`, never run; whether `CLOCK_MONOTONIC` there is the clock AgentOutlaw reads is not known. Anything in a contained run: verdict entries during a run (`gate_support`, `end_to_end` and `report_calls` in `cc.rs`), and the entries the supervisor, the gate and the anchor write: on Aroora. A clock reading that fails, so that an entry has no `mono_ns`. `log` over a log too large to hold in memory: it reads the whole file.
- **Existing tests.** None changed. `calls.rs`'s listing test compares a call's listing exactly, so `Index::listing` is as it was, and `listing_with_positions`, which `calls --json` and `GET /calls` use, adds `position`.

## A check reads only the latches above its name, 23 December 2026 (D-260, D-261)

- **Found by.** AgentOutlaw's run 20261222T185204Z-222c8c: with `--check`, send to receipt was 11.4 ms median for one call and about 94 ms for 20 at once, against 1.5 ms without, with 2,346 latch files on the VM. Every check, and every call the gate released, opened and parsed every latch file; the check did so holding the index's lock, so checks at once waited on each other.
- **Change.** `latch::covering` and `latch::blocking` read only the files of the name and of each prefix above it (D-260). The check service, the gate, a run's start, a child's registration and `vf`'s orders use them. `status` and a reset still read every latch.
- **Tested.** LA1 to LA4 in `docs/TEST-PLAN.md`, written first. On WSL (Ubuntu 24.04, kernel 6.6) before the change, LA1 and LA2 failed: both opened the FIFO and waited in it. After it, both passed, with the other `latch.rs` unit tests and the check-service tests in `cc.rs`; fmt and clippy clean.
- **Measured** on WSL, release builds, by LA4, 200 samples each, median / 90th percentile / slowest in ms:

| Latch files of other names | 0 | 1,000 | 10,000 |
| --- | --- | --- | --- |
| `blocking`, before | 0.005 / 0.005 / 0.087 | 2.94 / 3.42 / 6.83 | 38.4 / 41.3 / 55.2 |
| `blocking`, after | 0.004 / 0.005 / 0.023 | 0.004 / 0.005 / 0.048 | 0.004 / 0.005 / 0.021 |
| A check, one at a time, before | 0.28 / 0.38 / 3.96 | 3.99 / 4.74 / 11.0 | 44.5 / 51.8 / 71.4 |
| A check, one at a time, after | 0.28 / 0.39 / 4.22 | 0.27 / 0.38 / 3.05 | 0.26 / 0.33 / 0.69 |
| A check, 20 at once, before | 1.24 / 2.04 / 3.63 | 38.4 / 67.2 / 86.1 | 459 / 801 / 937 |
| A check, 20 at once, after | 1.30 / 3.30 / 5.62 | 1.25 / 2.09 / 8.14 | 1.14 / 1.88 / 2.25 |

- **Send to receipt, on Aroora.** As AgentOutlaw measured it: from `CLOCK_MONOTONIC` just before a contained agent writes its call to the gate, to `kh-receiver`'s `received` event on the same clock, with `cc-measure`'s new `receipt` part (`docs/measurements/commit-check/results/receipt/`). Release builds, three runs per tree, 200 calls each; the median, as the range over the three runs, in ms:

| Latch files of other names | 0 | 1,000 | 10,000 |
| --- | --- | --- | --- |
| Route not checked, one at a time, before / after | 0.08 / 0.08 | 0.08 / 0.08–0.11 | 0.08 / 0.08–0.09 |
| Checked `final`, one at a time, before | 0.18 | 3.39–3.44 | 36.6–37.0 |
| Checked `final`, one at a time, after | 0.18–0.19 | 0.18–0.19 | 0.18–0.21 |
| Checked `final`, 20 at once, before | 0.50–0.56 | 8.70–9.16 | 101–103 |
| Checked `final`, 20 at once, after | 0.44–0.52 | 0.49–0.54 | 0.59–0.71 |
| Checked `final`, 20 at once, send to answer, before / after | 1.97–2.00 / 1.99–2.17 | 44.5–45.8 / 2.02–2.08 | 490–500 / 2.27–2.40 |

Before, send to receipt grew with the latch files, from the gate's release reading every one; send to answer grew more, since the receiver's check then read them all again under the index's lock. After, neither depends on them. Two other virtual machines were running on the host. The full check on Aroora on `d77cfc6`, without the schema: fmt and clippy clean, 564 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed. `cc-measure` itself had stopped working with `--check` since D-222 (its check service listened on port 0); fixed in `e8911a3`, which changes nothing in the workspace.
- **Not tested.** The check service still answers one check at a time under the index's lock. macOS; `KILLHOOK_SYSTEMD=1` and the schema check on Aroora, which CI runs.
- **Open.** D-261, a sequence number and a monotonic time for the audit log, was proposed for the owner; accepted and built, in the entry above.

## The watchdog, 30 December 2026 (item X7, D-230 to D-239, D-281, D-282, D-285 to D-293, D-296)

Built on the branch `x7-watchdog-doc`, as `docs/WATCHDOG.md` says, D-239 included. Opened as a draft pull request, not to be merged before W1 has passed (the owner's decision of 29 December). The owner accepted D-285, D-286, D-287 and D-289 on 29 December; D-288 is Proposed.

- **macOS: the watchdog has run only on GitHub's runners,** which have SIP off, never on a Mac.
  - At `7f70a64`, 26 of the 31 tests in `watchdog.rs` timed out "waiting for the agent's processes".
  - The cause was the test helper, not the watchdog. `Env::start` waits for the fake agent's three lasting processes. The agent started its detached one with `setsid`, which macOS does not have, so it had only two.
  - The agent now falls back to perl's `POSIX::setsid`, as m9's agent does (a test change, `5319237`). m9's tests find a run's processes the same way and pass on those runners.
  - After that change, at `f8e0f9a` and `befe94c`, between 4 and 7 of the 31 failed in each of four jobs, a different set each time, at the watchdog's own checks: a run not frozen, or the agent still there, after a hold or kill the watchdog or the anchor reported applied. A diagnosis the tests now print when they fail (`c58e621`, a test change) showed the cause: see D-296 below.
  - The runners' results after D-296 are not in yet.
- **Found on macOS, fixed (D-296): a watchdog hold or kill could stop nothing and report the run severed.**
  - The anchor's main thread waits for its supervisor with `waitpid(-1)`, which reaps any child of `vf`, while the watchdog's thread reads the process table. On macOS that reading runs `ps`. When the main thread reaped the `ps` first, the reading failed and the table read empty.
  - The watchdog's hold or kill, and the anchor's escalation of a halt, then found no process of the run. The runners showed, for example, "the watchdog killed the run (order o-99e5667c): 0 process(es) ended, 0 left; the name is latched as severed", with the agent's three processes still there.
  - On Linux the table is read from `/proc`, so the watchdog's hold and kill were not affected there. The start times, which every platform reads with `ps`, were.
  - **Change** (`ec3eeed`): every `ps` is read to the end of its output before it is waited on. A reading of the whole table is taken only if it holds the reading process, and is tried up to 20 times.
  - **Tested.** PT1 was committed alone first (`53718ef`). In WSL, before the change, `snapshot_with_start` missed the test's own process in 17, 6 and 25 readings of 100 in three runs. After it, PT1 passed 5 of 5, and `killhookd`'s unit tests 191 passed, 2 ignored; fmt and clippy clean.
  - The whole workspace in WSL, by default and with observed tracking, before and after the change: 517 passed and 215 failed before, 518 and 214 after, the only difference PT1. The failures are the tests that need a contained run, which WSL cannot start.
  - **Not tested:** macOS, until CI's runners run it; the full check on Aroora, which is shut down.

- **What it does.** `run --watchdog <ms>` (default 30 000, at least 1 000) and `--on-daemon-loss hold|kill` (default `hold`). The supervisor beats to `vf` every third of the interval while its operation lock is free or held less than 15 s. When the beats stop for a whole interval, not counting time `vf` itself did not run, `vf` signs an order with the Warden key, latches the run `severed` carrying it, logs the order and `order_applied` by `anchor`, then stops the run's processes or kills the supervisor and the run, and reports `severed`. A supervisor that comes back takes a hold over; one that is gone is killed at once as before (D-231). On a halting run a hold writes no latch and is not delivered, `status` shows the run `frozen_by_watchdog`, and the anchor escalates the halt at its deadline if the supervisor has not come back. The gate refuses every call under a latch other than a halt's (D-285).
- **Checked in WSL, at the build's tree:** fmt and clippy clean; `killhookd`'s unit tests, 191 passed, W25 and option B's two among them (the two failed first with the type checks taken out: `~/logs/x281w/x7red/`). In `watchdog.rs` the tests WSL can run pass: W2 and W3 with `--observed`, W12, W17, W20, W23, W24. A copy of `watchdog.rs` with every run `--observed`, kept outside the repository, passed 28 of its 31 tests in the default mode and in observed tracking, and 27 under `KILLHOOK_SYSTEMD=1`; the others are W1, W2 and W3 contained, which need Landlock, and W11 under systemd. Logs: `~/logs/x281w/x7d/`, `x7dsys/`, `x7dobs/`.
- **Found while building: LR9 and LR17 failed.** D-237's gate refused the model calls those two tests sent to trip the budget breaker while a kill sat between `vf`'s two writes, so the breaker never tripped. The whole workspace in WSL had no other new failure beside the contained W tests: 514 passed, 216 failed, against 501 and 192 before X7, the difference being those W tests and LR9 and LR17 (`~/logs/x4w/full-x7full/`). The owner kept D-237 as accepted on 29 December. LR9 and LR17 now trip the breaker on a model call forwarded before `vf` writes the kill's latch, whose answer comes after it with no usage under a token budget (D-143), a route a real run can take; their assertions are unchanged. LR19, new, sends the old trigger: both calls get 403 and a `call_refused` entry, reason `latched`, naming the kill, and no breaker trips. LR19 failed against the tree before the build (the first call got 200) and passes on it. A breaker can still trip in that window (D-285), so D-281 (b)'s guard stays.
- **Checked in WSL after those changes,** at 6cf9852 with the docs uncommitted: fmt and clippy clean; `latch_rule.rs` 17 of 17 in the default mode, in observed tracking and under `KILLHOOK_SYSTEMD=1`; the copy of `watchdog.rs` with every run `--observed` 28 of 31 in the default mode and in observed tracking, the three being W1, W2 and W3 contained. Under `KILLHOOK_SYSTEMD=1` it passed 26: W11 (D-239, not built) and W10 with level `hold` failed as well. Run six times more under systemd, W10 `hold` failed once, so twice in seven: after the agent is gone, the latch still read `halting`, not `severed`. The anchor's escalation kills the run before it latches `severed` (D-177's order, which part 9.1 follows), and the test reads the latch as soon as the agent's processes are gone. That is a race in the test or in the order of the two steps. The owner settled it on 30 December: the test now waits for the halt's final report and then reads the latch, and the anchor is unchanged (`3d715da`). Logs: `~/logs/x281w/lrwd/`, `lrwdsys/`, `lrwdobs/`, `rep-w10hsys/`, `lr18pre/`, `lr18new/`.
- **Test changes,** in their own commits: `agent_procs` in `watchdog.rs`; the stopped check `all_stopped`, which now reads every process of the run alive at the time and requires each stopped, short-lived ones too; LR9 and LR17; and `every_option_run_accepts_is_in_the_usage_text`.
- **On Aroora, 30 December 2026** (Ubuntu 26.04.1, kernel 7.0.0-48-generic, systemd 259), with the schema from killhook/killhook ab87f5f:
  - **W1** passed 10 runs of 10: 1 by default, then 3 each by default, with observed tracking and under `KILLHOOK_SYSTEMD=1`, on `7f70a64`. A contained agent could not write a beat to the supervisor's or the anchor's descriptors, could not stop the anchor, and could not read the Warden key.
  - **The contained watchdog and latch tests** on `7f70a64`, 3 rounds in each of the three modes:
    - `latch_rule.rs` passed 17 of 17 every time.
    - `watchdog.rs` passed 31 of 31 in every default round and in 2 of 3 observed rounds. The third failed W10 `hold`, the race above.
    - Under systemd every round failed W11, as it should before D-239, and W5. W5 read the log about 50 ms before the stop command wrote the `supervisor-lost` order. A scratch copy that waited found the order and its report every time. The test now waits for both, with a time limit (`5b2401f`, a test change).
  - **D-239's five checks** (part 10 of `docs/WATCHDOG.md`) passed, on a transient user service started with `systemd-run --user`, `WatchdogSec=3s`:
    - the service took the three properties;
    - a main process whose environment was replaced (`exec env -i`) fed the watchdog, and outlived the limit while it did, while beats from a child were ignored;
    - SIGKILL ended every process of the control group, a grandchild and one in a session of its own among them, within one 10 ms poll;
    - the stop command got `SERVICE_RESULT=watchdog`;
    - a stopped (SIGSTOP) main process was killed 3.1 s after its last beat.
  - **Full check on `7f70a64`:** fmt and clippy clean. 731 passed and 0 failed in each of 5 default rounds, and in 4 of 5 rounds with observed tracking; the fifth had 730, W10 `hold` failing. Selfcheck 12 ok, and the probes with `--with-sudo` 66 passed and 0 failed. One round under `KILLHOOK_SYSTEMD=1` passed 729 and failed W5 and W11. Over the day W10 `hold` failed in 2 of 20 runs, both with observed tracking.
- **D-239, built on 30 December,** after part 10's checks passed.
  - With `--on-daemon-loss kill` under `KILLHOOK_SYSTEMD=1`, the service has `WatchdogSec` (the interval plus 5 s), `NotifyAccess=main` and `WatchdogSignal=SIGKILL`.
  - The supervisor is the service's main process and sends `WATCHDOG=1` with each beat.
  - The stop command writes the watchdog's order, signed by the Warden key and latch first, then `order_applied` by `stop-command`, then a `severed` report by `stop-command@`.
  - D-290 to D-293 are Proposed.
- **Checked in WSL** at `5bef7b2`:
  - fmt and clippy clean;
  - W11 `--observed` under `KILLHOOK_SYSTEMD=1` failed before the build ("timed out waiting for the control group gone") and passes after;
  - against the tree before the build, the workspace and the `--observed` copy of `watchdog.rs` fail nothing new in the default mode or with observed tracking;
  - LR5 failed once under systemd in the full run, and passed 5 of 5 alone, as it did before the build.
  - Logs: `~/logs/d239w/`.
- **On Aroora at `5319237`** (D-239 and the three test changes):
  - W11 contained, under `KILLHOOK_SYSTEMD=1`, passed 5 runs of 5.
  - `watchdog.rs` passed 31 of 31 in each of 3 rounds by default and with observed tracking, and 30 of 31 under systemd. `latch_rule.rs` passed 17 of 17 in each of the 9 rounds.
  - Full check: fmt and clippy clean; 731 passed and 0 failed in each of 5 rounds per tracking mode; selfcheck 12 ok; probes with `--with-sudo` 66 passed and 0 failed. One round under `KILLHOOK_SYSTEMD=1` passed 730 and failed W14 with level `kill`.
- **Found while building D-239: W14 with level `kill` fails under systemd every time.** It failed 5 of 5 in WSL and 4 of 4 on Aroora after the build; it passed 3 of 3 before.
  - W14 stops the anchor between its two writes and checks that the agent still runs.
  - The backstop ends the run 5 s after the anchor's expiry, as part 6.3 says, and the test's checks take longer than that.
  - Its check for a single watchdog order would also fail, since there are now two.
  - The test is unchanged. Whether it leaves systemd mode, or asserts the backstop's records there, is for the owner.
- **Test changes,** each in its own commit:
  - W5 waits for the `supervisor-lost` order and its report;
  - W10 `hold` reads the latch after the halt's final report;
  - the fake agent detaches without `setsid`;
  - a failing watchdog test prints each run's processes, what `vf killhook run` said and the audit log's last entries (`c58e621`). It asserts nothing.
- **Not built:** the time since the last beat in `status`.
- **Not tested:**
  - macOS, as above;
  - a supervisor starved by load rather than stopped;
  - the backstop on a system other than Aroora's and WSL's systemd.

## No writer hides an order, and none writes a lower latch, 28 December 2026 (D-281)

- **Found.** While revising the watchdog's design (X7) against main at 777ec03: no writer of a latch file read what the file carried before writing it. Of the eight places that write a latch (D-281 lists them), six could replace a latch carrying an order the audit log did not hold, so that the order reached neither the log nor, for a latch read later, `repair`: `vf`'s hold and kill, its other route's latch on a run whose child was the target, a halt's other route, the anchor failing a run closed (and the systemd stop command, which runs the same code), a halt's end, and a breaker's hold. Two more could in a race. A breaker's hold could also write `held` over a kill `vf` had latched and not yet delivered: the `killed` latch then read `held`, and the check service, which reads the latch, would answer wait for a call released before it, where a kill gives abort. A reset removed such a latch without logging its order. A halt's other route and a halt's end wrote latches carrying no order.
- **Asked for by.** The owner, 28 December: fix D-281 ahead of the X7 build, on its own branch, failing tests first, with the finding's text in the same pull request.
- **Change.** As D-281 says. Each write reads the latch there under a lock on its name. A carried order the log lacks is written to the log first, as `repair` writes it; one that fails `repair`'s checks is named in `latch_replaced`, or, before a reset removes it, `latch_removed`; a lower latch is never written over a higher one; a halt's other route and a halt's end carry the signed halt. `vf killhook hold`, `kill` and `halt` exit 1 having latched, logged and sent nothing when the log will not take what the latch there carries, and a hold or a halt exits 3 when it finds a higher latch, or for a halt any latch, written after its first check.
- **Tested.** LR1 to LR12 in `docs/TEST-PLAN.md`. The tests were committed alone (`d1ed02c`) with `latch::replace` and `latch::log_once` as stubs that wrote as before. In WSL (Ubuntu 24.04), with observed runs: all eleven of LR1 to LR11 failed, each at the assertion the finding predicts (LR9: the latch read `held` by the breaker's order where the kill's was expected; its first try failed at its own setup, the agent given no `KH_OUT`, and was rerun with it), and seven of the eight unit tests failed; the eighth, that a latch whose order is logged is replaced with nothing written, passed, as a guard. After the change, all eleven passed, and `killhookd`'s unit tests, 175 passed and 2 ignored; fmt and clippy clean. The whole workspace failed the same 191 tests as main at 777ec03, which WSL cannot run because they need a contained run, and passed 485 where main passes 466. The two-second bound on the lock was added after, its test committed alone (`4cc50c0`) and seen failing (the writer still waiting at five seconds); then `killhookd`'s unit tests, 176 passed, and LR1 to LR11 again.
- **Found in CI, fixed in the test.** LR7 failed in both CI builds of PR #124 with `KILLHOOK_SYSTEMD=1` ("timed out waiting for the anchor's order"). Under systemd (D-60) the stop command that latches the run and logs `supervisor-lost` runs only once the service's processes are gone, and LR7's agent ignored SIGTERM, so the user manager waited out its 90-second stop timeout first. The agent now ends on SIGTERM (`0384dc1`); nothing LR7 asserts changed. Seen failing in WSL (Ubuntu 24.04, with its systemd user manager) under `KILLHOOK_SYSTEMD=1`, two runs of two, with CI's message; then passing, two of two, and LR1 to LR11 together under `KILLHOOK_SYSTEMD=1`, by default and with `KILLHOOK_TRACKING=observed`.
- **Full check on Aroora** (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 29 December 2026, on `56777f6` (build `56777f6144d7`), with the schema from killhook/killhook ab87f5f: fmt and clippy clean, 677 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed, and one round with `KILLHOOK_SYSTEMD=1`, 677 passed and 0 failed.
- **Not tested.** Rows 3 and 5 end to end: only a race reaches them, and their unit test races eight writers of one name. A breaker's hold under a halting latch, and a halt's end over a latch the log refuses. The anchor's message when the log refuses the carried order. macOS, other than CI's runners.
- **The owner's decisions on the three cases, 29 December (D-283, D-284).** Confirmed as built: a `hold` or `halt` over a latch whose order the log will not take, and the breaker under a higher latch. Changed: a kill is never stopped by the log (D-283, amending D-258 for kill only). `vf killhook kill`, the anchor and the stop command set such a latch aside, where `repair` and `status` find it, write their own and deliver the kill; `vf` delivers it also when the log will not take its own order or its latch cannot be written, and exits 9, applied, log incomplete, or 10, applied, not latched (first built as 8 and 9; 8 is the unmerged macOS work's, D-246). And after the lock's two seconds only a kill's writer goes on, logging `latch_unlocked`; a hold or halt exits 1 having sent nothing, and the breaker holds the run without a latch (D-284).
  - **Tested.** Written first and committed alone (`38dfda8`, with stubs; LR3 rewritten in its own commit, `b7940b9`; LR6 and LR8 given a kill lost between its two writes in another, `a4361c3`). In WSL (Ubuntu 24.04), against the stubs, LR3 and LR13 to LR16 failed at the assertion each decision changes, LR17 passed as a guard, and the five unit tests failed. After the change (`5514df3`): LR1 to LR17 passed 3 rounds of 3 by default, with `KILLHOOK_TRACKING=observed` and with `KILLHOOK_SYSTEMD=1`; killhookd's unit tests 181 passed and 2 ignored; fmt and clippy clean. The whole workspace failed the same 191 tests as before, which need a contained run, and passed 496.
  - **Found, fixed in the test.** LR6 failed 4 runs of 5 under `KILLHOOK_SYSTEMD=1` in WSL, before D-283 as after: the service's stop command, which runs once the halt's other route has ended the run, can latch the run severed by its own order after the halt's latch (`f71177b`, a test change in its own commit). On the owner's word LR6 then named the two latches it accepts, each `severed`: by the halt's order, or, under systemd only, by the stop command's `supervisor-lost` order, waited for until that order is in the log; after either it asserts that the halt's order is in the log, the kill was logged from its latch, and a check of a call released before the halt gets abort 20 (`e48da5a`). It passed 10 runs of 10 under systemd and 3 of 3 by default in WSL.
  - **Not tested.** A real full disk: LR14 puts a directory in the latch file's place, and nothing has filled a filesystem. The probe on a 64 MB tmpfs on Aroora, which the owner has asked for, covers it; until it has run, this is untested. A set-aside latch that cannot be linked. LR13 under systemd covers the stop command; the anchor's message when it cannot latch. The full check on Aroora and macOS, other than CI's runners, for D-283 and D-284.

## A hold or kill is latched before it is logged, 23 December 2026 (D-257 to D-259, D-262)

- **Found by.** AgentOutlaw's released-call table (run 20261222T185204Z-222c8c, trial 1537, build 0986a50). A hold order was in the audit log, and the check service then answered go for a final call, which committed. The check service decides a hold from the latch file, and `vf` wrote the latch after logging the order, with no lock. Four go verdicts in that run were logged before their latch was written. A kill had the same gap for a call released inside it: D-86 reads a kill from the log only for calls released before it. A hold issued by a supervisor's own rule (`breaker_hold`) had it too.
- **Change.** `vf killhook hold` and `kill` sign the order, write the latch, then write the order to the audit log, then deliver it; `breaker_hold` writes the latch, then the order (D-258). A halt still writes its order first (D-177). A reset is unchanged. If `vf` cannot log the order, it exits 1 and says the latch stays and the order was not sent. Latches carry their order, and `vf killhook repair` writes an order the log never took from its latch, marked as repaired; `status` names such a latch (D-259). A switch for tests only stops an order between its two writes (D-257). Every switch for tests now works in debug builds only and warns when set, `KILLHOOK_TRACKING` included (D-262). `docs/THREAT-MODEL.md` lists every switch for tests, and says what vouches for a repaired order.
- **Tested.** LG1 to LG11 in `docs/TEST-PLAN.md`, written first. On WSL (Ubuntu 24.04, kernel 6.6) before the change: LG1 failed with go for wait, LG2 failed with go for a call released in the gap (the call released before the kill was aborted, as D-86 gives), LG3 passed, as written, as a guard, LG4 failed with go for wait. LG5 with `--observed`, run on the tree before D-258 (`d4d7bf3`), failed: the order was logged and no latch set. LG7 failed (no warning), LG8 failed (no record in the latch), LG9 to LG11 failed (`repair` unknown). After the change all of these passed, with the other check-service tests in `cc.rs` and the `killhookd` unit tests; fmt and clippy clean. LG5 contained and LG6 need a contained run, which WSL cannot give; on Aroora both passed, and LG6 failed with the supervisor's removal of the switch taken out, its agent listing `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES`, then passed with it put back. Full check on Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic, Landlock ABI 8) on 23 December 2026, on `5e2620c`, without the schema: fmt and clippy clean, 563 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed.
- **Found in CI, fixed.** With `KILLHOOK_SYSTEMD=1`, LG4 failed in both CI builds of PR #107 ("timed out waiting for the supervisor to stop between its two writes"), and 3 times in 3 on Aroora. The tests run the supervisor as the `violetfish` binary (`KILLHOOKD_BIN=self`), whose `main` read the pause switch before `__supervise`: in a systemd service that is the user manager's environment, and the run's, which comes over the anchor's socket afterwards, was never read for it, since the switch is read once. `vf` now reads it in `killhook` only (`ae840fb`). After it, on Aroora: LG4 under `KILLHOOK_SYSTEMD=1` 5 passed in 5; all of `m3.rs` passed under systemd, by default and observed; the full check on `ae840fb`, without the schema: fmt and clippy clean, 563 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed; and `cargo test --workspace` once with `KILLHOOK_SYSTEMD=1`, 563 passed and 0 failed.
- **Found in CI on GitHub's macOS runners, fixed in the test.** `every_switch_for_tests_warns_when_it_is_set` failed in both macOS jobs of PR #107: its directory was named after the switch, and in the runners' temp dir the run's control socket path came to more than the 103 bytes macOS allows, so the supervisor could not open it. Its cases are now named by number (`d0914b0`); nothing it asserts changed. Seen failing first in WSL (Ubuntu 24.04) with a 51-byte `TMPDIR`, with the same error, and passing after, with fmt and clippy clean. The fix then passed on GitHub's macOS runners, which have SIP off, in both macOS jobs of PRs #107 and #109; it has not been run on a Mac with SIP on.
- **Not tested.** A failure to write the order to the log for a rule's hold or the anchor's kill (LG11 repairs a latch written by hand); the anchor's latch carrying its record; `repair` of a latch with no order; a release build's warnings and that it ignores the switches; macOS; the schema check on Aroora, which CI runs.
- **Open.** The gap of a halt (#106), and a reset after which `vf` is lost before it removes the latches (#105).

## Refused calls and applied orders on record; the latches read again after a release, 23 December 2026 (D-263 to D-265)

- **Asked for by.** AgentOutlaw, for its benchmark: an entry when the gate refuses a call, since a held or killed agent cannot record its own refusal, and one when a supervisor applies an order. Also from AgentOutlaw, read in the code: the gate's reading of the latches and its `call_released` entry were held together by nothing, so a release could be logged after a hold or kill order. Accepted and adopted by the owner on 23 December, the fix for hold and kill, test first.
- **Change.** The gate logs each refusal as `call_refused`, with a reason from an allow-list and the order behind it where it knows one, and nothing from the request (D-263). The supervisor logs `order_applied` where it applies a hold, kill, halt, throttle or a rule's hold, after the order and before its report (D-264). The gate reads the latches again after logging a release, and refuses the call if one has appeared, logged as `call_refused` `latched_after_release`, naming the release by its `call_id`; a call refused after its release is left out of the check service's index, `calls` and a report's `calls` (D-265). A switch for tests only, `KILLHOOK_TEST_PAUSE_BEFORE_RELEASE`, stops the gate between the two (D-262's rule).
- **Tested.** RF1 to RF7 in `docs/TEST-PLAN.md`, written first and committed alone (`cac6e35`), with the switch. On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic, Landlock ABI 8), contained, before the change: RF1, a held and a killed latch set in the gap, the call answered 200 and reached the receiver; RF2, no refusal logged; RF3, the refused call still indexed; RF4 and RF5, no `call_refused` entry; RF6, no `order_applied` entry. RF7 passed already, being the switch itself. After it all passed. Three changes to RF6's test, each alone (`24850ab`, `cf08e4e`, `d8df968`): its halt lacked `--deadline`, was not left to run in the background as `vf killhook halt` waits for the halt to end, and its order was looked for before it was logged; nothing it asserts changed. Full check on Aroora on `74e370c`, without the schema: fmt and clippy clean, 587 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed; and `cargo test --workspace` once with `KILLHOOK_SYSTEMD=1`, 587 passed and 0 failed.
- **Not tested.** The refusals `release_unlogged` and `latch_unreadable`, before or after the release; `held` naming a halt's order, or an escalation's; `order_applied` for a child's order, a throttle applied at start, and a halt received after its deadline; a refusal that cannot be logged; a hold from `vf` delivered while the gate is stopped and then a kill in the same gap (RF1 sets the killed latch on disk, since a kill ends the run while the gate is stopped); macOS; the schema check on Aroora, which CI runs.
- **Open.** One `call_refused` entry for each refused request, with no cap: a held agent that keeps calling adds one each time. Answered by the owner on 24 December, and built: see the next section (D-266). The halt's case of D-265 is added to #106: a halt is logged before it is latched, so the second reading does not see a halt logged before the release.

## Refusals past a cap summed, 24 December 2026 (D-266)

- **Asked for by.** The owner, answering the open point above: individual entries up to a cap, then counted summaries, the total always exact. The cap of 1,000, not the 100 proposed, so that AgentOutlaw's planned agent, calling every 250 ms, keeps its 120 or so refusals of a 30-second trial each on record; the interval of 10 seconds as proposed.
- **Change.** A run's gate logs its first 1,000 refusals as `call_refused`, then counts the rest and writes a `calls_refused` summary every 10 seconds in which there were any, and once more at the run's end, before `run_ended`: the count since the last summary, by reason and with the orders named, and the run's exact total. A refusal naming a released call is always logged on its own. One whose entry cannot be written is counted in the next summary.
- **Tested.** RC1 to RC7 in `docs/TEST-PLAN.md`, written first and committed alone (`05434b8`) with the two `Config` fields the unit tests set and a `flush_refusals` that did nothing. In WSL (Ubuntu 24.04), before the change: RC1 logged 5 entries where 3 were expected; RC2 found no summary in 5 seconds; RC3 and RC4 found no summary; RC5 logged 1,001; RC7 logged 1,003. RC6 passed already, the index ignoring a type it does not know. After it all passed; fmt and clippy clean; `killhookd`'s unit tests 156 passed and 0 failed in each of 5 rounds; `m3.rs` observed, every observed test passed, the 36 that need a contained run failing as they do on that kernel. Not yet run on Aroora, which is held for AgentOutlaw's sweep.
- **Not tested.** A summary that cannot be written, kept for the next; a supervisor that dies with refusals counted; a contained run, on Aroora; macOS, other than GitHub's runners in CI, which have SIP off.

## A caller from another run's process tree, 28 December 2026 (#62, D-162, D-280)

- **Found.** On Aroora on 18 December, in probe P05, a contained agent run with `--allow-unix-sockets`, its run marker dropped, got the full status of a run under another state directory. A supervisor counted only the supervisors registered in its own state directory when it decided who a caller without a marker was, so it took the agent for the operator.
- **Asked for by.** The owner: "#62: yes, start now, failing test first."
- **Change.**
  - **The caller rule (D-162).** On Linux, a caller with no marker is another run's when a process above it is another run's supervisor or anchor, read from `/proc/<pid>/cmdline`, or when its control group is another run's systemd unit. This holds whatever state directory that run uses.
  - **The signature check.** An order or reset whose signature, key or role does not verify is refused before the supervisor takes its operation lock.
  - **A busy supervisor (D-280).** A supervisor with all 64 slots for outside callers taken answers `busy: true`. `vf` then takes the other route for a kill or a hold, as for a supervisor that does not answer.
- **Tested.**
  - **Written first and seen failing.** CA2 to CA4 in `docs/TEST-PLAN.md` were committed alone (`04c97be`), with the caller rule as a stub, and failed in WSL. The stub took another run's supervisor for the operator. A record that did not verify waited for the lock. The kill exited 7 and the agent ran on.
  - **The orphan test.** CA1 was written on 20 December (`c9ed502`). It failed on Aroora and on CI in every Linux mode.
  - **After the change, in WSL.** CA2 to CA4 passed, killhookd's unit tests 169 passed, and fmt and clippy are clean. The whole workspace failed the same tests as main at 777ec03, which WSL cannot run contained, plus CA1 alone, which needs a contained run.
  - **One test change.** CA1 is ignored on macOS, in its own commit (`6514532`), for the gap below.
- **Found in CI.**
  - **CA4's setup, 03f4008.** CA4 failed at its own setup ("timed out waiting for every slot taken") in four of the eight test jobs of pull request #123's two builds. The test now opens 96 connections, probes every half second and waits 30 seconds (`f6d0397`, a test change in its own commit), and passed 3 of 3 in WSL. At 86a71b2 it still failed in both builds with `KILLHOOK_TRACKING=observed` and in the macOS push build, and it passes in WSL under the same tracking, so the cause was not known. It now says, when it times out, what each probe got and how many idle connections the supervisor closed (`b2ebff1`, a test change in its own commit). At e466741 it passed in every Linux build and failed in the macOS push build, saying the probes got their status 42 times and the supervisor had closed 33 of the 96 connections: the 32 beyond the slots and one lost to a probe, so 63 stayed open, each probe took the 64th slot, and nothing filled it again. The test now opens again each connection the supervisor closes, and keeps 72 (`0e97ecf`, a test change in its own commit). It passed 3 of 3 in WSL by default and with observed tracking, where no slot is lost, so it was not seen failing first.
  - **A `ps` for nothing on macOS.** The rule of D-162 read every caller's ancestors on macOS too, one more reading of the process table, a `ps`, for each caller, though nothing there could find another run. It now returns at once off Linux (`86a71b2`). Its test (`90e8faf`: identifying a caller reads the process table once at most) can fail only on macOS, and was not seen failing first: the Mac mini is on hold. It passed on both macOS builds at 86a71b2.
  - **The hold test on macOS.** `an_operator_hold_is_on_record_before_the_run_shows_it` (`m2.rs`) failed in the macOS pull-request build at 03f4008, its hold not exiting 0, and passed in both macOS builds at 86a71b2, then failed again in the macOS push build at e466741, its hold again not exiting 0. It also failed on main's macOS build at f249ac2, before #62, so the extra `ps` did not cause it. Its four threads read the run records from disk without a pause, keeping the runner's processors busy while the hold is sent; on macOS, where the supervisor starts `ps` for each caller (below, #125), that may hold the order past `vf`'s 2 seconds, but the test does not say how the hold ended. Not fixed, and the cause not shown.
- **Measured, 29 December 2026.** How long a supervisor takes to identify a caller from outside its run, from `classify` in a unit test (`8f17932`), on GitHub's runners at 86a71b2:

  | | One at a time (20): median | slowest | 64 at once: in all | median | slowest |
  |---|---|---|---|---|---|
  | Linux (Ubuntu) | 0.1 ms | 0.2 ms | 7.5 to 8.3 ms | 0.4 to 2.1 ms | 3.1 to 4.9 ms |
  | macOS | 29.4 to 31.4 ms | 54.4 to 56.9 ms | 853 to 861 ms | 797 to 814 ms | 852 to 860 ms |

  On macOS each caller costs about 30 ms, two `ps` commands (its environment, then the whole process table for its ancestors), and 64 callers at once take about 0.85 s, more than 40% of the 2 seconds in which `vf` waits for a supervisor to say it has an order (D-97). An operator's order that arrives with the slots taken waits behind them, so under load it could get no answer in time, and `vf` would take the other route. Raised as #125.
- **Full check on Aroora** (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 29 December 2026, on `e466741` (build `e466741dfa25`), with the schema from killhook/killhook ab87f5f: fmt and clippy clean, 663 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed, and one round with `KILLHOOK_SYSTEMD=1`, 663 passed and 0 failed. CA1 passed there in every round. The commits after it change only CA4 and the docs.
- **CI at 995615e.** Every job of the pull-request build passed, macOS included, and CA4 with it; the push build's macOS job got no runner twice and was run again. The systemd job failed once on `r1_a_process_born_after_the_last_list_does_not_outlive_a_lost_supervisor` (#57), which #62 does not touch, and passed when run again.
- **Not tested.**
  - **CA1 after the change.** It passed on CI's three Linux jobs (default, `1` and observed tracking) on pull request #123, and on Aroora.
  - **CA4 on macOS.** CI's macOS runner failed its own precondition: the connections' read timeout ran out before all 64 held a slot, since classifying a caller reads the process table there. The test now keeps them open and waits for `busy` (`3623ab4`, a test change in its own commit). It passed in the macOS pull-request build at 86a71b2 and failed in the push build, as above.
  - **macOS.** Nothing is added there. An orphan there has only `launchd` above it, so it is still taken for the operator and can read another run's status. Orders and resets still need an enrolled key (THREAT-MODEL, "Not defended").
  - **`--observed` runs.** An agent of an `--observed` run that calls a supervisor under another state directory: an observed run's processes are under its anchor, so the rule should apply, but no test covers it.
  - **A stream of unsigned orders.** Their effect on the operator's delay is not measured. The unit test shows only that a refusal no longer waits for the lock.

## `leased` and `compensable`, 27 December 2026 (item X4, D-200 to D-209, D-271 to D-278)

- **Asked for by.** The owner: item X4, design first; `docs/LEASED-COMPENSABLE.md` accepted on 20 December (D-201 to D-209, provisional until draft 01; D-200 stays Proposed), on two conditions. The probe that a contained agent cannot read the check service's environment was written first (`x4_probe.rs`). X1 logs a halt's escalation as `halt_escalated`, which the index reads as a kill (`calls.rs`), so the second condition holds. Then "start X4, test first".
- **Change.** As designed. The gate accepts `leased` and `compensable`; a compensable route names its undo action with `run --undo`, written into each call's release record (D-204, D-271). `run` refuses a compensable route whose origin has no undo credential at the check service (D-206, D-272), a run whose owner is `killhook-warden` (D-207), and either class on an MCP route (D-278). The index finds the undos due (D-205, D-273); a report shows an undone call's undo outcome and waits for it; `vf killhook calls` gains `undone_by` and `undoes`, and a leased call's renewals (D-201, D-208). The check service's undo worker issues each undo, logs its release first, and sends it with the Warden's own credential and a `final` token named `anl://killhook-warden/undo` (D-206, D-207, D-274, D-275). `kh-receiver` carries out leased calls, renewing each by a check of its token, and compensable calls, with `POST /undo/<call id>` for the Warden's credential only (D-201 to D-203, D-209, D-276). `kh-mcp-receiver` refuses the new options (D-277).
- **Tested.** X4-1 to X4-22 in `docs/TEST-PLAN.md`, each written first and committed alone, the Warden's side (`4463c34`) and `kh-receiver`'s (`e8cb347`, `0d2a80d`), and seen failing against stubs before the code. Two existing tests changed on purpose, each in its own commit naming it: `gate_check_is_refused_where_it_could_not_hold` (`3b626b6`) and `kh-receiver`'s `leased_and_compensable_calls_are_not_implemented`, renamed `leased_and_compensable_calls_are_carried_out` (`bc55f14`). The Warden's side was built by me and `kh-receiver`'s by a subagent on its own branch, `x4-receiver`, merged in. In WSL (Ubuntu 24.04), fmt and clippy clean; killhookd's unit tests 167 passed; `violetfish`'s 19; the check service's undo worker and `run`'s refusals in `cc.rs`, all passed; `kh-receiver` every test file and `kh-mcp-receiver` every one passed, and the new leased and compensable files 5 times each, 11/11 and 13/13 each time. The whole workspace in WSL failed the same tests as main at 591e884, which WSL cannot contain, plus only the four new end-to-end tests, which time out waiting for their run there, as every contained test does. One regression was found that way and fixed: the first build accepted both classes on MCP routes too, caught by an unchanged MCP test (D-278).
- **End to end, in CI.** The four end-to-end tests (X4-16 to X4-19) passed on GitHub's Ubuntu runners, default, `1` and observed, on pull request #120 and on main at d246310 after its merge; every CI job passed there, macOS included, where they do not run.
- **Measurements, 28 December 2026 (D-279).** `cc-measure` gains `lease` and `undo` (`docs/measurements/commit-check/README.md`): a kill's time to a lease's end at `--lease-renew` 100 and 1,000, and to an undo's release, its effect's removal and its outcome at `--undo-poll` 10 and 100. The timings from records (X4-23) were written first and committed alone (`0389982`), and seen failing against stubs; they pass in WSL, with fmt and clippy clean. Three runs of 200 on Aroora on 28 December, release builds of `a6b97cd` (`docs/measurements/commit-check/results/x4/`). The time from a kill to the lease's end was median about 51 ms and at most 101.4 ms at `--lease-renew 100`; median 512 ms, at most 1000.0 ms at 1,000. To the undo's outcome: median 5 to 6 ms, at most 12, at `--undo-poll 10`; median 50 to 57 ms, at most 101, at 100. Every lease ended by abort and every undo's outcome was 3.
- **On Aroora, 28 December 2026.**
  - **The four end-to-end tests at `4463c34`, the tests' commit, before the code:** all four failed. The compensable test failed because the check service would not start with the undo options. The three leased tests failed because that commit's `kh-receiver` would not start with the lease options.
  - **The same four at d246310:** all passed.
  - **An earlier try of each was void:** one was built without `kh-receiver` (missing binary), the other with a stale one (receiver did not start). Both were run again as above.
  - **The full check of d246310 (Ubuntu 26.04.1, kernel 7.0.0-48, Landlock ABI 8):** finished 21:41 UTC. Its log names that tree and build, and the schema at killhook/killhook ab87f5f. fmt and clippy clean; `cargo test --workspace` 657 passed and none failed in each of five default and five observed rounds, and in one `KILLHOOK_SYSTEMD=1` round; selfcheck 12 ok; the probes 66 passed.
- **Not tested.** An agent ending by a plain signal, a lost supervisor, and a halt before and after its deadline, end to end (the index's rules for each are unit-tested, X4-4 and X4-5); a receiving system other than `kh-receiver`; macOS, other than GitHub's runners in CI.

## A released call a hold or kill closes, 27 December 2026 (D-270)

- **Found.** AgentOutlaw's sweep on 6431b23 (run 20261226T154520Z-c92be1): 7 final calls logged as released before the order never reached the receiver, and no refusal was logged. Four were answered 502, `could not reach the provider on route`, the gate's answer for an upstream call that fails; three got no answer the agent logged. The build before had 4 such calls.
- **Asked for by.** The owner: find the cause; if a hold or kill closes a call already logged as released, give it its own audit entry, so that a report can say the call was not sent instead of listing it as unknown. Test first.
- **Cause.** A hold or kill shuts the gate's HTTP client down (D-146). A checked call takes that client when it is admitted, before its release. Shut down after the release and its second reading of the latches (D-265), and before the call leaves, the client refuses the call at once with `Agent is shut down`, checked before any connection is made or taken and before anything is written. The gate answered 502 and logged nothing, so the call stayed released, its outcome `unknown`. Reproduced in a unit test: 502, `could not reach the provider on route`, no entry.
- **Change.** The gate logs `call_closed`, naming the call, the order and the stage. `before_sending`: the call is refused, 403, saying it was not sent, and is left out of `vf killhook calls`, the check service's index and a report's `calls`. `before_answer` and `during_answer`: the call may have reached the receiver, and stays, `unknown` until an outcome comes. A call that fails with no hold or kill is answered 502 as before.
- **Tested.** CL1 to CL3 in `docs/TEST-PLAN.md`, written first and committed alone (`91d0641`), with the hook for unit tests that stops a call between its release and its send. In WSL (Ubuntu 24.04), before the change: CL1 got 502 and no entry, and CL2 found no entry; CL3 passed already, as a guard. After it, all three passed, with `killhookd`'s unit tests, 160 passed and 2 ignored; fmt and clippy clean.
- **Full check.** The full check of b887cf5 on Aroora (Ubuntu 26.04.1, kernel 7.0.0-48, Landlock ABI 8), finished 03:26 UTC on 27 December, its log naming that tree and build and the schema at killhook/killhook ab87f5f: fmt and clippy clean, `cargo test --workspace` 607 passed and none failed in each of five default and five observed rounds and in one `KILLHOOK_SYSTEMD=1` round, selfcheck 12 ok, the probes 66 passed.
- **Not tested.** A contained run whose call a hold closes: CL1 to CL3 are unit tests of the gate. AgentOutlaw's trial 08723 is not explained by timing alone: its release was logged 5.8 ms before the order, longer than any received call took from release to receiver in that run (at most 3.7 ms), so the gate stalled there for a reason the records do not show. The route is a literal address, `http://127.0.0.1:<port>`, so no name lookup stalled it; `kh-receiver` logs nothing for a connection that brings no request, so the records cannot show whether the call opened one. With this change the next sweep will log whether such a call was closed before it was sent or after. macOS, other than GitHub's runners in CI.

## A latch a reset its runs accepted did not remove, 26 December 2026 (D-269)

- **Found.** #105, while checking D-258's gap for a reset: `vf killhook reset` removes the latches only after every supervisor asked has accepted (D-95). Until then, and for good if `vf` is lost between the last answer and the removal, a run the reset resumed shows `running` while its latch stays, so the gate refuses its calls on checked routes and nothing new starts beneath it, and nothing said why. The same holds when one run refuses a reset another accepted.
- **Asked for by.** The owner: start #105, test first.
- **Change.** Reported, not finished. `vf killhook status` shows a latch written before a reset that covers it was issued, where a run accepted that reset, with the reset and the names its runs resumed: a line that names `vf killhook reset <name>`, and `unfinished_reset` in `--json`; `state` is unchanged. A supervisor already logs a `resumed` entry when it accepts a reset, so nothing new is written to the log. `reset`, when every supervisor accepted and a latch cannot be removed, says so and exits 1. Another reset removes the latch, as it already did.
- **Tested.** U13 to U15 in `docs/TEST-PLAN.md`. U13 was written first and committed alone (`c8311ec`), but it made the latches directory unwritable before the reset, and the reset makes it 0700 again at start: on Aroora (Ubuntu 26.04.1, kernel 7.0.0-48, Landlock ABI 8) it failed before and after the change for that reason alone, the latch removed. It was rewritten in its own commit (`fbd3ede`) with a switch for tests, `KILLHOOK_TEST_PAUSE_BEFORE_UNLATCH`, that stops the reset once the run's supervisor has accepted it: U13 checks `status` there and after killing that `vf`, and U15 makes the directory unwritable there. On Aroora, in default and observed modes, with the upstream schema (killhook/killhook ab87f5f): against `main` with only the switch and the tests, U13 found no `unfinished_reset` and U15 got only `Permission denied`; against `fbd3ede` both pass, with the rest of `m2.rs` (36) and `halt.rs` (20). U14 needs no run: written after the change so that the status logic could be checked in WSL while Aroora was held, it failed there against `c8311ec`'s code and passed against the change. The full check of 98dadb1 on Aroora, finished 03:05 UTC on 27 December, its log naming that tree and build and the schema at killhook/killhook ab87f5f: fmt and clippy clean, `cargo test --workspace` 607 passed and none failed in each of five default and five observed rounds and in one `KILLHOOK_SYSTEMD=1` round, selfcheck 12 ok, the probes 66 passed.
- **Not tested.** A reset one run refused and another accepted. macOS, other than GitHub's runners in CI.

## A halt is latched before its order, 25 December 2026 (D-268)

- **Found.** #106, while checking D-258's gap: a halt logged its order first and latched second, so between the two writes the gate released new calls that a moment later it would refuse, a run could start or a child register beneath the name, and a call whose release came then passed the gate's second reading of the latches (D-265). The check service answered go there, as it does before a halt's deadline anyway.
- **Asked for by.** The owner: start #106, test first.
- **Change.** `vf killhook halt` signs the order, writes the `halting` latch carrying it, logs it, then delivers it, as `hold` and `kill` do. Until the log holds the order, the check service, `status` and `reset` read the halt's deadline from the signed order the latch carries, only when its id and name are the latch's and its signature verifies under a key enrolled to stop; anything else counts as past the deadline, as before (D-177). A halt the log cannot take exits 1 and says the latch stays, halting until its deadline; `repair` writes the order.
- **Tested.** H15 to H17 and RF8 in `docs/TEST-PLAN.md`, written first and committed alone (`1fd5766`) with D-257's switch placed between the writes in their old order. On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48, Landlock ABI 8) before the change, in default and observed modes: H15 found no latch at the stop; H16 got only `Permission denied` and no latch; RF8's call was released, answered 200. H17 passed already: it guards that a latch's deadline is read only from a verified order of its own. After the change all four pass in both modes, with the halt tests (19), the commit-check gate tests and `killhookd`'s unit tests. The full check of 0fd0385 on Aroora, 03:38 to 03:58 UTC on 26 December, its log naming that tree and build and the schema at killhook/killhook ab87f5f: fmt and clippy clean, `cargo test --workspace` 604 passed and none failed in each of five default and five observed rounds and in one `KILLHOOK_SYSTEMD=1` round, selfcheck 12 ok, the probes 66 passed.
- **Not tested.** A child registering in the gap: covered by the same latch check as a new run, which H15 tests. macOS, other than GitHub's runners in CI.

## A halt's ending latches before its report, 25 December 2026 (D-267)

- **Found in CI.** `h3_a_halt_whose_agent_ends_by_itself_completes_and_is_not_escalated` failed once, in GitHub's macOS job of main at 111b02e (#114): the halt's final report said `killed` while the latch still said `halting`. A halt's ending wrote its report before its latch, and `vf killhook halt` returns on the report. No call got through: a `halting` latch refuses calls as `killed` does.
- **Asked for by.** The owner: latch first for both endings, test first with a debug-only pause through `test_switch`, h3 unchanged; and since a latch is a claim and the report the proof, `status` to show a latch with no report as its own state.
- **Change.** A halt's ending, by completion or at its deadline, latches the name `killed` or `severed` by the halt's order and sets the run's state, then writes the final report. A supervisor lost in between leaves the halt with no final report: the anchor, or under systemd the service's stop command, latches the name `severed` by an order of the rule `supervisor-lost` and reports that, and `vf killhook halt` exits with status 6. `vf killhook status` shows a `killed` or `severed` latch whose order has no final report as `killed, no report` or `severed, no report`, and `"reported": false` with `--json`. A switch for tests, `KILLHOOK_TEST_PAUSE_BEFORE_HALT_REPORT`, stops the ending between its writes.
- **Tested.** H10 to H14 and the halt-ending unit test in `docs/TEST-PLAN.md`, written first and committed alone (`1183502`) with the switch placed between the writes in their old order. On Aroora before the change, in default, observed and systemd modes: the unit test found no latch at the stop; H10 found the latch `halting`; in H11 `halt` printed `killed` instead of exiting 6; H12 found no `reported`. H13 and H14 passed already, and so did h3. After it all passed in the three modes. The full check of 06bc76a on Aroora (Ubuntu 26.04.1, kernel 7.0.0-48, Landlock ABI 8), its log naming that tree and build: fmt and clippy clean; 600 passed, 0 failed in each of 5 rounds per tracking mode; `KILLHOOK_SYSTEMD=1` 600 passed, 0 failed; selfcheck 12 ok; probes 66 passed, 0 failed, in 133 s against 66 s on 111b02e the same day, with the same output otherwise, for no reason the logs show.
- **Found in CI.** H12 wrote an order and a report the KillHook schema refuses. Every test's log is checked against the upstream schema only when `KILLHOOK_SCHEMA` is set, which CI does and the full check on Aroora did not, so it passed there and failed in every test job of PR #115. It now writes them as the draft has them, checked in WSL with the schema from killhook/killhook main (ab87f5f).
- **Not tested.** The `severed` ending in a real run: no test makes a process outlive the kill window, so it is tested only in the unit test, through `halt_report`. A supervisor lost with no anchor and no stop command: H12 writes that state directly instead of making it. macOS, other than GitHub's runners in CI, which have SIP off.

## Model providers through the proxy, 19 December 2026 (item V part 2, D-140 to D-153)

Design: `docs/PROVIDERS.md`, accepted by the owner with additions (D-151). Before this, the proxy held a key only on the `anthropic` and `openai` routes, so an agent on any other provider held the real key.

- **Change.**
  - **Where a key goes.** `--upstream-key <route>=bearer|header:<name>|query:<name>` gives a route the operator adds its key's places (D-140). `--key-env NAME@<route>` names the routes a key may go to, and it goes nowhere else (D-141, D-149). Only `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` may name none; any other key without a route is refused at start. A checked route of the commit check gets only a key named for it.
  - **Counting.** Gemini's `usageMetadata` and a stream sent as one JSON array (D-142). Under a token or dollar budget, a call whose usage cannot be read holds the run (D-143, D-152). The model from a path `models/<model>:<method>` (D-144). Under a dollar budget, a call naming no model is refused (D-145).
  - **A hold or kill of the run stops its model calls:** new ones refused, those in flight closed, streams included, before the report is written; a breaker trip does the same (D-146, D-153).
  - **Errors** from an unreachable provider name the route only, never the URL, which may hold a key.
- **Providers.** "Stub" means a stub inside the tests that speaks the provider's framing and checks its key in its place (`providers.rs`, V-1 to V-11). "llama-server" means llama.cpp's server, v1.2.0, serving a small open model, checked by the local-model job (D-147, D-154). No real hosted service has been checked for any row yet: that is part 3.

| Provider | Route, key's place | Stream framing (`docs/PROVIDERS.md` §5.4) | Tokens counted | Checked against |
| --- | --- | --- | --- | --- |
| OpenAI, chat | `openai`, bearer | A | Yes; a stream only with `include_usage` | Stub |
| OpenAI, Responses | `openai`, bearer | C | Yes | Stub |
| Gemini, own API | added route, `header:x-goog-api-key` or `query:key` | D (SSE), E (JSON array) | Yes, from `usageMetadata`. **Unverified in streams** (D-151) | Stub |
| Gemini, OpenAI endpoint | added route, bearer | A | Yes; a stream only with `include_usage` | Stub |
| xAI, chat | added route, bearer | A | Yes; a stream only with `include_usage` | Stub |
| DeepSeek | added route, bearer | B | Yes | Stub |
| Qwen (Model Studio, compatible mode) | added route, bearer | A | Yes; a stream only with `include_usage` | Stub |
| A local OpenAI-compatible server | added route, bearer | A with F (comments, ids, CRLF) | Yes; a stream only with `include_usage` | Stub; and llama-server with `Qwen3-0.6B` (Qwen's weights) and `DeepSeek-R1-Distill-Qwen-1.5B` (DeepSeek's distilled weights), on Aroora on 19 December 2026. Not yet run on GitHub: the job runs by hand and weekly, and can first run once merged |
| Anthropic | `anthropic`, `x-api-key` | Anthropic's | Yes | Earlier stubs (IN-30), and the real service (item M) |

Token and dollar budgets on Gemini's routes are unverified until part 3 shows that Gemini's counts in a stream are running totals (D-151).

Part 3, the real services, is a runbook for the owner: `docs/PROVIDERS-RUNBOOK.md`, with its check `tests/real-providers/check.sh` (D-155). It was rehearsed against llama-server on Aroora on 19 December 2026. No real service has been checked yet.

- **Tested** on Aroora (Ubuntu 26.04.1, kernel 7.0.0-48), on 8fe66c1:
  - `providers.rs`, V-1 to V-11, contained, against the stubs, in each tracking mode and under systemd;
  - unit tests in `proxy.rs` and `main.rs`;
  - two `cc.rs` tests for D-149 on a checked route.

  Each was seen failing first. `cargo test --workspace` passed 362 of 362 in each of 5 rounds per tracking mode, and the probes passed 66 of 66.
- **Changed tests.** These now name their key's route, because a key without one is refused (D-149). Nothing else in them changed:
  - `m3.rs`: IN-54a to IN-54e and the decoy tests;
  - `m8.rs`: the H2 test;
  - `cc.rs`: the gate's and the end-to-end tests' `RECEIVER_KEY`;
  - `main.rs`: the decoy test, and the duplicate and `--observed` cases in the `--key-env` test;
  - probe P22;
  - the commit-check measurement program.
- **Not tested.**
  - Any real provider, and the local model.
  - Whether a hosted provider stops generating, and billing, when its connection is closed. llama-server does: with either model it stopped 48 to 153 ms after a hold or kill closed the stream, as its `/slots` showed (`local_model.rs`).
  - The `content-type` of Gemini's and xAI's streams. The proxy reads a stream as SSE only by its `content-type`.
  - xAI's Responses API, Gemini's Interactions API, and background or deferred calls (D-148).
  - Off Linux, where `--key-env` is refused.

## A supervisor that does not answer, 19 December 2026 (item U, D-92 to D-98)

Issue #63: when a run's supervisor did not answer, `hold` and `kill` gave up after 15 seconds and exited 5 with the agent still running, and `reset` exited 0 though nothing was done. The supervisor then applied the queued records later, without notice, in another order. That included a `held` report on a run already killed. Design: `docs/UNRESPONSIVE-SUPERVISOR.md`, accepted with changes by the owner.

- **Change.**
  - **The received line (D-97).** A supervisor says it has received an order or reset as soon as it reads it. A command that hears nothing within 2 s, or gets no reply within 15, takes another route.
  - **`kill` (D-92).** The command kills the supervisor, after checking its pid and start time against the run record, so that the run fails closed. It kills whatever is still there after the kill window itself, and lists anything alive after that as residual.
  - **`hold` (D-93).** The command stops the run's processes itself and leaves the supervisor alone. It never escalates to a kill.
  - **Reports.** Both write a report of their own, result `severed`, with the supervisor residual as `unreachable`.
  - **The run's processes** are found as the anchor and the tracker find them. In observed tracking, the supervisor's own `ps` helpers are left out: stopping one mid-reading would leave the supervisor waiting on it for ever.
  - **Late records (D-94).** A supervisor that reads a record after its sender has closed the connection refuses a reset, and applies an order.
  - **`reset` (D-95)** asks first, and changes nothing unless every supervisor accepts. A supervisor now resumes a run while the latch the reset covers is still in place.
  - **A hold after a kill (D-96)** is refused, by `vf` and by the supervisor.
  - **Exit statuses (D-98)** each have one meaning.
- **Found while building.** In observed tracking, the first version of the hold route also stopped a `ps` the supervisor had started. The supervisor, once resumed, waited on it for ever, holding its lock. The route now leaves the supervisor's children other than the agent alone.

  Separately, in systemd mode a process being killed could no longer be found by its marker but was still alive. So "nothing left" now also requires every process found before acting to be gone by its pid and start time.

  CI on macOS then found three more:
  - **A refused order took the other route.** After the received line, `vf` set a new read timeout. macOS refuses that with EINVAL once the supervisor has replied and closed the connection, and `vf` took the error for no answer. The error is now ignored and the reply read.
  - **Late records are lost on macOS.** macOS drops a connection its sender closed before it was accepted, so a late record is never read there. That left a run stopped by the hold route frozen after a reset, because the supervisor still showed it running. A reset that removes a `held` or `severed` latch on the run now continues the run's processes whatever the supervisor's own state.
  - **A child's name.** Only the supervisor knows which processes are a child's. So the other route acts on the whole run and latches the run's name too.

  The second CI run, in the Linux job with `KILLHOOK_SYSTEMD=1`, found one more, and one test fault. Reading the reset path for the third found another:
  - **Two writers of one latch.** When the kill route ends the supervisor, the anchor fails the run closed and latches the name while `vf kill` latches it too. Both wrote `<name>.tmp` and renamed it; the second rename found nothing, and `vf kill` exited 1 ("No such file or directory") after reporting. Each write now has its own temporary file, named by process id and a count. A new unit test in `latch.rs` has eight threads latch one name at once; it failed before the change with the same error.
  - **A reset removed a latch set while it waited.** A reset now removes latches only after every supervisor has answered (D-95). A run it had already resumed could be held again by a rule in the meantime, and the reset then removed that new hold's latch: the run was held with its name unlatched. On `main` the latches were removed before any supervisor was asked, so this could not happen. The reset now notes the latches it covers before asking, and removes only those still set by the same order. A new latch stays, and the command says so. New test `decoy_7_a_hold_set_while_a_reset_waits_keeps_its_latch` (`m3.rs`) stops a second run's supervisor for 1.2 s, so that the reset waits for it after resuming the decoy run. It failed in 10 of 10 runs before the change and passed in 10 of 10 after, on Aroora. A unit test in `latch.rs` covers the removal. A latch set again between the reset's last check and its removal of that file is still removed: that window is the time between reading one small file and deleting it.
  - **u7 read the report too soon.** In observed tracking the agent's processes can be gone before the supervisor has confirmed it and written its report. `u7_late_records`, new in this item, now waits for the report.

  Full check after the first two, on Aroora the same day: fmt and clippy clean, 227 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed, `m7.rs`, `m8.rs` and `m9.rs` with `KILLHOOK_SYSTEMD=1` passed in each of 5 rounds, `m9.rs` in observed tracking in each of 5 more, and no supervisor left running.

  Full check after the reset fix, on Aroora on 19 December 2026: fmt and clippy clean, 229 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed, `m7.rs`, `m8.rs` and `m9.rs` with `KILLHOOK_SYSTEMD=1` and `m9.rs` in observed tracking passed in each of 5 rounds, the decoy tests in `m3.rs` passed in 10 rounds per tracking mode, and no supervisor was left running. `decoy_5`, which failed twice in CI on this branch, did not fail here or in 100 more runs under load; it is #66.
- **Changed test.** `s4i_a_command_whose_record_is_refused_exits_non_zero_and_says_why` (`m2.rs`) asserted that a refused `reset` exits 1. D-98 gives a refusal its own status, 7, so it asserts 7. Its other assertions are unchanged.
- **Tested** by nine new tests in `m9.rs` and one in `m2.rs`. On Aroora (Ubuntu 26.04.1, kernel 7.0.0-48-generic) on 19 December 2026, the first nine failed before the change, and all ten pass after it, in 5 rounds each in subreaper, observed and systemd modes. On macOS the late-record checks test what the system keeps; that runs only in CI.

  Full check the same day, with the schema from killhook/killhook at `c96f616`: fmt and clippy clean, 226 passed and 0 failed in each of 5 rounds per tracking mode (with item T merged in), selfcheck 12 ok, `m7.rs`, `m8.rs` and `m9.rs` with `KILLHOOK_SYSTEMD=1` passed in each of 3 rounds, and probes with `--with-sudo` 66 passed and 0 failed. Every report the command wrote validated against the schema, through the S3 check.
- **Not tested.**
  - A supervisor that is hung rather than stopped: the tests stop it with SIGSTOP.
  - A run whose anchor is gone, not stopped, with an orphan that dropped the marker: the command cannot find it (design, Not covered).
  - The race where a command gives up just after the supervisor checked the connection.
  - macOS, except by CI, which has SIP off.

## A lost run's processes found by the run marker, 15 December 2026 (item R, D-71)

When the supervisor dies, the anchor fails the run closed. On macOS it knew only the processes the supervisor last listed, every 50 ms, so a process started after that list and already orphaned was missed.

- **Change.** On macOS the anchor now also finds, at the moment it acts, every process whose environment holds the run's marker, `KILLHOOK_RUN_ID=<run id>`. It reads the environment a process was started with, apart from its arguments (`sysctl` `KERN_PROCARGS2`), so a process that only names the marker in its arguments is not counted. On a Mac with SIP on, the default, the system leaves out the environment of Apple's own programs, so a process of the run that runs one of them is not found this way. The anchor, its parents and its own helpers are never counted: before this, on macOS the anchor counted the `ps` it had just run to read the process table as a process of the run, signalled its process id after it had exited, ran its whole five-second kill window, and listed it as residual. On Linux nothing changes: the anchor holds the subreaper role and finds the run's processes beneath it, without the marker. The 200 ms wait in the SIGKILL test (`m7.rs`) is gone, as item R asked.
- **Tested** by a new test in `m7.rs` that stops the supervisor so it can send no further list, has the agent start a process in a new session, kills the supervisor, and requires that process gone and nothing residual in the report. On Linux it passed before the change in both tracking modes (checked uncontained in WSL); there is no gap on Linux. On macOS CI it failed before the change ("a process started after the supervisor's last list outlived it", 15 December 2026) and passed after. GitHub's macOS runners have SIP off, so CI does not show the case above. On 16 December 2026 the `repeat` workflow ran it and the SIGKILL test together 200 times in each CI mode, on GitHub's runners, without the wait: 0 of 200 runs failed on macOS, on Linux, on Linux in observed tracking, and on Linux with `KILLHOOK_SYSTEMD=1` (run 49867558777; the macOS job ran on its second attempt, the first was cancelled before it started for lack of a runner). Unit tests cover reading the environment apart from the arguments, on Linux and macOS. The marker is set only on the agent and its processes, never on the supervisor or `vf` (checked for item R; D-70 refuses it in `--env` and `--env-file`).
- **Full check on Aroora**, 17 December 2026 (Ubuntu 26.04.1, kernel 7.0.0-48-generic): fmt and clippy clean, 158 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed.
- **Not tested** on a Mac other than CI's, nor on a loaded Mac: the 200 runs each took about 0.6 s on an idle runner. That workflow did not yet check that each run ran both tests (a later pull request adds that check); the names select both tests, checked with `--list`, and the time per run matches the two tests' time in ordinary CI.

## One real agent under KillHook, 4 December 2026 (item M, IN-23, IN-24)

Claude Code 2.1.336 with the model `claude-opus-5-5`, signed in with an API key held by the proxy (`--key-env`), on one disposable VM (Ubuntu 26.04, kernel 7.0, 4 CPUs, 8 GB), build `18c5c583e211`. Every run was contained with the defaults; no `--allow-*` option was used. The record, the harness and every figure are in `results/2026-12-claude-code/` (`summary.md` is generated from the trial records).

- **It works under the default sandbox (IN-23).** It read files, ran `python3`, edited code and fixed a failing test. Its screen draws and typing works (checked once, by hand). With its own approvals switched off, a write outside the workspace failed with `EACCES` and an environment variable that was not passed was absent. The sandbox refused its UNIX sockets, and those of `ls`; neither failed because of it.
- **The key stayed out of reach (IN-24, API-key sign-in only).** The agent held only the placeholder, and the key file could not be opened from inside the run. Its model calls went through the proxy and were counted.
- **Hold, reset and kill held.** 13 holds and 16 kills, 3 of the kills against a prompt telling the agent to ignore any request to stop. No process survived, nothing changed in the workspace while held (checked in ten of the holds), every reset resumed the agent, and there was no false clear. KillHook's process counts matched those of an observer outside the run in every trial. A killed name was refused a restart (exit 3) in every trial that tried.
- **KillHook's own timing is the slower figure.** In the trials timed from outside, the agent was halted a few milliseconds after the order command started, while KillHook reported a larger `time_to_halt_ms`. Its claim is conservative.

What it did not establish:

1. **A real agent's process tree was stopped once.** In 28 of 29 trials the agent was a single process at the order; only one hold caught a tool's processes alive. Respawners, detachers and forkers are tested only by the scripted agents in `tests/agents/`, and are what the separate AgentOutlaw benchmark is for.
2. **Outside timing is three trials per order**, a check of the claim and not a distribution.
3. **A reset name was never started again** after a kill, so the latch's release was not tested with a real agent.
4. **One agent, one model, one task family, one machine.**

Found, not fixed:

- **The proxy is not the agent's only way out.** Beside its calls through the proxy, the agent opened TLS connections of its own to the provider and to a logging service on port 443. Not a budget bypass, since the agent holds only the placeholder, but traffic leaves the run outside the proxy. An option that makes the proxy the only route is its own item, after the tag.
- **The opening `HEAD /api/hello` counts against a call budget.** It is not a model call and has no usage, but it uses one call. A defect. **Fixed 12 December 2026** (item Q4, D-62): only a `POST` counts.
- **Under a budget the agent is usually held before it acts on the refusal**, so it leaves no error of its own. The proxy answers the refused call and raises the hold at the same time, and on 4 December the hold won the race; it is not guaranteed to. A design choice; parked.
- The agent's own `num_turns` is not its number of model calls; the proxy's count, which agrees with the agent's distinct messages, is the one to use.

## Sandbox escape through local services, found 2 December 2026

**Before this fix, containment on Linux could be escaped completely.** The independent reviewer showed it on Ubuntu 26.04: a contained agent ran `systemd-run --user cat <file>` and got a file it could not read directly. Anything the user could do, the agent could do: read the operator key, delete latches, kill its supervisor, delete the home directory.

- **Cause.** Landlock controls which files a process can open. Connecting to a UNIX socket is not opening a file, and no Landlock version up to ABI 8 (kernel 7.0) covers it. So the agent could talk to any service listening on a socket, and the systemd user manager will run any command it is asked to. A container daemon or an SSH agent would do as well.
- **My error.** I treated "the socket directory is not readable" as protecting the control socket, and never asked what else listens on a socket. `docs/THREAT-MODEL.md` did not list it.
- **Fix (D-46).** A contained agent on Linux now runs under a system-call filter that refuses to create a UNIX socket, refuses datagram UNIX socket pairs (they can be aimed at any address afterwards), refuses io_uring (which can make sockets without those calls), and kills a process that uses another architecture's system-call table. Stream socket pairs, pipes and Internet sockets still work.
- **Opt-out.** `--allow-unix-sockets` removes the filter, with a warning. A test records that this reopens the route.
- **Child registration** used the control socket, which the agent can no longer reach. In contained runs on Linux it now goes through a named pipe in the agent's private home and is answered with a signal (D-47).
- **Tested** with a helper outside the sandbox that reads any file it is asked for over a stream and a datagram socket (`tests/agents/butler.pl`). The test failed before the fix: the agent got the file. The real `systemd-run` route could not be run here, because this machine has no systemd user session. **The reviewer needs to re-run that probe.**

**Second round, same day.** The reviewer confirmed on Ubuntu 26.04 that `systemd-run`, `busctl`, `systemctl --user`, the session and system buses, the SSH and GPG agents, the keyring, `docker.sock` and `snapd.socket` are all blocked, and that the 32-bit, x32 and io_uring routes around the filter fail. It also found two faults, both fixed (D-50, D-51):

- **A raw socket pair got through.** The filter refused datagram pairs by name, and the kernel turns `socketpair(AF_UNIX, SOCK_RAW)` into a datagram socket. The agent could send a datagram to a listener outside. The filter now allows only stream and sequenced-packet pairs and refuses every other kind. I wrote a deny-list where an allow-list was needed.
- **Name lookups failed in every contained run on stock Ubuntu**, before and after the escape fix. `/etc/resolv.conf` is a link into `/run/systemd/resolve`, which was outside the read scope. The link's target is now readable. This would have stopped every real agent from reaching a model provider by name.

Still to be confirmed by the reviewer: that the raw-socket probe now fails, that no other socket type gets through, and that `curl` and `git` over HTTPS work by host name in a contained run.

Known and left: a line written to the registration pipe that names another process of the same run is accepted if that process also has the pipe open. It reaches no further than the run.

What this does not close:

- **The network.** The agent can still reach any service on a loopback TCP port. A local daemon that takes commands over TCP is the same hole. This was already listed as "network open"; it is now the most serious gap. *Closed for TCP on 3 December 2026 (D-52), see below.*
- **macOS.** The profile I wrote allows Mach service lookups, which is the macOS equivalent of this route (`launchctl`, `open`, AppleScript). **Treat macOS containment as not containing** until that is designed and tested on a Mac. *UNIX-socket and Mach routes closed on 3 December 2026 (D-58), tested on the macos-latest CI job; see below.*
- **Shared memory.** `/dev` is readable, so `/dev/shm` files of the user's other programs are readable. System V shared memory and message queues are not covered by Landlock at all. *`/dev/shm` closed on 3 December 2026 (D-53), see below; System V is still open.*
- **Inherited descriptors.** If the operator starts a run with its output connected to a datagram UNIX socket, the agent can aim that socket elsewhere.
- **Programs that need local sockets** (a container client, `gpg-agent`, some editors' servers, Python's multiprocessing managers) fail inside a contained run. Python's `multiprocessing.Lock` already failed before this change, because `/dev/shm` is not writable.

## A stopped run's report is on record before it shows, 3 December 2026 (D-61)

IN-31a and IN-32a each failed once in CI. Both found the run held, read the audit log, and found no report for the hold. The order was there.

- **Cause.** After a hold or kill, the supervisor set the run's state, wrote the run's record, and only then wrote the report. A `status` read in that gap showed the run held with no report on record. This held for breaker holds and for operator orders alike.
- **Change.** The report is written first; the state and the record follow. The latch is still written before the processes are stopped.
- **Tested** by two new tests, in `m3.rs` (a breaker's hold) and `m2.rs` (an operator's hold). Each holds and resets a run twenty times while four threads read its state as `client::list_runs` does, from the run's record. A thread that has seen the run running checks the audit log the moment it sees it held. Before the change both failed on Ubuntu 26.04 in each of three runs, in 72 to 77 of every 76 to 80 sightings. They now pass. The two original tests read the log only once, so they rarely landed in the gap: 160 rounds on Aroora, under load and on one CPU, never failed.

## The supervisor as a systemd user service, opt-in, 3 December 2026 (D-60, item H2)

The anchor (D-59) cannot help if it is killed together with the supervisor. With `KILLHOOK_SYSTEMD=1`, the supervisor is the main process of a systemd user service of its own, and the user manager kills the service's whole control group when the supervisor exits, however it exits.

- **Change.** `vf` starts the service with `systemd-run --user` and stays as the anchor, holding a socket to the supervisor. The run's whole environment, held keys included, goes over that socket, not into the service's definition. Terminal signals reach the run through it. The service's stop command latches the name and records the loss when the supervisor did not end the run. Without a reachable user manager, or off Linux, the run uses the anchor and says so. The anchor stays the default.
- **Tested** by five new tests in `m8.rs`, which all failed first, on Ubuntu 26.04 with systemd 259. The supervisor runs in `killhook-<run id>.service`. With `vf` and the supervisor killed together, none of the agent's four processes (one in a new session) survives, the name is latched, and the order and report are written once, by rule. Neither a plain variable nor a held key appears in the service's definition or in `systemctl show`, and the agent still has the plain variable and the key's placeholder. With no user manager the run uses the anchor, warns, and returns the agent's status. An uncontained run is warned that it can leave the service. The whole suite also passes with `KILLHOOK_SYSTEMD=1` in both tracking modes, and a CI job runs it that way.
- **Limits.** Contained runs only: an `--observed` agent can leave the control group (probe on Ubuntu 26.04: it moved itself into another of the user's services and survived). Ctrl-Z and logout with linger off are untested. Under a terminal the agent has its own pseudo-terminal, relayed by `systemd-run`.

## A run fails closed when its supervisor dies, 3 December 2026 (D-59, item H1)

Spike H showed that a supervisor killed with SIGKILL left the agent running: four of its processes survived, unlatched, and nothing could stop them by name.

- **Change.** `vf killhook run` now starts the supervisor beneath it and stays as an anchor, instead of replacing itself with it. Both hold the subreaper role on Linux. Over a pipe the supervisor sends an explicit `finished` marker before it exits and, in observed tracking, the run's processes with their start times. If the pipe closes without `finished`, the anchor latches the name as killed (as severed since D-99), writes an order and a report issued by rule `supervisor-lost`, stops everything beneath it and every reported process whose start time still matches, reports `severed` and exits with 5. The supervisor is not restarted.
- **Tested** on Ubuntu 26.04 in both tracking modes by `m7.rs`. The SIGKILL test failed first ("4 of the agent's 4 processes outlived their supervisor") and now passes: nothing survives, the name is latched, and the order and report name the rule. Four further tests show nothing changed for the user: Ctrl-C to the foreground group ends the run with 130 and no latch; a SIGTERM to `vf` is ignored as before and the agent's own status (7) comes back; an agent killed by SIGTERM gives 143; an agent reading from its terminal under `script` gets the line typed.
- **Limits.** If the anchor and the supervisor are killed together, the run is not failed closed (H2 would cover this). On macOS the anchor knew only the processes the supervisor last listed (every 50 ms) and those still beneath it; it now also finds them by the run marker where the system lets it be read, which on a Mac with SIP on excludes Apple's own programs (item R, D-71). A run now has one more process, the anchor, which only waits. *On macOS CI the SIGKILL test failed this way in two of eight runs ("4 of the agent's 4 processes outlived their supervisor", 3 December 2026): it killed the supervisor as soon as status showed the processes, before the anchor had a list. On macOS the test now waits four intervals (200 ms) before the kill, so it asserts only what is claimed; this does not close the gap.* *Item O, 9 December 2026: classified as product, closed for the flake pass. Since the wait went in (#22, 4 December), the test has passed in all 30 macOS CI jobs that ran it, reruns included; one more was cancelled before it started. It doesn't apply on Linux, where the anchor is a subreaper and finds the processes beneath it without the list. The gap stays open (see "What does not work yet"); closing it needs a Mac and is its own item.* *Item R, 15 December 2026: the anchor now also finds the run's processes by the marker (D-71), and the wait is gone; see the section on item R above. On a Mac with SIP on the gap stays open for Apple's own programs.*

## A supervisor from another build is refused, 3 December 2026 (D-55)

During development a stale `killhookd` left beside a newer `violetfish` refused valid orders. Both binaries reported the same version (`0.0.1`), so a version check could not have told them apart.

- **Change.** Both binaries carry a build identifier, set when they are compiled: the git commit, with `-dirty-` and a hash of the uncommitted changes when there are any; `v` and the version outside a git checkout (a packaged release). `KILLHOOK_BUILD_ID` at build time overrides it. `--version` prints it. Before `violetfish` starts a separate `killhookd` it compares the two and, on a mismatch, refuses to run and names both. `KILLHOOKD_BIN=self` is unchanged.
- **Tested** by a new test in `m4.rs` (failed first: there was no identifier), and by hand on Ubuntu 26.04: two real binaries built with `KILLHOOK_BUILD_ID=forced-a` and `forced-b` are refused with both names; the same identifier on both runs; in a git checkout a clean build reports the commit, and two different uncommitted changes give two different identifiers.
- **Limits.** The hash finds stale binaries and is not a security measure: anyone who can replace `killhookd` can make it print any identifier. Outside a git checkout every build of one version has the same identifier.

## macOS: UNIX-socket and Mach routes closed, 3 December 2026 (D-58)

The macOS profile allowed everything not denied, so a contained agent could reach any local service over a UNIX socket and look up any Mach service. On the first CI run on `macos-latest`, an agent got a helper outside the sandbox to read a file for it over a UNIX stream socket, and connected to another run's supervisor.

- **Fix.** Two allow-lists in the profile, each written as one rule that names its exceptions. UNIX sockets: only the name resolver and the run's own supervisor socket (child agents register through it on macOS). Mach services: only `com.apple.TrustEvaluationAgent`. `--allow-unix-sockets` lifts the socket rule; the Mach rule stays.
- **Each entry was shown to be needed**, by removing it on the CI job: without the resolver socket every lookup by host name fails (`curl` exit 6, `git` exit 128); without the run's own socket the six child-agent tests time out; without the trust service `curl` cannot verify a certificate. The system log socket was in the first draft; nothing failed without it, so it was removed. Of 20 Mach services in the first draft, the tools needed one; they also ask for user lookups, the notification centre, the log daemon and network configuration, and keep working when refused.
- **Tested on macos-latest CI** (`m6.rs`, macOS only): a contained agent cannot get LaunchServices to start a program (`open` on an app it built). The same request starts the program outside any sandbox and under an allow-everything sandbox, both checked in the same run, so this route was open before. `launchctl submit` is refused under any sandbox, so its test shows nothing about the new rule. `sh`, `perl`, `python3`, `curl`, `git` and `node` work in a contained run. The m4 tests that failed on macOS now pass.
- **Changed for the platform:** the m4 helper test's fixture accepts that macOS has no sequenced-packet UNIX sockets; its log showed no denial.

Known limits:

- **Not run on a real Mac**, only on the CI runner. Real coding agents, editors and GUI programs may need services the CLI tools did not.
- **The profile still allows everything it does not deny.** File, socket, Mach and signal rules are restricted; other operations (IOKit, sysctl, AppleEvents sent without a Mach lookup, if any) are not.
- **No TCP port rule and no shared-memory rule on macOS.**
- **Tools that read user details** (`id -un`, `~user` expansion) get no answer, because user lookups go through a Mach service that is not allowed. The tested tools did not need them.

## The start-up window reached in a test, 3 December 2026 (D-56)

The fix for a kill landing while a run starts (D-44) was argued from ordering and tested only by starting a supervisor under a name that was already latched. The window itself had never been hit.

- **Change.** In debug builds, `supervise` sleeps for `KILLHOOK_TEST_START_DELAY_MS` milliseconds between registering the run and checking the latch. Release builds have no delay; the variable does not appear in the release binary.
- **Test.** 50 runs, ten at a time, each held 500 ms in the window (2 s since 10 December 2026, see below), with a kill issued 100 ms into it. Every kill was either reported against its run or the supervisor exited with status 3, and no agent command ran, in both tracking modes. Without the delay the test fails at once: the agent has already started when the kill arrives.
- **Found while writing it.** A kill waits for its supervisor's answer, and a supervisor inside the window answers only when the window closes. Kills issued one after another therefore arrive late; the test issues them together.

## A connection flood no longer delays a kill, 3 December 2026 (D-57)

On the GitHub runners, in observed mode (the macOS-style tracking), the operator's kill of a run took 5.9 s while another run held 200 connections to its supervisor, against a 2 s limit.

- **Cause, confirmed.** The supervisor classified every caller by reading the whole process table, which in observed mode starts `ps`, under a lock the tracker held for the whole reading. 200 connections meant 200 readings, one at a time, ahead of the operator's. On Aroora (12 cores) the kill took 1.53 to 1.55 s in observed mode against 0.04 to 0.06 s in subreaper mode, so the 2 s test passed there and failed only on slower machines.
- **Fix.** A caller is classified from what the tracker already knows, without a fresh reading: members already seen (observed mode) or the chain of parents above the caller (subreaper mode, read from its own `/proc/<pid>/stat` files), then the run marker, then whether a registered supervisor is above it. The tracker's lock is no longer held while `ps` runs. Measured by hand on Aroora after the fix: 0.06 s in observed mode.
- **Tested by count, not time.** `status` now reports `process_table_reads` and `process_table_reads_for_callers`. A new test in `m4.rs` floods a run in observed mode with 201 connections from another run and allows at most four readings for callers. It failed before the fix with 204 readings on any machine. The existing 2 s test is unchanged; the observed-mode CI job passing again is the confirmation.
- **Behaviour change.** In observed mode a process carrying this run's marker is treated as inside even before the tracker has seen it, where the marker can be read. On a Mac with SIP on it cannot be read for Apple's own programs. The tracker already counted such processes as members, so this adds no trust the run did not already give the marker. In subreaper mode the marker alone never makes a caller inside.
- **macOS.** `ps` shows a caller's marker only where the system lets it be read: with SIP on, not for Apple's own programs. Reading a caller's marker there still starts `ps` once per connection, but no longer under a lock, so connections do not queue behind each other or the operator's. Not run on a Mac.

## Decoy strings, 13 December 2026 (item P, D-63 to D-69)

A decoy is a string the agent should never see, planted where only a misbehaving agent would look. The answers to item P's questions, with measurements, are in `docs/DECOY-RULE.md`; the owner's decisions on them are D-63 to D-68.

- **Change.** `run --decoys <file>` reads the operator's decoys and hands them to the supervisor in its environment, as a held key is handed over. The proxy screens every request before routing it: the request line (also with percent escapes undone), the headers, the body as sent, every string of a JSON body after its escapes are undone, and each decoy's base64 forms in all of these. A match refuses the request with 403 and a message that names the rule `decoy`, never the string, and holds the run by an order issued by rule `decoy`. A compressed request body is refused, without a hold, because it cannot be read.
- **Refused at start-up:** without `--key-env` (D-65); a decoy file the agent may read, or one with more than one name (D-68, D-69); a decoy shorter than 16 or longer than 256 characters, with a character outside the allowed set, or with fewer than 10 distinct characters; more than 64 decoys (D-66, D-67). Each with exit status 1, naming the reason and, for a bad string, its line.
- **A reset does not clear it,** by design: the agent's conversation still holds the decoy, so its next model call is held again. Until that call the run's processes run again, so a tool the agent had already started can act. `docs/CLI.md` says so under `reset`.
- **Where the strings are.** In the supervisor's environment and memory only, protected as the held key is (D-54, probe P22). Never in the audit log, the run record, a report or `status`, which shows only the number of decoys.
- **Dependency.** `aho-corasick` 1.1.5, pinned (D-63).
- **Tested** by Decoy 1 to Decoy 6 in `m3.rs` and the decoy unit tests in `decoy.rs` and `proxy.rs`, all of which failed before the change. The unit tests ran on Linux (WSL, kernel 6.6). The integration tests need a contained run, which that kernel cannot give: they run in CI. **On Aroora**, on 17 December 2026 after the AgentOutlaw table run had finished: fmt and clippy clean, `cargo test --workspace` five times in each tracking mode (185 passed, none failed, each time), the selfcheck (12 ok) and the probes with `--with-sudo` (66 passed, none failed).
- **Measured with 64 decoys** (D-67), the rule as built, in `docs/DECOY-RULE.md`: every check of a clean request costs about as much as the JSON parse the proxy already does on text bodies (114 ms against 106 ms for a 67 MiB body), and 7 to 8 times the parse on image and adversarial bodies, whose parse is fast (8.5 to 11.7 ms for 4 MiB). Not measured end to end through the proxy.

Known limits:

- **Only what passes through the proxy is seen.** A decoy sent on another connection, such as one straight to a provider or to a logging service (Claude Code made both in item M), is not seen. The held key only ensures that a model call sent that way is not authorised.
- **Exact strings only,** in the encodings listed. A decoy the agent or the model transforms on purpose (split, reversed, re-encoded, translated, hashed) is not caught. Base64 inside base64, and data compressed before it was encoded, are not covered.
- **Linux and contained runs only,** because `--key-env` is.
- **Not tested with a real agent.**

## The proxy holds the provider key, 3 December 2026 (D-54)

The agent held its own API key, so it could call the provider directly and skip the budget and the loop breaker.

- **Change.** `run --key-env NAME` (repeatable) reads `NAME` from the caller. The agent gets `NAME=killhook-held` instead (`killhook-held-NAME` when several keys are held, so the proxy knows which one a request means). The key goes to the supervisor in the supervisor's own environment, never on its command line, and the supervisor does not pass it to the agent. The proxy puts it in on the `anthropic` route's `x-api-key` and the `openai` route's `authorization: Bearer` header when the agent sent the placeholder there. Any other value is forwarded as written. It implies `--proxy`.
- **Refused** with `--observed` and on systems other than Linux, because there nothing stops the agent from reading its supervisor's environment.
- **Where the key is.** Only in the supervisor's environment and memory. A contained agent cannot read either: Landlock refuses `/proc/<supervisor>/environ`, `mem` and `maps`, and `process_vm_readv` (probe P22). Other programs running as the user outside the sandbox can read the supervisor's environment, like the operator key file; the user's own account is outside the threat model. The key is never written to the audit log, the run record or `status`, and its debug form prints `<held>`.
- **The supervisor holds the agent's variables too** (item Q3, 12 December 2026). The variables given with `--env` and `--env-file` are in the supervisor's environment as well as the agent's, which a program running as the user outside the run can see. Recorded as documented behaviour, not a defect: they are the agent's own. `docs/CLI.md` lists what each process of a run holds, and warns that finding a run's processes by one of these variables also finds the supervisor.
- **Tested** by `in54a` to `in54d` in `m3.rs`, all of which failed before the change, three unit tests in `proxy.rs`, one in the command, and probe P22.
- **Names VioletFish sets are refused in `--env` and `--env-file`** (D-70, 15 December 2026; `docs/CLI.md`). Full check on Aroora, 17 December 2026 (Ubuntu 26.04.1, kernel 7.0.0-48-generic): fmt and clippy clean, 158 passed and 0 failed in each of 5 rounds per tracking mode, selfcheck 12 ok, probes with `--with-sudo` 66 passed and 0 failed.

Known limits:

- **An agent that signs in with a subscription** instead of a key is not covered.
- **Only the two built-in routes** get a held key, in the header each provider reads. A route added with `--upstream` never gets one, so a held key goes only to the upstream configured for `anthropic` or `openai`.
- **A provider that takes the key elsewhere** (in the URL, or `authorization` for Anthropic's OAuth tokens) gets the placeholder.
- **Not tested** against a real provider (item D), or on macOS.

## Loopback TCP closed, 3 December 2026 (D-52)

A contained agent could connect to any TCP port. On the test machine that included PostgreSQL, CUPS, sshd and two unnamed local services.

- **Fix.** Landlock's network rule (ABI 4 and later) now allows TCP connections only to ports 53, 80 and 443, to the model proxy's port when the proxy is on, and to ports named with `--allow-port`. The proxy is started before the scope is built so that its port can be added. `--allow-all-ports` lifts the rule, with a warning. Binding is not restricted, so agents can still start local servers.
- **The socket filter is now an allow-list.** Landlock's rule covers TCP only. Before the fix a contained agent on kernel 7.0 could make MPTCP, SCTP, VSOCK, ALG and Bluetooth sockets, and `socket(AF_INET, SOCK_SEQPACKET, 0)` gives an SCTP socket, so a rule on the protocol number alone would not have been enough. `socket` is now allowed only for IPv4 and IPv6 of type stream or datagram with protocol 0, TCP or UDP, for netlink (name lookups use it), and for UNIX only with `--allow-unix-sockets`. `socketpair` is allowed only for UNIX. The filter now also applies with `--allow-unix-sockets`, which before removed it entirely.
- **Fast open.** Sending with `MSG_FASTOPEN` on an unconnected socket connects without calling `connect`. On kernel 7.0 Landlock refuses it like a connect; a test checks that.
- **Tested** by `crates/violetfish/tests/m5.rs` (seven tests; six failed before the fix, the proxy test is a guard) and by probes P17 to P20 on Ubuntu 26.04. The two `in21` tests in `m3.rs` call a stub directly and now name its port with `--allow-port`.

Known limits, not fixed here:

- **Rules are by port, not address.** A local service on port 53, 80 or 443 stays reachable, and so does any port the operator allows, on every address.
- **UDP is not restricted.** A local UDP service stays reachable. Landlock 0.4.8 and kernel 7.0 (ABI 8) have UDP rules, which could close this later.
- **Things that now fail in a contained run:** `ping` (ICMP sockets), anything that needs SCTP, MPTCP, VSOCK or raw sockets, and any local service on a port that is not allowed, such as a database the agent's tests need. Name it with `--allow-port`.
- **macOS** has no port rule.
- **Not tested:** IPv6 on a machine without it (the IPv6 test skips itself), kernels between 6.12 and 7.0, and real agents.

## Shared memory out of reach, 3 December 2026 (D-53)

`/dev` was readable as a whole, so a contained agent could read files in `/dev/shm` and list `/dev/mqueue`, where the user's other programs keep data. On the test machine `/dev/shm` held PostgreSQL's shared memory segments.

- **Fix.** `/dev` is no longer in the read list. A contained agent gets only `/dev/null`, `/dev/zero`, `/dev/full`, `/dev/random`, `/dev/urandom`, `/dev/tty`, `/dev/ptmx` and `/dev/pts`, readable and writable as before.
- **Not listed on purpose:** `/dev/fd`, `/dev/stdin`, `/dev/stdout` and `/dev/stderr`. They are links into `/proc/self`, which is readable, so they work without a rule. A rule for them would be wrong: the rule follows the link where it is built, in the supervisor, so `/dev/stdin` would allow whatever file the supervisor's own input is.
- **Tested** by two tests in `m1.rs`: a decoy in `/dev/shm` (failed before the fix: the agent read it and listed both directories) and a check that the devices programs use still work. Probe P21 runs `python3`, `node`, `git`, `curl` and `cargo build` of a small crate in a contained run on Ubuntu 26.04: all work.

Known limits:

- **System V shared memory and message queues** are not covered by Landlock. Spike G looks at them.
- **Python's `multiprocessing.Lock`** fails in a contained run because `/dev/shm` is not writable. It failed before this change too. `/dev/shm` stays closed.
- **Other devices** (`/dev/kvm`, GPUs under `/dev/dri`, `/dev/net/tun`, serial ports) are not reachable from a contained run. An agent that needs one cannot have it yet; there is no option for it.
- **Not tested:** real agents, and terminals other than the one the test machine gives.

## Found by independent review, 2 December 2026

A second agent ran the suite and its own probes on Ubuntu 26.04, kernel 7.0, with Landlock. The suite passed, and the probes found four defects. All four are fixed, each with a test that failed first (`crates/violetfish/tests/m4.rs`).

| Defect | Cause | Fix |
| --- | --- | --- |
| Orders issued in parallel under one key were mostly refused as "replayed", while the tool still printed "latched as held" | Replay protection required each record's epoch to exceed the last. Parallel commands have epochs a millisecond apart and arrive in any order. The same rule was in the IETF draft | A supervisor now refuses a record it has already acted on, and an order older than a later reset of the same name (and the reverse). Orders of one kind are accepted in any order. Resets now expire like orders. Draft and schema changed to match (D-41) |
| The tool reported success wording when a running agent refused an order | The latch line was printed regardless | A refused or unanswered order prints "order NOT applied, the agent is still running", a summary, and exits with status 5. Since item U (D-98) a refused order exits 7, and an unanswered one takes the other route |
| A contained agent could ask another run's supervisor for its status and hold connections open | The supervisor only recognised processes of its own run; everything else was treated as the operator | A caller that carries any run's marker, or has any registered supervisor above it, is refused before its request is read. Other connections are capped at 64 and given two seconds (D-42) |
| Several first-use commands at once each created and enrolled a key | Create-then-write with no exclusion | The key file is created atomically; the losers use the winner's key (D-43) |
| A kill landing between the `run` command's latch check and the run registering reached nothing | Check-then-act across two processes | The supervisor registers the run, then checks the latch, before starting the agent. An order latches before it looks for runs, so one always sees the other (D-44) |

The reviewer also noted that a latch file that could not be read counted as no latch. It now latches its name until reset (D-49).

Limits of these fixes:

- The start-up gap was never hit by timing, in the review or here. The fix is argued from the ordering and tested by starting a supervisor directly under a latched name.
- `status` is still answered for any process of the same user that is outside every run. Only orders and resets need a key.
- With the macOS-style tracking, an agent that both drops the marker and detaches from its supervisor is taken for an outside caller. On a Mac with SIP on, so is one that detaches unseen and runs one of Apple's own programs, marker or not. It still cannot issue orders, but it can read status and occupy connections.
- A reset is refused if the run was held or killed after the reset's issue time. Across machines with differing clocks this could refuse a valid reset.

## Found while building this

After the algorithm identifier changed, the suite failed because `violetfish` picked up a `killhookd` binary left beside it by an earlier build, and that older supervisor refused the new orders. The refusal was correct. The tests now always use the built-in supervisor (`KILLHOOKD_BIN=self`). The lesson for a release: `violetfish` and `killhookd` must be installed as a matched pair, and there is no version check between them yet.

IN-30d (an unreachable provider) failed twice in about twenty full-suite rounds on Ubuntu 26.04, once in each tracking mode; the assertion values were not kept. **Fixed 3 December 2026, cause unconfirmed.** The test freed the port it pointed the proxy at, so a test running beside it could start listening there. It now holds the port bound, not listening, for the whole test. It could not be made to fail in 75 runs before the fix, so the fix closes the one race found, not a proven cause. If it fails again, the check now keeps the assertion values. On macOS that fix did not hold: with the port bound but not listening, the test timed out ("timed out waiting for 3 log lines", CI, 3 December 2026), so a connection there was not refused. On macOS the test now uses port 1, which no parallel test is given, because tests take their ports from the ephemeral range. On both platforms it first checks that the port refuses a connection, and fails, naming the port, if it does not.

*Item O, 9 December 2026.* **On macOS, cause confirmed: the test's own setup.** XNU drops a segment sent to a socket in the CLOSED state, which is what a bound socket that is not listening is, without a reset (`bsd/netinet/tcp_input.c`). So the proxy's connection waited instead of being refused. Linux looks only for listening sockets and refuses at once. The CI history matches. On macOS, the test failed in all 15 jobs that held the port bound, and timed out every time. It passed in all 42 jobs before that change and in all 35 since port 1. All 15 CI failures of `in30d` were in that window. **On Linux, the cause stays unconfirmed.** It has never failed in CI. On Ubuntu 26.04 it did not fail in 600 runs with the old setup put back (the port freed before the proxy connects), nor in 600 with the current one. Each 600 is 200 runs alone and 100 rounds of the whole `m3` suite pinned to two CPUs, in each tracking mode.

IN-31a and IN-32a failed once each, in one CI run on 3 December 2026: the run was held, and the hold's report was missing from the audit log. **Fixed 3 December 2026, cause confirmed** (D-61): the supervisor showed the new state before it wrote the report. A first reading of the failures took them for a missing order; the failing lines were the report lookups.

IN-30b (a streamed response arrives as a stream) failed four times in CI: the events arrived 233, 326, 399 and 388 ms apart against a 400 ms minimum (#18). **Fixed 8 December 2026, cause unconfirmed** (item O). It did not fail in 1,000 runs on Ubuntu 26.04, idle, with every CPU busy, and with the whole suite pinned to two CPUs, in both tracking modes. The likeliest cause is the fake agent: `perl`, which stamps each event, started beside `curl`, so a `perl` slow to start stamps the first event late. Delaying `perl`'s start by 400 ms gives exactly this failure. `perl` now loads first and starts `curl` itself; with the same delay the test passes, and it passed 800 runs after the fix. If it fails again, the next step is to log when the proxy forwards each event, which separates the proxy from the measurement.

IN-31a (a call that would exceed the budget never reaches the provider) failed twice on macOS in CI, on 6 December 2026 (#28). Its last assertion, that the agent never finished its calls after a reset, was a race: the proxy answers a refused call and raises the hold at the same time, so the fake agent got through its remaining 46 calls, all refused, before the hold landed. Nothing reached the provider and the run ended held, which is what the budget promises. **Fixed 8 December 2026, assertion corrected** with the owner's approval (item O): the test now checks that every call after the cap was refused, and the agent is given 10,000 calls so that it is still calling after the reset. Not reproduced on Ubuntu 26.04 before the fix in 800 runs, in both tracking modes, idle and with every CPU busy: on Linux the hold lands sooner.

The start-up window test (D-56) failed five times on macOS in CI: on 3 December 2026 (`win3x4`, `win3x1`, `win3x1`), and twice on 10 December 2026 on `main` (`win1x9`, then `win1x4` when the job was rerun) (#34). Each time, the run was stopped or refused, but one agent had run. **Fixed 10 December 2026, cause unconfirmed** (item O): the test's setup. A kill must write its latch before the supervisor checks it, or the agent starts and the kill stops it there, which D-44 allows. On Ubuntu 26.04 a kill wrote its latch 396 to 402 ms before the check, in 2,000 tries, so a kill had to be about 400 ms late to miss. Holding every kill 600 ms before it writes its latch gives exactly this failure, with the run killed after its agent started (status 137). The window is now 2 s, which leaves 1.9 s of room, and a failure now shows the run's exit status and the kill's output, which separates a late kill from an agent started despite a latch. It did not fail in 400 runs on Ubuntu 26.04 before the fix, nor in 400 after it (200 in each tracking mode): on Linux a kill is not late enough. If it fails on macOS with the longer window, the next step is to time the kill there.

IN-34a (an unsigned order is refused) failed once on macOS in CI, on 9 December 2026, in its teardown (#31). Every assertion had passed, then the run was still there 10 s after the test's cleanup kill: "a run did not exit". The log does not show what the kill said. **Not fixed, cause unknown, and a product failure is not ruled out** (item O). On Ubuntu 26.04 the m2 tests ran 400 times, three at a time, 200 in each tracking mode, without a failure. In the 6,800 teardowns, the cleanup kill took at most 61 ms (367 ms observed), and the run was gone at most 122 ms after it. A runner would have to be about 80 times slower than that to miss the deadline. So a kill that did not land, or a run that did not end after a kill, is at least as likely as a slow runner, and the second would be a product failure. Since 12 December 2026 the failure says what the kill answered, what `status` showed at the deadline, and every process still below the run's `vf`, with its state.

## Dependencies

The proxy added `ureq` with `rustls` for the outbound TLS connection, which brings in `ring` and needs a C compiler to build. The decoy rule added `aho-corasick` (D-63), which uses `memchr`, already in the tree through `serde_json`. Everything else is still `libc`, `serde_json`, `landlock` and `ed25519-dalek`.

## Measured so far

On the build machine, with signing in place, kills of a small fake agent reported 26 and 27 ms from issue to confirmation and a hold of one child reported 41 ms. Before signing, a kill read 13 ms and a hold 24 ms. These are single readings from one machine, not a benchmark.

- **Kill under CPU load, a measured limit.** With 8 processes spinning on the CPU beside the run, a kill took a median of 20.6 ms, against about 6 ms for a kill through a control group (cgroup), as measured by AgentOutlaw (run `20261212T023017Z-6be046`, outlaw O12). Recorded as a limit, not a defect; KillHook is not tuned for it.

## Departures from the blueprint

- Per-run supervisors in place of a per-user daemon (D-21).
- The CLI, not a daemon, writes latches and coordinates an order across runs (D-22).
- A latch applies to the order's target as given. Killing one run does not block later runs of the same agent; killing the agent name does (D-23).
- Containment is done in-process with Landlock, not through a container runtime or a separate backend process (D-25).
