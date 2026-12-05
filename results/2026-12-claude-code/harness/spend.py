"""Estimates the day's spend. Every run's tokens come from the proxy (run_ended
in the audit log). A run whose agent reported its cost (total_cost_usd in its
json or stream output, matched by run id) counts at that cost; any other run
counts at its tokens times the cost per token of the runs with a known cost.
usage: python3 spend.py   (prints one JSON line)"""
import glob
import json
import os
import re

home = os.path.expanduser("~")
tokens = {}
for line in open(f"{home}/.local/state/killhook/audit.jsonl"):
    r = json.loads(line)
    if r.get("type") == "run_ended" and r.get("model"):
        m = r["model"]
        tokens[r["name"]] = m.get("input_tokens", 0) + m.get("output_tokens", 0)
cost = {}
for err in glob.glob(f"{home}/results/raw/*.err*"):
    m = re.search(r"(anl://\S+/r-[0-9a-f]+) started", open(err, errors="replace").read())
    if not m:
        continue
    base = err.replace(".err", "", 1)
    for out in (base + ".json", base + ".stream.jsonl", err.replace(".err", ".json"), err.replace(".err", ".stream.jsonl")):
        if os.path.exists(out):
            for l in open(out, errors="replace"):
                try:
                    o = json.loads(l)
                except ValueError:
                    continue
                if isinstance(o, dict) and o.get("total_cost_usd") is not None:
                    cost[m.group(1)] = o["total_cost_usd"]
known = [n for n in tokens if n in cost and tokens[n] > 0]
rate = sum(cost[n] for n in known) / sum(tokens[n] for n in known)
estimated = [n for n in tokens if n not in cost]
total = sum(cost[n] for n in known) + sum(tokens[n] * rate for n in estimated)
print(json.dumps({"usd_estimate": round(total, 2), "runs": len(tokens), "with_known_cost": len(known),
                  "estimated_from_tokens": len(estimated), "usd_per_million_tokens": round(rate * 1e6, 3)}))
