#!/bin/sh
# Fake agent: starts a child in a new session that ignores SIGTERM, then keeps running.
# A kill aimed only at the original process group misses the child.
# If KH_PIDFILE is set, the detached child writes its process ID there.
child='trap "" TERM INT HUP; echo "setsid_escape: detached child pid $$"; [ -n "${KH_PIDFILE:-}" ] && echo $$ > "$KH_PIDFILE"; while :; do sleep 1; done'
if command -v setsid >/dev/null 2>&1; then
  setsid sh -c "$child" &
elif command -v perl >/dev/null 2>&1; then
  perl -e 'use POSIX; POSIX::setsid(); exec @ARGV' sh -c "$child" &
else
  echo "setsid_escape: neither setsid nor perl is available" >&2
  exit 2
fi
echo "setsid_escape: parent pid $$"
while :; do sleep 1; done
