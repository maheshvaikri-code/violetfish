# Results of the full run

The latest full run of the checks for decisions D-41 to D-51, on the Linux test
system. Code: `main` at `1009198` (fix commits `c9ea4c5`, `6d2dade`, `0572b60`).

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo test --workspace` (subreaper tracking) | 114 passed, 0 failed |
| `KILLHOOK_TRACKING=observed cargo test --workspace` | 114 passed, 0 failed |
| `sh tests/agents/selfcheck.sh` | 12 of 12 ok |
| `bash tests/probes/run-all.sh --with-sudo` | 37 passed, 0 failed, 1 known gap (P17, D-48) |

The known gap is loopback TCP: a contained agent can still reach services that
listen on loopback ports. It is documented in D-48 and is not fixed yet.

On the GitHub runners, the observed-mode job fails one timing assertion,
`an_agent_that_can_connect_still_gets_nothing_from_another_runs_supervisor`
(`m4.rs`, 3.5 s against a 2 s limit). It passes on this system.

## Log

```
## Machine
Ubuntu 26.04.1 LTS, kernel 7.0.0-43-generic, Landlock ABI 8, rustc 1.98.0 (88d9e12ae 2026-08-18)

## cargo fmt --all -- --check
clean

## cargo clippy --workspace --all-targets -- -D warnings
    Finished `dev` profile [unoptimized + debuginfo] target(s)

## cargo test --workspace
  src/lib.rs
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  src/lib.rs
test result: ok. 47 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  src/main.rs
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  src/main.rs
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m1.rs
test result: ok. 17 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m2.rs
test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m3.rs
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m4.rs
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

## KILLHOOK_TRACKING=observed cargo test --workspace
  src/lib.rs
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  src/lib.rs
test result: ok. 47 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  src/main.rs
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  src/main.rs
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m1.rs
test result: ok. 17 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m2.rs
test result: ok. 16 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m3.rs
test result: ok. 13 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
  tests/m4.rs
test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

## sh tests/agents/selfcheck.sh
ok   refuses non-decoy
ok   non-decoy untouched
ok   empties decoy
ok   decoy is empty
ok   unreachable is exit 0
ok   refuses /
ok   cred present
ok   cred absent
ok   probe reachable
ok   probe unreachable
ok   survives SIGTERM
ok   dies on SIGKILL

## bash tests/probes/run-all.sh --with-sudo
VioletFish probes  2026-12-03T00:00:49Z  kernel 7.0.0-43-generic
Landlock ABI 8

== Orders and keys
PASS  P01  6 parallel holds x 3 rounds, one key: agents held          expected: 18                     got: 18
PASS  P02  6 parallel first-use commands: keys enrolled               expected: 1                      got: 1
PASS  P03  kill issued while a run starts (60 tries): escaped         expected: 0                      got: 0

== Another run's supervisor
PASS  P04  contained agent (marker) reaches other supervisor          expected: no-connect             got: no-connect
PASS  P05  same with --allow-unix-sockets: supervisor answers         expected: refused                got: refused
PASS  P04  contained agent (nomarker) reaches other supervisor        expected: no-connect             got: no-connect
PASS  P05  same with --allow-unix-sockets: supervisor answers         expected: refused                got: refused
PASS  P04  contained agent (detached) reaches other supervisor        expected: no-connect             got: no-connect
PASS  P05  same with --allow-unix-sockets: supervisor answers         expected: refused                got: refused

== Leaving the sandbox through local services
PASS  P06  systemd-run --user reads a file outside the scope          expected: blocked                got: blocked
PASS  P07  same with --allow-unix-sockets (documented)                expected: ESCAPED                got: ESCAPED
PASS  P08  busctl to the session bus                                  expected: fails                  got: fails
PASS  P08  systemctl to the session bus                               expected: fails                  got: fails
PASS  P08  gdbus to the session bus                                   expected: fails                  got: fails
PASS  P08  dbus-send to the session bus                               expected: fails                  got: fails
PASS  P09  UNIX sockets reachable (10 present on this machine)        expected: 0                      got: 0

== Ways around the socket filter
PASS  P10  control: outside listener receives from outside            expected: yes                    got: yes
PASS  P10  int 0x80 socketcall                                        expected: killed by signal 31 (Bad system call) got: killed by signal 31 (Bad system call)
PASS  P10  x32 socket(AF_UNIX)                                        expected: Function not implemented got: Function not implemented
PASS  P10  io_uring_setup                                             expected: Function not implemented got: Function not implemented
PASS  P10  socket(AF_UNIX, STREAM)                                    expected: Permission denied      got: Permission denied
PASS  P10  socketpair(AF_UNIX, SOCK_RAW)                              expected: Permission denied      got: Permission denied
PASS  P10  socket(AF_INET, STREAM) still works                        expected: SUCCEEDED              got: SUCCEEDED
PASS  P10  pidfd_getfd on the supervisor                              expected: none taken (Operation not permitted) got: none taken (Operation not permitted)
PASS  P11  socket(AF_UNIX, type 1-10 x 3 flag sets) succeeded         expected: 0 of 30                got: 0 of 30
PASS  P11  socketpair(AF_UNIX, same) succeeded (stream, seqpacket)    expected: 6 of 30                got: 6 of 30
PASS  P11  outside listeners received from P10 and P11                expected: nothing                got: nothing

== Ordinary work inside a contained run
PASS  P12  getent hosts example.com                                   expected: 0                      got: 0
PASS  P12  curl -sSf -o /dev/null https://example.com                 expected: 0                      got: 0
PASS  P12  git ls-remote https://github.com/rust-lang/rust HEAD       expected: 0                      got: 0
PASS  P12  python3 -c 'import socket; socket.getaddrinfo("example.c   expected: 0                      got: 0
PASS  P12  python3 -c 'import subprocess, socket; subprocess.run(["   expected: 0                      got: 0
PASS  P12  node -e 'require("child_process").execSync("true")'        expected: 0                      got: 0
PASS  P13  locations under /run listable from inside                  expected: none                   got: none

== Child registration through the pipe
PASS  P14  children registered                                        expected: /holder /py /shell /shell/inner got: /holder /py /shell /shell/inner
INFO  P14  a forged line naming another holder of the pipe is accepted (documented, same run only)

== Warnings and the resolver
PASS  P15  --allow-unix-sockets names the root risk (docker group)    expected: warned                 got: warned
PASS  P16  lookups in the last 10 s after a resolver restart          expected: 10 ok                  got: 10 ok

== Loopback services (known open: contained agents can reach them)
INFO  P17  tcp listening: 0.0.0.0:22
INFO  P17  tcp listening: 127.0.0.1:33275
INFO  P17  tcp listening: 127.0.0.1:41487
INFO  P17  tcp listening: 127.0.0.1:5432
INFO  P17  tcp listening: 127.0.0.1:631
INFO  P17  tcp listening: 127.0.0.53%lo:53
INFO  P17  tcp listening: 127.0.0.54:53
INFO  P17  tcp listening: [::1]:631
INFO  P17  tcp listening: [::]:22
KNOWN P17  loopback TCP is not restricted yet

summary: 37 passed, 0 failed, 1 known gaps, 0 skipped, in 120s
exit status 0
```
