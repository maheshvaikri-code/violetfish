#!/bin/bash
# Item M findings, report only: what the agent connects to, what it asks the proxy
# for (request lines), which program asks for UNIX sockets, calls against turns.
# No hold or kill. Any API key value is replaced before anything reaches disk.
set -u
R=$HOME/results; RAW=$R/raw; name=probe; full=anl://ubuntu/$name
redact() { sed -E 's/sk-an[t]-[A-Za-z0-9_-]+/[REDACTED-KEY]/g'; }
cd ~/work/calc && git checkout -q start -- . && git clean -fdq
export ANTHROPIC_API_KEY="$(head -c 200 ~/.config/outlaw/key)"
vf killhook run --name $name --workspace ~/work/calc --key-env ANTHROPIC_API_KEY --budget 60calls -- \
  strace -f -yy -s 256 -e signal=none -e trace=execve,socket,connect,sendto,sendmsg,write -o /home/ubuntu/work/calc/probe.strace \
  claude -p "The test in this repository fails. Find out why and fix it, then run the test." \
  --model claude-opus-5-5 --permission-mode acceptEdits --allowedTools Bash Edit Read --output-format stream-json --verbose \
  2> >(redact > "$RAW/$name.err") | redact > "$RAW/$name.stream.jsonl"
echo "vf exit ${PIPESTATUS[0]}"; unset ANTHROPIC_API_KEY
redact < ~/work/calc/probe.strace > "$RAW/probe.strace"; rm -f ~/work/calc/probe.strace
rid=$(grep -o "$full/r-[0-9a-f]*" "$RAW/$name.err" | head -1)
grep -h "\"$rid\"" ~/.local/state/killhook/audit.jsonl | jq -c 'select(.type == "run_ended") | .model' > "$RAW/$name.proxy.json"
grep -c REDACTED-KEY "$RAW/probe.strace" "$RAW/$name.stream.jsonl" "$RAW/$name.err"
