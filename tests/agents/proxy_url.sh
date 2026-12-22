#!/bin/sh
# Writes the model proxy's address and the run's name to "$KH_OUT", one per
# line, so that a test can send calls through the run's gate itself and
# time them (item X2, docs/THROTTLE.md). Then waits.
printf '%s\n%s\n' "$KILLHOOK_PROXY_URL" "$KILLHOOK_NAME" > "$KH_OUT.tmp" && mv "$KH_OUT.tmp" "$KH_OUT"
sleep 600
