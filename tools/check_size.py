#!/usr/bin/env python3
"""Size ratchet: no Rust file over LIMIT lines grows, and no other file passes LIMIT.

`check` requires the committed baseline to equal the tree: every tracked `*.rs` file over the limit
with its line count, and the total over all of them, which is stated and not bounded. With `--base`
(the baseline at the base commit, empty when it had none) no entry may be higher than it was there.
A new entry is allowed only as a rename: it takes the place of one base entry whose path is no
longer tracked and whose count is at least as high. `generate` writes the baseline from the tree.
"""
import argparse
import json
import subprocess
import sys
from pathlib import Path

SCHEMA = "openatca-size-baseline-v1"
LIMIT = 2000
BASELINE = Path(".github/quality/size-baseline.json")
GENERATE = "run `python3 tools/check_size.py generate`"
SPLIT = "move new code into a new module file"


def measure():
    """Lines of every tracked Rust file; an unterminated last line counts."""
    listed = subprocess.run(["git", "ls-files", "-z", "--", "*.rs"], capture_output=True, check=True).stdout
    counts = {}
    for path in filter(None, listed.decode().split("\0")):
        if Path(path).is_file():
            data = Path(path).read_bytes()
            counts[path] = data.count(b"\n") + (data[-1:] not in (b"", b"\n"))
    return counts


def document(counts):
    large = {path: lines for path, lines in sorted(counts.items()) if lines > LIMIT}
    return {"schema": SCHEMA, "limit_lines": LIMIT, "files": large, "rust_lines": sum(counts.values())}


def load(path):
    """The baseline at `path`; ValueError when it is not one."""
    try:
        found = json.loads(Path(path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ValueError(f"{path}: cannot read the baseline ({error}); {GENERATE}") from error
    if not isinstance(found, dict) or found.get("schema") != SCHEMA:
        raise ValueError(f"{path}: the schema is not {SCHEMA}")
    files = found.get("files")
    if set(found) != {"schema", "limit_lines", "files", "rust_lines"} or not isinstance(files, dict):
        raise ValueError(f"{path}: the fields are not those of {SCHEMA}")
    if any(type(n) is not int for n in [found["limit_lines"], found["rust_lines"], *files.values()]):
        raise ValueError(f"{path}: a count is not a whole number")
    return found


def tree_errors(counts, baseline):
    """Every way the committed baseline differs from the tree."""
    errors = []
    if baseline["limit_lines"] != LIMIT:
        errors.append(f"{BASELINE}: limit_lines is {baseline['limit_lines']}, the check's limit is {LIMIT}")
    files = baseline["files"]
    for path in sorted(set(files) | {p for p, lines in counts.items() if lines > LIMIT}):
        lines, recorded = counts.get(path), files.get(path)
        if lines is None:
            errors.append(f"{path}: listed at {recorded} lines but not in the tree; {GENERATE}")
        elif recorded is None:
            errors.append(f"{path}: {lines} lines, over the limit of {LIMIT}; {SPLIT}")
        elif lines > recorded:
            errors.append(f"{path}: grew from {recorded} to {lines} lines; {SPLIT}")
        elif lines <= LIMIT:
            errors.append(f"{path}: {lines} lines, listed at {recorded}, now within {LIMIT}; to remove it, {GENERATE}")
        elif lines < recorded:
            errors.append(f"{path}: fell from {recorded} to {lines} lines; to lower the baseline, {GENERATE}")
    total = sum(counts.values())
    if baseline["rust_lines"] != total:
        errors.append(f"{BASELINE}: rust_lines is {baseline['rust_lines']}, the tree has {total}; {GENERATE}")
    return errors


def base_errors(counts, baseline, base):
    """Every way the baseline rose against the base commit's."""
    errors = []
    limit = base["limit_lines"]
    if baseline["limit_lines"] > limit:
        errors.append(f"{BASELINE}: limit_lines rose from {limit} to {baseline['limit_lines']}")
    # Largest new entry against largest vanished one: a pairing exists only if this one does.
    vanished = sorted((lines for path, lines in base["files"].items() if path not in counts), reverse=True)
    for path, lines in sorted(baseline["files"].items(), key=lambda entry: (-entry[1], entry[0])):
        recorded = base["files"].get(path)
        if recorded is not None:
            if lines > recorded:
                errors.append(f"{path}: baseline raised from {recorded} to {lines} lines; {SPLIT}")
        elif lines > limit:
            if vanished and vanished[0] >= lines:
                vanished.pop(0)
            else:
                errors.append(f"{path}: new in the baseline at {lines} lines, over the limit of {limit}; {SPLIT}")
    return errors


def summary(counts, base):
    large = document(counts)["files"]
    line = f"Rust size: {len(large)} files over {LIMIT} lines"
    if large:
        largest = max(large, key=large.get)
        line += f", largest {largest} ({large[largest]})"
    total = sum(counts.values())
    line += f"; {total} lines in all"
    return line + (f" ({total - base['rust_lines']:+} against the base)" if base else "")


def main(argv):
    parser = argparse.ArgumentParser(description="Rust file size ratchet; run from the repository root.")
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("generate", help="write the baseline from the tree")
    check = commands.add_parser("check", help="compare the baseline with the tree")
    check.add_argument("--base", type=Path, help="the base commit's baseline; an empty file means it had none")
    args = parser.parse_args(argv[1:])
    counts = measure()
    if args.command == "generate":
        BASELINE.write_text(json.dumps(document(counts), indent=2) + "\n", encoding="utf-8")
        print(summary(counts, None))
        return 0
    base = None
    try:
        baseline = load(BASELINE)
        if args.base and args.base.read_bytes():
            base = load(args.base)
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 1
    errors = tree_errors(counts, baseline) + (base_errors(counts, baseline, base) if base else [])
    print(summary(counts, base))
    for error in errors:
        print(error, file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
