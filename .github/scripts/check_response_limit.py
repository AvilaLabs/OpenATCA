#!/usr/bin/env python3
"""CI check of the input-to-screen response time (OA-REG-088).

Reads reports of `regional-scale-load --input-response` and fails when, in any report, a kind of
command was not seen in the pixels or its 95th percentile of the screen time (delivery to the
changed pixels, the copy to the native frame, and one refresh period) is over the limit the
report states. Only the table rows of the report are read: they hold synthetic-load times.
"""
import sys
from pathlib import Path

LIMIT_LINE = "flip_bound_ms"
TABLE_HEADER = "kind"
P95_COLUMN = "screen_p95_ms"
MAX_COLUMN = "screen_max_ms"
KINDS = ("query", "refused", "display-only", "audited")


class ReportError(ValueError):
    pass


def parse(text):
    """(limit_ms, {kind: {column: float}}) of one report."""
    limit = None
    header = None
    rows = {}
    for line in text.splitlines():
        cells = line.split("\t")
        if cells[0] == LIMIT_LINE and "limit_p95_ms" in cells:
            limit = float(cells[cells.index("limit_p95_ms") + 1])
        elif cells[0] == TABLE_HEADER:
            header = cells
        elif header and cells[0] in KINDS and len(cells) == len(header):
            rows[cells[0]] = {h: float(c) for h, c in zip(header[1:], cells[1:])}
    if limit is None:
        raise ReportError("no limit_p95_ms in the report")
    if header is None or P95_COLUMN not in header:
        raise ReportError(f"no {P95_COLUMN} column in the report")
    if sorted(rows) != sorted(KINDS):
        raise ReportError(f"table rows are {sorted(rows)}, expected {sorted(KINDS)}")
    return limit, rows


def judge(text):
    """(failures, lines) for one report."""
    limit, rows = parse(text)
    failures = []
    lines = []
    for kind in KINDS:
        row = rows[kind]
        p95 = row[P95_COLUMN]
        lines.append(
            f"{kind}: screen p50 {row['screen_median_ms']:.3f} p95 {p95:.3f} max {row[MAX_COLUMN]:.3f} ms, "
            f"copy p50 {row['copy_median_ms']:.3f} ms, not seen {int(row['not_seen'])}"
        )
        if row["not_seen"] > 0:
            failures.append(f"{kind}: {int(row['not_seen'])} command(s) not seen in the pixels")
        if row["count"] == 0:
            failures.append(f"{kind}: no command measured")
        if p95 > limit:
            failures.append(f"{kind}: screen p95 {p95:.3f} ms is over the {limit:.3f} ms limit")
    return failures, lines


def main(argv):
    if len(argv) < 2:
        print("usage: check_response_limit.py REPORT...", file=sys.stderr)
        return 2
    bad = 0
    for path in argv[1:]:
        try:
            failures, lines = judge(Path(path).read_text())
        except (ReportError, ValueError, OSError) as error:
            print(f"{path}: {error}", file=sys.stderr)
            return 1
        print(f"{path}")
        for line in lines:
            print(f"  {line}")
        for failure in failures:
            print(f"::error::{path}: {failure}")
            bad += 1
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
