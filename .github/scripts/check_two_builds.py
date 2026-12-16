#!/usr/bin/env python3
"""CI check of the two-builds drill (OA-REG-104).

Two separate builds of `regional-scale-load` each rebuild one synthetic session from one input log with
`--spare-rebuild LOG --lines FILE`. This reads each build's report and its record lines (`record<TAB>evidence
line`, one per record applied) and the evidence file the live run wrote beside the log, and fails unless:
both builds say they matched, they applied the drill's record count, every record's line is the same in both
builds and the live evidence's, and the digests of the evidence, the last frame, the pixels, the state and the
open alerts are the same in both and the pixel digest is not zero (a run with no scope). A disagreement is
reported with the first record and the cell (digest) that differs. Only digests of the synthetic load are read.
"""
import argparse
import re
import sys
from pathlib import Path

FIELDS = (
    "records",
    "records_verified",
    "evidence_sha256",
    "last_frame_record",
    "frame_sha256",
    "pixels_sha256",
    "state_sha256",
    "safety_alerts_sha256",
    "entry_chain_sha256",
)
DIGESTS = FIELDS[2:3] + FIELDS[4:]
FRAME_CELLS = ("sequence", "frame", "pixels", "state", "alerts", "entry")
ZERO = "0" * 64
DIGEST = re.compile(r"[0-9a-f]{64}")


def report(text):
    """{field: value} of a spare rebuild's output; {} when it did not end in a match."""
    found = {}
    for line in text.splitlines():
        cells = line.split("\t")
        if len(cells) >= 2 and cells[0] in FIELDS + ("result",):
            found[cells[0]] = cells[1]
    return found if found.get("result", "").startswith("match") else {}


def lines_of(text):
    """The record lines, in order, with their record numbers stripped and checked."""
    rows = []
    for index, line in enumerate(text.splitlines()):
        number, _, rest = line.partition("\t")
        if number != str(index):
            raise ValueError(f"line {index} of the record lines is numbered {number!r}")
        rows.append(rest)
    return rows


def first_difference(name_a, a, name_b, b):
    """None when the two lists of record lines are equal, else a sentence naming the first record and cell."""
    for index in range(max(len(a), len(b))):
        if index >= len(a) or index >= len(b):
            return f"record {index}: {name_a if index >= len(a) else name_b} has no line for it"
        if a[index] == b[index]:
            continue
        cells_a, cells_b = a[index].split("\t"), b[index].split("\t")
        if cells_a[0] == "frame" and cells_b[0] == "frame":
            for at, cell in enumerate(FRAME_CELLS, start=1):
                if cells_a[at:at + 1] != cells_b[at:at + 1]:
                    return (
                        f"record {index}: the {cell} digest differs: {name_a} {cells_a[at:at + 1]}, "
                        f"{name_b} {cells_b[at:at + 1]}"
                    )
        return f"record {index}: the lines differ: {name_a} {a[index]!r}, {name_b} {b[index]!r}"
    return None


def judge(records, live_text, builds):
    """The failures of `builds`, a dict of build name to (report text, record-lines text), for a drill of
    `records` records against the live run's evidence file text."""
    failures = []
    try:
        live = lines_of(live_text)
    except ValueError as error:
        return [f"the live evidence: {error}"]
    got = {}
    for name, (text, lines) in builds.items():
        values = report(text)
        if not values:
            failures.append(f"{name}: the rebuild did not end in a match with the live evidence")
            continue
        try:
            rows = lines_of(lines)
        except ValueError as error:
            failures.append(f"{name}: {error}")
            continue
        if values["records"] != str(records) or values["records_verified"] != str(records) or len(rows) != records:
            failures.append(
                f"{name}: {values['records']} records, {values['records_verified']} verified and {len(rows)} lines, "
                f"not {records}"
            )
        for field in DIGESTS:
            if not DIGEST.fullmatch(values.get(field, "")):
                failures.append(f"{name}: {field} is not a digest")
        if values.get("pixels_sha256") == ZERO:
            failures.append(f"{name}: the pixel digest is zero: the run drew no scope")
        difference = first_difference(name, rows, "the live evidence", live)
        if difference:
            failures.append(f"{name}: against the live evidence, {difference}")
        got[name] = (values, rows)
    names = list(got)
    for other in names[1:]:
        (va, ra), (vb, rb) = got[names[0]], got[other]
        difference = first_difference(names[0], ra, other, rb)
        if difference:
            failures.append(f"{names[0]} and {other} disagree: {difference}")
        for field in FIELDS:
            if va.get(field) != vb.get(field):
                failures.append(f"{names[0]} and {other}: {field} {va.get(field)} differs from {vb.get(field)}")
    return failures


def main(argv):
    parser = argparse.ArgumentParser(prog="check_two_builds.py")
    parser.add_argument("--records", type=int, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    parser.add_argument("builds", nargs="+", help="NAME=REPORT:LINES for each build")
    args = parser.parse_args(argv[1:])
    if len(args.builds) < 2:
        print("two builds are needed", file=sys.stderr)
        return 2
    try:
        builds = {}
        for spec in args.builds:
            name, _, paths = spec.partition("=")
            report_path, _, lines_path = paths.partition(":")
            builds[name] = (Path(report_path).read_text(), Path(lines_path).read_text())
        failures = judge(args.records, args.evidence.read_text(), builds)
    except OSError as error:
        print(error, file=sys.stderr)
        return 1
    if failures:
        for failure in failures:
            print(f"::error::{failure}")
        return 1
    print(f"{' and '.join(builds)} agree on all {args.records} records, record by record, and with the live evidence")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
