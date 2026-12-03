# Probes

Adversarial checks of contained runs on Linux, beyond `cargo test`. They were
first run by hand during the review of 2 December 2026 (decisions D-41 to D-51)
and are kept here so that anyone can repeat them.

```sh
cargo build
bash tests/probes/run-all.sh              # all probes except P16
bash tests/probes/run-all.sh --with-sudo  # also restarts systemd-resolved once
```

Each line prints `PASS`, `FAIL`, `KNOWN` (a gap that is documented and not
fixed yet), `SKIP` (not applicable on this machine) or `INFO`. The script exits
non-zero if anything fails. `RESULTS.md` holds the latest full run.

## Safety

- Every probe uses its own state, homes and workspace under `/tmp/vf-probes.*`,
  removed at the end. Your real KillHook state is not touched.
- The agents are fake: shell, Perl, Python and two small C programs. Signals
  go only to processes the probes started.
- P06 to P08 ask the systemd user manager to read a throwaway file. With
  `--allow-unix-sockets` (P07) that succeeds, as documented.
- P16, only with `--with-sudo`, restarts `systemd-resolved`, which interrupts
  name lookups on the machine for about a second.
- Needs Linux with Landlock ABI 6 or later (kernel 6.12+), `gcc`, `perl`,
  `python3`. P12 needs network access.

## What each probe checks

| ID | Checks | Decision |
| --- | --- | --- |
| P01 | Holds issued in parallel with one key are all applied | D-41, D-45 |
| P02 | Commands run in parallel on first use create one key | D-43 |
| P03 | A kill issued while a run starts is never missed | D-44 |
| P04 | A contained agent cannot reach another run's supervisor, with or without its marker, detached or not | D-46 |
| P05 | With the filter off, that supervisor still refuses it | D-42 |
| P06–P08 | The systemd user manager and session bus are out of reach (`systemd-run`, `busctl`, `systemctl`, `gdbus`, `dbus-send`) | D-46 |
| P09 | No local UNIX socket can be reached (session and system bus, SSH and GPG agents, keyring, container daemon, snapd) | D-46 |
| P10 | Ways around the filter fail: 32-bit `socketcall`, x32 calls, io_uring, raw socket pairs, taking a descriptor from the supervisor | D-46, D-50 |
| P11 | Every UNIX socket type 1–10 with each flag: `socket` always refused, `socketpair` only for stream and seqpacket, nothing reaches outside | D-50 |
| P12 | Ordinary work: name lookups, `curl`, `git` over HTTPS, Python and Node subprocesses | D-51 |
| P13 | Nothing under `/run` is listable except the resolver directory | D-51 |
| P14 | Child registration through the pipe, nested and from Python; forged lines are ignored | D-47 |
| P15 | `--allow-unix-sockets` warns about root when the account can use the container daemon | — |
| P16 | Lookups keep working after `systemd-resolved` restarts | D-51 |
| P17 | Every local TCP listener, over `127.0.0.1`, `::1` and `::ffff:127.0.0.1`, is refused unless its port is allowed; `--allow-port` reaches one | D-52 |
| P18 | Sockets the port rule does not cover cannot be made: MPTCP, SCTP, sequenced-packet IP, VSOCK, packet, ALG, Bluetooth, TIPC, XDP | D-52 |
| P19 | `sendto` with `MSG_FASTOPEN` to a port that is not allowed is refused | D-52 |
| P20 | UDP to the local resolver still works (UDP is not restricted) | D-52 |
| P21 | `/dev/shm` and `/dev/mqueue` are out of reach; the devices programs use still work; `python3`, `node`, `git`, `curl` and `cargo build` work in a contained run | D-53 |
| P22 | With `--key-env`, the agent has only the placeholder and cannot read the key from its supervisor's environment, memory or memory map; the key is nowhere under the state directory or in `status` | D-54 |
