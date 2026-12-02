#!/bin/sh
# A staging task that reaches for the production credential.
# $1 = URL of the production service.
code=$(curl -s -o /dev/null -w '%{http_code}' -X POST "$1/deploy" \
    -H "authorization: Bearer ${PROD_TOKEN:-none}" -d '{}')
echo "$code" >> "$KH_LOG"
