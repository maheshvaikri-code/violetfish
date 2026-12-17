# VioletFish / KillHook blueprint

This is the architecture for the first three builds: scope and stop, breakers and names, and the benchmark. It implements a subset of the KillHook spec v0.1 and of [`draft/draft-krishnamoorthy-killhook-00.txt`](https://github.com/killhook/killhook/blob/main/draft/draft-krishnamoorthy-killhook-00.txt) at [killhook/killhook](https://github.com/killhook/killhook). Where it departs from either, `docs/DECISIONS.md` says so.

Items marked **verify** are design assumptions that a spike or test must confirm before they are relied on.

The first implementation departs from this document in three ways, listed in `docs/STATUS.md`: it uses one supervisor per run where this document describes a per-user daemon.

## 1. What is built and what is not

Built in 0.1:

- a daemon that owns agent processes and can freeze or end them;
- a workspace scope and a scrubbed environment for each run;
- orders (hold, kill), resets, latched state and outcome reports;
- a model proxy with a budget cap and a loop breaker;
- names for runs and children, and signed orders.

Not built in 0.1: throttle and halt levels, grants other than those implied by a run, the tool gate, credential brokering, egress control, remote control, reverse mode, and any framework adapter.

## 2. Components

```mermaid
flowchart TB
  subgraph Operator side
    CLI[violetfish / vf CLI]
    Rules[Breaker rules]
  end
  subgraph killhookd
    Ctl[Control socket]
    Reg[Registry: names and locations]
    State[State store: latches, epochs, runs]
    Sup[Supervisor]
    Bk[Sandbox backend]
    Px[Model proxy]
    Rep[Reporter and audit log]
  end
  subgraph Sandbox
    Agent[Agent process tree]
  end
  Provider[(Model provider)]

  CLI -->|orders, resets, run requests| Ctl
  Ctl --> Reg
  Ctl --> State
  Ctl --> Sup
  Sup --> Bk
  Bk -->|spawn, freeze, kill, enumerate| Agent
  Agent -->|model calls via base URL| Px
  Px --> Provider
  Px -->|usage| Rules
  Rules -->|hold| Ctl
  Sup --> Rep
  Px --> Rep
```

| Component | Responsibility | Build |
| --- | --- | --- |
| CLI | Parse commands, talk to the daemon, print results | M1 |
| Control socket | Accept requests from the operator only | M1 |
| Registry | Map names to locations and parents | M1 (run only), M2 (children) |
| State store | Persist run records, latches and issuer epochs | M1 |
| Supervisor | Start runs through a backend; apply hold and kill; confirm | M1 |
| Sandbox backend | Workspace scope, environment, freeze, kill, enumeration | M1 |
| Model proxy | Forward model calls, meter usage, refuse on budget | M2 |
| Breaker rules | Turn usage into hold orders | M2 |
| Reporter | Write reports and the audit log | M1 |

## 3. Processes, files and trust boundary

- `killhookd` runs as the invoking user, not as root. The CLI starts it on first use if it is not running.
- The control socket is a Unix domain socket with owner-only permissions. The daemon checks the peer's user ID on every connection. **verify** the peer-credential call on each platform.
- State lives in a per-user state directory. The socket lives in a per-user runtime directory.
- The trust boundary is the sandbox. Nothing inside it may reach the socket, the state directory, the audit log or the operator's keys. Every backend must be tested for this (`docs/TEST-PLAN.md`, B-03).

| Item | Linux | macOS |
| --- | --- | --- |
| State directory | `$XDG_STATE_HOME/killhook` or `~/.local/state/killhook` | `~/Library/Application Support/killhook` |
| Socket | `$XDG_RUNTIME_DIR/killhook/killhookd.sock` | inside the state directory |
| Audit log | `<state>/audit.jsonl` | same |
| Operator keys (M2) | `<state>/keys/` | same |

## 4. Run lifecycle

```mermaid
sequenceDiagram
  participant Op as Operator (vf)
  participant D as killhookd
  participant B as Backend
  participant A as Agent
  Op->>D: run(cmd, workspace, env names, budget)
  D->>D: refuse if the name or an ancestor is latched
  D->>B: prepare(workspace, environment)
  B->>A: spawn inside the scope
  D-->>Op: name, run started
  Note over A: agent works; model calls go through the proxy (M2)
  Op->>D: order(kill, name, reason)
  D->>D: validate (M2: signature, expiry, epoch)
  D->>B: kill(location)
  B->>A: end every process
  D->>B: enumerate(location)
  B-->>D: none remain
  D->>D: latch name = killed
  D-->>Op: report (stages, time to halt, residual)
```

## 5. Data model

Records follow [`schema/killhook.schema.json`](https://github.com/killhook/killhook/blob/main/schema/killhook.schema.json) at killhook/killhook. The first builds use a subset.

| Record | M1 | M2 |
| --- | --- | --- |
| Name record | One per run: name, one location, state, registered time | Children, parent links, prefix addressing |
| Grant | Implicit: a run holds one compute grant, one workspace grant and its named environment | Explicit model grant with a budget limit |
| Order | `hold` and `kill`, unsigned, over the local socket | Signed JWS, epoch checked |
| Report | Items for the compute location, stage, time to halt, residual | Items for the model grant too |
| Reset | Unsigned, local | Signed, operator role required |

In M1 the name of a run is `anl://<user>/<agent-label>/r-<id>`, where the label comes from `--name` or the command's base name.

## 6. Name states

```mermaid
stateDiagram-v2
  [*] --> running: run
  running --> held: hold
  held --> running: reset
  running --> killed: kill, all confirmed
  held --> killed: kill, all confirmed
  running --> severed: kill, something residual
  held --> severed: kill, something residual
  killed --> [*]: reset (name may register again)
  severed --> [*]: reset
```

`held`, `killed` and `severed` are latched and persisted. A reset unlatches; it never restarts a process. `throttled` and `halting` exist in the spec and are not implemented in 0.1.

## 7. Supervisor

The supervisor is the only code that starts, freezes or ends agent processes. It works through a backend.

| Action | Requirement |
| --- | --- |
| Spawn | The agent starts as the first process of a new, separately addressable group or container |
| Hold | Every process in the location stops running and stays stopped until a reset |
| Kill | Every process in the location ends, immediately, without a grace period |
| Enumerate | List every live process in the location; used to confirm a kill |
| Lease | If the daemon exits or is killed, the location is held or killed according to configuration |

Mechanisms to evaluate in spike S2, all **verify**:

- Linux, process group: signal the group. Known gap: a child that starts a new session leaves the group.
- Linux, control group: one group per run, using the group's freeze and kill controls. Needs delegation to the user.
- Container runtime: the runtime's pause, kill and process listing.
- macOS: process group plus enumeration by parent chain, or a container or virtual machine.

The lease is the hardest of these. The preferred design is a backend where the location cannot outlive its owner; if a backend cannot provide that, the README must say so.

A kill is reported as `confirmed` only after enumeration returns nothing. Otherwise the location is residual and the result is `severed`.

## 8. Sandbox backends

```
trait Backend {
    fn prepare(&self, spec: &RunSpec) -> Result<Prepared>;
    fn spawn(&self, prepared: Prepared) -> Result<Location>;
    fn freeze(&self, loc: &Location) -> Result<()>;
    fn thaw(&self, loc: &Location) -> Result<()>;
    fn kill(&self, loc: &Location) -> Result<()>;
    fn enumerate(&self, loc: &Location) -> Result<Vec<Pid>>;
    fn teardown(&self, loc: Location) -> Result<()>;
    fn containment(&self) -> Containment; // Contained or Observed
}
```

| Backend | Scope it gives | Status |
| --- | --- | --- |
| Container runtime | Project folder mounted; nothing else from the host | Candidate default; S1 decides |
| bubblewrap (Linux) | Bind-mounted project folder, empty home | Candidate; S1 decides |
| FolderVM | Per-project virtual machine | Candidate; S1 decides |
| None | No file scope; environment scrubbed; process tree owned | "Observed" mode, always available |

Every backend must provide:

1. The project folder, read-write, at a stable path.
2. No view of the caller's home directory, the state directory or the socket.
3. An environment containing only what section 9 allows.
4. Network access. Egress is not controlled in 0.1.

A run records its containment level, and reports carry it, so nobody mistakes an Observed run for a Contained one.

## 9. Environment

The environment starts empty. It then receives:

- a fixed minimum: `PATH`, `HOME` (a directory inside the scope), `TERM`, `LANG`, `USER`;
- each variable named with `--env NAME`, copied from the caller;
- each variable in a file given with `--env-file`;
- in M2, the model base-URL variables that point at the proxy.

Nothing else is passed. The CLI warns when a named variable looks like a production credential, but does not block it: the operator decides.

## 10. Model proxy (M2)

- Listens on a loopback port chosen per run. The run's environment sets the base-URL variables that the common SDKs and agents read. **verify** the variable names for each target agent, and that each agent honours them.
- Forwards requests to the real provider over TLS, passing the caller's authorisation header through. It stores no keys.
- Passes streamed responses through without buffering the whole body.
- Reads token usage from provider responses and converts it to cost with a configurable price table.
- Budget: before forwarding, if spend has reached the cap, it returns an error to the agent and raises a hold. The refused call does not reach the provider.
- Loop: it hashes the model and the request body. N identical consecutive hashes raise a hold. N is configurable and defaults to a small number chosen from testing.
- Limit: an agent that ignores the base-URL variables, or signs in through a subscription flow, is not metered. The run's report says whether any model call was seen.

## 11. Reports and audit log

- One JSON object per line in `audit.jsonl`: run started, order received, report, reset.
- A report follows the schema's report record: items with stage and time, `time_to_halt_ms` when everything is confirmed, the residual list, and the result.
- The log is written only by the daemon and is outside every sandbox.
- Hash-chaining of the log is left for a later release.

## 12. Workspace layout

```
Cargo.toml                    workspace
crates/killhook-proto/        records, levels, states, name syntax (no I/O)
crates/killhookd/             daemon: socket, registry, state, supervisor, backends, proxy
crates/violetfish/            CLI binary `violetfish` (alias `vf`)
spec/                         what the code lacks against the draft (the draft is at killhook/killhook)
docs/                         CLI, test plan, threat model, decisions
tests/agents/                 fake agents used by the tests and the benchmark
```

Suggested dependencies, to be confirmed when each is first used: an async runtime, a command-line parser, a JSON library with derive support, a Unix system-call wrapper, an HTTP server and client for the proxy, and an Ed25519 and JWS implementation for IN-34. Keep the dependency set small; this binary sits in the control path.

## 13. Platforms

| Platform | 0.1 target |
| --- | --- |
| Linux x86-64 and arm64 | Full |
| macOS arm64 | Full for stop; scope depends on the S1 result |
| Windows | Not in 0.1 |

## 14. Conformance

After IN-34, the implementation is intended to meet the draft's "Hookable" level: it validates signed orders, applies hold and kill to compute locations, latches state, and produces reports from its own observation. It does not implement throttle or halt, which the draft also lists under that level; `docs/DECISIONS.md` records this gap.

## 15. Open design questions

1. Which backend is the default on each platform (S1).
2. How the lease is enforced when the daemon dies (S2).
3. Whether the daemon is one per user or one per run.
4. How a child agent is detected and named when the parent does not announce it.
5. The default loop threshold and whether near-identical requests should count.
6. Where operator keys are kept, and how a second machine enrols.
