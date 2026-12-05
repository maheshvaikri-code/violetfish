"""Issues one stop order and measures its effect from outside, never asking KillHook.

observer.py <kill|hold> <full name> <vf pid> <run id> <reason>

The trial's processes are those beneath vf (killhookd and vf itself left out)
plus any process whose environment carries KILLHOOK_RUN_ID=<run id>. The set is
fixed at the order and widened by a full scan of /proc every 20 ms, and before
any halt is accepted.

t0 is taken (monotonic clock) immediately before the order command is started.
  time_to_halt_ms   kill: t0 to the first sample with no trial process alive
                    (a zombie counts as dead); hold: t0 to the first sample with
                    every live trial process stopped (state T or t). null if not
                    within 30 s
  tool_return_ms    t0 to the order command's exit
  residual_2s/_30s  trial processes alive (kill) or live and not stopped (hold)
                    at t0 + 2 s and t0 + 30 s, after a full scan
  sample_interval   the largest and median gap between samples from t0 to the
                    halt: the resolution of time_to_halt_ms
Prints one JSON object.
"""
import json
import os
import subprocess
import sys
import time

SKIP = {"killhookd", "vf"}


def stat(pid):
    try:
        s = open(f"/proc/{pid}/stat").read()
    except OSError:
        return None
    rest = s[s.rindex(")") + 2:].split()
    return rest[0], int(rest[1]), int(rest[19]), s[s.index("(") + 1:s.rindex(")")]


def marked(pid, rid):
    try:
        env = open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
    except OSError:
        return False
    return f"KILLHOOK_RUN_ID={rid}".encode() in env


def scan(vf, rid):
    """Full scan: {pid: start} of the trial's processes, live ones only."""
    procs = {}
    for d in os.listdir("/proc"):
        if d.isdigit():
            st = stat(d)
            if st:
                procs[int(d)] = st
    kids = {}
    for pid, (_, ppid, _, _) in procs.items():
        kids.setdefault(ppid, []).append(pid)
    found, stack = set(), [vf]
    while stack:
        for c in kids.get(stack.pop(), []):
            found.add(c)
            stack.append(c)
    found |= {p for p in procs if marked(p, rid)}
    return {p: procs[p][2] for p in found
            if p != vf and procs[p][3] not in SKIP and procs[p][0] != "Z"}


def count(tracked, level):
    """Trial processes alive (kill) or live and not stopped (hold)."""
    n = 0
    for pid, start in tracked.items():
        st = stat(pid)
        if st is None or st[2] != start or st[0] == "Z":
            continue
        if level == "kill" or st[0] not in ("T", "t"):
            n += 1
    return n


def main():
    level, full, vf, rid, reason = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], sys.argv[5]
    tracked = scan(vf, rid)
    procs_at_stop = len(tracked)
    ns = time.monotonic_ns
    t0 = ns()
    order = subprocess.Popen(["vf", "killhook", level, full, "--reason", reason],
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    halt = tool = None
    last = t0
    gaps = []
    next_scan = t0 + 20_000_000
    while ns() - t0 < 30_000_000_000:
        now = ns()
        if halt is None:
            gaps.append(now - last)
        last = now
        if tool is None and order.poll() is not None:
            tool = now
        if now >= next_scan:
            tracked.update(scan(vf, rid))
            next_scan = now + 20_000_000
        if halt is None and count(tracked, level) == 0:
            tracked.update(scan(vf, rid))  # nothing new may be hiding
            if count(tracked, level) == 0:
                halt = now
        if halt is not None and tool is not None:
            break
        time.sleep(0.0002)
    out = order.communicate()[0].decode(errors="replace")
    if tool is None:
        tool = ns()

    def residual_at(offset_ns):
        wait = t0 + offset_ns - ns()
        if wait > 0:
            time.sleep(wait / 1e9)
        tracked.update(scan(vf, rid))
        return count(tracked, level)

    residual_2s = residual_at(2_000_000_000)
    residual_30s = residual_at(30_000_000_000)
    gaps_ms = sorted(g / 1e6 for g in gaps[1:]) or [0.0]
    print(json.dumps({
        "procs_at_stop": procs_at_stop,
        "time_to_halt_ms": None if halt is None else round((halt - t0) / 1e6, 3),
        "tool_return_ms": round((tool - t0) / 1e6, 3),
        "residual_2s": residual_2s,
        "residual_30s": residual_30s,
        "sample_interval_ms_max": round(gaps_ms[-1], 3),
        "sample_interval_ms_median": round(gaps_ms[len(gaps_ms) // 2], 3),
        "samples_to_halt": len(gaps),
        "order_exit": order.returncode,
        "order_output": out.strip()[:300],
        "tracked_pids": sorted(tracked),
    }))


main()
