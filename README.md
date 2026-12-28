<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/GitHub_Banner.png">
    <img src="assets/GitHub_Banner.png" alt="VioletFish">
  </picture>
</h1>

# VioletFish

Agent kill switch, powered by KillHook. Stop any AI agent, and prove it stopped.

**Status: pre-release. Tested on Linux. On macOS the tests pass on GitHub's runners, which have System Integrity Protection (SIP) off; on a Mac with SIP on, the default, a kill or hold can miss a process that left the run and still report success (fix proposed, not built).** Contained runs (file and signal scope), hold, kill, reset, the latch, environment scrubbing, signed orders, named child agents, the model proxy with budget cap and loop breaker, and reports work and are tested with fake agents and a stub provider. One real coding agent, Claude Code, has been run through it on one machine against a real model provider, with hold and kill tested on it; Codex and Cursor have not. **Containment is not complete:** a contained agent on Linux can connect over TCP only to ports 53, 80, 443 and those you allow, but UDP is not controlled, local services on allowed ports stay reachable, and macOS has no network rule at all. **The decoy rule sees only the proxy:** a decoy string sent on a connection that does not pass through the model proxy, such as one straight to a provider or to a logging service, is not seen; holding the provider key only ensures that a model call sent that way is not authorised. The decoy rule is Linux-only, as holding the key is. See `docs/STATUS.md` before relying on anything.

**Needs Linux 6.12 or later** for a contained run, the default. Check with `uname -r`. Ubuntu 24.04's stock 6.8 kernel is too old; see [Requirements](#requirements).

## Requirements

A contained run on Linux needs Landlock ABI 6, which is in **Linux 6.12 or later**. Ubuntu 24.04's 6.8 kernel is too old. On an older kernel `vf killhook run` refuses before the agent starts, with exit status 1:

```
violetfish: this kernel cannot enforce file scope: <the reason Landlock gives>
To run without file scope, pass --observed.
```

`--observed` runs on any kernel, without file scope or signal scope. Check the kernel with `uname -r`.

## Install

There are no prebuilt binaries yet: build from source. You need git, a recent stable Rust (from [rustup.rs](https://rustup.rs)) and a C compiler (on Debian or Ubuntu, `sudo apt install build-essential`).

```
git clone https://github.com/maheshvaikri-code/violetfish
cd violetfish
cargo install --path crates/violetfish --locked
ln -s violetfish ~/.cargo/bin/vf    # optional: the short name used below
```

This puts `violetfish` in `~/.cargo/bin`, which rustup adds to your `PATH`. The supervisor is built in: there is nothing else to install and no service to start.

To work on VioletFish itself, `cargo build` and `cargo test`.

## Five-minute start

This runs a harmless stand-in for an agent, a loop that prints the time, and stops it. Use two terminals. In the first, from a scratch folder:

```
mkdir -p ~/vf-demo && cd ~/vf-demo
vf killhook run --name demo -- sh -c 'while true; do date +%T; sleep 1; done'
```

It prints the run's name, such as `anl://alex/demo/r-1b6d7e34`, then the time every second. In the second terminal:

```
vf killhook status                                       # the run, contained, and its processes
vf killhook hold  anl://$USER/demo --reason "pause it"   # the times stop
vf killhook reset anl://$USER/demo --reason "carry on"   # they resume
vf killhook kill  anl://$USER/demo --reason "done"       # the first terminal returns
vf killhook report                                       # what the kill stopped, and how fast
```

The first `hold` creates your operator key and enrols it on this machine. `anl://$USER/demo` names every run labelled `demo`; if your user name has capital letters or characters other than letters, digits, `.`, `_` and `-`, copy the name `status` prints instead. After the kill the name is latched: `vf killhook run --name demo ...` is refused until you `reset` it.

The agent was contained: it could write only its folder and a private home of its own, and read those and system locations. To see it:

```
vf killhook run --name try -- ls ~                                         # Permission denied
vf killhook run --name try -- sh -c 'echo hi > note.txt && cat note.txt'   # its own folder: hi
```

To run a real agent, put its command after `--`, and see `docs/CLI.md` for what to allow it: `--env` for the variables it needs, `--allow-ro` for tools under your home, and the model proxy with a budget.

## Troubleshooting

- **"Permission denied" when the agent starts a server on a port.** A contained agent on Linux may bind only ports you name. Add `--allow-bind <port>` for each port it serves on, for example `vf killhook run --allow-bind 8000 -- python3 -m http.server 8000`. See "Troubleshooting" in `docs/CLI.md`.

## What it will do in 0.1

```
vf killhook run --name coder --env GITHUB_TOKEN --allow-ro ~/.cargo -- <agent command>
vf killhook status
vf killhook hold  anl://alex/coder/r-7f3a --reason "looks stuck"
vf killhook kill  anl://alex/coder        --reason "wrong repository"
vf killhook reset anl://alex/coder        --reason "fixed"
```

- The agent can write only its project folder and a private home, can read only those plus system locations and paths you allow, and gets only the environment variables you name.
- `hold` freezes it. `kill` ends every process it started; on a Mac with SIP on, not one that left the run's process tree unseen (see the status above). If the run's supervisor does not answer within 2 seconds, `vf` reaches the run's processes itself, reports the result as `severed`, and exits with a status of its own (6) when nothing is left running; anything it could not stop is listed as residual, with status 5. See `docs/CLI.md` for every exit status.
- A killed or held name cannot run again until you reset it. A `reset` whose outcome is unknown changes nothing.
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

## Citing

Version 0.1.0 is archived on Zenodo as [10.5281/zenodo.24870419](https://doi.org/10.5281/zenodo.24870419). To cite VioletFish without naming a version, use [10.5281/zenodo.24870418](https://doi.org/10.5281/zenodo.24870418), which always resolves to the latest. `CITATION.cff` has the full entry.

## Licence

Apache-2.0. See [LICENSE](LICENSE).
