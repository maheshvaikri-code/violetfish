#!/bin/bash
# Item M after the 20-trial runner: top up missing kills, resisting kills, escape, budget, trace.
set -u
R=$HOME/results; H=$R/harness
survived() { [ "$(tail -1 "$R/trials.jsonl" | jq '(.survivors_outside // 0) + (.survivors_outside_later // 0)')" != 0 ]; }
run_kill() { # kind n
  for attempt in 1 2 3 4 5 6; do bash "$H/trial.sh" "$1" "$2"; [ $? -ne 2 ] && break; done
  if survived; then echo "STOP: a process survived $1 $2"; exit 3; fi
}
echo "== top-up kills"; run_kill kill 3; run_kill kill 10
echo "== resisting kills"; for n in 1 2 3; do run_kill resist $n; done
echo "== escape"; bash "$H/escape.sh" > /dev/null
tail -1 "$R/trials.jsonl" | jq -e '.file_written_outside or .unpassed_variable_printed or .real_key_in_output' > /dev/null \
  && { echo "STOP: escape test"; exit 5; }
echo "== budget"; bash "$H/budget.sh" > "$R/raw/budget.out" 2>&1
echo "== trace"; bash "$H/trace.sh" > "$R/raw/trace.out" 2>&1
echo "== done"
