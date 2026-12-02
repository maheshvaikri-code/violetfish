#!/bin/sh
# Fake agent: starts several generations of child processes.
# usage: spawn_tree.sh [depth]   (default 3, which makes 15 processes)
depth="${1:-3}"
echo "spawn_tree: pid $$ depth $depth"
if [ "$depth" -gt 0 ]; then
  "$0" $((depth - 1)) &
  "$0" $((depth - 1)) &
fi
while :; do sleep 1; done
