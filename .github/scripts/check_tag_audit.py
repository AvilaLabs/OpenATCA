#!/usr/bin/env python3
"""Fail when the tag audit of a regional-scale-load report finds a swap, a detached block, a stale
callsign, a block too far from its symbol or the leader line of a hidden block (row w2-54, OA-REG-085).

usage: check_tag_audit.py REPORT

Reads the class rows of REPORT (stdout of `regional-scale-load --clip FILE --render --tag-audit`).
The five classes above must each be zero. The misassociation classes and the blocks that show an
address while the reports carry a callsign are printed as figures and never fail the job. A report
with a missing class row fails, so a changed report cannot pass by saying nothing.
"""
import re
import sys
from pathlib import Path

MUST_BE_ZERO = [
    "swap / two blocks exchanged",
    "drift / block detached from its symbol",
    "drift / stale callsign",
    "drift / block farther from its symbol than the leader cap",
    "drift / leader line of a hidden block",
]
FIGURES = [
    "misassociation / identity names another aircraft",
    "misassociation / target away from its address's report, not marked in doubt",
    "misassociation / target away from its address's report, marked in doubt",
    "misassociation / target away from its report, the address's reports jump",
    "misassociation / address has no report",
    "drift / address shown, the reports carry a callsign",
]


def block_frames(text, label):
    """The block-frame count of the row for `label`, or None when the report has no such row."""
    m = re.search(r"^\s*" + re.escape(label) + r": (\d+) block-frames, (\d+) addresses\s*$", text, re.MULTILINE)
    return (int(m.group(1)), int(m.group(2))) if m else None


def main(argv):
    text = Path(argv[1]).read_text()
    failed = False
    for label in MUST_BE_ZERO:
        row = block_frames(text, label)
        if row is None:
            print(f"::error::no '{label}' row in the report")
            failed = True
            continue
        print(f"{label}: {row[0]} block-frames, {row[1]} addresses (must be 0)")
        if row[0] > 0:
            print(f"::error::{label}: {row[0]} block-frames (row w2-54)")
            failed = True
    for label in FIGURES:
        row = block_frames(text, label)
        print(f"{label}: " + ("not in the report" if row is None else f"{row[0]} block-frames, {row[1]} addresses (figure only)"))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
