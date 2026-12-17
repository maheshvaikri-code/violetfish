# Instructions for coding agents

You are working on VioletFish, an agent kill switch built on the KillHook protocol. Read `PLANMAP.md` and `BLUEPRINT.md` before changing code.

## Ground rules

1. Work on one backlog item at a time. Name its ID (for example IN-13) in the commit message.
2. Do not start an item whose dependencies in `PLANMAP.md` are not done.
3. Do not build anything listed under "Parked" in `PLANMAP.md`.
4. An item is done only when its test in `docs/TEST-PLAN.md` exists and passes.
5. Never weaken, skip or delete a test to make it pass. If a test is wrong, say so and stop.
6. If a design assumption marked **verify** in `BLUEPRINT.md` turns out false, stop and report it. Do not work around it silently.
7. Record any departure from the spec or the IETF draft in `docs/DECISIONS.md` as "Proposed".

## Safety rules for this repository

This project deletes processes and tests destructive behaviour. Mistakes here damage the developer's machine.

- Destructive tests act only on decoy directories that contain `.killhook-decoy`. Never point one at a real home directory, a real repository or `/`.
- Never use a real credential in a test. Generate random strings.
- Never send a signal to a process the test did not start.
- Do not run real-agent replays on the developer's own account. They belong in a disposable virtual machine or container.
- Do not add a dependency without stating why it is needed. This binary sits in the control path.

## Commands

```
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

All three must pass before a change is proposed.

## Layout

| Path | Contents |
| --- | --- |
| `crates/killhook-proto` | Protocol types and name syntax. No I/O, no async |
| `crates/killhookd` | The daemon |
| `crates/violetfish` | The CLI |
| `spec/` | What the code does not yet do against the specification. The schema and IETF draft are at [killhook/killhook](https://github.com/killhook/killhook): read them there, at its latest commit, and treat them as the source of truth for record shapes |
| `tests/agents/` | Fake agents for tests |

## Conventions

- Rust 2021 edition, stable toolchain.
- Errors carry enough context to act on. No `unwrap` outside tests.
- Record field names match [`schema/killhook.schema.json`](https://github.com/killhook/killhook/blob/main/schema/killhook.schema.json) at killhook/killhook exactly.
- Platform-specific code lives behind a module boundary, one module per platform or backend.
- Public behaviour is described in `docs/CLI.md` in the same change that adds it.

## What to report at the end of a task

- The item ID and what was built.
- Which tests were added and their results.
- Anything assumed, anything not verified, and anything that failed.
