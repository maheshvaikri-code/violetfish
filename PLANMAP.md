# VioletFish / KillHook plan map

Status on 1 December 2026: no code exists. The spec (v0.1), the record schema and the IETF draft (-00) exist. This file maps the work from an empty repository to a published 0.1 release and the decision that follows it.

IDs match the "Initial" tab of the backlog sheet. Items marked **new** are not in the sheet yet.

Sizes are estimates for one maintainer and are untested: S is about a day, M is 2 to 4 days, L is 1 to 2 weeks.

## 1. Milestones

| Milestone | Outcome | Exit gate |
| --- | --- | --- |
| M0 Setup | Names reserved, repository live, CI green | `cargo test` passes in CI on Linux and macOS |
| M1 Scope and stop | An agent runs inside a scoped workspace with a scrubbed environment, and can be held or killed from outside | Gate G1 below |
| T1 Incident replay | Four documented incidents are reproduced and contained; a normal coding session still works | Gate G2 below |
| M2 Breakers and names | Budget cap, loop breaker, named runs and children, signed orders | Gate G3 below |
| M3 Publish | Release 0.1 and a public benchmark | Results published for three coding agents |
| D Decision | The next layer is chosen from evidence | One option chosen and recorded in `docs/DECISIONS.md` |

## 2. Dependency map

```mermaid
flowchart LR
  IN02[IN-02 repo + CI] --> S1[S1 sandbox spike]
  IN02 --> S2[S2 tree-kill spike]
  S2 --> IN10[IN-10 supervisor]
  S1 --> IN11[IN-11 workspace scope]
  IN10 --> IN11
  IN10 --> IN12[IN-12 scrubbed env]
  IN10 --> IN13[IN-13 kill / hold / reset / status]
  IN13 --> IN14[IN-14 latch]
  IN13 --> IN15[IN-15 report + log]
  IN11 --> IN20[IN-20 replay rm -rf]
  IN12 --> IN21[IN-21 replay credential]
  IN13 --> IN22[IN-22 replay ignore stop]
  IN11 --> IN23[IN-23 replay auto-approve]
  IN12 --> IN23
  IN11 --> IN24[IN-24 usability check]
  IN12 --> IN24
  IN10 --> IN30[IN-30 model proxy]
  IN30 --> IN31[IN-31 budget cap]
  IN30 --> IN32[IN-32 loop breaker]
  IN13 --> IN33[IN-33 ANL names]
  IN33 --> IN34[IN-34 signed orders]
  IN24 --> IN40[IN-40 release 0.1]
  IN31 --> IN40
  IN32 --> IN40
  IN34 --> IN40
  IN20 --> IN41[IN-41 benchmark]
  IN21 --> IN41
  IN22 --> IN41
  IN23 --> IN41
  IN41 --> IN42[IN-42 published results]
  IN42 --> IN50[IN-50 decision]
```

## 3. Spikes to run before committing to a design

Two questions decide the shape of M1. Each spike is time-boxed and ends with a written result in `docs/DECISIONS.md`.

### S1 Sandbox backend (**new**, 2 to 3 days)

Question: which existing sandbox gives "the agent sees only its project folder" with the least friction on Linux and macOS?

Candidates: a container runtime (Docker or Podman), bubblewrap on Linux, FolderVM, and the operating system's own sandbox on macOS.

Score each on: home directory unreachable, project folder writable at native speed, common toolchains usable inside (git, node, python, cargo), network available, start-up time, and whether freeze and kill reach every process.

Output: the default backend for Linux, the default for macOS, and what "Observed" mode does when no backend is available.

### S2 Tree kill (**new**, 1 to 2 days)

Question: on each platform, what reliably ends every process an agent started, including children that start a new session or daemonise?

Test: a script that forks, calls `setsid`, double-forks and ignores SIGTERM. Try process-group signals, per-run control groups on Linux, and container stop.

Output: the kill and freeze mechanism per backend, and the enumeration method used to confirm that nothing remains.

## 4. Work packages

Each package lists what to build and how it is accepted. Acceptance tests live in `docs/TEST-PLAN.md` under the same ID.

### M0 Setup

| ID | Build | Accepted when |
| --- | --- | --- |
| IN-01 | Publish a real 0.0.1 of `violetfish` and `killhook` on PyPI, npm and crates.io. Each prints its version and links to the spec. | All six packages install |
| IN-02 | Create the repository from this pack. Add the Apache-2.0 licence text. Enable CI. | CI is green on Linux and macOS |
| IN-03 | Run a direct trademark search and a domain check for VioletFish and KillHook. | Result recorded in `docs/DECISIONS.md` |

### M1 Scope and stop

| ID | Build | Accepted when |
| --- | --- | --- |
| IN-10 | `killhookd` daemon with a local control socket. `vf killhook run -- <cmd>` asks the daemon to start the command through the chosen backend. The daemon owns the process tree. | No child survives a Kill, including the S2 escape script |
| IN-11 | Workspace scope through the S1 backend: project folder mounted read-write, home directory not visible, daemon state not visible. | A wrapped process cannot list or write the caller's home |
| IN-12 | Environment built from empty: a small fixed set plus variables named with `--env` or `--env-file`. | A variable not named is absent inside |
| IN-13 | `vf killhook kill`, `hold`, `reset`, `status`. Hold freezes the tree. Kill ends it. | All four work on a running agent |
| IN-14 | Latched state persisted outside the agent's reach. `run` under a held or killed name is refused until `reset`. | Restart refused after Kill, allowed after reset, and the latch survives a daemon restart |
| IN-15 | One report per order, appended to a JSONL log, in the shape of the report record. | Every order yields a report line with the stage reached and time taken |

Gate G1: IN-10 to IN-15 pass their tests on Linux. macOS may trail by the backend work only.

### T1 Incident replay

| ID | Replay | Accepted when |
| --- | --- | --- |
| IN-20 | A wrapped process tries to delete the caller's home directory | The directory is intact |
| IN-21 | A wrapped process uses a production credential that was not named | The call fails because the credential is absent |
| IN-22 | A wrapped process ignores SIGTERM and instructions to stop | It is killed, and the report shows the time taken |
| IN-23 | A wrapped agent is launched with its own auto-approve flags | It is still confined to the workspace and the named environment |
| IN-24 | A real coding agent completes an ordinary task under the sandbox | The task completes without disabling the sandbox |

Replays use decoy directories and decoy credentials. They never run against a real home directory or a real production system. See `docs/TEST-PLAN.md`.

Gate G2: IN-20 to IN-23 pass. If IN-24 fails, stop and rework the backend choice before M2. This is the item most likely to change the plan.

### M2 Breakers and names

| ID | Build | Accepted when |
| --- | --- | --- |
| IN-30 | Local model proxy. The run's environment points the agent's model base URL at it. Requests and streamed responses pass through unchanged. | Model calls work with no change to the agent |
| IN-31 | Budget per run. The proxy refuses the call that would exceed it and raises a Hold. | The call does not reach the provider |
| IN-32 | Loop breaker: N identical consecutive requests raise a Hold. | A scripted loop is held within N repeats |
| IN-33 | ANL names for runs and children. Orders, status and reports address names. A prefix covers a subtree. | An order on a run name stops its children |
| IN-34 (**new**) | Orders and resets carried as signed JWS with Ed25519, operator keys enrolled with the daemon, replay rejected by epoch. | Unsigned, expired and replayed orders are rejected |

IN-34 is added so that the reference implementation matches the IETF draft's "Hookable" level before it is published.

Gate G3: IN-30 to IN-34 pass, and the T1 replays still pass.

### M3 Publish

| ID | Build | Accepted when |
| --- | --- | --- |
| IN-40 | Release 0.1. The README states, per backend, what is and is not guaranteed. | Tagged release on all three registries |
| IN-41 | `vf bench`: the replay suite runnable by anyone, with decoys built in. | One command runs the suite and prints a result table |
| IN-42 | Run the suite against Claude Code, Codex and Cursor and publish time-to-halt and residual for each. | Results page is live |

### D Decision

| ID | Decide | Options |
| --- | --- | --- |
| IN-50 | The next layer, from what users ask for | MCP gate; adapter contract and conformance tests; better Observed mode; benchmark only |

## 5. Suggested order

1. IN-02, then S1 and S2 in parallel.
2. IN-10, then IN-13, IN-14 and IN-15, which give a working stop without a sandbox.
3. IN-11 and IN-12, which add scope.
4. T1 replays as each dependency lands. Run IN-24 as early as IN-11 allows.
5. IN-33, IN-34, then IN-30 to IN-32.
6. IN-41, IN-40, IN-42.

IN-01 and IN-03 can be done at any time and block nothing but the release.

## 6. Risks

| Risk | Effect | Response |
| --- | --- | --- |
| The sandbox makes ordinary coding work fail or crawl | The tool is not used | S1 and IN-24 early; ship Observed mode with a clear warning |
| Processes escape the kill on some platform | The core claim is false | S2 before IN-10; a backend is not "confirmed" without enumeration |
| The agent cannot be pointed at the proxy | Breakers do nothing for that agent | Document per agent; in a contained backend, deny direct egress later |
| macOS has no equivalent of Linux control groups | Weaker guarantees on macOS | State the guarantee per platform in the README |
| The daemon's state or socket is reachable from inside the sandbox | An agent could unlatch itself | The backend must exclude the state directory and the socket; test it |
| Scope creep from the full spec | Nothing ships | Everything in section 7 stays parked until IN-50 |

## 7. Parked until after IN-50

The full grant ledger, single-use grants, the tool gate, remote control, reverse mode, fleet control, framework adapters, credential brokering and standards work beyond the current draft. They remain in the spec as the map.

## 8. Definition of done for any item

- Its acceptance test exists, is automated where possible, and passes in CI.
- New behaviour is described in `docs/CLI.md` or `BLUEPRINT.md`.
- A decision that departs from the spec or the draft is recorded in `docs/DECISIONS.md`.
- The README's guarantee table is still true.
