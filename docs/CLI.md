# Command reference (target for 0.1)

The binary is `violetfish`. `vf` is an optional short name, a link to it that you make yourself (see Install in `README.md`). Both accept the same arguments.

All KillHook operations are under the `killhook` subcommand.

## run

```
vf killhook run [options] -- <command> [args...]
```

Starts `<command>` under `killhookd` and prints the run's name.

| Option | Meaning | Default |
| --- | --- | --- |
| `--name <label>` | Agent label used in the run's name | Base name of the command |
| `--workspace <dir>` | The folder the agent may see and write | Current directory |
| `--env <NAME>` | Pass this variable from the caller. Repeatable. Not a variable VioletFish sets itself (see below) | None |
| `--env-file <file>` | Pass the variables in this file. Not a variable VioletFish sets itself | None |
| `--allow-ro <path>` | Let the agent read and execute this path. Repeatable | None |
| `--allow-rw <path>` | Let the agent read and write this path. Repeatable | None |
| `--observed` | Run without file scope or signal scope. Printed as a warning and recorded in reports | Off |
| `--allow-unix-sockets` | Let the agent create and connect to UNIX sockets. By default a contained agent cannot (on macOS it may reach only the name resolver and its own supervisor), because any local service listening on one could act for it outside the sandbox. Use only for an agent that needs a specific local service, and know that it reopens that route | Off |
| `--allow-port <n>` | Let the agent connect to TCP port `n` on any address. By default a contained agent on Linux can connect only to ports 53, 80 and 443, and to the model proxy when it is on, because a local service listening on another port could act for it outside the sandbox. Repeatable | None |
| `--allow-all-ports` | Let the agent connect to any TCP port. Printed as a warning. Cannot be combined with `--allow-port`. It does not lift the bind rule (D-226) | Off |
| `--allow-bind <n>` | Let the agent bind TCP port `n`, on any address, and so serve on it. By default a contained agent on Linux may bind only port 0, which asks the system for a free port; any other port gets "Permission denied" (EACCES), so that the agent cannot take a stopped receiving system's or check service's port (D-220, D-221). Refused, with exit status 2, for the check service's port (the one in `warden/check-address`, whether or not the service runs) and for the port of a route of the run on a loopback address (D-223). `1` to `65535`; repeatable, one port each; no ranges yet (D-229, proposed). Has no effect with `--observed` | None |
| `--key-env <NAME>[@<route>]...` | Let the proxy hold the provider key in variable `NAME`. The agent gets `NAME=killhook-held` (`killhook-held-NAME` when several are held) and the proxy puts the real key in on the way to the provider, only where the agent sent the placeholder, in one of the route's places: `x-api-key` on the `anthropic` route, `authorization: Bearer` on the `openai` route, those given with `--upstream-key` on a route you add. The key goes only to the routes named with `@<route>` (D-141, D-149). Only `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` may name none: they go to the `anthropic` and `openai` route. Any other key without a route is refused at start, with exit status 2. A placeholder sent on any other route goes as written, and the provider refuses it. Each route named must exist. Turns the proxy on. Repeatable. Linux only, and not with `--observed` | None |
| `--decoys <file>` | Hold the run when a request through the proxy carries one of the decoy strings in `<file>`. See "Decoy strings" below. Needs `--key-env`. Turns the proxy on | None |
| `--proxy` | Send the agent's model calls through the supervisor's proxy and count them | Off |
| `--budget <amount>` | Limit for the run: `<n>calls`, `<n>tok` (input plus output tokens) or `<amount>usd`. Only model calls count, and a model call is a `POST`: a `HEAD` or `GET`, such as a client's connection check, passes uncounted unless the run is held (D-62). Turns the proxy on | No limit |
| `--prices <file>` | Price table for a budget in `usd`: `{"<model prefix>": {"input": 3.0, "output": 15.0}}`, in dollars per million tokens. The longest matching prefix wins | None |
| `--loop-limit <n>` | Hold the run at the nth identical model call in a row, or `off`. Turns the proxy on | 3 when the proxy is on |
| `--upstream <name>=<url>` | Add a provider, or replace `anthropic` or `openai`. The agent gets `KILLHOOK_PROXY_<NAME>` for a new one. Repeatable | The two providers |
| `--upstream-key <route>=<place>[,<place>]` | Where a held key travels on a route added with `--upstream` (D-140). A place is `bearer` (`authorization: Bearer <key>`), `header:<name>` (the lower-case header `<name>` carries the key as it is) or `query:<name>` (the query parameter `<name>` carries it). Without it, an added route gets no key, unless it is a checked route, which gets `bearer`. Refused for `anthropic` and `openai`, which keep their places; for a header the proxy sets itself or that belongs to one connection; for a route no `--upstream` adds; and with `query:` on a checked route, since the call token's digest covers the request target (D-149). One per route, repeatable. Examples: `gemini=header:x-goog-api-key,query:key`, `deepseek=bearer` | None |
| `--check <route>=<class>` | Make a route added with `--upstream` a checked route of the commit check (`docs/COMMIT-CHECK.md`, part 1). Each call on it leaves with a call token signed by the Warden in `KillHook-Call-Token`, after its release is written to the audit log; the held key goes in `authorization: Bearer` where the agent sent its placeholder; a token the agent sent itself is dropped, and one in the response is taken out. `<class>` is `pending`, `final`, `leased` or `compensable` (D-200; `docs/LEASED-COMPENSABLE.md`). A `leased` call's effect lasts while the receiving system renews it with checks of the call's own token (D-201). Not on a route marked `--mcp`, which takes `pending` and `final` only (D-278). A `compensable` route needs `--undo` (D-204), and the running check service must hold an undo credential for the route's origin, `host:port` as the upstream gives it, or the run is refused with exit status 1 (D-206). Refused on `anthropic` and `openai` (D-76), off Linux, with `--observed`, without a held key named for the route with `--key-env NAME@<route>` (D-75, D-149), with `--allow-all-ports`, when the agent may connect to the route's port or the check service's port, and when no check service is running (D-85). Also refused when the route's port (exit status 2) or the check service's port (exit status 1) is in this system's ephemeral port range, where a contained agent can take it with `listen()` alone (D-222): give the receiving system and the check service ports below the range, which is 32768 to 60999 by default. Every checked route is held to this, whatever its kind. Repeatable, one per route | None |
| `--undo <route>=<METHOD> <path>` | The undo action of a route checked as `compensable` (D-204): what the check service calls at the receiving system after a kill to undo a call's effect (D-205, D-206). `<METHOD>` is `POST` or `DELETE`; `<path>` starts with `/`, holds `{call_id}` exactly once, and otherwise only letters, digits and `/ - . _ ~ %`: no query, fragment or space. The gate fills in each call's identifier and writes the undo action, the route's upstream followed by that path, into the call's `call_released` entry as `"undo": {"method", "url"}`, so the agent can change neither. Refused on a route not checked as `compensable`, and a `compensable` route without it is refused. Repeatable, one per route | None |
| `--final-hold <ms>` | Hold each `final` call at the gate this long before release, and release it only if the run is not held or killed by then (D-80). `0` releases at once. Needs `--check` | 500 |
| `--token-expiry <ms>` | How long after release a call token may first be presented (§8.4, D-112). At least 1. Needs `--check` | 30000 |
| `--throttle-rate <n>` | The rate a `throttle` slows this run to, in calls a minute: a positive number, as the schema's `rate_per_minute` (D-180, `docs/THROTTLE.md`). Under a throttle the run's gate lets one request start each 60/`n` seconds, on every route and of every method, in the order they arrive. A run without it refuses a throttle, and cannot start beneath a throttled name. Turns the proxy on | None: no default rate |
| `--throttle-queue <n>` | The most requests that may wait at the gate under a throttle; the next is answered at once with status 429 and `retry-after` (D-189). A whole number, at least 1. Needs `--throttle-rate` | The rate rounded up |
| `--mcp <route>` | Mark a checked route as an MCP endpoint over Streamable HTTP (D-190, D-191; `docs/MCP-CALL-TOKEN.md`). Every `tools/call` on it is released with the route's class, its call token put in the request's `params._meta["dev.killhook/call-token"]` and never in a header field (D-193); see "On an MCP route" below. Needs `--check <route>=<class>` on the same route, and so everything `--check` needs: refused without it (`--mcp <route> needs --check <route>=<class> on the same route (D-191)`), and when given twice. The route is lower-case letters and digits. Repeatable, one per route. The reference receiving MCP server is `kh-mcp-receiver` (`crates/kh-mcp-receiver/README.md`) | None |
| `--mcp-drain <ms>` | How long a released MCP call's connection to its server is kept, whatever happens on the agent's side and through a hold, halt or kill, counted from its release (D-196). When it runs out the gate closes the connection, which the server takes as a cancellation, and logs `mcp_drain_ended`. At least 1. Needs `--mcp` | 300000 (5 minutes, the draft's wait limit) |
| `--backend <name>` | Sandbox backend. Not implemented | Platform default |
| `--on-daemon-loss <hold or kill>` | What happens to the run when its supervisor does not restart the watchdog within the interval (D-234, `docs/WATCHDOG.md`). The anchor, `vf` itself, signs an order with the Warden key, latches the run `severed`, logs the order, and stops the run's processes (`hold`) or ends the supervisor and the run (`kill`), and reports `severed`; `run` then exits 5 after a kill, and after a hold waits on. A supervisor that comes back takes the hold over and reports `held`; a reset then continues the run. A supervisor that is gone is always killed (D-231). Either level latches the run `severed`, so **a watchdog hold, like a kill, aborts the run's pending released calls (reason 20) and ends its leases**; only a kill triggers undos. The one exception: on a run with a halt in force on its own name or on a prefix above it, a hold leaves the halt's latch, which decides until the halt's deadline (D-281, D-238), the anchor does not deliver the hold when the supervisor comes back, and `status` shows the run frozen by the watchdog (D-236). Anything else refused: `--on-daemon-loss needs hold or kill` | `hold` |
| `--watchdog <ms>` | The watchdog's interval: how long the supervisor may go without restarting the timer before `--on-daemon-loss` applies. The supervisor beats every third of it, while its operation lock is free or has been held less than 15 s (D-232); time in which `vf` itself did not run, such as Ctrl-Z of the whole job, does not count. At least 1000; it cannot be turned off (D-233). A supervisor that is gone is killed at once, whatever this says (D-231). With `KILLHOOK_SYSTEMD=1` and `--on-daemon-loss kill`, the service also has systemd's own watchdog, set to this plus 5 s and fed by the same beats, so that the run is killed when `vf` is gone too, and the service's stop command records it as the watchdog's kill (D-239, D-290 to D-293). It does not leave out time in which `vf` did not run: a supervisor stopped for longer than this plus 5 s is killed even if `vf` was stopped with it. No backstop for `hold` | 30000 |
| `--detach` | Return after starting instead of waiting for the command | Off |

By default a run is contained: the agent can write its workspace and a private home directory, can read those plus system locations and anything given with `--allow-ro` or `--allow-rw`, and cannot signal processes outside the run. `HOME` and `TMPDIR` point into the private home. Tools installed under your own home directory, and an agent's own configuration files, must be allowed explicitly. `run` refuses any allowed path that would expose KillHook's own state. If the system cannot enforce containment, `run` fails and says to pass `--observed`.

On Linux, containment needs Landlock ABI 6, which is in Linux 6.12 or later; Ubuntu 24.04's 6.8 kernel is too old. On an older kernel `run` refuses before the agent starts, with exit status 1, and prints `violetfish: this kernel cannot enforce file scope: ` followed by the reason Landlock gives, then `To run without file scope, pass --observed.` A run with `--observed` works on any kernel, without file scope or signal scope.

`--backend` and `--detach` are not implemented yet.

**Binding (Linux, contained runs; D-220 to D-228, `docs/BIND-PORTS.md`).** A contained agent may bind TCP port 0 and the ports given with `--allow-bind`, on any address, IPv4 or IPv6, and no other; this holds with `--allow-all-ports` too. An ordinary run prints nothing about it. The rule cannot see a `listen()` on a socket that was never bound, which the system answers with a free port from its ephemeral range (`/proc/sys/net/ipv4/ip_local_port_range`, read when the run starts); so a port is guarded only outside that range. `run` refuses, before the agent starts:

```text
violetfish: --check recv: the receiving system's port 41201 is in this system's ephemeral port range (32768-60999); while the receiving system is stopped a contained agent can take that port and receive the held key and the call token: give the receiving system a port below 32768 (D-222)
violetfish: --check: the check service's port 41207 is in this system's ephemeral port range (32768-60999); while the check service is stopped a contained agent can take that port and read every call token checked there: start the check service on a port below 32768 (D-222)
violetfish: --allow-bind 7070: that is the check service's port (D-223)
violetfish: --allow-bind 7071: that is the port of route `recv` (D-223)
```

The first, third and fourth exit with status 2, the second with 1. `--check` is also refused, with status 2, if the range cannot be read. A run with a held key on a route to this machine (`127.0.0.0/8`, `::1` or `localhost`) that is not checked, whose port is in the range, starts, with a warning:

```text
violetfish: warning: route `local` sends a held key to port 41211 on this machine, in the ephemeral port range (32768-60999): if the service there stops, a contained agent can take the port and receive the key (D-224)
```

A receiving system's own listen addresses, its `--listen` and each `--also-listen`, are not known to the run: `kh-receiver` refuses to start, before anything listens, when any of them is port 0 or in the range: on Linux it reads the range from `/proc/sys/net/ipv4/ip_local_port_range` at each start and refuses if it cannot; elsewhere it assumes 49152 to 65535 and warns at each start. Choose a port below the range, such as 7171 (D-222). The bind rule is Linux only: on macOS a contained agent may bind any port, and an `--observed` run has no rule at all.

`--observed` prints three warnings (D-228):

```text
violetfish: warning: --observed gives the agent no file scope and no protection for the supervisor
violetfish: warning: the agent can read and change KillHook's state on this machine: the Warden key, with which it can sign call tokens and verdicts that every receiving system registered with this Warden accepts, and the operator keys, with which it can reset its own latch or another run's. This weakens the commit check of every run on this machine, contained runs included, until the Warden key is replaced
violetfish: warning: the agent can also listen on any free port, so it can take a stopped receiving system's or check service's port and receive the calls and checks sent there
```

With the proxy on, the agent's environment has `ANTHROPIC_BASE_URL` and `OPENAI_BASE_URL` pointing at it. The agent still needs its own key, named with `--env`. When the budget is reached or the agent repeats itself, the call is answered with status 403 and a message starting `KillHook:`, and the run is held; `status` shows why, and `reset` lets it continue. A run held for its budget is held again at its next model call.

How the proxy counts, by provider, is in `docs/PROVIDERS.md`. In short:
- **Tokens** are read from the response in OpenAI's, Anthropic's and the Responses API's shapes, and in Gemini's `usageMetadata` (D-142), also from a stream sent as one JSON array.
- **Token and dollar budgets on Gemini's routes are unverified.** The proxy takes Gemini's counts in a stream as running totals, as the other providers' are. Gemini's documentation does not say so. If they are not, a streamed call is undercounted. Part 3 checks it against the real service (D-151).
- **Under a `tok` or `usd` budget, a call whose usage cannot be read holds the run** (D-143), by rule `budget`. This includes a streamed OpenAI-style call that did not ask for usage: such a client must send `"stream_options": {"include_usage": true}`. The proxy does not add it.
- **The model** is read from the body, or else from a path `models/<model>:<method>`, as in Gemini's own API (D-144). Under a `usd` budget, a call that names no model is refused without holding the run (D-145).
- **A hold or kill of the whole run** stops its model calls at once: new ones are refused and those in flight, streams included, are closed, before the order's report is written (D-146). A breaker trip does the same. A hold or kill of a child leaves them open, since the proxy serves the whole run. Whether the provider stops generating, and billing, when its connection closes is not known.
- **An error from an unreachable provider** names the route only, never its URL, which may hold a key.
- **Under a throttle** (`throttle` below), each request waits its turn at the gate, after the decoy rule and before the budget and the loop breaker, and then goes on as written: the agent gets the same answer, later. A request that would make more than `--throttle-queue` wait is answered at once with status 429, a `retry-after` of the whole seconds until the first waiting request's turn (at least 1), and a message starting `KillHook:`, in a JSON-RPC error on an MCP route (D-199); it is not forwarded, counted or released, and the run is not held. A hold, halt, kill or breaker trip refuses the requests waiting, with status 403 (D-182). A checked call's token is made after its wait, and a `final` call waits its turn, then its final hold. Calls a contained agent makes outside the proxy, on ports 53, 80 and 443, are not slowed.
- **On an MCP route** (`--mcp`), the gate reads each request's body and classes it by an allow-list before anything else but the decoy rule (D-192). It must be one JSON-RPC 2.0 request of MCP revision 2026-07-28, named in `MCP-Protocol-Version` or in `params._meta`, with an `id` that is a string or an integer, no member name twice at any level, and an `Mcp-Method` header, if any, equal to its method. A `tools/call` is a call: released with a token, as on any checked route, its digest D-73's over the body as forwarded with the token's value emptied (D-194). `server/discover`, `tools/list`, `prompts/list`, `prompts/get`, `resources/list`, `resources/templates/list`, `resources/read`, `completion/complete` and `subscriptions/listen` pass with no token and no release record. Everything else is refused: other methods (`tasks/*` included), notifications, responses, batches, a `tools/call` without `params` or declaring the tasks extension, and a request already carrying `dev.killhook/call-token`. A refusal on an MCP route is a JSON-RPC error with the request's `id` (or `null` when it could not be read), code `-31001`, a message starting `KillHook:`, HTTP 403 (D-199), except under a throttle when the queue is full: the same JSON-RPC error, with status 429 and `retry-after` (D-189). MCP requests are not model calls: never counted or metered, and refused only while the run is held. A released call's answer is passed as it arrives, but cut before any copy of its token, which is logged as `mcp_token_cut` (D-195). Its connection to the server is kept until the answer ends or `--mcp-drain` runs out, through the agent's hang-up and through a hold, halt or kill, which close the run's other connections as above (D-196). The agent's client sends the placeholder as its bearer credential; the gate puts the held key in its place.

### Decoy strings

A decoy is a string the agent should never see, such as a fake credential planted where only a misbehaving agent would look. With `--decoys <file>`, a request through the proxy that carries one is not forwarded: the agent gets status 403 and a message starting `KillHook:` that names the rule `decoy` and never the string, and the run is held by an order issued by rule `decoy`, as a budget hold is. The whole run is held, child agents included.

- **The file.** One decoy per line; blank lines are skipped. Each decoy has 16 to 256 characters of printable ASCII without space and without `" \ / < > &`, and at least 10 distinct characters. At most 64 decoys. `run` refuses the file otherwise, before the agent starts, naming the line and never the string. Generate decoys at random, for example with `head -c 18 /dev/urandom | base64 | tr -d '/+='`.
- **Where the file lives.** `run` refuses a file the agent may read: inside the workspace, the private home, a system location such as `/etc` or `/opt`, or any path given with `--allow-ro` or `--allow-rw`. It also refuses a file with more than one name (a hard link), because another name could be in the agent's reach.
- **Needs `--key-env`.** Without a held key the agent could call the provider directly, where the rule sees nothing, so `run` refuses `--decoys` without `--key-env`, with exit status 1. So the rule needs Linux and a contained run, as a held key does.
- **What is searched.** Every request through the proxy, whatever its method: the request line (also with its percent escapes undone), the headers, the body as sent, every string of a JSON body with its escapes undone, and each decoy's base64 forms, which find a decoy inside a file sent base64-encoded. A request body sent with `content-encoding` other than `identity` cannot be read, so it is refused with status 403 while the rule is on; that refusal does not hold the run.
- **What is not caught.** A decoy the agent or the model transforms on purpose: split, reversed, re-encoded, translated or hashed. A decoy sent on a connection that does not pass through the proxy is not seen. The held key only ensures that a model call sent that way is not authorised.
- **Where the strings are.** `run` reads the file once and passes the strings to the supervisor in its environment, in `KILLHOOK_HELD_DECOYS`, as it passes a held key, never on a command line. The agent's environment does not have it, and a contained agent can read neither the supervisor's environment nor its memory, as for the held key (D-54, probe P22). The strings are never written to the audit log, the run record, a report or `status`, which shows only how many decoys the run holds (`model.decoys`).
- **After `reset`.** A reset does not clear a run held by this rule, and this is intended. The agent's conversation still holds the decoy, so its next model call carries it again and is held again. Until that call, the run's processes run again, so a tool the agent had already started can act in that window: reset a decoy-held run only if you accept that. Leave the run held while you look into how the agent reached the decoy, then kill it and start a new run if the work must go on. See `reset`.

Without `--detach`, the command's standard input, output and error are connected to the terminal, and `vf` exits with the command's exit status.

The agent's environment also carries `KILLHOOK_NAME`, the run's name, and what `child` uses to reach the supervisor: `KILLHOOK_REGISTER` (a pipe, in contained runs on Linux) or `KILLHOOK_SOCK`.

What each process of a run holds in its environment, on Linux in the default mode:

| Process | Its environment |
| --- | --- |
| `vf`, the anchor | The caller's whole environment, held keys included: it is the process the caller started |
| The supervisor | `PATH`, `HOME`, `TERM`, `LANG` and `USER` as the caller has them, with `HOME` and `TMPDIR` pointing into the private home in a contained run; every variable given with `--env` or `--env-file`; `KILLHOOK_NAME`, `KILLHOOK_SOCK` and `KILLHOOK_ANCHOR_FD`; and for each `--key-env NAME`, the placeholder in `NAME` and the key itself in `KILLHOOK_HELD_KEY_NAME`; with `--decoys`, the decoy strings in `KILLHOOK_HELD_DECOYS`. No other variable of the caller's |
| The agent, and every process it starts | The supervisor's, without `KILLHOOK_ANCHOR_FD`, any `KILLHOOK_HELD_KEY_` variable or `KILLHOOK_HELD_DECOYS`; with the run marker `KILLHOOK_RUN_ID`, the proxy's addresses when it is on (`ANTHROPIC_BASE_URL`, `OPENAI_BASE_URL`, `KILLHOOK_PROXY_URL` and one `KILLHOOK_PROXY_<NAME>` for each added upstream), and `KILLHOOK_REGISTER` in a contained run |

The variables given with `--env` and `--env-file` are therefore in the supervisor's environment as well as the agent's. They are the agent's own, so this gives no process access to anything it could not already read in the agent's environment.

A run's name begins with its owner, the user that started it (`$USER`). The owner `killhook-warden` is reserved for the Warden's own calls, which the check service's undos carry (`anl://killhook-warden/undo`, D-207), so `run` refuses it before anything starts, with exit status 2.

`run` refuses to pass on a variable VioletFish sets itself: `KILLHOOK_RUN_ID`, `KILLHOOK_NAME`, `KILLHOOK_SOCK`, `KILLHOOK_ANCHOR_FD`, `KILLHOOK_ANCHOR_SOCKET`, `KILLHOOK_REGISTER`, and any name starting `KILLHOOK_HELD_` or `KILLHOOK_PROXY_` (D-70). `--env` with one exits with status 2; an `--env-file` line with one exits with status 1, naming the line. Above all the run marker: in the supervisor's environment it would make the supervisor look like a process of whichever run it names. Settings VioletFish only reads, such as `KILLHOOK_STATE_DIR`, may still be passed on.

The key the proxy holds never appears in the agent's environment or in that of any process the agent starts: they have only the placeholder. IN-54a (`in54a_the_proxy_holds_the_key_and_the_agent_never_sees_it` in `crates/violetfish/tests/m3.rs`) checks this from outside the sandbox, in the environments the kernel holds for the agent and for a process it started, and checks that the agent cannot read its supervisor's environment. A contained agent cannot read the supervisor's memory either (probe P22). Programs running as you outside the run can read the supervisor's environment, key included, as they can read `vf`'s; your own account is outside the threat model (D-54).

With `KILLHOOK_SYSTEMD=1` the supervisor's environment, as `/proc/<pid>/environ` shows it, is the user manager's plus `KILLHOOK_ANCHOR_SOCKET`, and with `--on-daemon-loss kill` systemd's `NOTIFY_SOCKET`, `WATCHDOG_PID` and `WATCHDOG_USEC` (D-239), which the supervisor reads before the run's environment replaces its own, so the agent never has them. The run's variables, held keys included, reach it over the anchor's socket and stay in its memory (D-60). The agent's environment is the same as in the default mode.

**Do not identify a run's processes by an environment variable you gave it.** In the default mode, a search of the process table for a variable given with `--env` or `--env-file`, or for `KILLHOOK_NAME`, also matches the supervisor, and in either mode a search for any variable of the caller's also matches `vf`. Killing what such a search finds kills the supervisor too, and the run is then failed closed (D-59). The run marker, `KILLHOOK_RUN_ID`, is set on the agent and the processes it starts only, not on the supervisor or `vf`, though a process can remove it from its own environment. `status --json` lists the run's processes in `pids`.

## child

```
vf killhook child --label <label> -- <command> [args...]
```

Run from inside a run. Registers the calling process as a child agent named `<its current name>/<label>`, then becomes `<command>`. Everything the command starts belongs to the child. Inside the command, `KILLHOOK_NAME` is the child's name, so a child can register children of its own.

The supervisor decides the parent name from the process that is asking, so a process can only register itself, under the name it is already in. Registration is refused if the name is latched (exit 3), is in use by a live child, or the parent is not running.

`hold`, `kill` and `reset` accept a child's name. They act on that child and anything beneath it, and leave the rest of the run alone.

## status

```
vf killhook status [<name or prefix>] [--json]
```

Lists runs with name, state (`halting until <deadline>` during a halt), containment, start time, and model calls, tokens and budget when the proxy is on, with each run's child agents beneath it. With a name or prefix, lists only what is beneath it.

Each latch is listed as `latched: <name>  <state>  order <id>  reason: <text>`, and with `--json` in `latches`. A latch is a claim; its order's final report, a report with result `killed` or `severed`, is the proof. A `killed` or `severed` latch whose order has no final report in the audit log shows as its own state, `killed, no report` or `severed, no report`, with a line `the latch says <state>, and no final report of order <id> is in the audit log: the latch claims the stop, and nothing proves it`; with `--json` its entry has `"reported": false`, and `state` keeps its value (D-267). For a moment it is how any stop looks, since the latch is written first; it stays so only when whatever was to write the report is gone, as when the machine itself was lost. A latch whose order is not in the audit log at all is shown with `"order_logged": false` (D-258, D-259). A latch that a reset covering it should have removed, written before that reset was issued, where a run accepted the reset, is shown with a line `reset <id> covers this latch and was accepted, but the latch stays: <names> resumed, ...` that names `vf killhook reset <name>`, and with `--json` its entry has `"unfinished_reset": {"id", "resumed"}`, the reset and the names its runs resumed; `state` keeps its value (D-269). The reset did not finish, as when `vf` was lost before it removed the latches, or another run refused it: the resumed runs run, but the gate refuses their calls on checked routes and nothing new starts beneath the latch. `status` only reports it, and another reset removes the latch.

A throttled run shows state `throttled` and a line `throttled: <n> calls a minute (order <id>), <k> calls waiting, at most <q>`; with `--json`, the run's `model.throttle` is `{"rate_per_minute", "order", "waiting", "queue"}`, `null` when no throttle is in force. Each throttle order that a run starting beneath its target would still be applied is listed as `throttle: <target>  order <id>  new runs beneath it start throttled until <expires_at>`, and with `--json` in a top-level `throttles` array beside `latches`: `{"target", "order", "reason", "issued_at", "expires_at"}`.

## throttle

```
vf killhook throttle <name or prefix> --reason <text>
```

Slows every run beneath the target to the rate it was started with, `run --throttle-rate` (draft 00 Section 6.3, Table 4, Table 12; `docs/THROTTLE.md`, D-180 to D-189). New calls at the run's gate are slowed, not refused; calls already released get `go` at the check service. Nothing is frozen, latched or ended, and child agents of a throttled run are throttled with it.

The order is signed with the operator key, with `require` `applied`: the draft gives no observation that confirms a throttle, so each report lists the run's gate routes as grants at stage `applied`, with no residual and no `time_to_halt_ms` (D-185). The command prints, for each run, `<name>  throttled  <n> calls a minute`. Its `expires_at` is five minutes after issue, as for every order: the time until which it may be applied, not how long it lasts.

A throttle lasts until a `reset` that covers the run, the run's end, or a higher level (D-183): a hold, halt or kill of a throttled run replaces the throttle, and after a reset of the hold the run is `running`, its calls not slowed. A throttle of a run already held or halting is accepted and changes nothing: the report's result is the higher state, and the run is not throttled once that is lifted (D-186).

The command also keeps a record of the order until its `expires_at`, under the state directory in `throttles/`, never in `latches/`. A run that starts beneath the target before then starts throttled, and writes its own report for the order; one that would start so without `--throttle-rate` is refused at start, with status 3, and says which throttle covers it (D-188). A reset of the target, or above it, removes the record. A reset of a narrower name that overlaps it supersedes the order for the runs that start after it (draft Section 6.2, check 5).

Refused before anything is issued, with status 3: a target latched `killed` or `severed`, or halting past its deadline. Refused by a run's supervisor, with status 7: a run started without `--throttle-rate` (D-180), and a target that is a child of a run and does not cover the run, since the gate serves the whole run (D-187). **When a supervisor does not answer**, a throttle has no other route: the command says the throttle was NOT applied to that run, and exits with status 7 (D-187). Hold the run if it must stop. The record stays, so a run that starts beneath the target before its `expires_at` is still throttled.

## hold

```
vf killhook hold <name or prefix> --reason <text>
```

Freezes every run beneath the target, or the child agent the target names. The name is latched as `held`. The order is signed with the operator key; the first use creates that key. If a running agent's supervisor refuses the order, the command says the order was NOT applied, with the supervisor's reason, and exits with status 7; the latch is still set. A `hold` on a name latched `killed` or `severed` is refused at once with status 3, and the latch is left as it is (D-96).

The latch is written before the order goes to the audit log, and both before the order is sent (D-258), so the gate and the check service treat the name as held from the moment the order is on record. If the order cannot be written to the audit log, the command exits with status 1 and says so: the latch stays, the order was not sent to any run, and a reset removes the latch. The same holds for `halt` (D-268), but not for `kill`, which the log never stops (D-283, below); a halt's latch stays `halting` until its deadline, the deadline read from the order the latch carries, and reads `killed` after it. The latch carries the signed order, so `repair` can write it to the log later (D-259).

**When a supervisor does not answer** (D-93, D-97). A supervisor says it has received an order as soon as it reads it. If it does not say so within 2 seconds, or does not reply within 15, the command stops the run's processes itself, found as the anchor finds them, and leaves the supervisor alone. It writes a report of its own, result `severed`, with an item for each process it stopped and the supervisor listed as residual with `why` `unreachable`. It latches the name as `severed`, and exits with status 6 if every process it found is stopped, 5 if not. On Linux the supervisor may still apply the order later, until it expires; `report <order id>` shows it. On macOS a record whose sender gave up before the supervisor accepted it is dropped by the system, and never applied. A hold is never turned into a kill. When the target is a child, the whole run is stopped, since only the supervisor knows which processes are the child's, and the run's name is latched `severed` too: reset the run to let it continue.

**A latch already on the name** (D-281). Before `hold`, `kill` or `halt` writes its latch, it reads the one there. If that latch carries an order the audit log does not hold, the order is written to the log first, as `repair` writes it and under its checks, with `order_repaired`. A carried order that fails those checks, or a latch that carries none or cannot be read, is not logged as an order: the latch is replaced, an entry `latch_replaced` names it, its state, its order id, why, and the order that replaced it, and the command says so on standard error. If the log takes neither, a `hold` or a `halt` latches nothing, neither logs nor sends its order, and exits with status 1, naming the order the latch carries. A hold or a halt never replaces a higher latch: one written while the command was being issued, which its first check did not see, is left, and the command exits with status 3 having logged and sent nothing. A halt writes its latch only where none is. The other route writes its `severed` latches the same way, and a halt's other route carries the signed halt.

**A kill is never stopped by the log** (D-283). If the log will not take the order a latch on the name carries, `kill` sets that latch aside: a second name for its file, `<name>.<its order>.<the kill's order>.aside` in the latches directory, which stops nothing. Then it writes its own latch and sends the kill. It also sends the kill when the log will not take the kill's own order, and when its latch cannot be written at all. It then exits with status 9, applied but the log incomplete, naming each order the log does not hold and the `repair` that writes them there, or 10, applied but not latched, naming each name it could not latch: nothing stops a new run beneath such a name until another kill latches it. The anchor and the stop command, failing a run closed, set a latch aside in the same way and latch the run `severed` by their own order.

**The lock on a name** (D-281, D-284). Each writer holds an exclusive lock on `<name>.lock` beside the latch while it reads and replaces the latch, and waits for it two seconds at most. After that wait only a writer of a kill's latch, `killed` or `severed`, goes on without the lock, and writes an entry `latch_unlocked` naming the latch, its state, its order and how long it waited. A `hold` or a `halt` writes nothing: it exits with status 1 having latched, logged and sent nothing, and says that a kill goes on. The loop breaker logs and applies its hold without a latch.

## halt

```text
vf killhook halt <name or prefix> --reason <text> --deadline <time>
```

Stops a run gently, with a deadline (draft 00 Section 6.3, Table 4; `docs/HALT.md`, D-170 to D-179). `--deadline` is required: an RFC 3339 time, or a time from now such as `500ms`, `30s` or `5m`. It must be in the future; to stop a run at once, use `kill`. The order's `expires_at` is the later of five minutes and the deadline.

When a run's supervisor accepts the halt, the run and its children go to `halting`. No new use begins: the run's model proxy refuses every new call, and a checked route releases nothing, but calls already in flight go on to their end, unlike after a hold or a kill. A call already released to a receiving system that honours the commit check gets go until the deadline. Nothing new starts under the name, and no child registers. **No process is asked to stop:** how a halt asks is open in the draft (D-174), so the run goes on until it ends by itself or until the deadline. If it ends first, the halt has completed: result `killed`. At the deadline, whatever is left is killed by the supervisor, with no further order: result `killed`, or `severed` if anything is residual. Either way the run's name is latched with the result, and a `reset` is needed before it is used again.

The command latches the target `halting`, then writes the order to the audit log (D-268), prints the `halting` report of each run, and waits, printing each run's final report when its halt ends. Interrupting it does not stop the halt; `vf killhook report <order id>` shows how it ended. Each final report has `time_to_halt_ms`, from the order's issue to the last confirmed item.

Refused before anything is issued, with status 3: a target latched `killed` or `severed`, or halting past its deadline; latched `held`, since a hold and a halt together are open (D-178); already `halting`, since a second halt is open (D-179). With status 7: a target that is a child of a running run and does not cover the run, since the gate cannot tell a child's calls (D-170). A supervisor also refuses a halt whose deadline is missing, not a time, before its `issued_at` or after its `expires_at` (D-171, D-172); `vf` never sends one.

A `kill` during a halt applies at once, and the halt's final report says how it ended. A `hold` on a halting run is refused (D-178). A `reset` does not end a halt: `halting` is not a latched state (draft Section 9), so the halting latch stays until its deadline, after which it reads as `killed` and a reset removes it.

**When a supervisor does not answer** (D-173). If the supervisor does not answer the halt, the command ends the run at once by the kill's other route, as `kill` does (D-92): without its supervisor the gate cannot be closed. If it answered but has written no final report by the deadline, plus 5 seconds, plus 15, the command takes the same route then. If the run's supervisor is lost during the halt, the run fails closed at once, as for any run (D-59, D-99), and the command says the run ended without a final report (status 6).

## kill

```
vf killhook kill <name or prefix> --reason <text>
```

Ends every process of every run beneath the target, or of the child agent the target names, confirms by enumeration, latches the name, and prints one report per name acted on. The order is signed with the operator key. If a running agent's supervisor refuses it, the command exits with status 7.

**When a supervisor does not answer** (D-92, D-97). If the supervisor does not say within 2 seconds that it has received the order, or does not reply within 15, the command kills that supervisor, after checking its pid and start time against the run's record, so that the run fails closed as it does for any lost supervisor: the anchor, or the user manager with `KILLHOOK_SYSTEMD=1`, ends the run and writes its own `severed` report. Whatever of the run is still there after 5 seconds the command kills itself, and anything alive after a further 5 seconds is residual. It writes a report of its own, result `severed`, with an item for each process it killed and the supervisor listed as residual with `why` `unreachable`. It latches the name as `severed`, and exits with status 6 if nothing of the run is left running, 5 if something is. When the target is a child, the whole run is ended, and the run's name is latched `severed` too.

## reset

```
vf killhook reset <name or prefix> --reason <text>
```

Asks each running agent's supervisor first. A held run or child resumes, unless a latch above the target still covers it. A run that `hold` stopped by the other route resumes too, even if its supervisor never read the hold: the reset removes its `held` or `severed` latch. The latches the target covers are removed only when every supervisor asked has accepted, or when no run exists at or beneath the target (D-95). Only the latches seen before the first supervisor was asked are removed. A run this reset resumed can be held again, by a rule, while the reset waits for another supervisor; that new latch stays, and the command says so. If a supervisor refuses the reset, the command prints its reason and exits with status 7. If one does not answer, it says the outcome is unknown and exits with status 4; that supervisor will not apply the reset later (D-94). In both cases nothing is changed: the latch stays. If every supervisor asked accepted and a latch cannot be removed after, the command says so, that the runs it resumed cannot make calls on checked routes until it is, and that the same reset again removes it, and exits with status 1 (D-269). A killed or severed name may be used by a new `run` or `child`. Reset never starts anything, and does not end a halt: a halting latch stays until its deadline (D-176). The reset is signed, and the key must be enrolled for the `reset` role.

Before it removes a latch whose order the audit log does not hold, the reset writes that order to the log from the latch, as `repair` does, with `order_repaired` (D-281). The order is then later in the log than the reset. It is not delivered to any run, and a hold is not in force again: the check service and the gate read holds from the latches, which are gone. A repaired kill, or a repaired halt past its deadline, still counts for the calls released before it in the log, as any repaired order does (D-259). A latch whose carried order fails `repair`'s checks, or that carries none or cannot be read, is removed after an entry `latch_removed` names it, its state, its order id, why, and the reset. If the log takes neither, that latch is not removed, and the command exits with status 1 as for any latch it cannot remove.

A reset whose target covers a throttled run ends its throttle, whether or not it removes a latch: the run is `running` again, and the command prints `<name> is no longer throttled` (D-183). When every supervisor asked has accepted, it also removes the records of the throttle orders the target covers, so runs that start beneath them are no longer throttled (D-188). A throttle is an order: a reset issued before a throttle and delivered after it is refused by the run, with `superseded: an order was accepted for this run after the reset was issued` (draft Section 6.2 check 5 and Section 9; D-186).

A run held by a breaker resumes, but its next model call is checked again. A run held for its budget is held again at once. A run held by the decoy rule is held again as soon as it sends the decoy again, which an agent does at its next model call, because its conversation still holds it. This is intended: no reset can take the decoy out of the agent's context. Between the reset and that call the run's processes run again, so a tool the agent had already started can act in that window. Reset such a run only to let it write out its state, and only if you accept that; to go on with the work, kill it and start a new run.

## repair

```
vf killhook repair <name or prefix>
```

Writes to the audit log the order of each latch at or beneath the target whose order is not in the log, from the order the latch carries (D-259), each under a lock on the latch's name that every writer of a latch takes (D-281), and marks each with an `order_repaired` entry: the order, the latch's name, state and time, whether the order was signed, and the time of the repair. `status` names such a latch: `<name> is latched as <state> by order <id>, which is not in the audit log: vf killhook repair <name> writes it there from the latch`. It changes no latch and starts nothing.

A latch a kill set aside (D-283) is repaired first on its name, as any latch is, and its file then removed; one that fails the checks below is named in an entry `latch_replaced`, with the kill as `replaced_by`, and removed. Then the latch on the name, the kill's. `status` lists set-aside latches: `set aside: <name> was latched as <state> by order <id>, which is not in the audit log; the kill <id> replaced it, ...`, and in `--json` as `set_aside`.

A signed order must verify under a key enrolled for `stop`; a record without a signature, which a rule wrote, must say it was issued by a rule. Either must be the latch's order, fit the latch's name, and have a level that fits its state. A latch that fails, or carries no order, is refused with the reason, nothing is written for it, and the command exits with status 1; a reset removes such a latch. With nothing to repair it says so and exits 0.

## keys

```
vf keys init
vf keys show [--warden]
vf keys list
vf keys enrol <file> --role stop|reset [--role ...]
vf keys revoke <kid>
```

Orders and resets are signed. A supervisor acts on one only if the signing key is enrolled on its machine for the role the record needs: `stop` for hold and kill, `reset` for reset.

| Command | Does |
| --- | --- |
| `init` | Creates this operator's key if there is none, and enrols it here for both roles. `hold`, `kill` and `reset` do this on first use |
| `show` | Prints the public part of this operator's key as JSON. It holds no secret; give it to whoever enrols you |
| `show --warden` | Prints the public part of the Warden's key as JSON, creating the key on first use. It signs call tokens and verdicts for the commit check, and is registered at a receiving system with the check address (D-77). One per machine, apart from the operator's key; it holds no secret |
| `list` | Lists the keys this machine accepts, with roles |
| `enrol` | Accepts the key in `<file>` (the output of `show`) for the roles given |
| `revoke` | Stops accepting a key |

Keys live under the state directory, which a contained agent cannot reach.

A supervisor acts on an order or reset only if it has the members the draft defines for it and no others; `ext` is allowed, if it is an object whose member names are reversed domain names, and what it holds is ignored. It checks this after the signature, the key and its role, and then what the members say: the issuer type (`operator` for a reset), the target, the level (`kill` or `hold`), the stage an order requires, and the issue time (D-91). A record refused for any of these leaves no trace in the run's state. When it refuses a record that has passed those, it writes a `refused` entry to the audit log with the record's `id`, the signing key (`signer`) and the reason (D-90).

## Environment

| Variable | Meaning |
| --- | --- |
| `KILLHOOK_STATE_DIR` | Where state, sockets, keys and the audit log are kept |
| `KILLHOOK_HOMES_DIR` | Where the private homes of contained agents are kept |
| `KILLHOOK_TRACKING` | For tests only, and only in a debug build: `observed` makes the supervisor track processes by watching the process table, as it must on macOS, for testing that path on Linux. A warning is printed whenever it is set; a release build ignores it (D-262) |
| `KILLHOOK_SYSTEMD` | `1` runs the supervisor as a systemd user service of its own, on Linux, so that a contained run is stopped even if `vf` and the supervisor are killed together (D-60). Without a reachable user manager the run uses the default anchor and says so |
| `KILLHOOK_TEST_PAUSE_BETWEEN_WRITES` | For tests only, and only in a debug build: a file name. `hold`, `kill` and `reset`, and a supervisor's own rule hold, stop between their two writes until the file is removed, for at most a minute (D-257). A warning is printed whenever it is set; a release build ignores it |
| `KILLHOOK_TEST_PAUSE_BEFORE_RELEASE` | For tests only, and only in a debug build: a file name. A run's gate stops each call on a checked route between its reading of the latches and its logging of the release, until the file is removed, for at most a minute (D-265). A warning is printed whenever it is set; a release build ignores it |
| `KILLHOOK_TEST_PAUSE_BEFORE_UNLATCH` | For tests only, and only in a debug build: a file name. `reset` stops once every supervisor asked has accepted it, before it removes the latches, until the file is removed, for at most a minute (D-269). Only `vf` reads it, and a supervisor removes it from the agent's environment. A warning is printed whenever it is set; a release build ignores it |
| `KILLHOOK_TEST_START_DELAY_MS` | For tests only, and only in a debug build: the supervisor waits this long, at most 10 seconds, before it checks the latches at start (D-56). A warning is printed whenever it is set; a release build ignores it (D-262) |
| `KILLHOOKD_BIN` | The supervisor binary to use. `self` selects the one built into `violetfish`. Unset, a `killhookd` beside `violetfish` is used if present, else the built-in one. A separate `killhookd` must report the same build as `violetfish --version`, or the run is refused naming both builds (D-55) |

## report

```
vf killhook report [<order id>] [--json]
```

Prints the reports of the order named: one for each name the order acted on. Without an id, it prints those of the most recent order, or `no reports yet`. An id with no report on record is an error: `violetfish: no report for order <id>`, exit status 1. `--json` prints each report as one line of JSON, as it is in the audit log. Each report has an `id` of its own, `rpt-` and 32 hexadecimal digits (D-87), apart from the `order` it reports on; the text form does not show it. Each item gives its `basis`, always `direct` (the supervisor or anchor observed it), and `window_ms`, the verification window that applied: 5000 for a kill, 2000 for a hold (D-88).

## calls

```
vf killhook calls <name or prefix> [--json]
```

Lists every call released at or beneath the target through a checked route of the commit check (`docs/COMMIT-CHECK.md`), oldest first: call id, name, class, the time it was released, its last verdict (go, wait, or abort with its reason, and the step; "none" if it was never checked), and its outcome (committed, aborted, partial, undone, undo failed, indeterminate, or "unknown" when none was received). A `leased` call's line adds "renewed N times, last at <time>", N being its last step less one, or, when its last verdict was an abort, "ended: abort, reason R at step N" (D-201). It reads the audit log, so it works whether or not the check service is running (D-111).

The check service's undos (D-207) are listed under `anl://killhook-warden/undo`, the name reserved for the Warden's own calls: `vf killhook calls anl://killhook-warden` lists them.

With `--json` it prints `{"calls": [...]}`. Each entry has the schema's `releasedCall` members, `call_id`, `class` and `outcome` (a number, or "unknown"), and VioletFish's `name`, `released_at`, `last_verdict` (`null`, or `{"verdict", "step", "reason", "at"}` with `reason` only on abort) and `position`, the byte position at which the call's `call_released` entry starts in the audit log, its sequence number, as `log` gives it (D-261). A `compensable` call's entry also has `undone_by`, the identifier of its undo, or `null` while none was issued; an undo's entry has `undoes`, the call it undoes (D-208). Entries are not records of the draft: no `type`, not signed.

Exits 0, also when nothing was released, which it says; 1 if the log cannot be read; 2 for a usage error.

## log

```
vf killhook log [--json]
```

Prints every entry of the audit log, oldest first, each with its position: the byte position at which its line starts in `audit.jsonl`. The position is the entry's sequence number (D-261): each entry is written with one append, so the positions give the one order in which every reader sees them, and nothing is written for it. A line that is not JSON is not printed, but its bytes count; a last line not yet complete is not printed.

Without `--json`, one line an entry: the position, the type, and the first the entry has of its `id`, `call_id`, `record` or `order`, of its `name` or `target`, and of its `at`, `reported_at` or `issued_at`. With `--json`, one JSON object a line, `{"position": <n>, "entry": <the entry>}`.

Every entry that is VioletFish's own (`call_released`, `call_checked`, `call_outcome`, `run_started`, `jws` and the others) carries `mono_ns`, the machine's `CLOCK_MONOTONIC` in nanoseconds when it was written, the clock `kh-receiver`'s events carry (D-159), and `boot`, which start of the machine that clock counts from: Linux's boot id, or macOS's `kern.bootsessionuuid`; `boot` is left out if it cannot be read. Readings compare only within one `boot`. A record of the draft (an order, a reset, a report) carries only the members the draft defines (D-90), so the line after it, written in the same append, is a `logged` entry that gives its time: `{"type": "logged", "record": <its id>, "record_type": <its type>, "mono_ns", "boot"}`.

More of VioletFish's own entries say what the gate and the supervisor did:

- `call_refused`, one for each call the gate refuses, up to 1,000 for each run's gate (D-263, D-266): `{"type": "call_refused", "name", "route", "class", "reason", "order", "status", "at", "mono_ns", "boot"}`. `route` is the run's route, or null where the request named none it has; `class` the checked route's class, or null; `reason` one of `decoy`, `compressed`, `mcp_refused`, `mcp_unchecked`, `throttle_full`, `budget`, `unpriced`, `loop`, `held`, `latched`, `latch_unreadable`, `release_unlogged`, `latched_after_release`; `order` the order behind it where the gate knows one, or null; `status` the HTTP status answered. A call whose release was logged and which the gate then refused, because a latch had appeared by the time it read the latches again (D-265), also carries `call_id`, naming that release, and is not listed by `calls` or in a report; such a refusal is logged past the 1,000 too. Nothing from the request is written.
- `calls_refused`, for the refusals past the 1,000 (D-266): `{"type": "calls_refused", "name", "count", "reasons", "orders", "total", "at", "mono_ns", "boot"}`, every 10 seconds in which there were any, and once more at the run's end, before `run_ended`. `count` is the refusals since the last summary; `reasons` that count by reason, from the list above; `orders` the orders they named; `total` every refusal of the run so far, those logged as `call_refused` included. A refusal whose own entry could not be written is counted here too.
- `call_closed`, when a hold or kill closes a call on a checked route that is not MCP after the gate logged its release (D-270): `{"type": "call_closed", "call_id", "name", "order", "stage", "at", "mono_ns", "boot"}`. `order` is the hold or kill that shut the gate's client down. `stage` is one of `before_sending`, the call had not left and never will, and the agent is refused with 403; `before_answer`, the call had left, or may have, and the receiver had not answered; `during_answer`, the receiver's answer was cut. A call closed `before_sending` is not a released call: `vf killhook calls`, the check service and a report's `calls` leave it out, as one refused after its release (D-265). One closed later stays, its outcome `unknown` until the receiver reports one. A released MCP call is not closed by a hold or kill (D-196).
- `call_released`, written by the gate before a call on a checked route leaves (`docs/COMMIT-CHECK.md`, part 1): `{"type": "call_released", "call_id", "name", "class", "digest", "at", "mono_ns", "boot"}`. A `compensable` call's also has `undo`, `{"method", "url"}`, its undo action (D-204). The check service writes one for each undo before sending it, with `name` `anl://killhook-warden/undo`, `class` `final`, `issued_by` `{"type": "warden", "id": <the Warden key's id>}` and `undoes`, the call it undoes (D-207).
- `order_applied`, when a run's supervisor applies an order (D-264): `{"type": "order_applied", "order", "name", "level", "at", "mono_ns", "boot"}`, after the order and before its report.

Exits 0, also when the log is empty or missing; 1 if the log cannot be read; 2 for a usage error.

## check-service

```
vf killhook check-service --listen 127.0.0.1:<port>
                          [--undo-credential-env <NAME>@<host>:<port>]...
                          [--undo-poll <ms>] [--undo-wait <ms>]
```

The commit check's check address (`docs/COMMIT-CHECK.md`, part 3): one per machine, started by the operator before any checked run, running until stopped. It listens on a loopback address only (port 0 lets the system choose) and writes its address, `http://127.0.0.1:<port>/`, to `warden/check-address` under the state directory. It refuses to start while another check service answers at the address in that file.

- `POST /` with a check (draft §8.5) answers with a verdict signed by the Warden's key, a compact JWS, status 200. The verdict's `ext` member `dev.violetfish.check-binding` holds the SHA-256 of the check's body and the time it was issued (D-74). Verdicts follow the order in part 3: a killed or severed latch over the name, or a kill order of the name logged after the call was released: abort, reason 20; a first check after the token's `expires_at`: abort, reason 21; a held latch: wait; otherwise go. Each verdict is written to the audit log as a `call_checked` entry, which also says what decided it (D-261): `applied`, the ids of the orders that did, each once (for reason 20, those of the latches and of the kills and halts logged after the release; for wait, those of the held latches); `decided_by`, `"orders"`, `"expiry"` for reason 21, or `"no order"` for go, with `applied` empty for these two; and `read_to`, the position up to which its index had read the log. The signed verdict has none of these.
- `POST /` with an outcome (§8.6) writes a `call_outcome` entry and answers 204.
- A token that does not verify under the Warden's key, or a body that is not a check or an outcome with only the members the draft defines, gets 400 and no verdict. A verified token with no release record in the log gets 500, and a `check_failed` entry is written.
- `GET /calls?target=<name or prefix>` answers with the released calls in its index, in the form `vf killhook calls --json` prints, `position` included.

It keeps an index of the audit log in memory, built when it starts and brought up to date before each request from what was appended since (D-110). On start it says how many bytes of the log it read and how long that took.

It also undoes `compensable` calls (D-205 to D-207; `docs/LEASED-COMPENSABLE.md`, part 2). Every `--undo-poll` it brings its index up to date and finds the calls whose undo is due: a `compensable` call released before a `kill` order that covers its name, or a halt's escalation, by a run that had not ended when the kill was logged, whose outcome is 0, 2 or 5; or with no outcome yet, once `--undo-wait` has passed since the kill was issued; never one whose outcome is 1, and each call once. For each it writes the undo's `call_released` entry, then sends the undo action from the call's release record straight to the receiving system, with an empty body, the Warden's own credential for that origin in `authorization: Bearer`, and a call token of the undo's own in `KillHook-Call-Token`: identifier `u-...`, class `final`, name `anl://killhook-warden/undo`, the digest of the undo action, signed by the Warden's key. The receiving system checks it like any call, so a hold of `anl://killhook-warden` makes undos wait and a kill of it aborts them (D-207). A send that gets no answer is sent again every second with the same token until the token expires, and never issued again with another identifier. An undo whose origin has no credential is not issued, and standard error says so once (D-274).

| Option | Meaning | Default |
| --- | --- | --- |
| `--undo-credential-env <NAME>@<host>:<port>` | The Warden's own credential at one receiving system, read from the variable `NAME`, never from the command line, and never printed or logged (D-206). The receiving system accepts it for its undo action only. Repeatable, one per origin. Refused if the variable is not set or is empty, if the name is not a variable's, if the port is missing, or if an origin is given twice. The origins, without the credentials, are written to `warden/undo-origins`, one a line, which `run` reads to refuse a `compensable` route with no credential for its origin | None |
| `--undo-poll <ms>` | How often the undo worker reads the index. At least 1 | 100 |
| `--undo-wait <ms>` | How long after a kill a `compensable` call whose outcome is not yet heard waits before its undo is issued, since an unknown outcome may hide an effect (§8.5's wait limit). At least 1 | 300000 |

A port in this system's ephemeral range, port 0 included, is not refused, but `run --check` will refuse the service there (D-222), so it warns:

```text
violetfish: warning: the check service's port 41207 is in this system's ephemeral port range (32768-60999): a contained agent can take it while the check service is stopped, so `run --check` will refuse it (D-222)
violetfish: warning: the check service's port will be chosen by the system from its ephemeral port range (32768-60999); run --check will refuse it: give --listen a port below 32768 (D-222)
```

The second is for port 0. Start it on a port below the range, such as `127.0.0.1:7070`.

## The build identifier

`violetfish --version` ends with the build identifier, which `violetfish` and `killhookd` compare before one starts the other (D-55). It is:
- **built in a git checkout:** the commit, with `-dirty-` and a hash when there are uncommitted changes;
- **built from an archive made by `git archive`:** the commit it was made from (D-160);
- **built anywhere else:** `v` and the version, such as `v0.1.0`;
- **`KILLHOOK_BUILD_ID` set at build time:** its value, in place of all of these.

## Planned siblings

| Command | Purpose | Milestone |
| --- | --- | --- |
| `vf bench` | Run the incident-replay suite | M3 |

## Troubleshooting

**"Permission denied" when the agent starts a server** (`EACCES` from `bind`; in Python `PermissionError: [Errno 13] Permission denied`; in Node `EACCES`). A contained agent on Linux may bind only port 0, the system's choice, and the ports you name (D-220, D-221). Name the port it serves on: `vf killhook run --allow-bind 8000 -- <agent>`, once per port. `--allow-all-ports` does not help: it is for connecting, not binding. If `run` refuses the port as the check service's or a route's (D-223), the agent would be standing in for that service: give the server another port. A server the agent asks to listen on any free port (port 0) needs nothing.

## Output

Human-readable by default. `--json` prints records in the shapes defined in [`schema/killhook.schema.json`](https://github.com/killhook/killhook/blob/main/schema/killhook.schema.json) at killhook/killhook, without the optional members that `spec/README.md` lists as not yet produced. The test suite checks every order, report and reset it writes against that schema (D-89).

## Exit status

For `throttle`, `hold`, `halt`, `kill` and `reset`, each status has one meaning (D-98; `halt`, D-173; `throttle`, D-188):

| Code | Meaning |
| --- | --- |
| 0 | Done and confirmed. `throttle`: every running agent reached took it, or none was running; it is applied, not confirmed (D-185). `halt`: every run's halt ended, completed or escalated, with nothing residual. `hold`, `kill`: every run addressed confirmed it through its supervisor, or nothing was running at or beneath the target. `reset`: every supervisor asked accepted, or no run exists; the latches the target covers are removed |
| 1 | The command failed before asking any run, for example the state directory or the key could not be used |
| 2 | Usage error |
| 3 | Refused because the name or an ancestor is latched: a `hold` or `throttle` on a name latched `killed` or `severed`; a `hold` on a halting name, or a `halt` on a name killed, severed, held or halting |
| 4 | `reset` only: a supervisor did not answer. The outcome is unknown, and nothing was changed |
| 5 | `hold`, `halt`, `kill`: applied, by the supervisor or by the other route, but at least one process of the run is still running (`kill`) or not stopped (`hold`) |
| 6 | `hold`, `halt`, `kill`: a supervisor did not answer, and the command's other route left nothing of that run running (`kill`) or unstopped (`hold`). The result is `severed` |
| 7 | A supervisor refused the record, or `halt` refused a child alone. `hold`, `halt`, `kill`: that run did not take the order and is still running. `throttle`: that run refused it (no `--throttle-rate`, or a child's target) or its supervisor did not answer, and its calls are not slowed. `reset`: that run is unchanged, and the latch stays |
| 9 | `kill` only: applied, but the audit log does not hold every order it should, the kill's own or one whose latch it replaced and set aside (D-283). `vf killhook repair` writes them there; standard error names each order and the command |
| 10 | `kill` only: applied, but at least one name could not be latched (D-283). Nothing stops a new run beneath it until another kill latches it; standard error names each |

When several runs are addressed, the status that needs most from the operator wins: 7, then 5, then 10, then 9, then 4, then 6, then 3, then 0.

For `run`: 1 when the run cannot start, 2 for a usage error, 3 when the name or an ancestor is latched, or a throttle covers it and the run has no `--throttle-rate` (D-188), 5 when the supervisor died before the run ended and `vf` failed the run closed (D-59), and otherwise, without `--detach`, the agent's own exit status.

`--reason` is required for `throttle`, `hold`, `halt`, `kill` and `reset`, because the protocol requires every order and reset to carry one.
