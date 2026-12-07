#!/usr/bin/env python3
"""Fail when the frame compute p99 of a regional-scale-load report is over a limit.

usage: check_frame_p99.py REPORT LIMIT_MS

Reads the "frame compute ms" row of REPORT (stdout of regional-scale-load), prints the p99 and the
limit, and exits 1 when the p99 is over the limit or the row is missing (row w2-38).
"""
import re
import sys
from pathlib import Path


def frame_p99_ms(text):
    """The p99 in ms of the 'frame compute ms' row, or None when the report has no such row."""
    m = re.search(r"^\s*frame compute ms\s+p50 [\d.]+\s+p99 ([\d.]+)\s+max [\d.]+\s*$", text, re.MULTILINE)
    return float(m.group(1)) if m else None


def main(argv):
    p99 = frame_p99_ms(Path(argv[1]).read_text())
    limit = float(argv[2])
    if p99 is None:
        print("::error::no 'frame compute ms' row in the report")
        return 1
    print(f"frame compute p99 {p99} ms, limit {limit} ms")
    if p99 > limit:
        print(f"::error::frame compute p99 {p99} ms is over the {limit} ms limit (row w2-38)")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
