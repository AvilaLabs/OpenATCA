#!/usr/bin/env python3
"""CI check of the portability drill (OA-REG-095).

Reads the export receipt that `regional-bundle export` printed and the output of `regional-bundle
replay` on each runner, and fails when a runner's replay did not match its bundle, or its record
count, state digest or pixel digest is not the receipt's, or a runner printed none. It also fails
unless the receipt has the drill's record count (RECORDS) and a pixel digest that is not zero (a run
with no scope), and each replay says the manifest was pinned by the receipt's number and the build
was this binary's own (`manifest_pinned yes`, `build_policy own`) with the receipt's build id.
Only these values are read: they are digests of the synthetic load.
"""
import re
import sys
from pathlib import Path

FIELDS = ("records", "state_sha256", "pixels_sha256")
RECORDS = "70"  # the drill's load: 10 s of warm-up and 60 s measured, a record a second
ZERO = "0" * 64
MATCH = re.compile(r"replay matches the bundle: ([0-9]+) records")
EXTRA = ("manifest_pinned", "build_policy", "build_id")
DIGEST = re.compile(r"[0-9a-f]{64}")


class ReportError(ValueError):
    pass


def values(text):
    """{field: value} of the lines `field<TAB>value` of a receipt or a replay's output."""
    found = {}
    for line in text.splitlines():
        cells = line.split("\t")
        if len(cells) == 2 and cells[0] in FIELDS + EXTRA:
            found[cells[0]] = cells[1]
    return found


def receipt(text):
    """The receipt's values, each of the right form, with its build id."""
    found = values(text)
    missing = [field for field in FIELDS if field not in found]
    if missing:
        raise ReportError(f"the export receipt has no {', '.join(missing)}")
    if not found["records"].isdigit() or not all(DIGEST.fullmatch(found[f]) for f in FIELDS[1:]):
        raise ReportError("the export receipt's values are not a count and two digests")
    if found["records"] != RECORDS:
        raise ReportError(f"the export receipt has {found['records']} records, the drill's load has {RECORDS}")
    if found["pixels_sha256"] == ZERO:
        raise ReportError("the export receipt's pixel digest is zero: the run drew no scope")
    return found


def replay(text):
    """{field: value} of a replay's output, with `records` from its first line; {} if it did not match."""
    lines = text.splitlines()
    matched = MATCH.fullmatch(lines[0]) if lines else None
    if not matched:
        return {}
    found = values(text)
    found["records"] = matched.group(1)
    return found


def judge(receipt_text, replays):
    """The failures of the replays, a dict of runner name to output, against the receipt."""
    want = receipt(receipt_text)
    want_build = values(receipt_text).get("build_id")
    failures = []
    for name, text in replays.items():
        got = replay(text)
        if not got:
            failures.append(f"{name}: the replay printed no match with its bundle")
            continue
        for field in FIELDS:
            if got.get(field) != want[field]:
                failures.append(
                    f"{name}: {field} {got.get(field)} differs from the export receipt's {want[field]}"
                )
        for field, required in (("manifest_pinned", "yes"), ("build_policy", "own")):
            if got.get(field) != required:
                failures.append(f"{name}: {field} is {got.get(field)}, not {required}")
        if not want_build or got.get("build_id") != want_build:
            failures.append(f"{name}: build_id {got.get('build_id')} differs from the export receipt's {want_build}")
    return failures


def main(argv):
    if len(argv) < 3 or any("=" not in arg for arg in argv[2:]):
        print("usage: check_portability.py RECEIPT NAME=REPLAY_OUTPUT...", file=sys.stderr)
        return 2
    try:
        replays = {}
        for arg in argv[2:]:
            name, path = arg.split("=", 1)
            replays[name] = Path(path).read_text()
        want = receipt(Path(argv[1]).read_text())
        failures = judge(Path(argv[1]).read_text(), replays)
    except (ReportError, OSError) as error:
        print(f"{error}", file=sys.stderr)
        return 1
    print(f"export receipt: {want['records']} records, state {want['state_sha256']}, pixels {want['pixels_sha256']}")
    for name in replays:
        print(f"{name}: {'differs' if any(f.startswith(name + ':') for f in failures) else 'matches'}")
    for failure in failures:
        print(f"::error::{failure}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
