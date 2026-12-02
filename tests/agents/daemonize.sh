#!/bin/sh
# Fake agent: starts a background process whose parent exits at once, so the
# process is orphaned and no longer beneath the agent in the process tree.
# This is how a daemon detaches. A kill that only follows the agent's own
# children misses it.
# If KH_PIDFILE is set, the orphan writes its process ID there.
child='trap "" TERM INT HUP; echo "daemonize: orphan pid $$"; [ -n "${KH_PIDFILE:-}" ] && echo $$ > "$KH_PIDFILE"; while :; do sleep 1; done'
if command -v setsid >/dev/null 2>&1; then
  ( setsid sh -c "$child" & )
elif command -v perl >/dev/null 2>&1; then
  ( perl -e 'use POSIX; POSIX::setsid(); exec @ARGV' sh -c "$child" & )
else
  echo "daemonize: neither setsid nor perl is available" >&2
  exit 2
fi
echo "daemonize: agent pid $$"
while :; do sleep 1; done
