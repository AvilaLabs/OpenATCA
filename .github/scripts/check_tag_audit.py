#!/usr/bin/env python3
"""Fail when the tag audit of a regional-scale-load report finds a swap, a detached block, a stale
callsign, a block too far from its symbol or the leader line of a hidden block (row w2-54, OA-REG-085), or
when the rate of leader lines through another block's box per drawn leader line rises above the
rate measured with block placement (OA-DSP-149, Connor's decision of 12 Dec 2026).

usage: check_tag_audit.py REPORT

Reads the class rows of REPORT (stdout of `regional-scale-load --clip FILE --render --tag-audit`).
The five classes above must each be zero. The misassociation classes and the blocks that show an
address while the reports carry a callsign are printed as figures and never fail the job. The leader lines
through another block's box, for each leader line drawn, must not exceed LEADER_RATE_PER_10000 in 10,000, and
the count of pairs of leader lines crossing is printed as a figure. A report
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
# Leader lines through another block's box for each leader line drawn, on the recorded 17 November
# 2026 hour with the block placement of OA-DSP-149. It was 0.8719 on the 962 x 600 frame (186,844
# of 214,296 lines). Connor decided on 17 December 2026 to measure it again on the least frame of
# 1200 x 604 that the 10 px safety row needs (OA-DIS-034): 211,574 of 230,570 lines, 0.917612,
# rounded up to 0.9177. The rise comes from the wider frame alone; on the same seconds the old code
# at 1200 x 600 reads the same as the new code at 1200 x 604. A rise above the rate fails the job. It
# is compared as integers, crossings * 10,000 against drawn lines * 9,177, so no rounding decides it.
LEADER_RATE_PER_10000 = 9177
LEADER_ROW = re.compile(
    r"^leader crossings: (\d+) leader lines drawn, (\d+) through another block's box, "
    r"(\d+) pairs of leader lines crossing\s*$",
    re.MULTILINE,
)


def leader_crossings(text):
    """(lines drawn, through another block's box, pairs crossing), or None without the row."""
    m = LEADER_ROW.search(text)
    return tuple(int(g) for g in m.groups()) if m else None


def over_the_rate(through, drawn):
    """Whether `through` lines of `drawn` are above LEADER_RATE_PER_10000 in 10,000, by integers."""
    return through * 10_000 > drawn * LEADER_RATE_PER_10000


def rate_text(through, drawn):
    """The rate to six places, cut and not rounded, from integers; 'none drawn' without lines."""
    if drawn == 0:
        return "none drawn"
    millionths = through * 1_000_000 // drawn
    return f"{millionths // 1_000_000}.{millionths % 1_000_000:06d}"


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
    crossings = leader_crossings(text)
    if crossings is None:
        print("::error::no 'leader crossings' row in the report")
        failed = True
    else:
        drawn, through, pairs = crossings
        print(
            f"leader crossings: {through} through another block's box of {drawn} leader lines drawn, "
            f"a rate of {rate_text(through, drawn)} (at most 0.9177), {pairs} pairs of leader lines crossing (figure only)"
        )
        if over_the_rate(through, drawn):
            print(
                f"::error::{through} leader lines through another block's box of {drawn} drawn, a rate of "
                f"{rate_text(through, drawn)} above 0.9177 (OA-DSP-149)"
            )
            failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
