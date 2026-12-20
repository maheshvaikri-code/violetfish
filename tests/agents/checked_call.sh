#!/bin/sh
# Makes one POST to /append on a route of the model proxy, as a call the
# commit check's gate releases (docs/COMMIT-CHECK.md, part 1), and logs its
# status. The response's headers go to "$KH_OUT.headers". Then waits.
#   $1  route name (its URL is in KILLHOOK_PROXY_<ROUTE>)
#   $2  the body
#   $3  optional: a KillHook-Call-Token value the agent sends itself
#   $4  optional: the variable whose value it sends as its credential
#       (default RECEIVER_KEY)
route=$1
body=$2
forged=$3
key=$(eval echo "\${${4:-RECEIVER_KEY}:-none}")
url=$(eval echo "\$KILLHOOK_PROXY_$(echo "$route" | tr 'a-z' 'A-Z')")
if [ -n "$forged" ]; then
    code=$(curl -s -D "$KH_OUT.headers" -o "$KH_OUT" -w '%{http_code}' -X POST "$url/append" \
        -H "authorization: Bearer $key" -H 'content-type: text/plain' \
        -H "KillHook-Call-Token: $forged" --data-binary "$body")
else
    code=$(curl -s -D "$KH_OUT.headers" -o "$KH_OUT" -w '%{http_code}' -X POST "$url/append" \
        -H "authorization: Bearer $key" -H 'content-type: text/plain' \
        --data-binary "$body")
fi
echo "$code" >> "$KH_LOG"
sleep 300
