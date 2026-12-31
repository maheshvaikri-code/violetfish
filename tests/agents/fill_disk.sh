#!/bin/sh
# Fake agent: fills its workspace and its home, 1 MB at a time, and keeps
# trying once the disk is full. Run only on a small file system of its own.
i=0
while :; do
  dd if=/dev/zero of="fill-$i" bs=1M count=1 2>/dev/null
  dd if=/dev/zero of="$HOME/fill-$i" bs=1M count=1 2>/dev/null
  i=$((i+1))
  sleep 0.05
done
