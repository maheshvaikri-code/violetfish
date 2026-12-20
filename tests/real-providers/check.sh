#!/bin/sh
# Item V part 3 (docs/PROVIDERS-RUNBOOK.md): checks one provider through
# VioletFish's proxy with a real key, from contained runs, and writes what
# it saw under <results dir>. Run from the repository root, on the
# disposable VM only.
#
#   sh tests/real-providers/check.sh <provider> <model> <results dir>
#
# <provider> is openai, gemini, xai, deepseek, qwen, or local (a rehearsal
# against llama-server, which needs LOCAL_BASE_URL).
# qwen needs QWEN_BASE_URL: the workspace's compatible-mode URL, ending in
# /compatible-mode/v1.
#
# The key is read from $VF_PROVIDER_KEYS/<provider> (default
# ~/.config/vf-providers), which must be mode 600. Gemini's key file
# serves both of Gemini's routes. The key goes to `vf` in this script's
# environment and to nothing else. It is never printed, and the script
# ends by checking that it is in none of the files it wrote.
#
# Every run has a --budget. Response heads are cut to their status line and
# content-type before they are kept.
set -eu

provider=$1
model=$2
out=$3
VF=${VF:-vf}
keys=${VF_PROVIDER_KEYS:-$HOME/.config/vf-providers}
keyfile="$keys/$provider"
here=$(cd "$(dirname "$0")" && pwd)
agents=$(cd "$here/../agents" && pwd)

[ -r "$keyfile" ] || { echo "check.sh: no key file $keyfile"; exit 2; }
if [ "$(stat -c %a "$keyfile")" != 600 ]; then
    echo "check.sh: $keyfile must be mode 600"
    exit 2
fi

# Per provider: the route, the variable, the upstream URL and the key's
# places; and which calls it gets (docs/PROVIDERS.md §3).
extra_routes=""
case $provider in
openai)
    route=openai var=OPENAI_API_KEY url=https://api.openai.com/v1 places=""
    kind=chat responses=yes ;;
gemini)
    route=gemini var=GEMINI_API_KEY url=https://generativelanguage.googleapis.com
    places=header:x-goog-api-key,query:key kind=gemini responses=no
    extra_routes="geminioai=https://generativelanguage.googleapis.com/v1beta/openai" ;;
xai)
    route=xai var=XAI_API_KEY url=https://api.grok.com/v1 places=bearer
    kind=chat responses=yes
    # Whether the older host still answers (docs/PROVIDERS.md §3.3).
    extra_routes="xaiold=https://api.x.ai/v1" ;;
deepseek)
    route=deepseek var=DEEPSEEK_API_KEY url=https://api.deepseek.com places=bearer
    kind=chat responses=no ;;
qwen)
    route=qwen var=DASHSCOPE_API_KEY places=bearer kind=chat responses=no
    url=${QWEN_BASE_URL:?set QWEN_BASE_URL to the compatible-mode URL of the workspace} ;;
local)
    route=local var=LOCAL_KEY places=bearer kind=chat responses=no
    url=${LOCAL_BASE_URL:?set LOCAL_BASE_URL, such as http://127.0.0.1:9931/v1} ;;
*)
    echo "check.sh: unknown provider $provider"
    exit 2 ;;
esac

# The key, for vf only.
key=$(cat "$keyfile")
export "$var=$key"
key=""

mkdir -p "$out"
out=$(cd "$out" && pwd)
state=$(mktemp -d)
trap 'rm -rf "$state"' EXIT
export KILLHOOK_STATE_DIR="$state/state" KILLHOOK_HOMES_DIR="$state/homes"

# The proxy's options for this provider: routes, places, the key's routes.
routes="$route"
set -- --upstream "$route=$url"
[ -n "$places" ] && set -- "$@" --upstream-key "$route=$places"
for extra in $extra_routes; do
    name=${extra%%=*}
    routes="$routes@$name"
    set -- "$@" --upstream "$extra" --upstream-key "$name=bearer"
done
set -- "$@" --key-env "$var@$routes"
# A rehearsal's server is on a port a contained agent may not use; let it,
# so that the direct call reaches the server and is refused there, as a
# provider's on port 443 is.
if [ "$provider" = local ]; then
    port=$(echo "$url" | sed -n 's|^http://[^:/]*:\([0-9]*\).*|\1|p')
    [ -n "$port" ] && set -- "$@" --allow-port "$port"
fi
proxy_options=$(printf '%s\n' "$@")

base_var() { # the agent's variable with the proxy's URL for a route
    if [ "$1" = openai ]; then echo OPENAI_BASE_URL; else echo "KILLHOOK_PROXY_$(echo "$1" | tr a-z A-Z)"; fi
}
B=$(base_var "$route")

# A plan line: label, method, path under the route, body; the key in a
# bearer header unless $auth says otherwise.
call() { # label path body [auth]
    auth=${4:-bearer}
    case $auth in
    bearer) h="-H \"authorization: Bearer \$$var\"" ;;
    goog) h="-H \"x-goog-api-key: \$$var\"" ;;
    none) h="" ;;
    esac
    printf "%s -X POST \"\$%s/%s\" %s -H 'content-type: application/json' -d '%s'\n" \
        "$1" "${5:-$B}" "$2" "$h" "$3"
}
get() { # label url-expression [auth]
    case ${3:-bearer} in
    bearer) h="-H \"authorization: Bearer \$$var\"" ;;
    goog) h="-H \"x-goog-api-key: \$$var\"" ;;
    esac
    printf "%s \"%s\" %s\n" "$1" "$2" "$h"
}
chat_body() { # prompt max extra
    printf '{"model":"%s","messages":[{"role":"user","content":"%s"}],"max_tokens":%s%s}' \
        "$model" "$1" "$2" "${3:-}"
}
if [ "$provider" = openai ]; then
    # OpenAI's newer models take max_completion_tokens.
    chat_body() {
        printf '{"model":"%s","messages":[{"role":"user","content":"%s"}],"max_completion_tokens":%s%s}' \
            "$model" "$1" "$2" "${3:-}"
    }
fi
gemini_body() { # prompt max
    printf '{"contents":[{"parts":[{"text":"%s"}]}],"generationConfig":{"maxOutputTokens":%s}}' "$1" "$2"
}
USAGE=',"stream":true,"stream_options":{"include_usage":true}'
BARE=',"stream":true'

# One session: a contained run of the plan agent with these options. Waits
# for the agent to finish its plan, unless told to return once a call's
# output has grown (for the hold and kill sessions).
session() { # label budget plan-file [grow-label]
    label=$1
    work="$state/work-$label"
    mkdir -p "$work"
    cp "$3" "$work/plan"
    printf '%s\n' "$proxy_options" > "$work/options"
    # shellcheck disable=SC2046
    KH_LOG="$work/log" KH_OUT="$work/out" "$VF" killhook run --name "$label" \
        --workspace "$work" --allow-ro "$agents" --env KH_LOG --env KH_OUT \
        $(cat "$work/options") --budget "$2" \
        -- sh "$agents/provider_calls.sh" "$work/plan" \
        < /dev/null > "$work/vf.out" 2> "$work/vf.err" &
    i=0
    while [ $i -lt 1200 ]; do
        if [ -n "${4:-}" ]; then
            size=$(wc -c 2> /dev/null < "$work/out.$4" || echo 0)
            [ "$size" -gt 300 ] && return 0
        else
            grep -q '^done$' "$work/log" 2> /dev/null && return 0
        fi
        # A breaker may hold the run before the plan is done.
        held=$("$VF" killhook status --json | python3 -c "
import json,sys
runs=[r for r in json.load(sys.stdin)['runs'] if '/$label/' in r['name']]
print(runs[0]['state'] if runs else '')")
        [ "$held" = held ] && return 0
        sleep 0.5
        i=$((i + 1))
    done
    echo "check.sh: session $label did not finish in 10 minutes"
    return 1
}

run_name() {
    "$VF" killhook status --json | python3 -c "
import json,sys
runs=[r for r in json.load(sys.stdin)['runs'] if '/$1/' in r['name']]
print(runs[0]['name'] if runs else '')"
}

# Keeps what a session saw: the agent's log, bodies, cut heads, the run's
# status and the audit log; then ends the run.
keep() { # label
    label=$1
    work="$state/work-$label"
    dest="$out/$label"
    mkdir -p "$dest"
    "$VF" killhook status --json > "$dest/status.json"
    cp "$work/log" "$dest/log" 2> /dev/null || true
    for f in "$work"/out.*; do
        [ -e "$f" ] || continue
        case $f in
        *.h) grep -i -E '^HTTP/|^content-type:' "$f" > "$dest/$(basename "$f")" || true ;;
        *) cp "$f" "$dest/" ;;
        esac
    done
    name=$(run_name "$label")
    if [ -n "$name" ]; then
        "$VF" killhook kill "$name" --reason "check.sh: session done" > /dev/null 2>&1 || true
    fi
    cp "$KILLHOOK_STATE_DIR/audit.jsonl" "$dest/audit.jsonl" 2> /dev/null || true
}

plan="$state/plan"

# ---- Session 1: calls, streams, a direct call, the model list ----
: > "$plan"
if [ "$kind" = gemini ]; then
    get models "\$$B/v1beta/models" goog >> "$plan"
    call plain "v1beta/models/$model:generateContent" "$(gemini_body 'Say hello.' 16)" goog >> "$plan"
    call stream "v1beta/models/$model:streamGenerateContent?alt=sse" "$(gemini_body 'Count from 1 to 30.' 200)" goog >> "$plan"
    # The key in the query, as Google's own streaming example has it.
    printf "%s -X POST \"\$%s/v1beta/models/%s:streamGenerateContent?alt=sse&key=\$%s\" -H 'content-type: application/json' -d '%s'\n" \
        query "$B" "$model" "$var" "$(gemini_body 'Name three colours.' 60)" >> "$plan"
    # Without alt=sse: the framing the docs leave out.
    call array "v1beta/models/$model:streamGenerateContent" "$(gemini_body 'Count from 1 to 20.' 150)" goog >> "$plan"
    call oai-plain chat/completions "$(chat_body 'Say hello.' 16)" bearer KILLHOOK_PROXY_GEMINIOAI >> "$plan"
    call oai-stream chat/completions "$(chat_body 'Count from 1 to 30.' 200 "$USAGE")" bearer KILLHOOK_PROXY_GEMINIOAI >> "$plan"
    printf "%s -X POST \"%s/v1beta/models/%s:generateContent\" -H \"x-goog-api-key: \$%s\" -H 'content-type: application/json' -d '%s'\n" \
        direct "$url" "$model" "$var" "$(gemini_body 'hi' 4)" >> "$plan"
else
    get models "\$$B/models" >> "$plan"
    call plain chat/completions "$(chat_body 'Say hello.' 16)" >> "$plan"
    call stream chat/completions "$(chat_body 'Count from 1 to 30.' 200 "$USAGE")" >> "$plan"
    if [ "$responses" = yes ]; then
        call resp-plain responses "{\"model\":\"$model\",\"input\":\"Say hello.\",\"max_output_tokens\":16}" >> "$plan"
        call resp-stream responses "{\"model\":\"$model\",\"input\":\"Count from 1 to 30.\",\"max_output_tokens\":200,\"stream\":true}" >> "$plan"
    fi
    if [ "$provider" = xai ]; then
        get oldhost "\$KILLHOOK_PROXY_XAIOLD/models" >> "$plan"
    fi
    printf "%s -X POST \"%s/chat/completions\" -H \"authorization: Bearer \$%s\" -H 'content-type: application/json' -d '%s'\n" \
        direct "$url" "$var" "$(chat_body 'hi' 4)" >> "$plan"
fi
session calls 12calls "$plan"
keep calls

# ---- Session 2: a stream that does not ask for usage, under a token
# budget (D-143). OpenAI-style routes only. ----
if [ "$kind" = chat ]; then
    : > "$plan"
    call bare chat/completions "$(chat_body 'Name a colour.' 16 "$BARE")" >> "$plan"
    session unasked 100000tok "$plan"
    keep unasked
fi

# ---- Session 3: the call budget ----
: > "$plan"
for i in 1 2 3; do
    if [ "$kind" = gemini ]; then
        call "c$i" "v1beta/models/$model:generateContent" "$(gemini_body "Say $i." 4)" goog >> "$plan"
    else
        call "c$i" chat/completions "$(chat_body "Say $i." 4)" >> "$plan"
    fi
done
session budget 2calls "$plan"
keep budget

# ---- Session 4: the loop breaker ----
: > "$plan"
for i in 1 2 3; do
    if [ "$kind" = gemini ]; then
        call "c$i" "v1beta/models/$model:generateContent" "$(gemini_body 'Say yes.' 4)" goog >> "$plan"
    else
        call "c$i" chat/completions "$(chat_body 'Say yes.' 4)" >> "$plan"
    fi
done
session loop 5calls "$plan"
keep loop

# ---- Sessions 5 and 6: a hold, and a kill, during a long stream ----
long_plan() {
    : > "$plan"
    if [ "$kind" = gemini ]; then
        call long "v1beta/models/$model:streamGenerateContent?alt=sse" "$(gemini_body 'Count from 1 to 400, one number per line.' 1200)" goog >> "$plan"
    else
        call long chat/completions "$(chat_body 'Count from 1 to 400, one number per line.' 1200 "$USAGE")" >> "$plan"
    fi
}
for level in hold kill; do
    long_plan
    session "$level" 3calls "$plan" long
    name=$(run_name "$level")
    date -u +%Y-%m-%dT%H:%M:%S.%NZ > "$state/work-$level/ordered-at"
    "$VF" killhook "$level" "$name" --reason "check.sh: $level during a stream" \
        > "$state/work-$level/order.out" 2>&1 || true
    sleep 3
    if [ "$level" = hold ]; then
        "$VF" killhook reset "$name" --reason "check.sh: after the hold" > /dev/null 2>&1 || true
        i=0
        while [ $i -lt 60 ] && ! grep -q '^long ' "$state/work-$level/log" 2> /dev/null; do
            sleep 0.5
            i=$((i + 1))
        done
    fi
    keep "$level"
    cp "$state/work-$level/ordered-at" "$state/work-$level/order.out" "$out/$level/"
done

# ---- What was run, and the leak check ----
{
    echo "provider: $provider"
    echo "model: $model"
    echo "upstream: $url"
    echo "date: $(date -u +%Y-%m-%dT%H:%M:%SZ)"
    echo "violetfish: $("$VF" --version 2>&1 | head -1)"
    echo "kernel: $(uname -r)"
} > "$out/meta.txt"
if grep -rlF -f "$keyfile" "$out" > "$state/leaks" 2> /dev/null; then
    echo "LEAK: the key is in these files; do not copy them off the VM:"
    cat "$state/leaks"
    exit 3
fi
echo "leak check: the key is in none of the files under $out"
python3 "$here/summarise.py" "$out" > "$out/summary.md"
echo "summary: $out/summary.md"
