#!/usr/bin/env python3
"""CI check of the node checkpoints across architectures (OA-NOD-015).

`oa-node-checkpoints` runs a node with its comparison lane over the committed ZAU excerpt and writes
every checkpoint as text (tools/oa-node-check/src/checkpoint_file.rs): for each 5 s window of each
lane, the record size, the record root, the hash of the inputs and the hash of the state. This reads the
files two runners wrote and fails unless they are the same bytes. When they are not, it names the first
window that differs in each lane and every value of that line that differs: if the size, the root or
the input hash differs, the two machines were given different inputs; if only the state hash differs,
they were given the same inputs and the engine computed different states.

It also fails unless each file is well formed (the format's header, 60 live lines and 59 comparison
lines, windows in order, every hash a canonical base64 of 32 bytes, its end line agreeing), and unless
the file's SHA-256 is the committed digest (`--pin`), with the first difference from the committed
file (`--golden`) named when it is not. Only numbers and hashes of the recording and the engine are
read; no FAA data is involved.

usage: check_node_checkpoints.py [--pin FILE] [--golden FILE] NAME=FILE NAME=FILE [NAME=FILE ...]
"""
import argparse
import base64
import binascii
import hashlib
import re
import sys
from pathlib import Path

MAGIC = "oa-node-checkpoints 1"
LIVE, LANE = "live", "comparison"
# The excerpt is five minutes: 60 windows of 5 s in the live lane, and 59 in the comparison lane, which
# closes a window only once the next has waited out the late-arrival allowance.
WINDOWS = {LIVE: 60, LANE: 59}
COLUMNS = ("window number", "record size", "root", "input hash", "state hash")
# The values that are computed from the inputs alone: a difference in any of them is a difference in
# what the machines were given, not in what the engine did with it.
INPUT_COLUMNS = (0, 1, 2, 3)
HEADER = re.compile(r"recording \S+ from [0-9]+ seconds [0-9]+")
COLUMN_LINE = "columns lane window size root inputs state"


class FileError(ValueError):
    pass


def _hash(text):
    """The 32 bytes of a canonical padded base64 hash."""
    try:
        raw = base64.b64decode(text, validate=True)
    except (binascii.Error, ValueError):
        raise FileError(f"{text!r} is not base64")
    if len(raw) != 32 or base64.b64encode(raw).decode() != text:
        raise FileError(f"{text!r} is not a canonical base64 of 32 bytes")
    return raw


def parse(text):
    """{lane: [(window, size, root, inputs, state)]} of a checkpoint file; FileError when it is malformed."""
    lines = text.split("\n")
    if lines.pop() != "":
        raise FileError("the file does not end with a newline")
    if len(lines) < 4 or lines[0] != MAGIC:
        raise FileError(f"the first line is not {MAGIC!r}")
    if not HEADER.fullmatch(lines[1]) or lines[2] != COLUMN_LINE:
        raise FileError("the recording line or the columns line is not the format's")
    rows = {LIVE: [], LANE: []}
    for number, line in enumerate(lines[3:-1], 4):
        cells = line.split(" ")
        if len(cells) != 6 or cells[0] not in rows:
            raise FileError(f"line {number} is not a record of a lane")
        window, size = cells[1], cells[2]
        if not (window.isdigit() and size.isdigit()) or window != str(int(window)) or size != str(int(size)):
            raise FileError(f"line {number}: the window number or the size is not a plain number")
        for value in cells[3:]:
            _hash(value)
        rows[cells[0]].append(tuple(cells[1:]))
    for lane, found in rows.items():
        if len(found) != WINDOWS[lane]:
            raise FileError(f"the {lane} lane has {len(found)} windows, the excerpt's has {WINDOWS[lane]}")
        for before, after in zip(found, found[1:]):
            if int(after[0]) != int(before[0]) + 1 or int(after[1]) <= int(before[1]):
                raise FileError(f"{lane} lane: window {after[0]} does not follow {before[0]} with a larger record")
    if lines[-1] != f"end {LIVE} {WINDOWS[LIVE]} {LANE} {WINDOWS[LANE]}":
        raise FileError("the end line does not give the windows of each lane")
    return rows


def differences(a, b):
    """The first line that differs in each lane, as (lane, window, [column names], inputs_differ), and
    a final ('file', '-', [...], True) when the text outside the records differs. Empty when the texts
    are the same."""
    found = []
    for lane in (LIVE, LANE):
        x = [l.split(" ") for l in a.split("\n") if l.split(" ")[0] == lane]
        y = [l.split(" ") for l in b.split("\n") if l.split(" ")[0] == lane]
        for index in range(max(len(x), len(y))):
            left = x[index] if index < len(x) else None
            right = y[index] if index < len(y) else None
            if left == right:
                continue
            window = (left or right)[1] if len(left or right) > 1 else "?"
            if left and right and len(left) == len(right) == 6:
                columns = [at for at in range(5) if left[at + 1] != right[at + 1]]
                if len(columns) > 1 and 0 in columns:
                    # Another window with other values: a line one file lacks.
                    found.append((lane, window, ["line"], True))
                else:
                    found.append((lane, window, [COLUMNS[at] for at in columns],
                                  any(at in INPUT_COLUMNS for at in columns)))
            else:
                found.append((lane, window, ["line"], True))
            break
    outside = lambda t: [l for l in t.split("\n") if l.split(" ")[0] not in (LIVE, LANE)]
    if outside(a) != outside(b):
        found.append(("file", "-", ["header or end line"], True))
    return found


def describe(difference):
    lane, window, names, inputs = difference
    verb = "differs" if len(names) == 1 else "differ"
    cause = "the inputs differ" if inputs else "the inputs are the same and the engine's state differs"
    return f"{lane} lane, window {window}: {', '.join(names)} {verb} ({cause})"


def judge(files, pin=None, golden=None):
    """The failures of the files (a dict of runner name to text) and one line of what was found, as
    (failures, summary). The first file is the reference the others are compared with."""
    failures = []
    for name, text in files.items():
        try:
            parse(text)
        except FileError as error:
            failures.append(f"{name}: {error}")
    names = list(files)
    reference = names[0]
    for other in names[1:]:
        if files[other] != files[reference]:
            for difference in differences(files[reference], files[other]) or [("file", "-", ["bytes"], True)]:
                failures.append(f"{reference} against {other}: {describe(difference)}")
    digests = {name: hashlib.sha256(text.encode()).hexdigest() for name, text in files.items()}
    if pin is not None:
        for name, digest in digests.items():
            if digest != pin:
                failures.append(f"{name}: the file's SHA-256 {digest} is not the committed digest {pin}")
                if golden is not None:
                    for difference in differences(golden, files[name]):
                        failures.append(f"{name} against the committed file: {describe(difference)}")
    summary = f"{', '.join(names)}: " + (
        f"identical, SHA-256 {digests[reference]}" if len(set(files.values())) == 1 else "not identical"
    )
    return failures, summary


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--pin", help="a file whose first word is the committed SHA-256 of the checkpoint file")
    parser.add_argument("--golden", help="the committed checkpoint file, to name where a run differs from it")
    parser.add_argument("runs", nargs="+", metavar="NAME=FILE")
    args = parser.parse_args(argv)
    files = {}
    for run in args.runs:
        name, _, path = run.partition("=")
        if not path or name in files:
            parser.error(f"{run!r} is not a new NAME=FILE")
        files[name] = Path(path).read_text(encoding="utf-8")
    pin = args.pin and Path(args.pin).read_text(encoding="utf-8").split()[0]
    golden = args.golden and Path(args.golden).read_text(encoding="utf-8")
    failures, summary = judge(files, pin, golden)
    for failure in failures:
        print(f"node checkpoints: {failure}", file=sys.stderr)
    if failures:
        return 1
    print(summary + (f", the committed digest" if pin else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
