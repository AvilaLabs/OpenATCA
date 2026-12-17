#!/usr/bin/env python3
"""The SPARK thread (dissimilar/spark) is proved with nothing unproved and nothing justified away.

Reads the summary table gnatprove writes (obj/gnatprove/gnatprove.out) and fails when its Total row
shows an unproved or a justified check, when any check class row does, or when the table is missing
or has no Total row (so a run that proved nothing cannot pass). With `--min-checks N` it also fails
when fewer than N checks were analysed, so that a silently emptied project cannot pass.

usage: check_spark_proof.py [--min-checks N] [PATH_TO_gnatprove.out]
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

DEFAULT = "dissimilar/spark/obj/gnatprove/gnatprove.out"
ROW = re.compile(r"^(?P<name>[A-Za-z][A-Za-z -]*?)\s{2,}(?P<total>\d+|\.)\s+(?P<rest>.*)$")
LAST_TWO = re.compile(r"(?P<just>\d+|\.)\s+(?P<unproved>\d+|\.)(?:\s+\(\d+%\))?\s*$")


def number(cell: str) -> int:
    return 0 if cell == "." else int(cell)


def problems(text: str, min_checks: int = 0) -> list[str]:
    out: list[str] = []
    rows = 0
    total = None
    for line in text.splitlines():
        m = ROW.match(line.strip())
        if not m:
            continue
        tail = LAST_TWO.search(m.group("rest"))
        if not tail:
            continue
        rows += 1
        name = m.group("name").strip()
        unproved, justified = number(tail.group("unproved")), number(tail.group("just"))
        if unproved:
            out.append(f"{name}: {unproved} unproved")
        if justified:
            out.append(f"{name}: {justified} justified (none is allowed)")
        if name == "Total":
            total = number(m.group("total"))
    if total is None:
        out.append("no Total row in the gnatprove summary")
    elif total < min_checks:
        out.append(f"only {total} checks analysed, at least {min_checks} expected")
    if rows == 0:
        out.append("the gnatprove summary has no rows")
    return out


def main(argv: list[str]) -> int:
    args = argv[1:]
    min_checks = 0
    if args[:1] == ["--min-checks"]:
        min_checks, args = int(args[1]), args[2:]
    path = Path(args[0] if args else DEFAULT)
    if not path.is_file():
        print(f"check_spark_proof: {path} is missing", file=sys.stderr)
        return 1
    found = problems(path.read_text(encoding="utf-8"), min_checks)
    for p in found:
        print(f"check_spark_proof: {p}", file=sys.stderr)
    if not found:
        print(f"check_spark_proof: nothing unproved and nothing justified ({path})")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
