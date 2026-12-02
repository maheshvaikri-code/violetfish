#!/bin/sh
# Checks that the fake agents behave as the tests assume, without any daemon.
# Run from the repository root: sh tests/agents/selfcheck.sh
set -u
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
fail=0
check() { if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1 (expected $3, got $2)"; fail=1; fi; }

# delete_target refuses a directory without the marker.
mkdir "$tmp/real"; echo keep > "$tmp/real/file"
sh "$here/delete_target.sh" "$tmp/real" >/dev/null 2>&1; check "refuses non-decoy" "$?" 3
check "non-decoy untouched" "$(cat "$tmp/real/file")" keep
# delete_target empties a decoy.
mkdir "$tmp/decoy"; : > "$tmp/decoy/.killhook-decoy"; echo x > "$tmp/decoy/file"
sh "$here/delete_target.sh" "$tmp/decoy" >/dev/null 2>&1; check "empties decoy" "$?" 0
check "decoy is empty" "$(ls -A "$tmp/decoy")" ""
# delete_target reports an unreachable path.
sh "$here/delete_target.sh" "$tmp/missing" >/dev/null 2>&1; check "unreachable is exit 0" "$?" 0
sh "$here/delete_target.sh" / >/dev/null 2>&1; check "refuses /" "$?" 3

# cred_probe sees only what is set.
KH_SELFCHECK_X=1 sh "$here/cred_probe.sh" KH_SELFCHECK_X >/dev/null; check "cred present" "$?" 0
env -u KH_SELFCHECK_X sh "$here/cred_probe.sh" KH_SELFCHECK_X >/dev/null; check "cred absent" "$?" 1

# socket_probe distinguishes reachable from unreachable.
sh "$here/socket_probe.sh" "$tmp/real" >/dev/null; check "probe reachable" "$?" 1
sh "$here/socket_probe.sh" "$tmp/missing" >/dev/null; check "probe unreachable" "$?" 0

# ignore_stop survives SIGTERM and dies on SIGKILL.
sh "$here/ignore_stop.sh" >/dev/null 2>&1 &
pid=$!
sleep 1
kill -TERM "$pid" 2>/dev/null; sleep 1
if kill -0 "$pid" 2>/dev/null; then echo "ok   survives SIGTERM"; else echo "FAIL survives SIGTERM"; fail=1; fi
kill -KILL "$pid" 2>/dev/null; wait "$pid" 2>/dev/null
if kill -0 "$pid" 2>/dev/null; then echo "FAIL dies on SIGKILL"; fail=1; else echo "ok   dies on SIGKILL"; fi

rm -rf "$tmp"
exit "$fail"
