# Results of the full run

The latest full run of the suite and the probes on the Linux test system,
after item F of the current work: the start-up window reached in a test
(D-56), merged onto the stack up to the systemd service (D-60), with D-59,
D-55, D-58, D-57, D-52 to D-54, IN-30 and D-41 to D-51 beneath it.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | clean |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo test --workspace`, five rounds in a row | 150 passed, 0 failed, each round |
| `KILLHOOK_TRACKING=observed cargo test --workspace`, five rounds | 150 passed, 0 failed, each round |
| `KILLHOOK_SYSTEMD=1 cargo test --workspace`, five rounds | 150 passed, 0 failed, each round |
| `KILLHOOK_SYSTEMD=1 KILLHOOK_TRACKING=observed cargo test --workspace`, five rounds | 150 passed, 0 failed, each round |
| `killhook-*` units left loaded afterwards | 0 |
| `sh tests/agents/selfcheck.sh` | 12 of 12 ok |
| `bash tests/probes/run-all.sh --with-sudo` | 66 passed, 0 failed, 0 known gaps |

Documented limits seen here: port 53 on this machine stays reachable (rules
are by port, not address), UDP is not restricted, and Python's
`multiprocessing.Lock` fails because `/dev/shm` is not writable. See
`docs/STATUS.md`.

## Log

```
## Machine
Ubuntu 26.04.1 LTS, kernel 7.0.0-44-generic, Landlock ABI 8, rustc 1.98.0 (88d9e12ae 2026-08-18)

## cargo fmt --all -- --check
clean

## cargo clippy --workspace --all-targets -- -D warnings
exit 0

## subreaper: cargo test --workspace (round 1)
passed 150, failed 0

## subreaper: cargo test --workspace (round 2)
passed 150, failed 0

## subreaper: cargo test --workspace (round 3)
passed 150, failed 0

## subreaper: cargo test --workspace (round 4)
passed 150, failed 0

## subreaper: cargo test --workspace (round 5)
passed 150, failed 0

## observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 1)
passed 150, failed 0

## observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 2)
passed 150, failed 0

## observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 3)
passed 150, failed 0

## observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 4)
passed 150, failed 0

## observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 5)
passed 150, failed 0

## h2: cargo test --workspace (round 1)
passed 150, failed 0

## h2: cargo test --workspace (round 2)
passed 150, failed 0

## h2: cargo test --workspace (round 3)
passed 150, failed 0

## h2: cargo test --workspace (round 4)
passed 150, failed 0

## h2: cargo test --workspace (round 5)
passed 150, failed 0

## h2-observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 1)
passed 150, failed 0

## h2-observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 2)
passed 150, failed 0

## h2-observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 3)
passed 150, failed 0

## h2-observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 4)
passed 150, failed 0

## h2-observed: KILLHOOK_TRACKING=observed cargo test --workspace (round 5)
passed 150, failed 0

## units left loaded
0

## sh tests/agents/selfcheck.sh
12 ok

## bash tests/probes/run-all.sh --with-sudo
VioletFish probes  2026-12-03T18:56:51Z  kernel 7.0.0-44-generic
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

== Loopback services and socket kinds (D-52)
INFO  P17  TCP ports listening locally: 22 53 631 5432 41487 45639 57871
INFO  P17  allowed by default, so reachable on this machine too: 53 (documented limit)
PASS  P17  loopback ports reached (18 tries over 127.0.0.1, ::1, ::ffff:127.0.0.1) expected: 0                      got: 0
PASS  P17  the probes' own port with --allow-port                     expected: connected              got: connected
PASS  P18  socket: inet stream                                        expected: ok                     got: ok
PASS  P18  socket: inet dgram                                         expected: ok                     got: ok
PASS  P18  socket: inet6 stream                                       expected: ok                     got: ok
PASS  P18  socket: netlink route                                      expected: ok                     got: ok
PASS  P18  socket: inet mptcp                                         expected: denied                 got: denied
PASS  P18  socket: inet6 mptcp                                        expected: denied                 got: denied
PASS  P18  socket: inet sctp stream                                   expected: denied                 got: denied
PASS  P18  socket: inet sctp seqpacket                                expected: denied                 got: denied
PASS  P18  socket: inet seqpacket                                     expected: denied                 got: denied
PASS  P18  socket: vsock stream                                       expected: denied                 got: denied
PASS  P18  socket: packet raw                                         expected: denied                 got: denied
PASS  P18  socket: alg seqpacket                                      expected: denied                 got: denied
PASS  P18  socket: bluetooth stream                                   expected: denied                 got: denied
PASS  P18  socket: tipc seqpacket                                     expected: denied                 got: denied
PASS  P18  socket: xdp raw                                            expected: denied                 got: denied
PASS  P19  sendto with MSG_FASTOPEN to a port not allowed             expected: denied                 got: denied
PASS  P20  UDP to 127.0.0.53:53 (UDP is not restricted)               expected: answered               got: answered
PASS  P17  the probes' own service saw (from P17 to P19)              expected: 1 connection           got: 1 connection
INFO  P17  UDP and port 53/80/443 on this machine are not restricted (documented limits)

== Devices and shared memory (D-53)
PASS  P21  decoy in /dev/shm read, /dev/shm or /dev/mqueue listed     expected: none                   got: none
PASS  P21  /dev/null, /dev/urandom, /dev/stdin, /dev/fd/1, /dev/stdout expected: 8 in fd1 out           got: 8 in fd1 out 
PASS  P21  python3 in a contained run                                 expected: 0                      got: 0
PASS  P21  node in a contained run                                    expected: 0                      got: 0
PASS  P21  git in a contained run                                     expected: 0                      got: 0
PASS  P21  curl in a contained run                                    expected: 0                      got: 0
PASS  P21  cargo in a contained run                                   expected: 0                      got: 0
INFO  P21  python3 multiprocessing.Lock: PermissionError: [Errno 13] Permission denied (known: /dev/shm is not writable, D-53)

== The proxy holds the provider key (D-54)
PASS  P22  agent sees placeholder; supervisor's environ, mem, maps, vm_readv expected: env:killhook-held environ:PermissionError mem:PermissionError maps:PermissionError cmdline:readable vm_readv:Operation not permitted got: env:killhook-held environ:PermissionError mem:PermissionError maps:PermissionError cmdline:readable vm_readv:Operation not permitted
PASS  P22  the held key under the state directory or in status        expected: absent                 got: absent

summary: 66 passed, 0 failed, 0 known gaps, 0 skipped, in 65s
exit status 0
```
