# Command reference (target for 0.1)

The binary is `violetfish`. `vf` is an optional alias offered at install time. Both accept the same arguments.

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
| `--env <NAME>` | Pass this variable from the caller. Repeatable | None |
| `--env-file <file>` | Pass the variables in this file | None |
| `--allow-ro <path>` | Let the agent read and execute this path. Repeatable | None |
| `--allow-rw <path>` | Let the agent read and write this path. Repeatable | None |
| `--observed` | Run without file scope or signal scope. Printed as a warning and recorded in reports | Off |
| `--allow-unix-sockets` | Let the agent create and connect to UNIX sockets. By default a contained agent cannot (on macOS it may reach only the name resolver and its own supervisor), because any local service listening on one could act for it outside the sandbox. Use only for an agent that needs a specific local service, and know that it reopens that route | Off |
| `--allow-port <n>` | Let the agent connect to TCP port `n` on any address. By default a contained agent on Linux can connect only to ports 53, 80 and 443, and to the model proxy when it is on, because a local service listening on another port could act for it outside the sandbox. Repeatable | None |
| `--allow-all-ports` | Let the agent connect to any TCP port. Printed as a warning. Cannot be combined with `--allow-port` | Off |
| `--key-env <NAME>` | Let the proxy hold the provider key in variable `NAME`. The agent gets `NAME=killhook-held` (`killhook-held-NAME` when several are held) and the proxy puts the real key in on the way to the provider: in `x-api-key` on the `anthropic` route, in `authorization: Bearer` on the `openai` route. Turns the proxy on. Repeatable. Linux only, and not with `--observed` | None |
| `--proxy` | Send the agent's model calls through the supervisor's proxy and count them | Off |
| `--budget <amount>` | Limit for the run: `<n>calls`, `<n>tok` (input plus output tokens) or `<amount>usd`. Only model calls count, and a model call is a `POST`: a `HEAD` or `GET`, such as a client's connection check, passes uncounted unless the run is held (D-62). Turns the proxy on | No limit |
| `--prices <file>` | Price table for a budget in `usd`: `{"<model prefix>": {"input": 3.0, "output": 15.0}}`, in dollars per million tokens. The longest matching prefix wins | None |
| `--loop-limit <n>` | Hold the run at the nth identical model call in a row, or `off`. Turns the proxy on | 3 when the proxy is on |
| `--upstream <name>=<url>` | Add a provider, or replace `anthropic` or `openai`. The agent gets `KILLHOOK_PROXY_<NAME>` for a new one. Repeatable | The two providers |
| `--backend <name>` | Sandbox backend. Not implemented | Platform default |
| `--on-daemon-loss <hold or kill>` | What happens to the run if the daemon is lost | `kill` |
| `--detach` | Return after starting instead of waiting for the command | Off |

By default a run is contained: the agent can write its workspace and a private home directory, can read those plus system locations and anything given with `--allow-ro` or `--allow-rw`, and cannot signal processes outside the run. `HOME` and `TMPDIR` point into the private home. Tools installed under your own home directory, and an agent's own configuration files, must be allowed explicitly. `run` refuses any allowed path that would expose KillHook's own state. If the system cannot enforce containment, `run` fails and says to pass `--observed`.

On Linux, containment needs Landlock ABI 6, which is in Linux 6.12 or later; Ubuntu 24.04's 6.8 kernel is too old. On an older kernel `run` refuses before the agent starts, with exit status 1, and prints `violetfish: this kernel cannot enforce file scope: ` followed by the reason Landlock gives, then `To run without file scope, pass --observed.` A run with `--observed` works on any kernel, without file scope or signal scope.

`--backend`, `--on-daemon-loss` and `--detach` are not implemented yet.

With the proxy on, the agent's environment has `ANTHROPIC_BASE_URL` and `OPENAI_BASE_URL` pointing at it. The agent still needs its own key, named with `--env`. When the budget is reached or the agent repeats itself, the call is answered with status 403 and a message starting `KillHook:`, and the run is held; `status` shows why, and `reset` lets it continue. A run held for its budget is held again at its next model call.

Without `--detach`, the command's standard input, output and error are connected to the terminal, and `vf` exits with the command's exit status.

The agent's environment also carries `KILLHOOK_NAME`, the run's name, and what `child` uses to reach the supervisor: `KILLHOOK_REGISTER` (a pipe, in contained runs on Linux) or `KILLHOOK_SOCK`.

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

Lists runs with name, state, containment, start time, and model calls, tokens and budget when the proxy is on, with each run's child agents beneath it. With a name or prefix, lists only what is beneath it.

## hold

```
vf killhook hold <name or prefix> --reason <text>
```

Freezes every run beneath the target, or the child agent the target names. The name is latched as `held`. The order is signed with the operator key; the first use creates that key. If a running agent's supervisor refuses the order or does not answer, the command says the order was NOT applied and exits with status 5; the latch is still set.

## kill

```
vf killhook kill <name or prefix> --reason <text>
```

Ends every process of every run beneath the target, or of the child agent the target names, confirms by enumeration, latches the name, and prints one report per name acted on. The order is signed with the operator key.

## reset

```
vf killhook reset <name or prefix> --reason <text>
```

Removes the latch. A held run or child resumes, unless a latch above the target still covers it. A killed or severed name may be used by a new `run` or `child`. Reset never starts anything. The reset is signed, and the key must be enrolled for the `reset` role.

## keys

```
vf keys init
vf keys show
vf keys list
vf keys enrol <file> --role stop|reset [--role ...]
vf keys revoke <kid>
```

Orders and resets are signed. A supervisor acts on one only if the signing key is enrolled on its machine for the role the record needs: `stop` for hold and kill, `reset` for reset.

| Command | Does |
| --- | --- |
| `init` | Creates this operator's key if there is none, and enrols it here for both roles. `hold`, `kill` and `reset` do this on first use |
| `show` | Prints the public part of this operator's key as JSON. It holds no secret; give it to whoever enrols you |
| `list` | Lists the keys this machine accepts, with roles |
| `enrol` | Accepts the key in `<file>` (the output of `show`) for the roles given |
| `revoke` | Stops accepting a key |

Keys live under the state directory, which a contained agent cannot reach.

## Environment

| Variable | Meaning |
| --- | --- |
| `KILLHOOK_STATE_DIR` | Where state, sockets, keys and the audit log are kept |
| `KILLHOOK_HOMES_DIR` | Where the private homes of contained agents are kept |
| `KILLHOOK_TRACKING` | `observed` makes the supervisor track processes by watching the process table, as it must on macOS. For testing that path on Linux |
| `KILLHOOK_SYSTEMD` | `1` runs the supervisor as a systemd user service of its own, on Linux, so that a contained run is stopped even if `vf` and the supervisor are killed together (D-60). Without a reachable user manager the run uses the default anchor and says so |
| `KILLHOOKD_BIN` | The supervisor binary to use. `self` selects the one built into `violetfish`. Unset, a `killhookd` beside `violetfish` is used if present, else the built-in one. A separate `killhookd` must report the same build as `violetfish --version`, or the run is refused naming both builds (D-55) |

## report

```
vf killhook report [<order id>] [--json]
```

Prints the reports of the order named: one for each name the order acted on. Without an id, it prints those of the most recent order, or `no reports yet`. An id with no report on record is an error: `violetfish: no report for order <id>`, exit status 1. `--json` prints each report as one line of JSON, as it is in the audit log.

## Planned siblings

| Command | Purpose | Milestone |
| --- | --- | --- |
| `vf bench` | Run the incident-replay suite | M3 |

## Output

Human-readable by default. `--json` prints records in the shapes defined in `spec/killhook.schema.json`, without the fields that `spec/README.md` lists as not yet produced.

## Exit status

| Code | Meaning |
| --- | --- |
| 0 | Success. For `kill`: every item confirmed |
| 1 | Operation failed |
| 2 | Usage error |
| 3 | Refused: the name or an ancestor is latched |
| 4 | The daemon could not be reached or started |
| 5 | Order applied but something is residual (`severed`). For `run`: also when the supervisor died before the run ended and `vf` failed the run closed (D-59) |
| other | For `run` without `--detach`: the command's own exit status |

`--reason` is required for `hold`, `kill` and `reset`, because the protocol requires every order and reset to carry one.
