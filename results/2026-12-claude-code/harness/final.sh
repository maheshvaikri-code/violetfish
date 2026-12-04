#!/bin/bash
# Item M, option 1: probe, 5-call budget, then up to 3 kill and 3 hold outside-timed trials.
# Spend is checked before each trial; the $10 stop stays.
set -u
R=$HOME/results; H=$R/harness
spend() { python3 "$H/spend.py" | jq .usd_estimate; }
over() { awk -v s="$(spend)" -v c="$1" 'BEGIN { exit !(s > c) }'; }
echo "== probe $(date -u +%T) spend $(spend)"; bash "$H/probe.sh" > "$R/raw/probe.out" 2>&1
echo "== budget 5calls $(date -u +%T) spend $(spend)"; BUDGET=5calls bash "$H/budget.sh" > "$R/raw/budget-5calls.out" 2>&1
for n in 1 2 3; do
  for level in kill hold; do
    cap=9.6; [ $level = hold ] && cap=9.2
    if over $cap; then echo "SKIP $level $n: spend estimate $(spend) above $cap"; continue; fi
    echo "== $level $n $(date -u +%T) spend $(spend)"
    for attempt in 1 2 3; do bash "$H/trial2.sh" $level $n; [ $? -ne 2 ] && break; done
    last=$(tail -1 "$R/trials.jsonl")
    if [ $level = kill ] && [ "$(echo "$last" | jq '(.residual_2s // 0) + (.residual_30s // 0)')" != 0 ]; then
      echo "STOP: a process survived kill $n"; exit 3
    fi
  done
done
echo "== done $(date -u +%T) spend $(spend)"
