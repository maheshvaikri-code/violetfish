<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/GitHub_Banner.png">
    <img src="assets/GitHub_Banner.png" alt="VioletFish">
  </picture>
</h1>

# VioletFish

Agent kill switch, powered by KillHook. Stop any AI agent, and prove it stopped.

**Status: pre-release. Tested on Linux only; macOS support is written but has never been run on a Mac.** Contained runs (file and signal scope), hold, kill, reset, the latch, environment scrubbing, signed orders, named child agents, the model proxy with budget cap and loop breaker, and reports work and are tested with fake agents and a stub provider. One real coding agent, Claude Code, has been run through it on one machine against a real model provider, with hold and kill tested on it; Codex and Cursor have not. **Containment is not complete:** a contained agent on Linux can connect over TCP only to ports 53, 80, 443 and those you allow, but UDP is not controlled, local services on allowed ports stay reachable, and macOS has no network rule at all. **The decoy rule sees only the proxy:** a decoy string sent on a connection that does not pass through the model proxy, such as one straight to a provider or to a logging service, is not seen; holding the provider key only ensures that a model call sent that way is not authorised. The decoy rule is Linux-only, as holding the key is. See `docs/STATUS.md` before relying on anything.

## What it will do in 0.1

```
vf killhook run --name coder --env GITHUB_TOKEN --allow-ro ~/.cargo -- <agent command>
vf killhook status
vf killhook hold  anl://alex/coder/r-7f3a --reason "looks stuck"
vf killhook kill  anl://alex/coder        --reason "wrong repository"
vf killhook reset anl://alex/coder        --reason "fixed"
```

- The agent can write only its project folder and a private home, can read only those plus system locations and paths you allow, and gets only the environment variables you name.
- `hold` freezes it. `kill` ends every process it started.
- A killed or held name cannot run again until you reset it.
- Every order produces a report: what stopped, how long it took, and anything that could not be confirmed stopped.
- A model proxy enforces a budget per run and holds an agent that repeats the same call.
- Decoy strings (Linux only): a request through the proxy that carries one of the operator's decoys is refused, and the run is held.

## Names

| Name | What it is |
| --- | --- |
| VioletFish | The product |
| KillHook | The protocol |
| `killhookd` | The daemon |
| `violetfish`, `vf` | The command |

## Guarantees

To be filled in per backend before release 0.1. Until then, assume none.

## Where to start

| File | Purpose |
| --- | --- |
| `docs/STATUS.md` | What works today and what does not |
| `PLANMAP.md` | Milestones, work packages, order of work, risks |
| `BLUEPRINT.md` | Architecture and design |
| `docs/CLI.md` | Command reference |
| `docs/TEST-PLAN.md` | Tests and the incident-replay suite |
| `docs/THREAT-MODEL.md` | What is and is not defended against |
| `docs/DECISIONS.md` | Decision log |
| `AGENTS.md` | Instructions for coding agents working in this repository |
| `BACKLOG.csv` | The work items in machine-readable form |
| `spec/` | What the code does not yet do against the specification. The record schema and the IETF draft live at [killhook/killhook](https://github.com/killhook/killhook) |

## Requirements

A contained run on Linux needs Landlock ABI 6, which is in **Linux 6.12 or later**. Ubuntu 24.04's 6.8 kernel is too old. On an older kernel `vf killhook run` refuses before the agent starts, with exit status 1:

```
violetfish: this kernel cannot enforce file scope: <the reason Landlock gives>
To run without file scope, pass --observed.
```

`--observed` runs on any kernel, without file scope or signal scope. Check the kernel with `uname -r`.

## Build

```
cargo build
cargo test
```

## Citing

Version 0.1.0 is archived on Zenodo as [10.5281/zenodo.24870419](https://doi.org/10.5281/zenodo.24870419). To cite VioletFish without naming a version, use [10.5281/zenodo.24870418](https://doi.org/10.5281/zenodo.24870418), which always resolves to the latest. `CITATION.cff` has the full entry.

## Licence

Apache-2.0. See [LICENSE](LICENSE).
