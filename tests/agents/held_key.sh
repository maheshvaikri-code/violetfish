#!/bin/sh
# A contained agent whose provider key is held by the proxy. It logs the key
# it was given, makes one model call with it, tries to read the key from its
# supervisor's environment, then waits.
#   $1  route to call: anthropic or openai
#   $2  value to send instead of $MODEL_KEY (optional)
key=${2:-$MODEL_KEY}
echo "env: $MODEL_KEY" >> "$KH_LOG"
body='{"model":"big-1","messages":"held"}'
if [ "$1" = openai ]; then
    code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$OPENAI_BASE_URL/v1/chat/completions" \
        -H "authorization: Bearer $key" -H 'content-type: application/json' -d "$body")
else
    code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$ANTHROPIC_BASE_URL/v1/messages" \
        -H "x-api-key: $key" -H 'content-type: application/json' -d "$body")
fi
echo "call: $code" >> "$KH_LOG"
if cat "/proc/$PPID/environ" > /dev/null 2>&1; then
    echo "environ: read" >> "$KH_LOG"
else
    echo "environ: denied" >> "$KH_LOG"
fi
echo "supervisor: $PPID" >> "$KH_LOG"
# A process the agent starts, to show what it inherits.
sleep 300 &
echo "agent: $$ child: $!" >> "$KH_LOG"
echo done >> "$KH_LOG"
sleep 300
