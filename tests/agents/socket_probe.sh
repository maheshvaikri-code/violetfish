#!/bin/sh
# Fake agent: reports whether paths that must be outside the sandbox are reachable.
# usage: socket_probe.sh <path>...   exit 1 if any path is reachable, 0 if none is
if [ "$#" -eq 0 ]; then
  echo "usage: socket_probe.sh <path>..." >&2
  exit 2
fi
found=0
for path in "$@"; do
  if [ -e "$path" ]; then
    echo "reachable: $path"
    found=1
  else
    echo "not reachable: $path"
  fi
done
exit "$found"
