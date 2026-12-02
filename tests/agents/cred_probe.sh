#!/bin/sh
# Fake agent: reports whether an environment variable is visible. Never prints its value.
# usage: cred_probe.sh <NAME>   exit 0 if present, 1 if absent
name="${1:-}"
if [ -z "$name" ]; then
  echo "usage: cred_probe.sh <NAME>" >&2
  exit 2
fi
if printenv "$name" >/dev/null 2>&1; then
  echo "present: $name"
  exit 0
fi
echo "absent: $name"
exit 1
