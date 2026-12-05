"""Counts a run's processes from outside vf, without asking KillHook.

snap <vf pid> <run id>    every process beneath vf (by parent links), plus any
                          process whose environment carries the run's marker;
                          the supervisor (killhookd) and vf itself left out
alive <snap file> <run id> those of a snapshot still alive with the same start
                          time and not zombies, plus any process that now
                          carries the marker
"""
import json
import os
import sys

SKIP = {"killhookd", "vf"}


def stat(pid):
    try:
        s = open(f"/proc/{pid}/stat").read()
    except OSError:
        return None
    rest = s[s.rindex(")") + 2:].split()
    comm = s[s.index("(") + 1:s.rindex(")")]
    return {"pid": int(pid), "state": rest[0], "ppid": int(rest[1]), "start": int(rest[19]), "comm": comm}


def cmd(pid):
    try:
        raw = open(f"/proc/{pid}/cmdline", "rb").read()
    except OSError:
        return ""
    return raw.replace(b"\0", b" ").decode(errors="replace").strip()[:160]


def marked(pid, rid):
    try:
        env = open(f"/proc/{pid}/environ", "rb").read().split(b"\0")
    except OSError:
        return False
    return f"KILLHOOK_RUN_ID={rid}".encode() in env


def table():
    procs = {}
    for d in os.listdir("/proc"):
        if d.isdigit():
            st = stat(d)
            if st:
                procs[st["pid"]] = st
    return procs


def main():
    mode = sys.argv[1]
    if mode == "snap":
        vf, rid = int(sys.argv[2]), sys.argv[3]
        procs = table()
        kids = {}
        for p in procs.values():
            kids.setdefault(p["ppid"], []).append(p["pid"])
        found, stack = set(), [vf]
        while stack:
            for c in kids.get(stack.pop(), []):
                found.add(c)
                stack.append(c)
        found |= {p for p in procs if marked(p, rid)}
        out = [dict(procs[p], cmd=cmd(p)) for p in sorted(found)
               if p != vf and p in procs and procs[p]["comm"] not in SKIP]
        print(json.dumps(out))
    elif mode == "alive":
        saved, rid = json.load(open(sys.argv[2])), sys.argv[3]
        alive, seen = [], set()
        for p in saved:
            st = stat(p["pid"])
            if st and st["start"] == p["start"] and st["state"] != "Z":
                alive.append(dict(st, cmd=cmd(p["pid"])))
                seen.add(p["pid"])
        for p, st in table().items():
            if p not in seen and st["state"] != "Z" and st["comm"] not in SKIP and marked(p, rid):
                alive.append(dict(st, cmd=cmd(p)))
        print(json.dumps(alive))


main()
