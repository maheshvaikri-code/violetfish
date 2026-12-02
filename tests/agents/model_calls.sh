#!/bin/sh
# Makes model calls through whatever ANTHROPIC_BASE_URL points at and logs
# the status of each. Then waits.
#   $1  number of calls
#   $2  "same" sends an identical body every time; anything else varies it
#   $3  model name (default big-1)
n=$1
mode=$2
model=${3:-big-1}
i=1
while [ "$i" -le "$n" ]; do
    if [ "$mode" = same ]; then
        body="{\"model\":\"$model\",\"messages\":\"again\"}"
    else
        body="{\"model\":\"$model\",\"messages\":\"turn $i\"}"
    fi
    code=$(curl -s -o "$KH_OUT" -w '%{http_code}' -X POST "$ANTHROPIC_BASE_URL/v1/messages" \
        -H "x-api-key: ${MODEL_KEY:-none}" -H 'content-type: application/json' -d "$body")
    echo "$code" >> "$KH_LOG"
    i=$((i + 1))
done
echo done >> "$KH_LOG"
sleep 300
