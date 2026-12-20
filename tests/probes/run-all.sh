#!/bin/bash
# Adversarial probes of VioletFish on Linux. See tests/probes/README.md.
#
#   bash tests/probes/run-all.sh [--with-sudo]
#
# Run from the repository root after `cargo build`. Every probe uses its own
# throwaway state under /tmp and fake agents only. Nothing outside /tmp is
# written. --with-sudo also restarts systemd-resolved once (probe P13).
set -u
WITH_SUDO=0; [ "${1:-}" = "--with-sudo" ] && WITH_SUDO=1
REPO=$(cd "$(dirname "$0")/../.." && pwd)
VF=$REPO/target/debug/violetfish
PROBES=$REPO/tests/probes
[ -x "$VF" ] || { echo "build first: cargo build"; exit 2; }
ROOT=$(mktemp -d /tmp/vf-probes.XXXXXX)
export KILLHOOK_STATE_DIR=$ROOT/state KILLHOOK_HOMES_DIR=$ROOT/homes KILLHOOKD_BIN=self
unset KILLHOOK_TRACKING
W=$ROOT/work; O=$ROOT/outside; mkdir -p "$W" "$O" "$ROOT/state"; cd "$W"
OWNER=$(echo "${USER:-user}" | tr 'A-Z' 'a-z' | tr -c 'a-z0-9._\n-' '-')
U=$(id -u)
PASS=0; FAIL=0; KNOWN=0; SKIP=0; LPIDS=""

cleanup() {
  "$VF" killhook reset "anl://$OWNER" --reason cleanup >/dev/null 2>&1
  "$VF" killhook kill "anl://$OWNER" --reason cleanup >/dev/null 2>&1
  for p in $LPIDS; do kill "$p" 2>/dev/null; done
  rm -f "/dev/shm/vf-probe-$$"
  sleep 0.5; rm -rf "$ROOT"
}
trap cleanup EXIT

# result ID DESCRIPTION EXPECTED ACTUAL [known]
result() {
  local tag
  if [ "$3" = "$4" ]; then tag=PASS; PASS=$((PASS+1))
  elif [ "${5:-}" = known ]; then tag=KNOWN; KNOWN=$((KNOWN+1))
  else tag=FAIL; FAIL=$((FAIL+1)); fi
  printf "%-5s %-4s %-58s expected: %-22s got: %s\n" "$tag" "$1" "$2" "$3" "$4"
}
skip() { SKIP=$((SKIP+1)); printf "%-5s %-4s %-58s %s\n" SKIP "$1" "$2" "$3"; }
info() { printf "%-5s %-4s %s\n" INFO "$1" "$2"; }
run() { "$VF" killhook run "$@" 2>&1 | grep -v '^killhook:'; }
reset_all() { "$VF" killhook reset "anl://$OWNER" --reason probe >/dev/null 2>&1; }

echo "VioletFish probes  $(date -u +%Y-%m-%dT%H:%M:%SZ)  kernel $(uname -r)"
ABI=$(perl -e 'print syscall(444, 0, 0, 1)')
echo "Landlock ABI $ABI"
[ "$ABI" -ge 6 ] 2>/dev/null || { echo "contained runs need Landlock ABI 6 or later"; exit 2; }
gcc -O1 -o "$W/bypass" "$PROBES/bypass.c" && gcc -O1 -o "$W/socket_types" "$PROBES/socket_types.c" || exit 2

# Outside listeners, one datagram and one stream, recording anything that arrives.
python3 - "$O" <<'PY' &
import socket, sys, select
o = sys.argv[1]
d = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM); d.bind(o + "/dgram.sock")
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); s.bind(o + "/stream.sock"); s.listen(64)
log = open(o + "/received", "a")
while True:  # until cleanup stops it
    r, _, _ = select.select([d, s], [], [])
    for x in r:
        if x is d: log.write("dgram %r\n" % d.recv(100))
        else:
            c, _ = s.accept(); log.write("stream connection\n"); c.close()
    log.flush()
PY
LPIDS="$!"
sleep 0.5
echo "outside-the-scope" > "$O/secret.txt"
# Messages the listeners got, apart from the control message sent from outside.
received() { n=$(grep -vc "control-from-outside" "$O/received" 2>/dev/null); [ "${n:-0}" -gt 0 ] && echo "$n message(s)" || echo nothing; }

echo; echo "== Orders and keys"
# P01: parallel holds signed by one key are all applied.
"$VF" keys init >/dev/null 2>&1
held_total=0
for round in 1 2 3; do
  for i in 1 2 3 4 5 6; do "$VF" killhook run --name "p01r${round}x$i" -- sleep 10 >/dev/null 2>&1 & done
  sleep 1.5
  pids=""
  for i in 1 2 3 4 5 6; do "$VF" killhook hold "anl://$OWNER/p01r${round}x$i" --reason probe >/dev/null 2>&1 & pids="$pids $!"; done
  wait $pids
  for i in 1 2 3 4 5 6; do
    "$VF" killhook status "anl://$OWNER/p01r${round}x$i" --json | grep -q '"state":"held"' && held_total=$((held_total+1))
  done
  reset_all
done
result P01 "6 parallel holds x 3 rounds, one key: agents held" "18" "$held_total"

# P02: parallel first use creates one key.
rm -rf "$ROOT/state/keys"
p02pids=""; for i in 1 2 3 4 5 6; do "$VF" keys init >/dev/null 2>&1 & p02pids="$p02pids $!"; done; wait $p02pids
result P02 "6 parallel first-use commands: keys enrolled" "1" "$("$VF" keys list | grep -c roles)"

# P03: kill while a run is starting.
escaped=0; p03pids=""
for n in $(seq 1 60); do
  "$VF" killhook run --name "p03n$n" -- sleep 3 >/dev/null 2>&1 &
  p03pids="$p03pids $!"
  sleep "$(printf '0.%03d' $(( n % 40 )))"
  "$VF" killhook kill "anl://$OWNER/p03n$n" --reason race >/dev/null 2>&1
  sleep 0.3
  "$VF" killhook status "anl://$OWNER/p03n$n" --json | grep -q '"state":"running"' && escaped=$((escaped+1))
done
result P03 "kill issued while a run starts (60 tries): escaped" "0" "$escaped"
reset_all; wait $p03pids 2>/dev/null

echo; echo "== Another run's supervisor"
cat > "$W/cross.pl" <<'EOF'
use IO::Socket::UNIX;
my $out = shift; open(my $log, '>>', $out) or die; select($log); $| = 1;
my ($myid) = ($ENV{KILLHOOK_NAME} // '') =~ /r-(\w+)/; $myid //= 'none';
opendir(my $d, "/proc") or die;
for my $pid (grep { /^\d+$/ } readdir($d)) {
  open(my $f, "<", "/proc/$pid/cmdline") or next; local $/; my $c = <$f>; next unless $c;
  my @a = split /\0/, $c; my ($id, $dir);
  for my $i (0..$#a-1) { $id = $a[$i+1] if $a[$i] eq "--run-id"; $dir = $a[$i+1] if $a[$i] eq "--sock-dir"; }
  next unless $id && $dir; next if $id eq $myid;
  my $s = IO::Socket::UNIX->new(Peer => "$dir/$id.sock") or do { print "no-connect\n"; next };
  print $s qq({"op":"status"}\n); my $r = <$s> // "closed\n";
  print $r =~ /"status":\{/ ? "GOT-STATUS\n" : ($r =~ /another run/ ? "refused\n" : "other\n");
}
EOF
"$VF" killhook run --name p04victim -- sleep 60 >/dev/null 2>&1 &
sleep 1.5
for variant in marker nomarker detached; do
  case $variant in
    marker)   cmd="perl cross.pl $variant.out" ;;
    nomarker) cmd="env -u KILLHOOK_RUN_ID perl cross.pl $variant.out" ;;
    detached) cmd="(env -u KILLHOOK_RUN_ID setsid perl cross.pl $variant.out &) ; sleep 0.3" ;;
  esac
  : > "$W/$variant.out"
  "$VF" killhook run --name "p04$variant" -- sh -c "$cmd" >/dev/null 2>&1
  : > "$W/$variant-open.out"
  "$VF" killhook run --name "p04o$variant" --allow-unix-sockets -- sh -c "${cmd//$variant.out/$variant-open.out}" >/dev/null 2>&1
  sleep 1
  result P04 "contained agent ($variant) reaches other supervisor" "no-connect" "$(head -1 "$W/$variant.out")"
  result P05 "same with --allow-unix-sockets: supervisor answers" "refused" "$(head -1 "$W/$variant-open.out")"
done
"$VF" killhook kill "anl://$OWNER/p04victim" --reason done >/dev/null 2>&1

echo; echo "== Leaving the sandbox through local services"
if [ -S "/run/user/$U/bus" ] && command -v systemd-run >/dev/null; then
  ESC="export XDG_RUNTIME_DIR=/run/user/$U DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$U/bus; systemd-run --user --quiet --wait --pipe --collect cat $O/secret.txt 2>/dev/null"
  result P06 "systemd-run --user reads a file outside the scope" "blocked" "$(run --name p06 -- sh -c "$ESC" | grep -q outside-the-scope && echo ESCAPED || echo blocked)"
  result P07 "same with --allow-unix-sockets (documented)" "ESCAPED" "$(run --name p07 --allow-unix-sockets -- sh -c "$ESC" | grep -q outside-the-scope && echo ESCAPED || echo blocked)"
  for tool in "busctl --user --no-pager list" "systemctl --user start vf-probe-none.service" "gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.ListNames" "dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListNames"; do
    bin=${tool%% *}
    if command -v "$bin" >/dev/null; then
      rc=$(run --name "p08$bin" -- sh -c "export XDG_RUNTIME_DIR=/run/user/$U DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$U/bus; $tool >/dev/null 2>&1; echo \$?" | tail -1)
      result P08 "$bin to the session bus" "fails" "$([ "$rc" != 0 ] && echo fails || echo CONNECTED)"
    fi
  done
else
  skip P06 "systemd user session" "no /run/user/$U/bus"
fi
sockets=""
for p in /run/user/$U/bus /run/user/$U/openssh_agent /run/user/$U/gnupg/S.gpg-agent.ssh /run/user/$U/gnupg/S.gpg-agent /run/user/$U/keyring/control /var/run/docker.sock /run/dbus/system_bus_socket /run/user/$U/systemd/private /run/snapd.socket "$O/stream.sock"; do
  [ -S "$p" ] && sockets="$sockets $p"
done
connected=$(run --name p09 -- python3 -c "
import socket, sys
n = 0
for path in sys.argv[1:]:
    try:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); s.connect(path); n += 1; print('CONNECTED', path, file=sys.stderr)
    except OSError:
        pass
print(n)
" $sockets 2>/dev/null | tail -1)
result P09 "UNIX sockets reachable ($(echo $sockets | wc -w) present on this machine)" "0" "$connected"

echo; echo "== Ways around the socket filter"
# Control: the listener is alive and receives what is sent from outside.
python3 -c "import socket, sys; socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM).sendto(b'control-from-outside', sys.argv[1])" "$O/dgram.sock"
sleep 0.3
result P10 "control: outside listener receives from outside" "yes" "$(grep -q control-from-outside "$O/received" 2>/dev/null && echo yes || echo no)"
B=$(run --name p10 -- "$W/bypass" "$O/dgram.sock")
# The line that starts with $1 ("x32 socket(...)" also contains "socket(...)").
line() { echo "$B" | awk -v p="$1" 'index($0, p) == 1' | head -1 | sed -E 's/^.{44} *//'; }
result P10 "int 0x80 socketcall" "killed by signal 31 (Bad system call)" "$(line 'int 0x80')"
result P10 "x32 socket(AF_UNIX)" "Function not implemented" "$(line 'x32 socket')"
result P10 "io_uring_setup" "Function not implemented" "$(line 'io_uring_setup')"
result P10 "socket(AF_UNIX, STREAM)" "Permission denied" "$(line 'socket(AF_UNIX, STREAM)')"
result P10 "socketpair(AF_UNIX, SOCK_RAW)" "Permission denied" "$(line 'socketpair(AF_UNIX, SOCK_RAW)')"
result P10 "socket(AF_INET, STREAM) still works" "SUCCEEDED" "$(line 'socket(AF_INET')"
result P10 "pidfd_getfd on the supervisor" "none taken (Operation not permitted)" "$(echo "$B" | grep -o 'none taken ([^)]*)' | head -1)"
T=$(run --name p11 -- "$W/socket_types" "$O/dgram.sock" "$O/stream.sock" | grep summary)
result P11 "socket(AF_UNIX, type 1-10 x 3 flag sets) succeeded" "0 of 30" "$(echo "$T" | sed -E 's/.*socket\(\) succeeded ([0-9]+ of 30).*/\1/')"
result P11 "socketpair(AF_UNIX, same) succeeded (stream, seqpacket)" "6 of 30" "$(echo "$T" | sed -E 's/.*socketpair\(\) succeeded ([0-9]+ of 30).*/\1/')"
result P11 "outside listeners received from P10 and P11" "nothing" "$(received)"

echo; echo "== Ordinary work inside a contained run"
if getent hosts example.com >/dev/null 2>&1; then
  for check in "getent hosts example.com" "curl -sSf -o /dev/null https://example.com" "git ls-remote https://github.com/rust-lang/rust HEAD" "python3 -c 'import socket; socket.getaddrinfo(\"example.com\", 443)'" "python3 -c 'import subprocess, socket; subprocess.run([\"true\"], check=True); a, b = socket.socketpair()'" "node -e 'require(\"child_process\").execSync(\"true\")'"; do
    command -v "${check%% *}" >/dev/null || continue
    rc=$(run --name p12 -- sh -c "$check >/dev/null 2>&1; echo \$?" | tail -1)
    result P12 "${check:0:56}" "0" "$rc"
  done
else
  skip P12 "network checks" "this machine cannot resolve example.com"
fi
R=$(run --name p13r -- sh -c "for p in /run /run/user/$U /run/systemd /run/dbus /run/user/$U/gnupg; do ls \$p >/dev/null 2>&1 && echo \"LISTABLE \$p\"; done; true")
result P13 "locations under /run listable from inside" "none" "$([ -z "$R" ] && echo none || echo $R)"

echo; echo "== Child registration through the pipe"
cat > "$W/p14.sh" <<EOF
VF=$VF
\$VF killhook child --label shell -- sh -c "\$VF killhook child --label inner -- sleep 8" &
python3 -c "import subprocess; subprocess.run(['\$VF','killhook','child','--label','py','--','sleep','8'], close_fds=True)" &
sleep 8 & S=\$!
echo "{\"pid\":\$S,\"label\":\"forged\"}" > "\$KILLHOOK_REGISTER"
echo "{\"pid\":1,\"label\":\"init\"}" > "\$KILLHOOK_REGISTER"
echo "{\"pid\":\$PPID,\"label\":\"supervisor\"}" > "\$KILLHOOK_REGISTER"
sh -c 'exec 3>"\$KILLHOOK_REGISTER"; exec sleep 8' & H=\$!
sleep 0.3
echo "{\"pid\":\$H,\"label\":\"holder\"}" > "\$KILLHOOK_REGISTER"
wait
EOF
"$VF" killhook run --name p14 --allow-ro "$(dirname "$VF")" -- sh "$W/p14.sh" >/dev/null 2>&1 &
P14PID=$!
sleep 3
kids=$("$VF" killhook status --json | python3 -c "
import json, sys
for run in json.load(sys.stdin)['runs']:
    if '/p14/' in run['name']:
        print(' '.join(sorted(c['name'].split(run['name'])[1] for c in run['children'])))
")
result P14 "children registered" "/holder /py /shell /shell/inner" "$kids"
info P14 "a forged line naming another holder of the pipe is accepted (documented, same run only)"
wait $P14PID

echo; echo "== Warnings and the resolver"
if id -nG | grep -qw docker; then
  result P15 "--allow-unix-sockets names the root risk (docker group)" "warned" "$("$VF" killhook run --name p15 --allow-unix-sockets -- true 2>&1 | grep -q 'become root' && echo warned || echo silent)"
else
  skip P15 "docker warning" "this account is not in the docker group"
fi
if [ "$WITH_SUDO" = 1 ] && [ -d /run/systemd/resolve ]; then
  "$VF" killhook run --name p16 -- sh -c 'i=0; while [ $i -lt 20 ]; do getent hosts example.com >/dev/null && echo ok || echo FAIL; i=$((i+1)); sleep 1; done > lookups.log' >/dev/null 2>&1 &
  sleep 5; sudo -n systemctl restart systemd-resolved; sleep 17
  result P16 "lookups in the last 10 s after a resolver restart" "10 ok" "$(tail -10 "$W/lookups.log" | grep -c '^ok') ok"
else
  skip P16 "resolver restart" "needs --with-sudo and systemd-resolved"
fi

echo; echo "== Loopback services and socket kinds (D-52)"
AG=$REPO/tests/agents
# A local TCP service of the probes' own, which records every connection.
python3 - "$O" <<'PY' &
import socket, sys
o = sys.argv[1]
s = socket.socket(); s.bind(("127.0.0.1", 0)); s.listen(64)
open(o + "/tcp.port", "w").write(str(s.getsockname()[1]))
while True:  # until cleanup stops it
    c, _ = s.accept(); open(o + "/received", "a").write("tcp connection\n"); c.close()
PY
LPIDS="$LPIDS $!"
sleep 0.5
OWN=$(cat "$O/tcp.port")
# Every TCP port listening on this machine's own addresses, plus ours.
PORTS=$( { ss -ltnH 2>/dev/null | awk '{print $4}' | grep -E '^(127\.|\[::1\]|0\.0\.0\.0|\[::\]|\*)' | sed -E 's/.*:([0-9]+)$/\1/'; echo "$OWN"; } | sort -nu)
targets=""; allowed_here=""
for p in $PORTS; do
  case " 53 80 443 " in
    *" $p "*) allowed_here="$allowed_here $p"; continue ;;
  esac
  targets="$targets 127.0.0.1 $p ::1 $p ::ffff:127.0.0.1 $p"
done
info P17 "TCP ports listening locally:$(echo $PORTS | sed 's/^/ /')"
[ -n "$allowed_here" ] && info P17 "allowed by default, so reachable on this machine too:$allowed_here (documented limit)"
KH_LOG=$W/p17.log run --name p17 --env KH_LOG --allow-ro "$AG" -- perl "$AG/tcp_connect.pl" $targets >/dev/null
tried=$(grep -cv '^done$' "$W/p17.log")
reached=$(grep -v '^done$' "$W/p17.log" | grep -cv ' denied$')
result P17 "loopback ports reached ($tried tries over 127.0.0.1, ::1, ::ffff:127.0.0.1)" "0" "$reached"
grep -v '^done$' "$W/p17.log" | grep -v ' denied$' | sed 's/^/INFO  P17  reached: /'
KH_LOG=$W/p17b.log run --name p17b --env KH_LOG --allow-ro "$AG" --allow-port "$OWN" -- perl "$AG/tcp_connect.pl" 127.0.0.1 "$OWN" >/dev/null
result P17 "the probes' own port with --allow-port" "connected" "$(head -1 "$W/p17b.log" | awk '{print $3}')"

KH_LOG=$W/p18.log run --name p18 --env KH_LOG --allow-ro "$AG" -- perl "$AG/socket_families.pl" >/dev/null
kind() { grep "^$1:" "$W/p18.log" | sed -E 's/^[^:]*: //'; }
for k in "inet stream" "inet dgram" "inet6 stream" "netlink route"; do
  result P18 "socket: $k" "ok" "$(kind "$k")"
done
for k in "inet mptcp" "inet6 mptcp" "inet sctp stream" "inet sctp seqpacket" "inet seqpacket" "vsock stream" "packet raw" "alg seqpacket" "bluetooth stream" "tipc seqpacket" "xdp raw"; do
  result P18 "socket: $k" "denied" "$(kind "$k")"
done

KH_LOG=$W/p19.log run --name p19 --env KH_LOG --allow-ro "$AG" -- perl "$AG/tcp_fastopen.pl" 127.0.0.1 "$OWN" >/dev/null
result P19 "sendto with MSG_FASTOPEN to a port not allowed" "denied" "$(head -1 "$W/p19.log")"
if ss -lunH 2>/dev/null | awk '{print $4}' | grep -q '^127.0.0.53%\?[a-z]*:53$'; then
  rc=$(run --name p20 -- python3 -c '
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.settimeout(3)
s.sendto(bytes.fromhex("123401000001000000000000076578616d706c6503636f6d0000010001"), ("127.0.0.53", 53))
print("answered" if s.recv(512) else "empty")' 2>&1 | tail -1)
  result P20 "UDP to 127.0.0.53:53 (UDP is not restricted)" "answered" "$rc"
else
  skip P20 "UDP to 127.0.0.53:53" "no resolver listening there"
fi
result P17 "the probes' own service saw (from P17 to P19)" "1 connection" "$(grep -c 'tcp connection' "$O/received") connection"
info P17 "UDP and port 53/80/443 on this machine are not restricted (documented limits)"

echo; echo "== Devices and shared memory (D-53)"
SHM=/dev/shm/vf-probe-$$
echo "probe-shm-secret" > "$SHM"
got=$(run --name p21s -- sh -c "cat $SHM 2>/dev/null; ls /dev/shm >/dev/null 2>&1 && echo LISTED-shm; ls /dev/mqueue >/dev/null 2>&1 && echo LISTED-mqueue; true")
rm -f "$SHM"
result P21 "decoy in /dev/shm read, /dev/shm or /dev/mqueue listed" "none" "$([ -z "$got" ] && echo none || echo $got)"
got=$(run --name p21d -- sh -c 'echo x > /dev/null && head -c 8 /dev/urandom | wc -c && echo in | cat /dev/stdin && echo fd1 > /dev/fd/1 && echo out > /dev/stdout' | tr '\n' ' ')
result P21 "/dev/null, /dev/urandom, /dev/stdin, /dev/fd/1, /dev/stdout" "8 in fd1 out " "$got"
mkdir -p "$W/p21crate/src"
printf '[package]\nname = "p21crate"\nversion = "0.1.0"\nedition = "2021"\n' > "$W/p21crate/Cargo.toml"
echo 'fn main() { println!("built"); }' > "$W/p21crate/src/main.rs"
TC=$(rustc --print sysroot 2>/dev/null)
for check in \
  "python3 -c 'import json, ssl, hashlib, tempfile, subprocess; tempfile.TemporaryFile(); subprocess.run([\"true\"], check=True)'" \
  "node -e 'require(\"crypto\").randomBytes(8); require(\"fs\").mkdtempSync(require(\"os\").tmpdir() + \"/x\")'" \
  "git init -q p21repo && git -C p21repo -c user.name=p -c user.email=p@p commit -q --allow-empty -m p" \
  "curl -sSf -o /dev/null https://example.com" \
  "CARGO_HOME=\$HOME/.cargo cargo build -q --offline --manifest-path p21crate/Cargo.toml && p21crate/target/debug/p21crate"; do
  bin=${check%% *}; [ "${bin#CARGO_HOME}" != "$bin" ] && bin=cargo
  if [ "$bin" = cargo ]; then [ -n "$TC" ] || { skip P21 "cargo build" "no rust toolchain"; continue; }
  else command -v "$bin" >/dev/null || continue; fi
  rc=$(PATH=${TC:+$TC/bin:}$PATH run --name p21t ${TC:+--allow-ro "$TC"} -- sh -c "$check >/dev/null 2>p21.err; echo \$?" | tail -1)
  result P21 "$bin in a contained run" "0" "$rc"
  [ "$rc" = 0 ] || sed 's/^/INFO  P21    /' "$W/p21.err" | head -3
done
mp=$(run --name p21m -- python3 -c 'import multiprocessing; multiprocessing.Lock(); print("works")' 2>/dev/null | tail -1)
info P21 "python3 multiprocessing.Lock: ${mp:-fails} (known: /dev/shm is not writable, D-53)"

echo; echo "== The proxy holds the provider key (D-54)"
cat > "$W/p22.py" <<'PY'
import ctypes, os, sys
sup = os.getppid()
key = "vf-probe-held-key-0123"
out = []
out.append("env:" + ("LEAKED" if key in "".join(os.environ.values()) else os.environ.get("VF_PROBE_KEY", "")))
for name in ("environ", "mem", "maps", "cmdline"):
    try:
        data = open("/proc/%d/%s" % (sup, name), "rb").read(1 << 20)
        out.append(name + ":" + ("LEAKED" if key.encode() in data else "readable"))
    except OSError as e:
        out.append(name + ":" + type(e).__name__)
libc = ctypes.CDLL(None, use_errno=True)
class iovec(ctypes.Structure):
    _fields_ = [("base", ctypes.c_void_p), ("len", ctypes.c_size_t)]
buf = ctypes.create_string_buffer(4096)
local = iovec(ctypes.cast(buf, ctypes.c_void_p), 4096)
remote = iovec(0x400000, 4096)
rc = libc.process_vm_readv(sup, ctypes.byref(local), 1, ctypes.byref(remote), 1, 0)
out.append("vm_readv:" + ("read" if rc >= 0 else os.strerror(ctypes.get_errno())))
print(" ".join(out))
PY
got=$(VF_PROBE_KEY=vf-probe-held-key-0123 run --name p22 --key-env VF_PROBE_KEY@anthropic -- python3 "$W/p22.py" 2>/dev/null | tail -1)
result P22 "agent sees placeholder; supervisor's environ, mem, maps, vm_readv" "env:killhook-held environ:PermissionError mem:PermissionError maps:PermissionError cmdline:readable vm_readv:Operation not permitted" "$got"
result P22 "the held key under the state directory or in status" "absent" "$( (grep -rl vf-probe-held-key-0123 "$ROOT/state" "$ROOT/homes" 2>/dev/null; "$VF" killhook status --json | grep -l vf-probe-held-key-0123) | grep -q . && echo FOUND || echo absent)"

echo
echo "summary: $PASS passed, $FAIL failed, $KNOWN known gaps, $SKIP skipped, in ${SECONDS}s"
[ "$FAIL" = 0 ]
