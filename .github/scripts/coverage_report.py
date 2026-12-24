#!/usr/bin/env python3
"""Structural coverage tables from `llvm-cov export` (row w6-06, OA-MEAS-003).

`objects BUILD_JSON` prints the executables that `cargo test --no-run --message-format=json` built,
one per line, for `llvm-cov -object`. `table EXPORT_JSON --root DIR [--worst N] [--out-dir DIR]`
reads the JSON of `llvm-cov export --summary-only` and prints per-crate and per-file coverage as
markdown, safety crates first, with the lines no test ran; with `--out-dir` it also writes
`crates.tsv` and `files.tsv`. Standard library only. No threshold is applied.

Counted: the files of `crates/` and `tools/` under the root, except test, example and bench
files and build scripts, and the files that a `#[cfg(test)] mod name;` declaration mounts (those
are test code whatever they are called). Test code written inline in a source file
(`#[cfg(test)] mod tests { .. }`) is in the file's figures: the export has no way to tell it apart.
"""
import json
import os
import re
import sys
from pathlib import Path

# Safety crates, in the order they are listed; this is the one list, and the listing and the analysis
# (coverage_analysis.py) read it from here. The display core is the `core` directory of oa-display.
# oa-safety is not named because it only re-exports oa-net-state, which holds the inhibitions.
SAFETY = (
    "oa-track", "oa-track-core", "oa-ca", "oa-msaw", "oa-net-state", "oa-display/core", "oa-sha256", "oa-sha256-ni",
)
MIN_LINES_FOR_RANK = 10
KINDS = ("lines", "functions", "regions", "branches")
SKIP_DIR = {"tests", "examples", "benches"}
SKIP_FILE = re.compile(r"(^build\.rs$|^tests?\.rs$|_tests?\.rs$)")


def executables(build_json_lines):
    """The distinct executables named by the compiler-artifact messages, in order."""
    seen = []
    for line in build_json_lines:
        line = line.strip()
        if not line.startswith("{"):
            continue
        message = json.loads(line)
        path = message.get("executable") if message.get("reason") == "compiler-artifact" else None
        if path and path not in seen:
            seen.append(path)
    return seen


def relative(filename, root):
    """The path under the root, or None for a file outside it."""
    root = str(root).rstrip("/") + "/"
    return filename[len(root):] if filename.startswith(root) else None


def counted(rel):
    """Whether a file under `crates/` or `tools/` is production source."""
    parts = rel.split("/")
    if len(parts) < 3 or parts[0] not in ("crates", "tools"):
        return False
    return not (SKIP_DIR & set(parts[2:-1])) and not SKIP_FILE.search(parts[-1])


def crate_key(rel):
    """`oa-track`, `tools/oa-ppb`, or `oa-display/core` for the display core."""
    parts = rel.split("/")
    name = parts[1]
    if parts[0] == "tools":
        return f"tools/{name}"
    if name == "oa-display" and parts[2:4] == ["src", "core"]:
        return "oa-display/core"
    return name


CFG_TEST_PATH = re.compile(r'^\s*#\[cfg\(test\)\]\s*\n\s*#\[path = "([^"]+)"\]\s*\n\s*(?:pub(?:\([^)]*\))?\s+)?mod ', re.M)
CFG_TEST_MOD = re.compile(
    r"#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;"
)


def cfg_test_files(root):
    """The files under `crates/` and `tools/` that a `#[cfg(test)] mod name;` mounts, and every file
    beneath a mounted directory module, as paths under the root."""
    root = Path(root)
    mounted = set()
    for top in ("crates", "tools"):
        for directory, _, names in os.walk(root / top):
            for name in names:
                if not name.endswith(".rs"):
                    continue
                path = Path(directory) / name
                try:
                    text = path.read_text(errors="replace")
                except OSError:
                    continue
                # A module named by lib.rs, main.rs or mod.rs sits beside it; one named by foo.rs in foo/.
                base = path.parent if name in ("lib.rs", "main.rs", "mod.rs") else path.parent / path.stem
                for found in CFG_TEST_PATH.finditer(text):
                    # The path of a module that names its file is taken from the directory of the file that says so.
                    candidate = path.parent / found.group(1)
                    if candidate.is_file():
                        mounted.add(str(candidate.resolve().relative_to(root.resolve())))
                for found in CFG_TEST_MOD.finditer(text):
                    for candidate in (base / f"{found.group(1)}.rs", base / found.group(1) / "mod.rs"):
                        if candidate.is_file():
                            mounted.add(str(candidate.relative_to(root)))
                            if candidate.name == "mod.rs":
                                for inner, _, files in os.walk(candidate.parent):
                                    mounted.update(
                                        str((Path(inner) / f).relative_to(root)) for f in files if f.endswith(".rs")
                                    )
    return mounted


def load(export, root):
    """Rows of (path, crate, {kind: (count, covered)}) for the counted files of an export."""
    rows = []
    test_files = cfg_test_files(root)
    for entry in export["data"]:
        for item in entry["files"]:
            rel = relative(item["filename"], root)
            if rel is None or not counted(rel) or rel in test_files:
                continue
            summary = item["summary"]
            figures = {k: (summary[k]["count"], summary[k]["covered"]) for k in KINDS if k in summary}
            rows.append((rel, crate_key(rel), figures))
    return rows


def percent(covered, count):
    """One decimal, rounded half up, by integer arithmetic; `-` where nothing is counted."""
    if count == 0:
        return "-"
    tenths = (covered * 1000 + count // 2) // count
    return f"{tenths // 10}.{tenths % 10}"


def figure(figures, kind):
    return figures.get(kind, (0, 0))


def by_crate(rows):
    """{crate: {kind: (count, covered)} plus 'files'}, summed."""
    crates = {}
    for _, crate, figures in rows:
        total = crates.setdefault(crate, {"files": 0, **{k: (0, 0) for k in KINDS}})
        total["files"] += 1
        for kind in KINDS:
            count, covered = figure(figures, kind)
            total[kind] = (total[kind][0] + count, total[kind][1] + covered)
    return crates


def order(crates):
    """Safety crates first, in their listed order, then the rest by name."""
    first = [c for c in SAFETY if c in crates]
    return first + sorted(c for c in crates if c not in SAFETY)


def crate_rows(crates):
    out = []
    for crate in order(crates):
        t = crates[crate]
        lines = t["lines"]
        out.append([
            crate, "safety" if crate in SAFETY else "", str(t["files"]), str(lines[0]),
            str(lines[0] - lines[1]), percent(lines[1], lines[0]),
            percent(t["functions"][1], t["functions"][0]),
            percent(t["regions"][1], t["regions"][0]),
            percent(t["branches"][1], t["branches"][0]),
        ])
    return out


def file_rows(rows):
    return _ordered(sorted(rows))


def worst(rows, n):
    """Safety files by lowest line coverage (files of at least 10 lines), and by most lines not run."""
    safe = [r for r in rows if r[1] in SAFETY]
    ranked = [r for r in safe if figure(r[2], "lines")[0] >= MIN_LINES_FOR_RANK]
    key = lambda r: (figure(r[2], "lines")[1] * 1000 // figure(r[2], "lines")[0],
                     -(figure(r[2], "lines")[0] - figure(r[2], "lines")[1]), r[0])
    low = sorted(ranked, key=key)[:n]
    most = sorted(safe, key=lambda r: (-(figure(r[2], "lines")[0] - figure(r[2], "lines")[1]), r[0]))[:n]
    return low, most


CRATE_HEAD = ["crate", "", "files", "lines", "not run", "line %", "function %", "region %", "branch %"]
FILE_HEAD = ["file", "crate", "lines", "not run", "line %", "branch %"]


def markdown(head, body):
    out = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    out += ["| " + " | ".join(row) + " |" for row in body]
    return "\n".join(out)


def tsv(head, body):
    return "\n".join("\t".join(row) for row in [head] + body) + "\n"


def report(export, root, n):
    rows = load(export, root)
    crates = by_crate(rows)
    low, most = worst(rows, n)
    total = {k: (sum(c[k][0] for c in crates.values()), sum(c[k][1] for c in crates.values())) for k in KINDS}
    text = [
        f"{len(rows)} files in {len(crates)} crate groups; lines {total['lines'][1]} of {total['lines'][0]} run "
        f"({percent(total['lines'][1], total['lines'][0])} %), branches {total['branches'][1]} of "
        f"{total['branches'][0]} ({percent(total['branches'][1], total['branches'][0])} %)",
        "", "### Per crate, safety crates first", markdown(CRATE_HEAD, crate_rows(crates)),
        "", f"### The {n} safety files with the lowest line coverage (at least {MIN_LINES_FOR_RANK} lines)",
        markdown(FILE_HEAD, _ordered(low)),
        "", f"### The {n} safety files with the most lines not run",
        markdown(FILE_HEAD, _ordered(most)),
    ]
    return "\n".join(text) + "\n", crate_rows(crates), file_rows(rows)


def _ordered(rows):
    """File rows in the order given (not re-sorted)."""
    out = []
    for rel, crate, figures in rows:
        lines = figure(figures, "lines")
        branches = figure(figures, "branches")
        out.append([rel, crate, str(lines[0]), str(lines[0] - lines[1]), percent(lines[1], lines[0]),
                    percent(branches[1], branches[0])])
    return out


def main(argv):
    if len(argv) >= 3 and argv[1] == "objects":
        print("\n".join(executables(Path(argv[2]).read_text().splitlines())))
        return 0
    if len(argv) >= 3 and argv[1] == "table":
        args = argv[3:]
        opts = dict(zip(args[::2], args[1::2]))
        if set(opts) - {"--root", "--worst", "--out-dir"} or len(args) % 2:
            print(__doc__, file=sys.stderr)
            return 2
        export = json.loads(Path(argv[2]).read_text())
        text, crates, files = report(export, opts.get("--root", "."), int(opts.get("--worst", "20")))
        print(text, end="")
        if "--out-dir" in opts:
            out = Path(opts["--out-dir"])
            out.mkdir(parents=True, exist_ok=True)
            (out / "crates.tsv").write_text(tsv(CRATE_HEAD, crates))
            (out / "files.tsv").write_text(tsv(FILE_HEAD, files))
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
