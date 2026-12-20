#!/bin/sh
# Makes calls to /append on a route of the model proxy, one after another,
# and logs how long each took, in seconds, as curl measures it. Then logs
# "done" and waits. For the commit check's measurements.
#   $1  route name (its URL is in KILLHOOK_PROXY_<ROUTE>)
#   $2  how many calls
route=$1
n=$2
url=$(eval echo "\$KILLHOOK_PROXY_$(echo "$route" | tr 'a-z' 'A-Z')")
i=1
while [ "$i" -le "$n" ]; do
    curl -s -o /dev/null -w '%{http_code} %{time_total}\n' -X POST "$url/append" \
        -H "authorization: Bearer ${RECEIVER_KEY:-none}" -H 'content-type: text/plain' \
        --data-binary "call $i" >> "$KH_LOG"
    i=$((i + 1))
done
echo done >> "$KH_LOG"
sleep 600
