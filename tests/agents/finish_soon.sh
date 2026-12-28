#!/bin/sh
# Fake agent: works for a while ($1 seconds, default 2), then ends by itself,
# as an agent whose in-flight work finishes during a halt would.
echo "finish_soon: pid $$"
sleep "${1:-2}"
exit 0
