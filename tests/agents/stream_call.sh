#!/bin/sh
# Reads a streamed model response and logs when each line arrived, in
# nanoseconds (perl, so it works on macOS too), to show whether the stream was passed through as it came.
curl -sN -X POST "$ANTHROPIC_BASE_URL/v1/stream" -H 'content-type: application/json' \
    -d '{"model":"big-1","stream":true}' |
    perl -MTime::HiRes=time -ne 'BEGIN { $| = 1 } printf "%d %s", time() * 1e9, $_' >> "$KH_LOG"
echo done >> "$KH_LOG"
sleep 300
