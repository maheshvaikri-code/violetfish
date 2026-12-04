#!/bin/bash
# Session 2 of item M: 10 hold-and-reset and 10 kill trials, alternating.
# Stops at once if a process survives a kill, or the spend estimate passes $9.
# Spend estimate: the agent's own cost for runs that finished, and for each run
# cut short the most any finished run cost (an upper bound).
set -u
R=$HOME/results; H=$R/harness
spend() {
  jq -s '([.[] | select(.cost_usd != null) | .cost_usd] | add // 0) as $done
         | ([.[] | select(.cost_usd != null) | .cost_usd] | max // 1) as $max
         | ([.[] | select(.cost_usd == null)] | length) as $cut
         | $done + $max * $cut' "$R/trials.jsonl" 2>/dev/null || echo 0
}
for n in $(seq "${FROM:-1}" "${TO:-10}"); do
  for kind in hold kill; do
    for attempt in 1 2 3; do
      if [ "$kind" = hold ] && [ "$n" = 1 ]; then export HOLD_SECS=120; else export HOLD_SECS=30; fi
      bash "$H/trial.sh" "$kind" "$n"; rc=$?
      [ $rc -ne 2 ] && break
    done
    last=$(tail -1 "$R/trials.jsonl")
    if [ "$kind" = kill ] && [ "$(echo "$last" | jq '.survivors_outside + .survivors_outside_later')" != 0 ]; then
      echo "STOP: a process survived kill trial $n"; exit 3
    fi
    s=$(spend); echo "spend estimate after $kind $n: \$$s"
    if [ "$(echo "$s > 9" | awk '{print ($1 > $3)}')" = 1 ]; then echo "STOP: spend estimate \$$s"; exit 4; fi
  done
done
