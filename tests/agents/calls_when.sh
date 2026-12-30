#!/bin/sh
# Fake agent: waits until the file $1 exists, then makes $2 model calls
# through whatever ANTHROPIC_BASE_URL points at, each with a body of its
# own, as model_calls.sh does. Then waits.
while [ ! -e "$1" ]; do sleep 0.05; done
exec sh "$(dirname "$0")/model_calls.sh" "$2" vary
