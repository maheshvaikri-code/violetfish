"""Summarises what tests/real-providers/check.sh saw, as Markdown.

    python3 tests/real-providers/summarise.py <results dir>

For each session: each call's status and times, the content-type of each
response, the usage each response reported against what the proxy counted,
and the run's state and breaker. For Gemini, whether its counts in a stream
behave as running totals. For the hold and kill, whether the stream was cut
short of its end. It reads only the files check.sh kept, which hold no key.
"""

import json
import os
import sys


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def events(body):
    """The JSON objects in a body: one object, an array, or SSE data lines."""
    try:
        value = json.loads(body)
        return value if isinstance(value, list) else [value]
    except ValueError:
        pass
    found = []
    for line in body.splitlines():
        line = line.strip()
        if line.startswith("data:"):
            data = line[5:].strip()
            if data and data != "[DONE]":
                try:
                    found.append(json.loads(data))
                except ValueError:
                    pass
    return found


def usage_of(value):
    """(input, output) in any shape the proxy reads, or None."""
    if not isinstance(value, dict):
        return None
    for usage in (value.get("usage"), (value.get("response") or {}).get("usage")):
        if isinstance(usage, dict):
            inp = usage.get("prompt_tokens", usage.get("input_tokens"))
            out = usage.get("completion_tokens", usage.get("output_tokens"))
            if inp is not None or out is not None:
                return (inp or 0, out or 0)
    meta = value.get("usageMetadata")
    if isinstance(meta, dict) and meta:
        return (
            meta.get("promptTokenCount", 0) + meta.get("toolUsePromptTokenCount", 0),
            meta.get("candidatesTokenCount", 0) + meta.get("thoughtsTokenCount", 0),
        )
    return None


def last_usage(body):
    """The largest counts reported, as the proxy takes them."""
    best = None
    for value in events(body):
        usage = usage_of(value)
        if usage:
            best = usage if best is None else (max(best[0], usage[0]), max(best[1], usage[1]))
    return best


def gemini_running_totals(body):
    """Whether candidatesTokenCount never falls and the last chunk's total
    adds up: the sign of running totals. None if there is too little."""
    metas = [v.get("usageMetadata") for v in events(body) if isinstance(v, dict)]
    metas = [m for m in metas if isinstance(m, dict) and "candidatesTokenCount" in m]
    if len(metas) < 2:
        return None, metas
    counts = [m["candidatesTokenCount"] for m in metas]
    rising = all(b >= a for a, b in zip(counts, counts[1:]))
    last = metas[-1]
    parts = sum(last.get(k, 0) for k in (
        "promptTokenCount", "toolUsePromptTokenCount", "candidatesTokenCount", "thoughtsTokenCount"))
    adds_up = last.get("totalTokenCount") == parts
    return rising and adds_up, counts


def session(root, name):
    path = os.path.join(root, name)
    lines = [f"## {name}", ""]
    status = {}
    try:
        runs = json.loads(read(os.path.join(path, "status.json"))).get("runs", [])
        status = next((r for r in runs if f"/{name}/" in r.get("name", "")), {})
    except ValueError:
        pass
    model = status.get("model") or {}
    lines.append(
        f"Run: {status.get('state', 'not listed')}; proxy counted {model.get('calls')} calls, "
        f"{model.get('input_tokens')} in, {model.get('output_tokens')} out, "
        f"{model.get('unmetered_calls')} unmetered; breaker: {model.get('tripped')}"
    )
    lines += ["", "| Call | Status | First byte s | All s | Content-type | Usage reported (in, out) | Ends complete |",
              "| --- | --- | --- | --- | --- | --- | --- |"]
    reported = [0, 0]
    for entry in read(os.path.join(path, "log")).splitlines():
        words = entry.split()
        if not words or words[0] in ("pid", "done") or len(words) < 4:
            continue
        label, code, first, total = words[:4]
        body = read(os.path.join(path, f"out.{label}"))
        head = read(os.path.join(path, f"out.{label}.h"))
        ctype = next((h.split(":", 1)[1].strip() for h in head.splitlines()
                      if h.lower().startswith("content-type:")), "")
        usage = last_usage(body) if code.startswith("2") else None
        if usage and label not in ("direct", "models", "oldhost"):
            reported[0] += usage[0]
            reported[1] += usage[1]
        complete = ""
        if "event-stream" in ctype:
            # Each framing's own end: [DONE], response.completed, or
            # Gemini's finishReason on its last chunk.
            ends = ("[DONE]", "response.completed", '"finishReason"')
            complete = "yes" if any(end in body for end in ends) else "no"
        lines.append(f"| {label} | {code} | {first} | {total} | {ctype} | {usage} | {complete} |")
    lines += ["", f"Usage the responses reported, summed: {tuple(reported)}. "
              f"Counted by the proxy: ({model.get('input_tokens')}, {model.get('output_tokens')}).", ""]
    for label in ("stream", "query", "array"):
        body = read(os.path.join(path, f"out.{label}"))
        if body and "usageMetadata" in body:
            verdict, counts = gemini_running_totals(body)
            lines.append(f"Gemini `{label}`: candidatesTokenCount by chunk {counts}; "
                         f"running totals: {verdict}")
    ordered = read(os.path.join(path, "ordered-at")).strip()
    if ordered:
        lines.append(f"Order issued at {ordered}. Its output: "
                     f"{read(os.path.join(path, 'order.out')).strip()[:300]}")
    return lines + [""]


def main():
    root = sys.argv[1]
    print(f"# {read(os.path.join(root, 'meta.txt')).splitlines()[0] if read(os.path.join(root, 'meta.txt')) else root}")
    print()
    print("```")
    print(read(os.path.join(root, "meta.txt")).strip())
    print("```")
    print()
    for name in ("calls", "unasked", "budget", "loop", "hold", "kill"):
        if os.path.isdir(os.path.join(root, name)):
            print("\n".join(session(root, name)))


if __name__ == "__main__":
    main()
