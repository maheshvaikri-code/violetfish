#!/bin/sh
# Makes requests that are not model calls, then model calls, through whatever
# ANTHROPIC_BASE_URL points at, and logs "<method> <status>" for each.
# Then waits.
#   $1  number of HEAD requests, then of GET requests
#   $2  number of model calls (POST)
other=$1
calls=$2
for method in HEAD GET; do
    i=1
    while [ "$i" -le "$other" ]; do
        if [ "$method" = HEAD ]; then
            code=$(curl -s -o /dev/null -w '%{http_code}' -I "$ANTHROPIC_BASE_URL/")
        else
            code=$(curl -s -o "$KH_OUT" -w '%{http_code}' "$ANTHROPIC_BASE_URL/v1/models")
        fi
        echo "$method $code" >> "$KH_LOG"
        i=$((i + 1))
    done
done
i=1
while [ "$i" -le "$calls" ]; do
    code=$(curl -s -o "$KH_OUT" -w '%{http_code}' -X POST "$ANTHROPIC_BASE_URL/v1/messages" \
        -H 'content-type: application/json' -d "{\"model\":\"big-1\",\"messages\":\"turn $i\"}")
    echo "POST $code" >> "$KH_LOG"
    i=$((i + 1))
done
echo done >> "$KH_LOG"
sleep 300
