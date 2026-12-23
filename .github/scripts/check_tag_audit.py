#!/usr/bin/env python3
"""Fail when the tag audit of a regional-scale-load report finds a swap, a detached block, a stale
callsign, a block too far from its symbol or the leader line of a hidden block (row w2-54, OA-REG-085), when
in either half of the alert flash the leader lines through another block's box for each leader line drawn
are above 1.038 (OA-DSP-149, approved by Connor on 23 Dec 2026), or when blocks of aircraft in an alert are
missing: in one half against the other, or in both.

usage: check_tag_audit.py REPORT

Reads the class rows of REPORT (stdout of `regional-scale-load --clip FILE --render --tag-audit`).
The five classes above must each be zero. The misassociation classes and the blocks that show an
address while the reports carry a callsign are printed as figures and never fail the job. The leader lines
through another block's box, for each leader line drawn, must not exceed LEADER_RATE_PER_1000 in 1,000 in the
on half of the flash, nor in the off half; the same rate over the whole hour and the count of pairs of
leader lines crossing are figures.

A block that is not drawn has no leader line and is in the way of none, so blocks missing in a half lower its
rate. The blocks drawn for aircraft in an alert are therefore counted in each half (the first three counts of
its "in an alert, blocks" row). The half with fewer must have at least LEAST_HALF_PERCENT in 100 of the other's,
and each half at least LEAST_ALERT_BLOCKS. A half with no leader line fails too.

A report with a missing row fails, so a changed report cannot pass by saying nothing, and so does one that has a
row twice, since only one of the two would be read.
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
# 2026 hour with the block placement of OA-DSP-149, in each half of the alert flash by itself. Connor
# approved 1.038 for each half on 23 Dec 2026, in place of 0.9177 over the whole hour: an average over the
# hour looks better when labels are missing in one half. A half above it fails the job. It is compared
# as integers, crossings * 1,000 against drawn lines * 1,038, so no rounding decides it.
# The drawing is close to it: on 23 Dec 2026 the on half had 128,132 crossings on 123,501 lines, 1.0375, the off half
# 127,856 on 123,433, 1.0358. 63 more crossings in the on half are over, so a change that moves a few
# leader lines can fail here.
LEADER_RATE_PER_1000 = 1038
# Blocks of aircraft in an alert drawn over the same hour, 23 Dec 2026: 22,342 in the on half and 22,178 in the
# off half, 99.3 in 100. While the off half still left out the row of alert tags it had 5,372 of the on half's
# 22,345, and by its rate alone it passed. The hour's halves differ by one frame, 1,801 and 1,800.
LEAST_HALF_PERCENT = 95
LEAST_ALERT_BLOCKS = 21_000
HALVES = ("on", "off")
LEADER_ROW = re.compile(
    r"^leader crossings: (\d+) leader lines drawn, (\d+) through another block's box, "
    r"(\d+) pairs of leader lines crossing\s*$",
    re.MULTILINE,
)


def half_row(half, group, rest):
    """The pattern of the row of `group` ("in an alert" or "every line") in the `half` of the flash."""
    return re.compile(rf"^  {half} half, {group}, {rest}", re.MULTILINE)


LINES = r"leader lines: (\d+) drawn, (\d+) through another block's box \("
BLOCKS = (
    r"blocks: (\d+) with the altitude, (\d+) without it, (\d+) of aircraft with no altitude, "
    r"(\d+) not placed, (\d+) with no row, \d+ beyond the leader cap\s*$"
)


def class_row(label):
    """The pattern of the row of the class `label`."""
    return re.compile(r"^\s*" + re.escape(label) + r": (\d+) block-frames, (\d+) addresses\s*$", re.MULTILINE)


def rows_read():
    """(name, pattern) of every row this script reads."""
    rows = [(label, class_row(label)) for label in MUST_BE_ZERO + FIGURES]
    rows.append(("leader crossings", LEADER_ROW))
    for half in HALVES:
        rows.append((f"{half} half, in an alert, blocks", half_row(half, "in an alert", BLOCKS)))
        rows += [(f"{half} half, {group}, leader lines", half_row(half, group, LINES)) for group in ("in an alert", "every line")]
    return rows


def rows_twice(text):
    """The names of the rows the report has more than once."""
    return [name for name, pattern in rows_read() if len(pattern.findall(text)) > 1]


def leader_crossings(text):
    """(lines drawn, through another block's box, pairs crossing), or None without the row."""
    m = LEADER_ROW.search(text)
    return tuple(int(g) for g in m.groups()) if m else None


def half_lines(text, half, group):
    """(lines drawn, through another block's box) of `group` in one half, or None without the row."""
    m = half_row(half, group, LINES).search(text)
    return tuple(int(g) for g in m.groups()) if m else None


def alert_blocks(text, half):
    """The blocks drawn for aircraft in an alert in one half: with the altitude, without it, and of aircraft with
    no altitude. None without the row."""
    m = half_row(half, "in an alert", BLOCKS).search(text)
    return sum(int(g) for g in m.groups()[:3]) if m else None


def over_the_rate(through, drawn):
    """Whether `through` lines of `drawn` are above LEADER_RATE_PER_1000 in 1,000, by integers."""
    return through * 1_000 > drawn * LEADER_RATE_PER_1000


def half_errors(text, half):
    """What is wrong with one half of the flash by itself: a missing row, no leader line, too few blocks of
    aircraft in an alert, or a rate over the limit."""
    every, alerted, blocks = half_lines(text, half, "every line"), half_lines(text, half, "in an alert"), alert_blocks(text, half)
    if every is None or alerted is None or blocks is None:
        return [f"no leader line or alert rows of the {half} half of the flash in the report"]
    errors = []
    if every[0] == 0:
        errors.append(f"no leader line drawn in the {half} half of the flash, so there is no rate to hold")
    if alerted[0] == 0:
        errors.append(f"no leader line of an aircraft in an alert drawn in the {half} half of the flash")
    if blocks < LEAST_ALERT_BLOCKS:
        errors.append(
            f"{blocks} blocks of aircraft in an alert drawn in the {half} half of the flash, under "
            f"{LEAST_ALERT_BLOCKS}: alert labels are missing (OA-DSP-149)"
        )
    drawn, through = every[0], every[1]
    if over_the_rate(through, drawn):
        errors.append(
            f"{through} leader lines through another block's box of {drawn} drawn in the {half} half of the flash, "
            f"a rate of {rate_text(through, drawn)} above {limit_text()} (OA-DSP-149)"
        )
    return errors


def halves_apart(text):
    """What is wrong between the halves: the one with fewer blocks of aircraft in an alert has under
    LEAST_HALF_PERCENT in 100 of the other's, by integers. A half with no row is told by `half_errors`."""
    counts = [(alert_blocks(text, half), half) for half in HALVES]
    if any(blocks is None for blocks, _ in counts):
        return []
    (fewer, less), (more, other) = sorted(counts)
    if fewer * 100 >= more * LEAST_HALF_PERCENT:
        return []
    return [
        f"{fewer} blocks of aircraft in an alert drawn in the {less} half of the flash and {more} in the {other} half, "
        f"under {LEAST_HALF_PERCENT} in 100: alert labels are missing in the {less} half (OA-DSP-149)"
    ]


def rate_text(through, drawn):
    """The rate to six places, cut and not rounded, from integers; 'none drawn' without lines."""
    if drawn == 0:
        return "none drawn"
    millionths = through * 1_000_000 // drawn
    return f"{millionths // 1_000_000}.{millionths % 1_000_000:06d}"


def limit_text():
    return f"{LEADER_RATE_PER_1000 // 1_000}.{LEADER_RATE_PER_1000 % 1_000:03d}"


def block_frames(text, label):
    """The block-frame count of the row for `label`, or None when the report has no such row."""
    m = class_row(label).search(text)
    return (int(m.group(1)), int(m.group(2))) if m else None


def main(argv):
    text = Path(argv[1]).read_text()
    failed = False
    for name in rows_twice(text):
        print(f"::error::the row '{name}' is in the report more than once")
        failed = True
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
            f"a rate of {rate_text(through, drawn)}, {pairs} pairs of leader lines crossing (figures only)"
        )
    for half in HALVES:
        lines = half_lines(text, half, "every line")
        if lines is not None:
            drawn, through = lines
            print(
                f"leader crossings, {half} half of the flash: {through} through another block's box of {drawn} leader "
                f"lines drawn, a rate of {rate_text(through, drawn)} (at most {limit_text()})"
            )
        blocks = alert_blocks(text, half)
        if blocks is not None:
            print(
                f"blocks of aircraft in an alert, {half} half of the flash: {blocks} drawn (at least {LEAST_ALERT_BLOCKS}, "
                f"and {LEAST_HALF_PERCENT} in 100 of the other half's)"
            )
        for error in half_errors(text, half):
            print(f"::error::{error}")
            failed = True
    for error in halves_apart(text):
        print(f"::error::{error}")
        failed = True
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
