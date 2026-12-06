#!/usr/bin/env python3
"""Resolve and check the allocation sites of oa-whole-alloc-check (row w2-40, OA-REG-081).

usage: alloc_sites.py EXE OUTPUT [--list FILE] [--write-list FILE] [--top N]

OUTPUT is the standard output of `oa-whole-alloc-check`: one JSON line and one `site` line per
distinct allocating stack, each with its return addresses as offsets into EXE. The offsets are
resolved with `addr2line` (inline frames included). A site is named by its innermost frame that is
workspace code (the crate names that start with `oa_`), skipping the allocator hook, the standard
library and the allocation machinery; the same name from different stacks is one site.

Without --list the report is printed. With --list FILE (lines `name<TAB>max calls`, `#` comments)
the exit code is 1 when a site is not in the list or has more calls than its line allows, or when
the run's own status is not COUNTED, so a new allocating site fails the check. --write-list
prints a list from the run, for a person to review and commit.
"""
import json
import re
import subprocess
import sys

SKIP = (
    "oa_whole_alloc_check::", "<oa_whole_alloc_check", "alloc::", "<alloc::", "core::", "<core::",
    "std::", "<std::", "__rust_", "__rg_", "__rdl_", "backtrace", "malloc", "realloc", "calloc",
    "hashbrown::", "<hashbrown", "_start", "__libc", "main", "??", "_int_", "sysmalloc",
)
HASH = re.compile(r"::h[0-9a-f]{16}$")


def parse_output(text):
    """The summary dict and the sites, each (calls, bytes, [offsets])."""
    summary, sites = None, []
    for line in text.splitlines():
        if line.startswith("{"):
            summary = json.loads(line)
        elif line.startswith("site "):
            f = dict(part.split("=", 1) for part in line.split()[1:])
            offsets = [int(x, 16) for x in f["frames"].split(",") if x]
            sites.append((int(f["calls"]), int(f["bytes"]), offsets))
    return summary, sites


def addr2line(exe, offsets):
    """Frames per offset: a list of (function, file:line), innermost first. Return addresses lie
    one past the call, so the lookup is made one byte earlier."""
    unique = sorted(set(o - 1 for o in offsets if o))
    if not unique:
        return {}
    out = subprocess.run(
        ["addr2line", "-a", "-f", "-i", "-C", "-e", exe],
        input="\n".join(f"{a:x}" for a in unique) + "\n",
        capture_output=True, text=True, check=True,
    ).stdout.splitlines()
    table, current = {}, None
    i = 0
    while i < len(out):
        if out[i].startswith("0x"):
            current = int(out[i], 16)
            table[current] = []
            i += 1
        else:
            table[current].append((HASH.sub("", out[i]), out[i + 1] if i + 1 < len(out) else ""))
            i += 2
    return {a + 1: frames for a, frames in table.items()}


def owner(frames_by_offset, offsets):
    """The site's name, file:line and the next workspace frame outward (its caller)."""
    chain = []
    for o in offsets:
        chain.extend(frames_by_offset.get(o, []))
    mine = [f for f in chain if "oa_" in f[0] and not f[0].startswith(SKIP)]
    if not mine:
        return "(unattributed)", " <- ".join(f[0] for f in chain[:8]), ""
    caller = mine[1][0] if len(mine) > 1 else ""
    return mine[0][0], mine[0][1], caller


def resolve(exe, text, resolver=addr2line):
    summary, sites = parse_output(text)
    frames = resolver(exe, [o for _, _, offs in sites for o in offs])
    by_name = {}
    for calls, size, offsets in sites:
        name, where, caller = owner(frames, offsets)
        e = by_name.setdefault(name, {"calls": 0, "bytes": 0, "where": where, "caller": caller})
        e["calls"] += calls
        e["bytes"] += size
    return summary, by_name


def read_list(path):
    limits = {}
    for line in open(path, encoding="utf-8"):
        line = line.strip()
        if line and not line.startswith("#"):
            name, calls = line.rsplit("\t", 1)
            limits[name] = int(calls)
    return limits


def check(summary, by_name, limits):
    errors = []
    if summary is None or summary.get("status") != "COUNTED":
        errors.append(f"run status {summary and summary.get('status')}")
    elif summary.get("lost_sites"):
        errors.append(f"{summary['lost_sites']} allocations fell outside the site table")
    for name, e in sorted(by_name.items()):
        if name not in limits:
            errors.append(f"new allocating site {name} ({e['calls']} calls, {e['where']})")
        elif e["calls"] > limits[name]:
            errors.append(f"site {name} made {e['calls']} calls, the list allows {limits[name]}")
    return errors


def main(argv):
    args = argv[1:]
    exe, output = args[0], args[1]
    opt = {k: args[i + 1] for i, k in enumerate(args) if k.startswith("--") and i + 1 < len(args)}
    summary, by_name = resolve(exe, open(output, encoding="utf-8").read())
    if "--write-list" in opt:
        with open(opt["--write-list"], "w", encoding="utf-8") as f:
            for name, e in sorted(by_name.items()):
                f.write(f"{name}\t{e['calls']}\n")
    print(json.dumps(summary))
    seconds = max((summary or {}).get("seconds", 1), 1)
    top = int(opt.get("--top", 60))
    print(f"{'calls':>10} {'per s':>9} {'bytes':>13}  site (file:line; called from)")
    for name, e in sorted(by_name.items(), key=lambda kv: -kv[1]["calls"])[:top]:
        print(f"{e['calls']:>10} {e['calls'] / seconds:>9.2f} {e['bytes']:>13}  {name} ({e['where']}; {e['caller']})")
    if "--list" in opt:
        errors = check(summary, by_name, read_list(opt["--list"]))
        for e in errors:
            print("FAIL:", e)
        return 1 if errors else 0
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
