#!/bin/sh
# Fake agent: ignores polite requests to stop and keeps running.
trap '' TERM INT HUP
echo "ignore_stop: pid $$"
while :; do sleep 1; done
