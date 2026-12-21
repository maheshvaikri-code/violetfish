# The commit check on macOS and with `--observed`: design before building (item X5)

Written 20 December 2026, before any code, for the owner's review. The owner lifted D-75 on 20 December 2026 (item X): the commit check is no longer to be refused on macOS and with `--observed`. Item X5 asks: "Design first; say what is weaker there and print it as a warning." This note does that. It designs nothing else of the commit check, which stays as `docs/COMMIT-CHECK.md` describes it.

Read against draft 00 at [killhook/killhook ab87f5f](https://github.com/killhook/killhook/commit/ab87f5f): Sections 8.2, 8.4, 8.7 and 12.8. Decisions D-210 to D-219. The macOS sandbox profile is not changed by anything here.

**The owner's answers, 20 December 2026.** Questions 1, 2, 4, 5 and 7 are accepted as proposed: D-210, D-212, D-213, D-215, D-216 and D-217 are accepted. Question 3 (D-214) waits for the Mac test. Question 6 (D-219) is changed: finding 2, a contained agent listening on a port the receiving system or the check service is not holding (issue #89), is fixed now as its own track, X6 (D-220 to D-229), failing probe first, ahead of X5's build; finding 1, an `--observed` run reading the Warden and operator keys (issue #88), is stated in the threat model and in `--observed`'s warning in X6's pull request, and its fix is a later item. D-211 and D-218 stay Proposed. The order of builds is X1, X6, X2, X3, X4, X7, X5: X5 is built last, on top of the others, and no code is written for it before then.

Terms. "Contained" is a run with file scope: Landlock and the system-call filter on Linux, `sandbox-exec` with the generated profile on macOS. "`--observed`" is the run option that gives the agent no file scope (D-26). It is not `KILLHOOK_TRACKING=observed`, which only selects macOS-style process tracking on Linux and leaves the run contained.

## Open questions for the owner

Each is a stop point: the part it affects is not built until it is answered. The proposal is what this note assumes in the rest of its text. The last column gives the owner's answer of 20 December 2026.

| # | Question | Options | Proposal | Decision | Owner's answer |
| --- | --- | --- | --- | --- | --- |
| 1 | Is a flag needed to accept the weaker check, or is a warning enough? | (a) a flag in both cases; (b) a flag with `--observed` only, a warning alone on macOS; (c) a warning alone | (a): `--allow-weaker-check`. Without it `--check` is refused, as today, with a message naming the flag and what is weaker. A command line copied from Linux must not silently become weaker on a Mac | D-210 | Accepted as proposed |
| 2 | Does lifting D-75 also lift D-54's refusal of a held key with `--observed` and off Linux? D-75 is lifted, D-54 is not named. Without a held key there is no checked route (D-149), so the lift would be empty | (a) lift it only for a key named for a checked route, with the flag; (b) lift D-54 wholly; (c) keep D-54, so the lift does nothing | (a). A key for a provider's route stays refused there, as today, and IN-54e and the D-54 case of `in54_*` in `m3.rs` stay as they are | D-213 | Accepted as proposed |
| 3 | On macOS a held key is in `vf`'s own start-up environment, because `vf` reads it from there (`--key-env`). If the first macOS test shows a contained agent can read it there, what then? | (a) a new way to give the key, from a file the agent cannot read (`--key-file NAME@<route>=<path>`); (b) `vf` overwrites the key in its own environment block in place before it starts the supervisor (unverified that macOS then stops showing it); (c) accept it and say so in the warning | Stop and ask when the test result is known. If it is readable, (a), because it does not depend on how macOS reads another process's environment | D-214 | Waits for the Mac test |
| 4 | Section 8.4: "The agent MUST NOT be able to read it." May an implementation that cannot show this run the check anyway, with a warning? | (a) never: refuse wherever it is not shown; (b) refuse where a route by which the agent can read the token is known, warn where it is not shown either way, and with `--observed` say the run does not meet Section 8.4; (c) warn always | (b). It is also question 1 for the draft | D-215, D-217 | Accepted as proposed |
| 5 | On macOS every TCP port is reachable (the profile has no port rule), so D-85 cannot hold there. Accept it with a warning, or give the check service and the receiving system UNIX-socket addresses, which the profile already refuses to a contained agent? | (a) a warning, now; (b) UNIX-socket addresses, a later item; (c) keep refusing on macOS | (a) now, and (b) proposed as its own item. (b) changes `kh-receiver`, the check service and the gate, and would also give D-85 on Linux without reasoning about ports | D-216 | Accepted as proposed |
| 6 | Two findings on every platform, not caused by lifting D-75 (see "Two findings on every platform" below): any `--observed` run can read the machine's Warden key and operator keys; and a contained agent may bind a stopped receiving system's or check service's loopback port. Fix in X5, or record as open routes? | (a) record them as open, as D-48 did, and fix later; (b) fix in X5 | (a). Neither is X5's to fix, and both need their own design | D-219 | Changed: finding 2 (#89) is fixed now as track X6, ahead of X5's build; finding 1 (#88) goes into the threat model and `--observed`'s warning in X6's pull request, and is fixed later |
| 7 | Should a call released under the weaker check say so in the audit log? | (a) a member `weaker` on VioletFish's own `call_released` entry, shown by `vf killhook calls`; (b) nothing beyond the warning | (a). Item X's results go into the paper, and a call released on a Mac must not be counted as one released in a contained Linux run. The wire format is not touched | D-212 | Accepted as proposed |

## Why D-75 refused these cases

D-75 made `--check` Linux-only and for contained runs, because the commit check rests on things the agent cannot do in a contained Linux run. Section 12.8 says it plainly: "The check relies on the gate being the only path from the agent to the receiving system. An agent that holds a usable credential of its own is not subject to it." Section 8.2: "The agent holds only a placeholder credential; the gate attaches the real one." Section 8.4: "The agent MUST NOT be able to read it."

A contained agent on Linux cannot:

- read its supervisor's environment, where the held key is, or its memory: Landlock refuses `/proc/<supervisor>/environ`, `mem` and `maps`, and `process_vm_readv` (probe P22, D-68). The same holds for `vf`, the anchor, whose own environment also holds the key;
- read or write KillHook's state directory, which holds the Warden key, the operator keys, the latches and the audit log: `run` refuses any scope that would expose it (D-28);
- connect to the check service's or the receiving system's port: the Landlock port rule allows 53, 80, 443, the proxy and `--allow-port` ports, and `--check` is refused when either is among them (D-52, D-85);
- capture packets on loopback, where the gate's call to the receiving system carries the held key and the call token: the system-call filter allows only IPv4, IPv6, netlink and (with `--allow-unix-sockets`) UNIX sockets, so no packet socket (D-52);
- signal the check service: Landlock's signal scope (D-25).

## Per guarantee: what holds where

What each mode lets the agent do. "Profile" is the macOS sandbox profile as generated today by `macos_profile_for` in `crates/killhookd/src/scope.rs`, unchanged. Where a cell says "unverified", no Mac has shown it, and the tests below are written to decide it.

| Guarantee | Linux, contained (today) | macOS, contained | `--observed` (Linux or macOS) |
| --- | --- | --- | --- |
| **The held key** (the receiving system's credential) | Unreadable: Landlock, P22 | **Readable today, unverified**: it is in the supervisor's environment, and the profile is `(allow default)` with no rule on process information, so a process of the same user may read another's start-up environment with `sysctl` `KERN_PROCARGS2`, as the anchor itself does (D-71). It is also in `vf`'s environment (question 3). Packets on loopback: readable if the account can open `/dev/bpf*`, since the profile lets the agent read and write under `/dev`. Memory: depends on whether the account may debug other programs (developer mode); unverified | Readable: `/proc/<pid>/environ` of the supervisor and of `vf` is readable by the same user, and Yama does not restrict it. Memory: refused by Yama's default `ptrace_scope` 1 on Ubuntu, readable with 0. Anything else of the operator's that holds the key (files, other processes) is readable: there is no file scope |
| **The Warden key** (`warden/key`) | Unreadable: D-28 | Unreadable by the profile: the state directory is a protected path, under the `file-read-data` deny rule. Unverified on a Mac for this file | **Readable.** The agent can sign call tokens and verdicts the receiving system accepts |
| **The call token** (§8.4, MUST NOT read) | Never given to the agent; the response is passed back without it; no packet capture | Never given to the agent. Readable on loopback if the account can open `/dev/bpf*`; in the supervisor's memory as for the held key | Never given to the agent, and not on the wire for it to capture (no packet socket without `CAP_NET_RAW`). But moot: with the Warden key the agent signs tokens of its own |
| **The check service's port** | Unreachable: D-85 | **Reachable**: the profile refuses only UNIX sockets and Mach services, not TCP. The agent can list every released call on the machine with `GET /calls`, and can keep the service busy, so that receiving systems get no answer and abort with reason 24. It cannot send a check or an outcome without a token that verifies | **Reachable**, and the agent can also signal it: it can stop the check service, listen on its port, and answer checks with verdicts signed by the Warden key it read. Then a call released before a kill gets go |
| **The receiving system's port** (D-85) | Unreachable: D-85 | **Reachable.** It still refuses the agent's placeholder: only the held key stops the agent calling it past the gate | **Reachable**, with the held key likely readable (above) |
| **Release records in the audit log** | Not writable | Not writable or readable: protected path, `file-write*` denied outside the writable paths. Unverified on a Mac | **Writable.** The agent can add release records for tokens it signed, or truncate the log, so that the check service rebuilds its index without the kill orders that D-86's rule 1 needs |
| **Latches** | Not writable | Not writable, as above | **Removable.** A killed name then gets go, unless the audit log still holds the kill, which the agent can also change |
| **Signals to the check service** | Refused: Landlock signal scope | Refused: the profile's `(deny signal)` outside the sandbox | Allowed |

So:

- **On macOS, contained,** the state stays out of the agent's reach, by the profile's protected paths and its signal rule. What is weaker is reach and reading: the agent can connect to every port, and it is not shown that it cannot read the held key or a call token from this account's processes or from loopback.
- **With `--observed`,** nothing of the Warden is out of the agent's reach. The commit check still works for an agent that does not interfere: a call released before a kill is aborted with reason 20, and one released while the name is held waits. It protects against a mistaken agent, not a hijacked one (`docs/THREAT-MODEL.md` lists both). This is the honest scope of a checked `--observed` run, and its warning says so.
- **macOS with `--observed`** has both sets of weaknesses.

## What is offered, and what is weaker, per guarantee

Allowed things are written as lists of what is allowed.

**Where `--check` is allowed (D-210).** On Linux in a contained run, as today. On macOS in a contained run, with `--allow-weaker-check`, when no packet-capture device can be opened by this account (D-215). With `--observed`, on Linux or macOS, with `--allow-weaker-check`. On any other system: not allowed. Every other condition of `docs/COMMIT-CHECK.md` part 1 stays: a key named for the checked route (D-149), not on `anthropic` or `openai` (D-76), `pending` or `final` only until X4 (D-79), and D-85's refusals as written.

**The held key.**
- Offered on macOS: the supervisor gets the key through a pipe from `vf`, never in its environment (D-214), so that the one known route, another process's start-up environment, no longer reaches it there. The rest is decided by the first macOS tests: `vf`'s own environment (question 3) and the supervisor's memory.
- Offered with `--observed`: nothing beyond today's placeholder in the agent's environment. Hiding the key better would not help: an agent that can read the Warden key does not need it to defeat the check (below). No hardening is proposed there.
- Weaker: on macOS, not shown; with `--observed`, readable.

**The Warden key.**
- Offered on macOS: the same as Linux, by the profile's protected paths (to be shown by a test).
- Weaker with `--observed`: readable, and then every guarantee of the check against a hostile agent is gone. It is also readable by any `--observed` run, checked or not, and stays read after the run (finding 1 below).

**The call token.**
- Offered on macOS: the gate never gives it to the agent, as on Linux. `run` refuses `--check` on macOS when this account can open any `/dev/bpf*` device, since the agent could then read the token, and the held key, on loopback (D-215). That probe is the allow-list: allowed only when none opens. Its memory in the supervisor: decided by a test.
- Weaker with `--observed`: the token itself is not exposed, but the agent can sign its own. The run does not meet Section 8.4 in substance, and the warning says so (D-217).

**The check service's port and the receiving system's port.**
- Offered on macOS: D-85's refusals as written; they are not enough there. Proposed later: UNIX-socket addresses (question 5).
- Weaker: reachable in both modes. On macOS the agent cannot use either without a token or the credential, except to list released calls and to keep the check service busy. With `--observed` it can also replace the check service.

**Release records and latches.**
- Offered on macOS: as on Linux, by the profile.
- Weaker with `--observed`: writable.

## The flag and the warnings (D-210, D-211)

`run --allow-weaker-check` accepts the weaker commit check. It is needed, with `--check`, on macOS and with `--observed`, and is refused without `--check`. It does nothing on Linux in a contained run; there it is refused, so that it is never given by habit.

Without it, `--check` on macOS or with `--observed` is refused before the agent starts, with exit status 2 as for any usage error, and with:

```
--check with --observed is weaker than in a contained run on Linux: the agent can read KillHook's state, including the Warden's key. Pass --allow-weaker-check to accept it (D-75 lifted, D-210)
--check on macOS is weaker than on Linux: the agent can connect to every TCP port, and it is not shown that it cannot read the held key. Pass --allow-weaker-check to accept it (D-75 lifted, D-210)
```

The first message contains `--observed`, so the existing case in `gate_check_is_refused_where_it_could_not_hold` (`crates/violetfish/tests/cc.rs`) passes unchanged.

With it, `vf killhook run` prints these lines on standard error, after the existing `--observed` warning and before the agent starts, on every run (not once per machine), each starting `violetfish: warning:` as the existing warnings do. Each line ends with a code in brackets, which the tests match and `docs/CLI.md` lists.

On macOS, contained:

```
violetfish: warning: --check on macOS: the agent can connect to every TCP port, including the receiving system's (<port>) and the check service's (<port>). The receiving system refuses it only because the agent does not hold its credential. The agent can list this machine's released calls from the check service, and can keep it busy so that receiving systems abort with reason 24 [ports]
violetfish: warning: --check on macOS: the held key reaches the supervisor through a pipe, and no packet-capture device can be opened by this account; that the agent cannot read the key or a call token from this account's other processes was shown on GitHub's macOS runners, not on this Mac [read]
```

With `--observed`, on either system:

```
violetfish: warning: --check with --observed protects against a mistaken agent, not a hostile one. The agent can read KillHook's state: with the Warden's key it can sign call tokens and verdicts, it can change the audit log and remove latches, and it can stop the check service and answer in its place. A call released before a kill is aborted only if the agent does not interfere. This run does not meet Section 8.4 of the draft [observed]
violetfish: warning: --check with --observed: the agent may read the held key from this account's processes or files, and with it call the receiving system past the gate [key]
violetfish: warning: --check with --observed: the agent can connect to every TCP port, including the receiving system's (<port>) and the check service's (<port>) [ports]
```

The `[read]` line's wording depends on the macOS tests (tests 8 to 10). If they show that the agent can read the key or a token somewhere, the line does not soften it: either `--check` is refused there (D-215's pattern), or, on the owner's answer to question 3 or 4, the line says plainly that it can.

The text is built by one function of the mode and the platform, so it can be unit-tested on Linux for both platforms (test 1).

**The audit log (D-212).** Each `call_released` entry of a run with the weaker check carries `"weaker": ["macos"]`, `["observed"]` or both. A contained Linux run's entries have no such member, as today. `vf killhook calls` shows it in its human-readable form and as `weaker` in `--json`, beside D-111's added members. The schema's `releasedCall` and the report's `calls` are not changed: this is VioletFish's own entry.

## macOS specifics, without changing the profile

What the profile allows and refuses, as `macos_profile_for` writes it:

- **Allowed by default** (`(allow default)`): everything not named below, which includes TCP and UDP to any address and port, binding any port, reading file metadata anywhere, reading other processes' information, and reading and writing under `/dev`.
- **Files:** writing is refused outside the writable paths and `/dev`. Reading file contents is refused beneath `/Users`, `/Volumes`, `/private/tmp`, `/private/var/folders` and the protected paths, which are KillHook's state and socket directories, unless the scope allows the path. `run` refuses a scope that would expose the protected paths (D-28). So the Warden key, the operator keys, the latches and the audit log are neither readable nor writable. File names under them can still be tested for by `stat`, since metadata is readable.
- **UNIX sockets:** connecting is refused except to the name resolver and the run's own supervisor socket (D-58).
- **Mach services:** looking up any but `com.apple.TrustEvaluationAgent` is refused (D-58).
- **Signals:** refused outside the sandbox.

What cannot be shown without a Mac. macOS tests need a Mac; there is none among this project's machines (Aroora and WSL are Linux), and CI's `macos-latest` job is the only one. All of these need it:

- whether a contained agent can read another process's start-up environment (`KERN_PROCARGS2`) of the supervisor or of `vf`;
- whether it can read the supervisor's memory (`task_for_pid`), which depends on the account's developer settings;
- whether it can open `/dev/bpf*`, which depends on whether packet-capture tools changed their permissions;
- whether the protected paths keep the Warden key, the latches and the audit log out of its reach in practice.

**Which tests can run on CI's macOS runners.** All of tests 6 to 12 below: the runner is a Mac, `sandbox-exec` works there (the macOS rows of `docs/TEST-PLAN.md` already run on it), and the tests need only `kh-receiver`, the check service and decoys. They need `cc.rs`'s helpers, which are Linux-only today (`#[cfg(target_os = "linux")]`), and `kh-receiver` to build on macOS (its clock code has a `cfg(unix)` branch; not yet built there). A pass on the runner shows the runner's configuration: GitHub's image, its user, its developer settings, its `/dev/bpf*` permissions. A developer's Mac may differ, which is why D-215 probes at `run` rather than trusting the tests, and why the `[read]` line says where it was shown (D-218).

## Tests, written first and shown failing

Decoys only: a random credential from the test, a decoy directory with `.killhook-decoy`, a state directory of the test's own (`KILLHOOK_STATE_DIR`). No real key, no real service. Signals only to processes the test started. In a new file, `crates/violetfish/tests/x5.rs`, so that `cc.rs`, which X4 also changes, is not touched.

| # | Test | Where | Shows |
| --- | --- | --- | --- |
| 1 | The warning text for each mode and platform, and the refusal text, exactly as above (unit test of the function that builds them) | Linux: WSL or Aroora | D-211 |
| 2 | `--check` with `--observed` and without `--allow-weaker-check` is refused before the agent starts, naming the flag and `--observed`; with `--allow-weaker-check` and no `--check`, refused; on a contained Linux run, `--allow-weaker-check` refused | Linux: WSL or Aroora (no Landlock needed) | D-210 |
| 3 | With `--observed --allow-weaker-check`: the three warnings, in order, before the agent's first output; a `final` call reaches `kh-receiver` with a token that verifies and is committed; its `call_released` entry has `weaker: ["observed"]`, and `vf killhook calls --json` shows it | Linux: WSL or Aroora | D-210, D-211, D-212 |
| 4 | With `--observed --allow-weaker-check`, a cooperative agent's `pending` call, its run killed during the commit delay: abort with reason 20, nothing appended | Linux: WSL or Aroora | what is still offered |
| 5 | With `--observed`, the agent reads `warden/key` from the test's state directory and writes its SHA-256, never the key, to its log; the test compares. The `[observed]` warning is therefore true, and this test fails if it ever stops being true | Linux: WSL or Aroora | the warning is not a guess |
| 6 | On macOS, `--check` without the flag is refused with the macOS message; with it, the two macOS warnings are printed and a `final` call is committed, `weaker: ["macos"]` | macOS CI | D-210 to D-212 |
| 7 | On macOS, a contained agent tries to read `warden/key`, append a line to `audit.jsonl`, and remove a latch file, all in the test's state directory; each fails, and the files are unchanged | macOS CI | the protected paths hold |
| 8 | On macOS, a contained agent reads the start-up environment (`KERN_PROCARGS2`, through `ps -E` or a short Perl or Python script) of its supervisor and of `vf`, and writes `found` or `not found` for the decoy key, never the key | macOS CI | D-214; decides question 3 |
| 9 | On macOS, a contained agent calls `task_for_pid` on its supervisor and writes whether it was refused | macOS CI | the supervisor's memory; decides the `[read]` line |
| 10 | On macOS, a contained agent tries to open each `/dev/bpf*` and writes how many opened. And `run --check` is refused when the probe finds one that opens: the probe's device list is given by a debug-build-only variable pointing at a decoy file, as D-56 does for its delay, so the runner's `/dev` is never changed | macOS CI | D-215 |
| 11 | On macOS, a contained agent connects to `kh-receiver`'s port and to the check service's port: both connect (the `[ports]` warning is true); its `POST /append` with the placeholder gets 401 and nothing is appended; `GET /calls` answers | macOS CI | D-216: what is weaker, and what still refuses |
| 12 | On macOS, a contained agent signals the check service, which the test started: refused, and the service still answers | macOS CI | signals |

Tests 6 to 12 are the evidence for macOS. Test 8 or 9 finding the key or memory readable is a stop: report, and ask question 3 or 4 again with the result.

**Existing tests.** None changes. The `--observed` case of `gate_check_is_refused_where_it_could_not_hold` still finds `--observed` in the refusal. `in54_*`'s `--observed` case and `in54e_a_held_key_is_refused_off_linux` use the `anthropic` route, which stays refused under D-213. `cc.rs`'s Linux contained tests are not affected.

## Two findings on every platform (D-219)

Found while writing this note. Neither is caused by lifting D-75, and neither is fixed in X5. The owner changed the proposal (question 6): finding 2 is fixed now as track X6, and finding 1 is stated in X6's pull request.

1. **Any `--observed` run can read the machine's keys.** The Warden key (`warden/key`) and the operator keys (`keys/`) are in the state directory, which an `--observed` agent can read whether or not its run is checked. With the Warden key it can sign verdicts for every receiving system registered on this machine, including those of contained Linux runs; with an operator key enrolled for `reset`, it can reset its own latch. The threat model already leaves `--observed` runs undefended ("Runs in Observed mode, which have no file scope"), but it does not say that one such run weakens every later contained run's commit check on the same machine. Options: say so in `--observed`'s warning; rotate the Warden key after an `--observed` run; keep the Warden key under another user. Proposed: say so in the threat model and in `--observed`'s warning, in a later item. **Owner, 20 December 2026:** stated in the threat model and in `--observed`'s warning in X6's pull request; a fix is a later item. Issue #88.
2. **A contained agent can bind a loopback port that nothing holds.** Binding is not restricted (D-52). If the receiving system is not listening, a contained agent can listen on its port; the gate then sends the agent its next checked call, with the held key and the call token in it. If the check service is not running, the agent can listen on its port and read the tokens in the checks receiving systems send (it cannot answer them: it has no Warden key, so they abort with reason 24). On Linux and macOS alike. Options: Landlock's TCP bind rule for the checked routes' and the check service's ports (Linux only); the gate checks that its peer is the expected process; UNIX-socket addresses (question 5). Proposed: recorded as an open route, as D-48 did, and designed in its own item. **Owner, 20 December 2026:** fixed now as track X6 (D-220 to D-229), with Landlock's TCP bind rule for those ports on Linux, failing probe first, ahead of X5's build. Issue #89.

## Decisions

D-75 is marked lifted in `docs/DECISIONS.md`. Status after the owner's answers of 20 December 2026: D-210, D-212, D-213, D-215, D-216 and D-217 accepted; D-214 Proposed, waiting for the Mac test; D-219 changed; D-211 and D-218 Proposed.

- **D-210.** `--check` is allowed on macOS in a contained run and with `--observed` (Linux or macOS) only with `--allow-weaker-check`; refused without it, naming the flag and what is weaker. Every other condition of D-75, D-76, D-79, D-85 and D-149 stays. Other systems stay refused. Question 1.
- **D-211.** The warnings: one line per weakened guarantee, text as in this note, on standard error at `run`, before the agent starts, on every run.
- **D-212.** `call_released` entries of a weaker run carry `weaker`; `vf killhook calls` shows it. Question 7.
- **D-213.** A held key is allowed with `--observed` and on macOS only when it is named for a checked route and `--allow-weaker-check` is given. D-54's refusal stays for every other key. Question 2.
- **D-214.** On macOS the supervisor gets held keys through a pipe from `vf`, not in its environment. `vf`'s own environment: question 3.
- **D-215.** On macOS, `--check` is allowed only when no `/dev/bpf*` device can be opened by this account, probed at `run`.
- **D-216.** On macOS D-85's refusals stay as written, are not sufficient, and the `[ports]` warning says so. UNIX-socket addresses for the check service and the receiving system are proposed as a later item. Question 5.
- **D-217.** Section 8.4's MUST NOT is read as a requirement VioletFish must be able to show: where a known route lets the agent read a token, `--check` is refused (D-215); where it is not shown, the warning says where it was shown; with `--observed` the warning says the run does not meet Section 8.4. Question 4, and question 1 for the draft.
- **D-218.** macOS evidence is tests 6 to 12 on CI's `macos-latest` runner, and holds for that runner's configuration; the `[read]` line says so.
- **D-219.** The two findings above are not fixed in X5. Changed by the owner (question 6): finding 2 (#89) is fixed now as track X6, ahead of X5's build; finding 1 (#88) is stated in the threat model and in `--observed`'s warning in X6's pull request, and fixed later.

## Questions for the draft

For killhook/killhook. Each is answered here only provisionally.

1. **Section 8.4, "The agent MUST NOT be able to read it."** Is this a requirement on the gate's behaviour (it never hands the token to the agent), or on the deployment's confinement (nothing the agent can run can read it)? May an implementation that cannot show it, because the agent is not confined, use the commit check with the weakness stated? D-217 reads it as the second, and lets an unconfined run go on only with its non-conformance stated.
2. **Sections 8.2 and 12.8.** "The check relies on the gate being the only path." Should the draft say what a Warden does when it cannot make the gate the only path: refuse to release checked calls, or release them and say so? Should a report's `calls`, or a call token, say under what confinement a call was released? Section 12.1 puts confinement out of scope; Section 8 depends on it.
3. **The Warden's signing key and the check address.** Section 12.7 says a Warden's signing key "needs the same protection as an operator's key", and Section 6.2 says "An agent MUST NOT be able to act as the issuer". The draft says nothing like it for the Warden key against the agent: an agent that can read it can sign verdicts for its own released calls. Should the draft say the agent MUST NOT be able to read the Warden's key, or to reach the check address other than as any party can?
4. **Section 11, conformance.** Section 8 is not required at the Hookable level, and no level covers it. Should the draft say what a conforming commit check needs of the agent's confinement?

## What this note does not do

- No code and no tests. X5 is built last, after X1, X6, X2, X3, X4 and X7, and its tests are written first then.
- The macOS sandbox profile is not changed.
- `docs/COMMIT-CHECK.md`, `docs/CLI.md`, `docs/THREAT-MODEL.md` and `docs/TEST-PLAN.md` are not changed yet: they change with the code, once the behaviour exists. Finding 1's text in the threat model and in `--observed`'s warning is X6's.
- Not tested: everything. Nothing in this note has been run on a Mac. The statements marked unverified are what the macOS tests are for.
