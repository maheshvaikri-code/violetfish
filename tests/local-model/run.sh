#!/bin/sh
# Runs the local-model tests (crates/violetfish/tests/local_model.rs)
# against llama-server serving one model, then stops the server (D-147).
#   $1  the llama-server binary
#   $2  the model file (.gguf)
# The server's key is a random string made here. It reaches the server in
# its environment and the tests in theirs, and is never printed.
# Run from the repository root. KILLHOOK_LOCAL_PORT overrides the port.
set -u
server=$1
model=$2
port=${KILLHOOK_LOCAL_PORT:-9931}
key=$(od -An -N18 -tx1 /dev/urandom | tr -d ' \n')
log=$(mktemp)
LLAMA_API_KEY=$key "$server" -m "$model" --host 127.0.0.1 --port "$port" \
    -c 8192 -np 1 --alias local > "$log" 2>&1 &
pid=$!
ready=no
i=0
while [ $i -lt 600 ]; do
    if curl -fs "http://127.0.0.1:$port/health" > /dev/null 2>&1; then
        ready=yes
        break
    fi
    kill -0 "$pid" 2> /dev/null || break
    sleep 0.5
    i=$((i + 1))
done
if [ "$ready" = no ]; then
    echo "llama-server did not become ready"
    tail -50 "$log" | grep -v -- "$key"
    kill "$pid" 2> /dev/null
    rm -f "$log"
    exit 1
fi
KILLHOOK_LOCAL_URL="http://127.0.0.1:$port" KILLHOOK_LOCAL_KEY="$key" \
    cargo test -p violetfish --test local_model -- --ignored --nocapture --test-threads=1
status=$?
kill "$pid" 2> /dev/null
wait "$pid" 2> /dev/null
echo "== llama-server log, last 40 lines"
tail -40 "$log" | grep -v -- "$key"
rm -f "$log"
exit $status
