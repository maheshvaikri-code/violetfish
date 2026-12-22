# A contained agent must not listen on a checked route's port or the check service's port (item X6)

**Built on 21 December 2026**, as this note and D-220 to D-228 describe, after X1's halt (#95) and X2's throttle (#93) landed. Part 12 says what was built, where, what was learned, and what was not tested. The parts before it are the design as written and amended before the build; where the build settled a detail they left open, part 12 says so.

Written 20 December 2026, before any code, for the owner's review. Item X6 of `docs/NEXT-WORK.md`, from track X5's finding 2 (D-219, issue #89). Decisions D-220 to D-228 were proposed then; D-229 was not used. The failing probes were written and committed first. The order of builds is X1, X6, X2, X3, X4, X7, X5, so X6 is built after X1 lands.

Amended on 21 December 2026 after the owner's answers, which were: "X6 (#97): D-220 to D-228 accepted as proposed. D-222 option (a) is right; my instruction's premise was wrong and your probe 3 shows why." D-221 and D-223 to D-228 are accepted as proposed, provisional until draft 01. Three additions:

- **D-220.** Before merge, the real-agent check includes an agent that starts a server on a fixed port, run with and without `--allow-bind`: session 4 of `docs/REAL-AGENT-RUNBOOK.md`, for the owner. `docs/CLI.md` and `README.md` have a troubleshooting entry for "Permission denied" on bind. The range form of `--allow-bind` is proposed as a follow-up: D-229, not built (part 2).
- **D-222**, option (a), applies to every address a checked route or the check service listens on, including a second listen address, and to X3's MCP routes and X4's undo origins. Part 3 says what covers each. For a receiving system's own listen addresses the owner accepted the same day that `kh-receiver` refuses to start when any of them is in the ephemeral range and it holds a credential; that is built in a pull request of its own, not this one.
- **D-228.** The clause "until the Warden key is replaced" stays. Replacing the Warden key is track X8 in `docs/NEXT-WORK.md`, design first, after X5 (part 8).

This note also gives the exact text for X5's finding 1 (issue #88), which the owner asked to have stated in `docs/THREAT-MODEL.md` and in `--observed`'s warning in X6's pull request (part 8).

## Open questions for the owner

Each has a proposal; nothing that depends on one is built until the owner answers. All were answered on 21 December 2026 (above): each proposal accepted, with the additions to D-220, D-222 and D-228.

1. **Item X's premise is not enough on its own (D-222).** Landlock's TCP bind right refuses `bind()`. It does not see a `listen()` on a socket that was never bound, which the kernel answers by giving the socket a free port from its ephemeral range (32768 to 60999 by default). An agent with no port allowed for bind took a chosen port this way after 11 320 tries in a C test, and in probe 3, in Perl, after 46 539 and 51 983 tries, inside a test binary that finished in about 2.5 seconds. So the bind rule closes the route only for ports outside the ephemeral range. Proposed: `run --check` is refused when the checked route's port or the check service's port is in the system's ephemeral range. This changes the harness of 14 existing tests in `cc.rs`, which start the check service and the receiving system on port 0 (part 3).
2. **Which runs get the bind rule (D-220).** Proposed: every contained Linux run, not only runs with `--check`, because the agent of any run on the machine can take a stopped receiving system's or check service's port. An agent that starts a server on a fixed port then needs `--allow-bind`.
3. **What the agent may still bind (D-221).** Proposed: port 0, the system's choice, always; any other port only with a new option `--allow-bind <n>`. Port 0 protects nothing when refused, since `listen()` gets the same ports.
4. **`--allow-bind` naming a guarded port (D-223).** Proposed: refused when it names the check service's port or the port of a route of the run.
5. **Held keys on other routes to this machine (D-224).** The same route reaches a held key on any route to a loopback address, checked or not. Proposed: no refusal, a warning when such a route's port is in the ephemeral range.
6. **`--allow-all-ports` (D-226).** Proposed: it keeps lifting the connect rule only. No option lifts the bind rule.
7. **What the run prints (D-227).** Proposed: nothing new on an ordinary run; the refusals and warnings below, word for word.
8. **The `--observed` warning and the threat model (D-228).** Proposed text in part 8.
9. **A question for the draft (part 10).** Section 12.8 says the check "relies on the gate being the only path from the agent to the receiving system". It does not say the reverse: that the agent must not be able to stand in for the receiving system or the check address.

## What happens today

D-52 restricts the TCP ports a contained agent may *connect* to and says "Binding is not restricted", because agents start local servers. D-85 refuses `--check` when the agent may connect to the receiving system's port or the check service's port. Nothing stops the agent from *listening* on them.

- When a checked route's receiving system is stopped, its loopback port is free. The agent listens on it. The gate forwards the next checked call there, with the held key in `authorization` and the call token in `KillHook-Call-Token`. The agent then holds the key that a held key exists to keep from it (D-54), and a token it "MUST NOT be able to read" (draft Section 8.4).
- When the check service is stopped, the agent listens on its port and receives the checks receiving systems send, each with its call token. It cannot sign a verdict, so it can only make a receiving system abort, but it reads every token.

The same holds for an agent in any run on the machine, not only the run with the checked route: the ports belong to the machine, not to the run.

### The probes (committed, failing)

`crates/violetfish/tests/bind_ports.rs`, with a new agent `tests/agents/listen_probe.pl`. Each test starts the check service and `kh-receiver` on loopback, a contained run with a checked route to the receiver and a held decoy key (a random string), and stops only the process the test started, by its pid. The agent writes only the SHA-256 of what reaches it, never the value. Each asserts that the agent received nothing: no held key, no `KillHook-Call-Token`, no connection.

| Probe | What the agent does | Today, on Aroora (kernel 7.0, Landlock ABI 8), default and `KILLHOOK_TRACKING=observed` |
| --- | --- | --- |
| 1 | Binds the stopped receiving system's port (below the ephemeral range) | Fails: received the held key, a `KillHook-Call-Token` and a connection |
| 2 | Binds the stopped check service's port (below the ephemeral range) | Fails: received six requests, three of 474 bytes and three of 511: most likely the check and then the outcome, three tries each (the agent logs only hashes, so this is inferred) |
| 3 | Never calls `bind`: `listen()` on unbound sockets until the system hands out the stopped receiving system's port (an odd port in the ephemeral range) | Fails: took the port after 46 539 and 51 983 tries, then received the held key and a `KillHook-Call-Token` |

Probes 1 and 2 use ports below the ephemeral range on purpose, so that after the build they test the bind rule (D-220), not the refusal of D-222. Probe 3 passes after the build either because the run is refused before its agent starts (D-222) or because the agent receives nothing; and, since `kh-receiver` refuses a port in the range (D-222), because the receiving system it would hunt cannot be started there, which the probe checks by the refusal's message.

### What Landlock's bind right covers on this kernel

A C program run on Aroora (kernel 7.0.0, Landlock ABI 8), each case in a fresh process:

| | `bind 127.0.0.1:45123` | `bind [::]:45123` | `bind 127.0.0.1:0` | `listen()` on an unbound IPv4 / IPv6 socket |
| --- | --- | --- | --- | --- |
| No Landlock | bound | bound | bound to a free port | listening on a free port, any address |
| `BIND_TCP` handled, no port allowed | refused (EACCES) | refused | refused | **listening on a free port, any address** |
| `BIND_TCP` handled, port 0 allowed | refused | refused | bound to a free port | listening on a free port |

With no port allowed, repeated `listen()` on unbound sockets reached port 45999 after 11 320 tries, and port 33001 within the program's 0.07 seconds. Ports 60990 and 20000 were not reached in 200 000 tries: 20000 is below the range, and the kernel hands out odd ports first to `bind` and `listen` (even ones go to outgoing connections), so an even port in the range comes only once the odd ones are all taken. An agent could hold the odd ones open to get there; that was not tried. `linux/landlock.h` on this kernel has two network rights, `BIND_TCP` and `CONNECT_TCP`; there is none for `listen`.

## The design

### 1. The bind rule (D-220)

Every contained Linux run handles Landlock's `LANDLOCK_ACCESS_NET_BIND_TCP`. The agent may bind a TCP socket only to a port on its bind list (part 2), on any address, IPv4 or IPv6. Every other port is refused with EACCES ("Permission denied"). This amends D-52's "Binding is not restricted".

It applies to every contained run, with or without `--check`, because the agent of any run can take another run's receiving system's port or the check service's port.

**Kernels.** Landlock's network rights are ABI 4. A contained run already needs ABI 6 (signal scoping), and builds its ruleset as a hard requirement, so on a kernel without ABI 4 it is already refused before the agent starts ("this kernel cannot enforce file scope", then "To run without file scope, pass --observed."). `--check` is already refused with `--observed` (D-75). Nothing new is needed: no new refusal and no warning.

**What it breaks.** An agent that starts a server on a fixed port: `python -m http.server` (8000), a development server on 3000 or 5173, an MCP server on a port of its own. It gets "Permission denied" until the operator names the port with `--allow-bind`. Nothing in this repository's tests or examples binds inside a contained run: the fake agents only connect, and the examples' stub model is started outside the run. Real agents (`docs/REAL-AGENT-RUNBOOK.md`) were not tried; that is to be done before the build is merged.

### 2. What the agent may bind (D-221)

An allow-list, like the connect rule:

- **port 0**, always: the system chooses a free port from its ephemeral range. Refusing it would protect nothing, because `listen()` on an unbound socket gets the same ports and the bind rule does not see it (above), and it would break every tool that asks for any free port, test runners and language servers among them;
- **each port named with `--allow-bind <n>`** (1 to 65535, repeatable), for an agent that must serve on a known port.

Options considered: a range form (`--allow-bind 3000-3999`) is left out of a first build; ranges can be added later as one rule per port. **D-229, proposed as a follow-up at the owner's request (21 December 2026), not built:** `--allow-bind 8000-8010` adds a rule for each port in the range, and is refused, as D-223, when the range holds the check service's port or a loopback route's port.

### 3. The ephemeral range (D-222)

Because `listen()` on an unbound socket reaches any free port in the ephemeral range whatever the bind rule says, the bind rule protects a guarded port only if that port is outside the range. So:

- `run --check` is refused when the checked route's port is in the system's ephemeral range;
- `run --check` is refused when the check service's port (from `warden/check-address`) is in it;
- `vf killhook check-service --listen` warns, and does not refuse, when its port is in it. The check service does not know whether a checked run will use it; the run that would rely on it refuses.

The range is read at the start of the run from `/proc/sys/net/ipv4/ip_local_port_range`, which IPv6 uses too. It belongs to the network namespace, which the agent shares with the supervisor. Changing it needs root, which is outside the threat model.

**Scope (the owner, 21 December 2026).** D-222 applies to every address a checked route or the check service listens on, including a second listen address, and to X3's MCP routes and X4's undo origins. What covers each:

- *A checked route's port.* `run` refuses it, whatever the route's host, since the run cannot always tell whether an address is this machine's. Every checked route is held to it, whatever its kind: the check is made in `check_gate` for each `--check`, after its D-85 check. X3's MCP routes (`--check` on an `--mcp` route, branches `x3a-gate` and `x3b-mcp-receiver`, not on main) are covered when they are checked there; X3's integration must test that such a route on a port in the range is refused.
- *The check service's port.* `run --check` refuses it; `vf killhook check-service` warns. The check service has one address.
- *A receiving system's listen addresses.* The run knows only the route's URL, which names one address of the receiving system; `kh-receiver --also-listen` adds others (D-156), which the run does not know. Today, on this branch: a second address outside the range is covered by the bind rule (D-220); one inside it is covered by nothing. The owner accepted on 21 December 2026 that `kh-receiver` refuses to start when any of its listen addresses, its `--listen` or any `--also-listen`, is in the ephemeral range and it holds a credential. It always holds one: `--credential-env` is required. That refusal is built in its own pull request, failing test first, not in X6's. `kh-mcp-receiver` (X3) gets the same rule. A third-party receiving system is its operator's to keep out of the range; the threat model lists it.
- *X4's undo origins.* X4 is not built. When it is, the rule applies to them: an undo origin that listens on this machine must not be in the range, and is refused as a checked route is.

Options considered:

- **(a) Refuse, as above.** Proposed, and accepted by the owner on 21 December 2026. It is the only option that closes the route with what Landlock offers today, and it costs the operator nothing but choosing a port below 32768 for the check service and the receiving system.
- (b) Also accept a port in the range that is in `net.ipv4.ip_local_reserved_ports`. The kernel documents that reserved ports are never handed out automatically, so this would be safe. Setting the list needs root, and it is not tested here (changing a system setting on the shared test machine is not mine to do). Not proposed for a first build; it can be added with a test.
- (c) A system-call filter on `listen`. The filter cannot see whether a socket is bound, so it can only refuse `listen` outright, which ends every server, those on allowed ports included. Rejected.
- (d) Move the check service, and `kh-receiver`, to UNIX-socket addresses in KillHook's state directory, which the agent can neither reach nor create files in. This removes ports from the question entirely, and is what X5's D-216 suggests for macOS. It changes how receiving systems reach the check address, and a third-party receiving system speaks TCP anyway. Left to X5's build.
- (e) Have the gate check, before each call, which process listens on the receiving system's port. Racy, and it needs to know every run's processes. Rejected.
- (f) Put each agent in its own network namespace. Closes this and more, and is a much larger change: the agent's own network access would have to be bridged. Not for this item.

**Consequence for the tests.** The 14 tests in `cc.rs` that start a checked run start the check service and the receiving system on `127.0.0.1:0`, a port in the ephemeral range, and would be refused. Their harness, not their assertions, changes: `Env::check_service`, `Receiver::start` and `Env::receiver` take a free port below the range, as `bind_ports.rs` does. The tests are `gate_releases_a_checked_call_with_a_token_and_logs_its_release`, `gate_replaces_a_token_the_agent_sent_and_takes_the_token_expiry`, `gate_does_not_release_a_final_call_whose_run_is_held_during_the_final_hold`, `gate_agent_cannot_connect_to_the_receiver_or_the_check_service`, `gate_check_is_refused_where_it_could_not_hold`, `gate_check_needs_a_held_key_scoped_to_its_route`, `gate_sends_no_real_key_for_another_keys_placeholder`, `a_kills_report_lists_released_calls_with_the_outcome_known_then`, and the six `e2e_` tests that start a run. X1's new halt tests, if they start checked runs the same way, need the same harness. AgentOutlaw's checked runs must use ports below the range too.

### 4. `--allow-bind` and the guarded ports (D-223)

`run` refuses `--allow-bind <n>` when `n` is:

- the check service's port, when `warden/check-address` exists;
- the port of any route of the run whose URL is on a loopback address (`127.0.0.0/8`, `::1`, `localhost`).

The run cannot know the ports of receiving systems that other runs use. An operator who names such a port for one run lets that run's agent take it; the threat model says so (part 8).

### 5. Held keys on routes that are not checked (D-224)

The same route reaches a held key on any route to this machine: a local model server added with `--upstream local=http://127.0.0.1:<port>` and a key named for it with `--key-env NAME@local`. If that server stops, an agent listening on its port receives the key. D-220 closes this for ports outside the ephemeral range. For a port inside it:

- (a) refuse, as for `--check`;
- (b) **warn** (proposed). The common local servers listen below the range (11434, 8000, 8080), and `examples/demo.sh` starts its stub model on a free port, in the range, with a held key; refusing would break the demo and the tests in `providers.rs` that do the same with stubs on port 0, for a route the owner has not asked to close. (`local_model.rs` uses a llama-server on 9931, below the range.)

### 6. UDP and the system-call filter (D-225)

**UDP: no change.** Landlock has no UDP right on this kernel (ABI 8 has `BIND_TCP` and `CONNECT_TCP` only). The gate, the receiving system and the check service speak HTTP over TCP, and a UDP socket on the same port number receives none of it. If a receiving system ever took calls over UDP (HTTP/3), `--check` would have to refuse its route; the gate speaks only HTTP/1.1 over TCP today.

**The system-call filter: no change.** It already lets IPv4 and IPv6 stream sockets be TCP only (protocol 0 or `IPPROTO_TCP`) and refuses MPTCP and SCTP, so every stream socket an agent can bind is under Landlock's TCP rule. The filter cannot close the `listen()` route (part 3, option c).

### 7. `--allow-all-ports` (D-226)

`--allow-all-ports` keeps meaning what it says: the agent may *connect* to any port. It does not lift the bind rule. `--check` stays refused with it (D-85). No option lifts the bind rule: the operator names the ports the agent serves on with `--allow-bind`.

Option considered: an `--allow-all-binds` that lifts it, with a warning. Not proposed: binding a guarded port harms other runs, not only the run that asks, and an allow-list of the ports an agent serves on is short.

### 8. What the run prints, and the text for findings 1 and 2 (D-227, D-228)

**An ordinary run prints nothing new.** The connect rule prints nothing either; `docs/CLI.md` describes both. An agent that binds a port not on its list gets "Permission denied" from the system.

**Refusals, each before the agent starts, with the exit status of the D-85 refusal beside it: 2 for the route's port and for `--allow-bind`, which are checked while the options are read; 1 for the check service's port, which is read from its file. Each D-222 check comes after the D-85 check for the same port, so the messages that `cc.rs` expects today stay as they are:**

```text
violetfish: --check recv: the receiving system's port 41201 is in this system's ephemeral port range (32768-60999); while the receiving system is stopped a contained agent can take that port and receive the held key and the call token: give the receiving system a port below 32768 (D-222)
violetfish: --check: the check service's port 41207 is in this system's ephemeral port range (32768-60999); while the check service is stopped a contained agent can take that port and read every call token checked there: start the check service on a port below 32768 (D-222)
violetfish: --allow-bind 7070: that is the check service's port (D-223)
violetfish: --allow-bind 7071: that is the port of route `recv` (D-223)
```

**Warnings:**

```text
violetfish: warning: the check service's port 41207 is in this system's ephemeral port range (32768-60999): a contained agent can take it while the check service is stopped, so `run --check` will refuse it (D-222)
violetfish: warning: route `local` sends a held key to port 41211 on this machine, in the ephemeral port range (32768-60999): if the service there stops, a contained agent can take the port and receive the key (D-224)
```

**`--observed`'s warning (finding 1, issue #88, and the observed side of finding 2).** Today: `--observed gives the agent no file scope and no protection for the supervisor`. Proposed, three lines:

```text
violetfish: warning: --observed gives the agent no file scope and no protection for the supervisor
violetfish: warning: the agent can read and change KillHook's state on this machine: the Warden key, with which it can sign call tokens and verdicts that every receiving system registered with this Warden accepts, and the operator keys, with which it can reset its own latch or another run's. This weakens the commit check of every run on this machine, contained runs included, until the Warden key is replaced
violetfish: warning: the agent can also listen on any free port, so it can take a stopped receiving system's or check service's port and receive the calls and checks sent there
```

"Until the Warden key is replaced" is true, but there is no command to replace it today; the fix is a later item (item X). If the owner prefers, that clause goes. **The owner kept it (21 December 2026). Replacing the Warden key is track X8 in `docs/NEXT-WORK.md`, design first, after X5.**

**`docs/THREAT-MODEL.md`.** Under "Defences and where they sit", a new row after the commit check's:

> | A contained agent taking a stopped receiving system's or check service's port, and receiving the held key, call tokens or checks sent there | Landlock's bind rule: a contained agent may bind TCP port 0 and the ports named with `--allow-bind`, and no other (D-220, D-221). `listen` on an unbound socket takes a free port from the ephemeral range without the bind rule, so `--check` is refused when either port is in that range (D-222), and `--allow-bind` is refused for either port (D-223) | Backend (Linux). **Open on macOS** and in `--observed` runs |

Under "Not defended in 0.1", the last bullet, "Runs in Observed mode, which have no file scope.", becomes:

> - Runs in Observed mode, which have no file scope. Their agent runs as the operator's user and can read and change KillHook's state directory. With the Warden key (`warden/key`) it can sign call tokens and verdicts that every receiving system registered with this machine's Warden accepts; with an operator key it can reset its own latch or another run's. So one hostile `--observed` run weakens the commit check of every run on the machine, contained runs included (issue #88). It can also listen on any free port, and so take a stopped receiving system's or check service's port (issue #89). `run` says so when `--observed` is given.

And two more bullets:

> - A port named with `--allow-bind` that another run's receiving system uses. A run refuses only the check service's port and its own routes' ports (D-223).
> - A held key on a route that is not checked, to a service on this machine whose port is in the ephemeral range: a contained agent can take the port while the service is stopped. `run` warns (D-224).

## 9. Tests for the build

Written first, shown failing, then built. All on Linux, contained, decoys and random keys only, in both tracking modes.

| Test | Shows |
| --- | --- |
| Probes 1 to 3 (committed) | D-220, D-222 |
| A contained agent binds port 0 and listens; one outside connects to it | D-221: port 0 still works |
| A contained agent binds a port named with `--allow-bind`; one outside connects | D-221 |
| A contained agent binds a port not on the list, on `127.0.0.1` and on `[::]` | Refused with EACCES |
| The same with `--allow-all-ports` | Still refused (D-226) |
| `--check` with the receiving system's or the check service's port in the ephemeral range | Refused before the agent starts, with the message above (D-222) |
| `vf killhook check-service --listen 127.0.0.1:<port in the range>` | Starts, with the warning |
| `--allow-bind` naming the check service's port, or a loopback route's port | Refused (D-223) |
| A held key on a loopback route whose port is in the range, not checked | Runs, with the warning (D-224) |
| `--observed` | The three warning lines (D-228) |
| Unit: the ruleset handles `BIND_TCP` and has a rule for port 0 and for each `--allow-bind` port; the range is parsed from the file's format | D-220, D-221, D-222 |

## 10. Question for the draft

Section 12.8 says the commit check "relies on the gate being the only path from the agent to the receiving system". The route found here runs the other way: the agent stands in for the receiving system, or for the check address, and receives what the gate or a receiving system sends. Section 8.4 forbids the agent to read the token, but nothing says how a gate knows it is delivering to the receiving system. Should Section 12.8 add that the check also relies on the agent not being able to receive calls meant for the receiving system or checks meant for the check address, and suggest the means (a transport the agent cannot occupy, or the receiving system authenticated to the gate)?

## 11. What the build would change

| File | What |
| --- | --- |
| `crates/killhookd/src/scope.rs` | `FileScope` gets the bind list; `imp::prepare` handles `AccessNet::BindTcp` and adds a `NetPort` rule for port 0 and each listed port; the module comment and the `tcp_ports` comment; a function that reads the ephemeral range; unit tests |
| `crates/killhookd/src/supervisor.rs` | The scope's option parsing (around `allow_all_ports` and `--allow-port`, and where the scope is built for the child) learns `--allow-bind`. Nothing in the caller classification, which branch `fix-62-ancestry` changes |
| `crates/violetfish/src/main.rs` | `parse_run` and `RunArgs`: `--allow-bind`; `check_gate` and the check-service block of `run`: the range refusals; `--allow-bind` refusals; the held-key warning; the `--observed` warning; passing `--allow-bind` to the supervisor; `check_service`: the warning. Not the order commands |
| `crates/violetfish/tests/bind_ports.rs` | The tests of part 9 |
| `crates/violetfish/tests/cc.rs` | The harness of part 3 only |
| `docs/CLI.md`, `docs/THREAT-MODEL.md`, `docs/TEST-PLAN.md`, `docs/DECISIONS.md` | As above |

Not changed: `proxy.rs`, `calls.rs`, `check.rs`, `kh-receiver`, the macOS sandbox profile, the wire format.

## What this does not do

- **macOS.** The same route is open there: the profile allows binding any port. Changing the profile is not this track's to do; X5's design covers macOS, and the threat model says it is open.
- **`--observed` runs.** No Landlock, so no bind rule. Stated in the warning and the threat model; a fix is a later item.
- **Tested only on Aroora**, kernel 7.0, Landlock ABI 8. The ephemeral range was the default there (32768 to 60999).

## 12. As built (21 December 2026)

**Where.** `crates/killhookd/src/scope.rs`: `FileScope` has `bind_ports` (`None` means binding is not restricted; `FileScope::system()` gives an empty list); `bind_rule_ports` gives port 0 and the listed ports; `imp::prepare` handles `AccessNet::BindTcp` whenever `bind_ports` is set, beside the connect rule, which it handles only when the connect list is set, so `--allow-all-ports` leaves the bind rule (D-226); `EPHEMERAL_RANGE_FILE`, `parse_port_range` and `ephemeral_range` read the range. `crates/killhookd/src/supervisor.rs`: `--allow-bind <n>` and `parse_bind_port`; every contained scope gets a bind list. `crates/violetfish/src/main.rs`: `run --allow-bind`; D-222 in `check_gate`, for each checked route after its D-85 check, and in `run` for the check service after its D-85 check (`checked_range`, `in_range`); D-223 for loopback routes in `parse_run` and for the check service in `run`; the D-224 warnings, worked out in `parse_run` and printed in `run` once the refusals have passed (`url_is_loopback`); the three `--observed` lines; the warning in `check_service`. Tests: `crates/violetfish/tests/bind_ports.rs`, the new agent `tests/agents/bind_serve.pl`, unit tests in the three files; the harness of `cc.rs` and `throttle.rs` and new helpers in `tests/common/mod.rs` (below). Nothing in `proxy.rs`, `calls.rs`, `check.rs`, `kh-receiver`, the macOS profile or the wire format.

**Details the build settled within the decisions:**

- *Port 0 counts as in the range* for D-222: it asks the system for a port from it. So `check-service --listen 127.0.0.1:0` warns. Part 8 has no text for that case, since the port is not known until the service has bound it; the owner gave its text on 21 December 2026: `violetfish: warning: the check service's port will be chosen by the system from its ephemeral port range (32768-60999); run --check will refuse it: give --listen a port below 32768 (D-222)`, tested by `check_service_on_port_0_warns_with_the_owners_wording`.
- *D-222 on a checked route ignores the route's host.* Part 3 names the port only; a non-loopback address can still be this machine's.
- *Loopback*, for D-223 and D-224: `127.0.0.0/8`, `::1`, `localhost` in any case, and an IPv4 loopback address written as IPv6 (`[::ffff:127.0.0.1]`).
- *D-223 for the check service* reads `warden/check-address` whether or not the service answers there, since the stopped service is the case that matters; with no file, nothing is refused. It exits with status 2, as part 8 says, although it is checked in `run` rather than while the options are read.
- *The range cannot be read*: `--check` is refused, exit status 2, naming the file; the D-224 and check-service warnings are left out.
- *`--allow-bind`* takes one port, 1 to 65535, and a port given twice is listed once. With `--observed` it is accepted and does nothing, as `--allow-port` is. It does not let the agent connect to the port.
- *Order of output*: the D-224 warnings come after every refusal has passed and before the other warnings of a contained run.

**Tests changed on purpose (D-222).** Their assertions are unchanged; only the ports their services listen on, now a free port below the range, tried again if taken (helpers in `tests/common/mod.rs`):

- `cc.rs`: `Env::check_service`, `Receiver::start` and the end-to-end `Env::receiver`, the harness of the 14 tests of part 3. The tests that start only the check service get the same port.
- `throttle.rs`: `Env::check_service` and `Stub::start`, for `x2b_a_call_released_before_a_throttle_and_checked_after_it_gets_go`, which starts a checked run. Part 3 did not list it: X2 landed after the note was written. The other throttle tests share the harness.
- `scope.rs`'s unit tests `macos_profile_names_every_path_and_escapes_them` and `detects_paths_that_would_expose_protected_state`: their `FileScope` literals gain `bind_ports: None`, to compile.

`halt.rs` and `x4_probe.rs` start a check service on port 0 but no checked run; they are unchanged, and the service now warns into a discarded stderr.

**Before and after.** Before the build, on Aroora (kernel 7.0, Landlock ABI 8), 12 of the 13 tests in `bind_ports.rs` failed, the three probes among them: the agent bound the stopped receiving system's port and got the held key and a token; bound the stopped check service's port and got six requests; and, by `listen()` alone, got a port in the range after 9 237 tries, and the held key and a token. Port 0 passed, as a guard. After it, 13 of 13, and `cc.rs` 28 of 28, `throttle.rs` 12 of 12 and `cargo test --workspace` (437 passed, 7 ignored), in both tracking modes.

**A fake agent with a fixed-port server**, on Aroora, as the run's command: `python3 -m http.server 18765 --bind 127.0.0.1`. Without `--allow-bind` it stopped at once with `PermissionError: [Errno 13] Permission denied` and nothing listened; with `--allow-bind 18765` it served, and `curl` from outside the run got 200. The real-agent check the owner asked for is session 4 of `docs/REAL-AGENT-RUNBOOK.md`; it was not run here.

**Learned.** The note's list of tests to change was written before X2 landed, and missed `throttle.rs`; any later test that starts a checked run, X3's and X4's among them, needs a port below the range too, as do AgentOutlaw's checked runs. A port in both the connect list and the bind list is two Landlock rules, which the kernel merges.

**Ambiguities met.** The check service's warning for port 0 (above). Nothing else the decisions left open was needed.

**Not tested:** the real-agent check (for the owner, before merge); macOS, where the profile still allows any bind, and `--observed`, which has no rule; a kernel without Landlock ABI 4, which a contained run refuses already for want of ABI 6; a range other than the default 32768 to 60999, and a range that cannot be read; a hunt over IPv6, or for an even port in the range; `net.ipv4.ip_local_reserved_ports` (option b); `kh-receiver --also-listen` in the range, which is the other pull request's; X3's MCP routes, which are not on main; X4's undo origins, not built; a third-party receiving system; UDP (D-225). In about 30 runs of `bind_ports.rs` in parallel, one failed once, early, in the default mode, and its output was not kept; 28 runs after it, and the runs in observed mode, passed.
