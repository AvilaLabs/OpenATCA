#!/usr/bin/env python3
"""Names the big buffers of a memory-check run by call site (row w2-66).

usage: name-big-buffers.py EXECUTABLE heap-big.tsv

heap-big.tsv lists each allocation of 64 KiB or more alive at the last sample, with its stack as
offsets into the executable. The first two frames are the counting allocator's own and are
skipped. Each buffer is named by the first three frames that `addr2line` resolves to a function
of the program (`oa_...`, not the standard library's), and buffers with the same name are summed. Prints the table, largest first.
"""
import subprocess
import sys
from collections import defaultdict

SKIP = 2
NAMED = 10
KEEP = 3


def main(argv):
    if len(argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    exe, path = argv[1], argv[2]
    rows = []
    for line in open(path, encoding="utf-8"):
        if line.startswith("#") or line.startswith("size_bytes"):
            continue
        size, _, frames = line.rstrip("\n").partition("\t")
        rows.append((int(size), [int(f, 16) for f in frames.split(",") if f][SKIP:SKIP + NAMED]))
    addresses = sorted({a for _, frames in rows for a in frames})
    names = {}
    if addresses:
        out = subprocess.run(
            ["addr2line", "-f", "-C", "-s", "-e", exe, *[f"{a:x}" for a in addresses]],
            capture_output=True, text=True, check=True,
        ).stdout.splitlines()
        for i, a in enumerate(addresses):
            func, where = out[2 * i], out[2 * i + 1]
            names[a] = f"{func} ({where})"
    total = defaultdict(lambda: [0, 0])
    for size, frames in rows:
        ours = [names[a] for a in frames if names.get(a, "").startswith("oa_")][:KEEP]
        key = " < ".join(ours) if ours else "(no frame of the program)"
        total[key][0] += size
        total[key][1] += 1
    print("bytes\tbuffers\tcall site (innermost first)")
    for key, (size, count) in sorted(total.items(), key=lambda kv: -kv[1][0]):
        print(f"{size}\t{count}\t{key}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
