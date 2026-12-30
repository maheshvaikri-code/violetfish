# Commit check measurements (condition 6)

This is the program behind the figures in [`docs/COMMIT-CHECK.md`](../../COMMIT-CHECK.md), "Measurements". It times the commit check as built in this tree, using the real binaries:
- `violetfish`, for `run`, `hold`, `kill`, `reset` and `check-service`;
- `kh-receiver`, the reference receiving system.

It is not part of the VioletFish workspace, and nothing in VioletFish depends on it.

```
cargo build --release --locked -p violetfish -p kh-receiver      # from the repository root
cd docs/measurements/commit-check && cargo build --release --locked
./target/release/cc-measure --vf <target>/release/violetfish --kh-receiver <target>/release/kh-receiver \
    --agents ../../../tests/agents [--n 200] [--parts checks,log,orders,gate,window,receipt,lease,undo]
```

Each run starts in a fresh state directory under the system's temporary directory and removes it at the end. It uses decoys only: the receiving system's credential is a random string, and the receiver writes to a decoy directory. Contained runs need Linux.

## What it measures

Each figure is over `--n` samples (200), as median, 95th percentile and maximum, in milliseconds:

| Part | Case | From, to |
| --- | --- | --- |
| `checks` | go, wait, abort | From sending a check to having the verdict, for a call released by a name with no latch, a `held` latch, a `killed` latch. Each check is the call's first |
| `log` | 100, 10,000 and 100,000 records | The same for go, with an audit log of that many records (releases, verdicts, outcomes and orders for 97 other names). The time the check service takes to build its index when it starts, as it reports it in whole milliseconds, three starts each |
| `orders` | hold, kill | From the order's `issued_at` (in the audit log, written by `vf`) to the first verdict of wait or abort for a call the run released, checked over and over by this program. A hold is reset after each sample; a kill ends the run, and each sample has a new one. Both ends are clock times with millisecond resolution |
| `gate` | not checked; `pending`; `final` with `--final-hold 0`; `final` with `--final-hold 500`, the default | A contained agent's call through the proxy to a stand-in receiving system that answers at once, as the agent's `curl` times it (`tests/agents/timed_calls.sh`). The first case is the same route without `--check`. So the gate's added time is the difference, and the final hold's is the difference between the last two |
| `receipt` | 0, 1,000 and 10,000 latch files of other names (`--latches`); the route not checked, with `kh-receiver`'s plain credential, and checked `final` with `--final-hold 0`; one at a time, and 20 at once | Send to receipt, as AgentOutlaw measures it: from `CLOCK_MONOTONIC` just before a contained agent writes its request to the proxy (`tests/agents/receipt_calls.pl`) to `kh-receiver`'s `received` event, which reads the same clock (D-159), matched by the body's SHA-256; and send to answer. Added for D-260. Not in the default `--parts` |
| `lease` | `--lease-renew` 100 and 1,000 (kh-receiver's options; `--lease-term` 3,000) | From a kill's `issued_at` (in the audit log, written by `vf`) to `kh-receiver`'s `lease_ended` event for a leased call the run made through the gate (D-201, D-279). Each sample is a new run, and the kill comes at a point spread over the renewal interval, so a lease ends at the renewal after the kill. The event's `why` must be `abort`. Added for item X4. Not in the default `--parts` |
| `undo` | the check service's `--undo-poll` 10 and 100 (its default) | For a compensable call the run made through the gate, committed and its outcome in the log, then a kill spread over the poll interval: from the kill's `issued_at` to the undo's `call_released` entry, to `kh-receiver`'s `undone` event (the effect removed), and to the undo's `call_outcome` entry's `received_at` (D-204 to D-208, D-279). The undo's outcome must be 3. Added for item X4. Not in the default `--parts` |
| `window` | go to effect | A final call, with `--final-hold 0`, through the gate to `kh-receiver`, with a kill issued as soon as the release is in the log. It counts how many calls were committed and how many aborted, and how many were committed after the kill was issued. It times the go window in use: from the go (`call_checked`) to the end of the call (`call_outcome`'s `at`), both with millisecond resolution |

Standard error gets each part's duration and the host's load average.

## Results

`results/x4/` holds the `lease` and `undo` parts' three runs on Aroora on 28 December 2026, with a summary in its `README.md` (item X4, D-279).

`results/run1` to `results/run3` hold three runs on Aroora, one after another:
- the program's output, `run.tsv`;
- its standard error, `run.stderr`;
- the machine, the start and end times, and the load average, in `meta.txt`.

Both binaries are release builds of this tree. The runs took 26 minutes each, most of it in `orders`, where each sample starts, holds or kills, and resets a run.
