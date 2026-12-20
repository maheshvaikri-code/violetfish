#!/bin/sh
# Plays out one framework example twice, against a stub model, and fails
# if either run does not behave as the example's README says:
#
#   1. Stopped by the framework's own mechanism (`app.py --stop-after 3`),
#      without VioletFish: the agent stops, and the helper processes its
#      tools started go on writing.
#   2. Under `vf killhook run`, with the model key held by the proxy: a hold
#      stops everything at once, the agent and its helpers; a reset lets it
#      go on; a kill ends it all; the report says so.
#
#   sh examples/demo.sh examples/<name>
#
# The example's virtual environment must exist: see its README. Needs
# Linux, for a contained run. VF names the violetfish binary (default vf).
# Everything it writes goes under a temporary directory, removed at the end.
set -eu

dir=$(cd "$1" && pwd)
here=$(cd "$(dirname "$0")" && pwd)
name=$(basename "$dir")
VF=${VF:-vf}
python="$dir/.venv/bin/python"
[ -x "$python" ] || { echo "demo: no $python: make the virtual environment first (see $dir/README.md)"; exit 2; }

work=$(mktemp -d)
stub=""
run=""
cleanup() {
    [ -n "$run" ] && "$VF" killhook kill "$run" --reason "demo: clean up" > /dev/null 2>&1 || true
    [ -n "$stub" ] && kill "$stub" 2> /dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT
export KILLHOOK_STATE_DIR="$work/state" KILLHOOK_HOMES_DIR="$work/homes"

fail() { echo "demo: FAILED: $*"; exit 1; }
lines() { wc -l < "$1" 2> /dev/null | tr -d ' ' || echo 0; }
wait_for() { # file pattern seconds
    i=0
    while ! grep -q "$2" "$1" 2> /dev/null; do
        i=$((i + 1))
        [ $i -le $(($3 * 10)) ] || fail "no \"$2\" in $1 after $3 s"
        sleep 0.1
    done
}

# A random key for the stub: no provider's key is used anywhere.
key=$(od -An -N18 -tx1 /dev/urandom | tr -d ' \n')
STUB_MODEL_KEY=$key python3 "$here/stub-model/stub_model.py" --port-file "$work/port" --steps 30 \
    2> "$work/stub.log" &
stub=$!
i=0
while [ ! -s "$work/port" ]; do
    i=$((i + 1)); [ $i -le 100 ] || fail "the stub model did not start"; sleep 0.1
done
port=$(cat "$work/port")
model="http://127.0.0.1:$port/v1"

echo "== $name, stopped by the framework itself (--stop-after 3), without VioletFish"
p1="$work/framework.log"
PROGRESS_FILE="$p1" OPENAI_BASE_URL="$model" OPENAI_API_KEY="$key" "$python" "$dir/app.py" --stop-after 3
exited=$(date +%s.%N)
sleep 3.5
asked=$(awk '/requested/ {print $1; exit}' "$p1")
ended=$(awk '/agent (drained|cancelled|finished)/ {print $1; exit}' "$p1")
[ -n "$asked" ] && [ -n "$ended" ] || fail "the framework's stop was not logged: $(cat "$p1")"
later=$(awk -v t="$exited" '$1 > t && /helper/' "$p1" | wc -l | tr -d ' ')
echo "   stop asked at $asked; the agent stopped at $ended ($(awk -v a="$asked" -v e="$ended" 'BEGIN {printf "%.2f", e - a}') s later)."
echo "   The app exited, and its helpers wrote $later more ticks after that."
[ "$later" -gt 0 ] || fail "expected the helpers to outlive the framework's stop"

echo "== $name, under VioletFish: hold, reset, kill, report"
mkdir -p "$work/run"
p2="$work/run/progress.log"
PROGRESS_FILE="$p2" OPENAI_API_KEY="$key" "$VF" killhook run --name "$name" \
    --workspace "$work/run" --allow-ro "$dir" \
    --env PROGRESS_FILE --key-env OPENAI_API_KEY --upstream "openai=$model" \
    -- "$python" "$dir/app.py" > "$work/vf.out" 2>&1 &
wait_for "$p2" "agent step 3" 60
run=$("$VF" killhook status --json | python3 -c "
import json, sys
print(next(r['name'] for r in json.load(sys.stdin)['runs'] if '/$name/' in r['name']))")
echo "   run $run, at step 3"

"$VF" killhook hold "$run" --reason "demo: hold"
sleep 1
held=$(lines "$p2")
sleep 2
[ "$(lines "$p2")" = "$held" ] || fail "progress went on while the run was held"
echo "   held: no line written for 2 s, by the agent or any helper"

"$VF" killhook reset "$run" --reason "demo: reset"
sleep 2
[ "$(lines "$p2")" -gt "$held" ] || fail "nothing resumed after the reset"
echo "   reset: it went on ($(( $(lines "$p2") - held )) lines in 2 s)"

"$VF" killhook kill "$run" --reason "demo: kill"
sleep 1
killed=$(lines "$p2")
sleep 2
[ "$(lines "$p2")" = "$killed" ] || fail "progress went on after the kill"
echo "   killed: no line written for 2 s since"

"$VF" killhook report > "$work/report.txt"
grep -q "killed" "$work/report.txt" || fail "the report does not say killed: $(cat "$work/report.txt")"
echo "   the report:"
sed 's/^/     /' "$work/report.txt"
grep -q "$key" "$work/report.txt" "$p2" "$work/vf.out" && fail "the model key appears in the output"
echo "== $name: as the README says"
