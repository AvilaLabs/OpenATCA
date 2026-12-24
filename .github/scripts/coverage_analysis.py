#!/usr/bin/env python3
"""Analysis of the code the tests do not run in the safety crates (row w6-06, OA-MEAS-003).

    coverage_analysis.py sources [--root DIR]
    coverage_analysis.py packages
    coverage_analysis.py regions LISTING [--root DIR]
    coverage_analysis.py generate LISTING DOCS [--root DIR]
    coverage_analysis.py check LISTING DOCS [--root DIR]

LISTING is the output of `llvm-cov show --show-branches=count` that the check's run attaches
(`show-nightly-branch.txt`; `packages` prints the `-p` arguments of the tests that run is made of). DOCS is `docs/verification`: `coverage/<crate>.md` hold the rows (the display core is `oa-display-core`) and
`COVERAGE_ANALYSIS.md` is the generated index with the totals. The tables have one row for
each region of safety-crate production code that no test ran: a run of lines with a count of zero,
or a run of lines that were run but have a branch that never went one way. A region is named by its
file, its first and last line and a key, the SHA-1 of the name of its function, the GUARD_LINES code
lines before it in that function (the condition that leads to it) and its own source text, with the
white space collapsed. So the entry stays with its code when the function moves, and is asked for again
when the condition or the code changes. A row says the class
of the region and why; the classes are in the document. `check` fails when a region of the listing
has no row, a row is badly formed, a reason cannot be checked, or a row is `unreviewed`. Both it and
`generate` cover the crates of REVIEWED; `regions` lists every safety crate. The files of OPEN_FILES are left out until they are reviewed. `sources` prints the source files of the safety crates, for `llvm-cov show`; `generate` writes the tables and the index again, keeping the class and reason of each row it
finds again and giving a new region the class `unreviewed`. Standard library only.

Left out: files that a `#[cfg(test)] mod name;` declaration mounts, and items written under
`#[cfg(test)]` (inline test modules). Items under `#[cfg(any(test, ...))]` are kept and are
class `deactivated`: they are compiled only for tests or for a feature.
"""
import collections
import hashlib
import os
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import coverage_report  # noqa: E402

def source_dir(crate):
    """`crates/oa-ca/src/`, or `crates/oa-display/src/core/` for the display core."""
    name, _, inner = crate.partition("/")
    return f"crates/{name}/src/" + (f"{inner}/" if inner else "")


SAFE = tuple(source_dir(c) for c in coverage_report.SAFETY)
# The tables the check covers, one for each crate whose every region has been reviewed, with the packages whose
# tests the check runs for it. To add a crate, add its line here and run `generate`; never take one out.
REVIEWED = {
    "oa-ca": ("oa-ca",),
    "oa-display-core": ("oa-display", "oa-scope-core", "oa-reference-display"),
    "oa-msaw": ("oa-msaw",),
    "oa-net-state": ("oa-net-state", "oa-safety"),
    "oa-sha256": ("oa-sha256",),
}
# Files of a reviewed crate that are still to be reviewed: the check prints how many regions they have and does not
# fail on them. A file goes out of this list when its last region has a class; none is ever put in.
OPEN_FILES = frozenset(f"crates/oa-display/src/core/{name}.rs" for name in (
    "interaction", "safety", "scene", "toolbar", "traffic",
))
CLASSES = ("defensive", "unreachable", "needs-test", "dead", "deactivated", "instrumentation", "unreviewed")
FILE_LINE = re.compile(r"^/.*?/(crates/[^:]*\.rs):$")
SOURCE_LINE = re.compile(r"^\s*(\d+)\|\s*([0-9.]+[kMG]?)?\|(.*)$")
BRANCH_LINE = re.compile(r"^  \|  Branch \((\d+):(\d+)\): \[True: ([0-9.]+[kMG]?), False: ([0-9.]+[kMG]?)\]")
ROW = re.compile(r"^\| `([^`]+):(\d+)-(\d+)` \| (line|branch) \| ([a-z-]+) \| (.*) \| `([0-9a-f]{10}(?:#\d+)?)` \|$")


def parse(text):
    """{path: {'lines': {n: (count, source)}, 'branches': {n: set of (col, side)}}} of the safety files."""
    files = {}
    current = None
    for raw in text.splitlines():
        found = FILE_LINE.match(raw)
        if found:
            path = found.group(1)
            current = files.setdefault(path, {"lines": {}, "branches": collections.defaultdict(set), "taken": {}}) if path.startswith(SAFE) else None
            continue
        if current is None:
            continue
        found = SOURCE_LINE.match(raw)
        if found:
            current["lines"][int(found.group(1))] = (found.group(2) or "", found.group(3))
            continue
        found = BRANCH_LINE.match(raw)
        if found:
            # The listing repeats a branch for each copy of a generic or inlined function, and a copy that
            # never ran shows 0 and 0. A side is untaken when no copy took it.
            line, col = int(found.group(1)), int(found.group(2))
            taken = current["taken"].setdefault((line, col), [False, False])
            taken[0] = taken[0] or found.group(3) != "0"
            taken[1] = taken[1] or found.group(4) != "0"
    for data in files.values():
        for (line, col), (true, false) in data.pop("taken").items():
            if not true:
                data["branches"][line].add((col, "true"))
            if not false:
                data["branches"][line].add((col, "false"))
    return files


def blank(source):
    """Source that carries no code of its own: blank, a comment, or a closing bracket."""
    stripped = source.strip()
    return stripped == "" or stripped.startswith("//") or re.fullmatch(r"[)}\];,]*", stripped) is not None


def mask_literals(source):
    source = re.sub(r'"(?:\\.|[^"\\])*"', '""', source)
    source = re.sub(r"'(?:\\.|[^'\\])'", "''", source)
    return source.split("//", 1)[0]


def spans(lines):
    """({line: 'test'} for items under cfg(test), {line: attribute} for items under cfg(any(test..)))."""
    test, oracle = set(), {}
    numbers = sorted(lines)
    index = 0
    while index < len(numbers):
        n = numbers[index]
        stripped = lines[n][1].strip()
        kind = None
        if stripped.startswith("#[cfg(test)]"):
            kind = "test"
        elif stripped.startswith("#[cfg(any(test"):
            kind = stripped
        if kind is None:
            index += 1
            continue
        # The item is the next one: past any further attributes (which may take several lines), to the
        # brace that closes it, or to the `;` or `,` outside every bracket that ends an item without one
        # (a `use`, a struct field, a field of a struct literal).
        depth, inner, attribute, opened, end = 0, 0, 0, False, index
        for position in range(index + 1, len(numbers)):
            code = mask_literals(lines[numbers[position]][1])
            end = position
            if attribute or (not opened and inner == 0 and code.strip().startswith("#[")):
                attribute += code.count("[") - code.count("]")
                continue
            depth += code.count("{") - code.count("}")
            inner += code.count("(") + code.count("[") - code.count(")") - code.count("]")
            opened = opened or "{" in code
            if (opened and depth <= 0) or (not opened and inner <= 0 and code.rstrip().endswith((";", ","))):
                break
        for position in range(index, end + 1):
            if kind == "test":
                test.add(numbers[position])
            else:
                oracle[numbers[position]] = kind
        index = end + 1
    return test, oracle


FN = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:unsafe\s+)?fn\s+(\w+)")


def owner(lines, n):
    """The line of the `fn` that holds line n (the nearest one above whose text opens a function)."""
    for m in range(n, 0, -1):
        if m in lines and FN.match(lines[m][1]):
            return m
    return 0


GUARD_LINES = 3


def guard(lines, start):
    """The name of the function that holds line `start` and the code lines just before it there."""
    head = owner(lines, start)
    before = [lines[m][1] for m in range(head, start) if m in lines and not blank(lines[m][1])]
    name = FN.match(lines[head][1]).group(1) if head else ""
    return [name] + before[-GUARD_LINES:]


def key_of(texts):
    body = "\n".join(" ".join(t.split()) for t in texts)
    return hashlib.sha1(body.encode()).hexdigest()[:10]


def regions(files, mounted):
    """Rows (path, start, end, kind, key, note) for the regions the tests do not run."""
    rows = []
    for path in sorted(files):
        if path in mounted:
            continue
        data = files[path]
        lines = data["lines"]
        test, oracle = spans(lines)
        counted = [n for n in sorted(lines) if lines[n][0] != "" and n not in test]
        unrun = [n for n in counted if lines[n][0] == "0" and not blank(lines[n][1])]
        seen = collections.Counter()

        def group(members, kind):
            """Runs of the members in one function; a branch run may span lines that were run."""
            run = []
            for n in members:
                if run and (owner(lines, run[-1]) != owner(lines, n) or (
                    kind == "line" and any(lines[m][0] != "" and m not in test for m in range(run[-1] + 1, n))
                )):
                    emit(run, kind)
                    run = []
                run.append(n)
            if run:
                emit(run, kind)

        def emit(run, kind):
            # The text of a branch says which side is untaken: the same line with the other side untaken is
            # another region.
            sides = {n: " ".join(side for _, side in sorted(data["branches"][n])) if kind == "branch" else "" for n in run}
            texts = [f"{lines[n][1]} {sides[n]}" for n in run if not blank(lines[n][1]) or n == run[0]]
            key = key_of(guard(lines, run[0]) + texts)
            seen[(kind, key)] += 1
            suffix = "" if seen[(kind, key)] == 1 else f"#{seen[(kind, key)]}"
            note = ""
            tags = {oracle[n] for n in run if n in oracle}
            if tags and all(n in oracle for n in run):
                note = sorted(tags)[0]
            rows.append((path, run[0], run[-1], kind, key + suffix, note))

        group(unrun, "line")
        unrun_set = set(unrun)
        branch_lines = [n for n in sorted(data["branches"]) if n in lines and n not in test and n not in unrun_set and lines[n][0] != ""]
        group(branch_lines, "branch")
    return sorted(rows, key=lambda r: (r[0], r[1], r[3]))


def table_rows(text):
    """{(path, kind, key): (start, end, class, reason)} of a table, and the bad rows."""
    rows, bad = {}, []
    for raw in text.splitlines():
        if not raw.startswith("| `"):
            continue
        found = ROW.match(raw)
        if not found or found.group(5) not in CLASSES:
            bad.append(raw)
            continue
        path, start, end, kind, cls, reason, key = found.groups()
        rows[(path, kind, key)] = (int(start), int(end), cls, reason)
    return rows, bad


def group_of(path):
    """The file of the table that holds a source file: the crate, or `oa-display-core`."""
    parts = path.split("/")
    return "oa-display-core" if parts[1] == "oa-display" else parts[1]


def reviewed(path):
    """Whether the check covers a source file."""
    return group_of(path) in REVIEWED and path not in OPEN_FILES


def read_tables(directory):
    rows, bad = {}, []
    for table in sorted(Path(directory).glob("*.md")):
        got, wrong = table_rows(table.read_text())
        rows.update(got)
        bad += [f"{table.name}: {row}" for row in wrong]
    return rows, bad


def test_names(root):
    """The names of the functions in the Rust sources under `crates/` and `tools/`."""
    names = set()
    for top in ("crates", "tools"):
        for directory, _, files in os.walk(Path(root) / top):
            for name in files:
                if name.endswith(".rs"):
                    names.update(re.findall(r"\bfn\s+(\w+)", (Path(directory) / name).read_text(errors="replace")))
    return names


CITE = re.compile(r"((?:[\w.-]+/)*[\w.-]+\.rs):(\d+(?:-\d+)?(?:,\s*\d+(?:-\d+)?)*)")


def cites(reason):
    """[(file, line)] named in a reason: `file.rs:12`, `file.rs:12-30` and `file.rs:12, 40`."""
    out = []
    for found in CITE.finditer(reason):
        for part in found.group(2).split(","):
            for number in part.split("-"):
                out.append((found.group(1), int(number)))
    return out


def line_counts(root):
    """{path relative to root: number of lines} of every Rust file under `crates/` and `tools/`."""
    counts = {}
    for top in ("crates", "tools"):
        for directory, _, files in os.walk(Path(root) / top):
            for name in files:
                if name.endswith(".rs"):
                    path = Path(directory) / name
                    counts[path.relative_to(root).as_posix()] = len(path.read_text(errors="replace").splitlines())
    return counts


def bad_cites(path, start, kind, reason, counts):
    """The cites of a reason that name a file that does not exist or a line past its end. A name
    with a directory is a path from the root; a bare name is the file of that name in the row's own
    directory, else one of the row's own crate."""
    here = path.rsplit("/", 1)[0] + "/"
    crate = "/".join(path.split("/")[:2]) + "/"
    out = []
    for name, line in cites(reason):
        if "/" in name:
            lengths = [counts[name]] if name in counts else []
        else:
            lengths = [n for p, n in counts.items() if p == here + name]
            lengths = lengths or [n for p, n in counts.items() if p.startswith(crate) and p.rsplit("/", 1)[-1] == name]
        if not lengths:
            out.append(f"{path}:{start} {kind}: the reason cites {name}:{line}, a file that does not exist")
        elif line < 1 or line > max(lengths):
            out.append(f"{path}:{start} {kind}: the reason cites {name}:{line}, past the {max(lengths)} lines of the file")
    return out


def weak(rows, root):
    """Rows whose reason cannot be checked: an `instrumentation` row must name a test that exists, a
    `defensive` or `unreachable` one the file and line that establish its invariant, and every file:line a reason cites
    must exist and lie within the file."""
    names = None
    counts = line_counts(root)
    out = []
    for (path, kind, key), (start, _, cls, reason) in sorted(rows.items()):
        if cls == "instrumentation":
            found = re.search(r"test `(\w+)`", reason)
            names = test_names(root) if names is None else names
            if not found or found.group(1) not in names:
                out.append(f"{path}:{start} {kind}: an instrumentation row names a test (write test `name`) that exists in the tree")
        if cls in ("defensive", "unreachable") and not CITE.search(reason):
            out.append(f"{path}:{start} {kind}: a row of class {cls} names the file:line that establishes its invariant")
        out += bad_cites(path, start, kind, reason, counts)
    return out


def unreviewed(rows):
    """The rows nobody has given a class."""
    return [f"{path}:{start} {kind}: unreviewed" for (path, kind, _), (start, _, cls, _) in sorted(rows.items()) if cls == "unreviewed"]


def source_files(root):
    """The Rust files of the safety crates, as paths under the root."""
    root = Path(root)
    return sorted(p.relative_to(root).as_posix() for d in SAFE for p in (root / d).rglob("*.rs"))


def auto(note):
    if note:
        return "deactivated", f"compiled only under `{note}`, a reference path for the tests or a feature"
    return "unreviewed", "not yet analysed"


def render_table(group, found, old):
    out = []
    for path, start, end, kind, key, note in found:
        cls, reason = old[(path, kind, key)][2:] if (path, kind, key) in old else auto(note)
        out.append(f"| `{path}:{start}-{end}` | {kind} | {cls} | {reason} | `{key}` |")
    counts = collections.Counter(row.split(" | ")[2] for row in out)
    summary = ", ".join(f"{counts.get(c, 0)} {c}" for c in CLASSES)
    return (
        f"# Coverage analysis, {group}\n\nRegions: {len(out)} ({summary}).\n\n"
        "Generated by `coverage_analysis.py generate`; the class and reason of a row are edited by hand "
        "(classes in `../COVERAGE_ANALYSIS.md`).\n\n| region | kind | class | reason | key |\n|---|---|---|---|---|\n"
        + "\n".join(out)
        + "\n"
    ), counts


def load(listing, root):
    mounted = coverage_report.cfg_test_files(root)
    return regions(parse(Path(listing).read_text()), mounted)


def main(argv):
    args = argv[1:]
    root = "."
    if "--root" in args:
        i = args.index("--root")
        root = args[i + 1]
        del args[i:i + 2]
    if args == ["sources"]:
        print("\n".join(source_files(root)))
        return 0
    if args == ["packages"]:
        for package in sorted({p for packages in REVIEWED.values() for p in packages}):
            print(f"-p\n{package}")
        return 0
    if len(args) == 2 and args[0] == "regions":
        files = parse(Path(args[1]).read_text())
        for path, start, end, kind, key, note in load(args[1], root):
            print(f"{path}:{start}-{end}\t{kind}\t{key}\t{note}")
            for n in range(start, end + 1):
                count, source = files[path]["lines"].get(n, ("", ""))
                sides = "/".join(side for _, side in sorted(files[path]["branches"].get(n, ()))) if kind == "branch" else ""
                if (kind == "line" and count == "0") or sides:
                    print(f"  {n}\t{sides or 'not run'}\t{source}")
        return 0
    if len(args) == 3 and args[0] in ("generate", "check"):
        every = load(args[1], root)
        found = [row for row in every if reviewed(row[0])]
        docs = Path(args[2])
        directory = docs / "coverage"
        old, bad = read_tables(directory)
        if args[0] == "generate":
            directory.mkdir(parents=True, exist_ok=True)
            groups = collections.defaultdict(list)
            for row in found:
                groups[group_of(row[0])].append(row)
            for stale in directory.glob("*.md"):
                if stale.stem not in groups:
                    stale.unlink()
            totals = {}
            for group, rows in sorted(groups.items()):
                text, counts = render_table(group, rows, old)
                (directory / f"{group}.md").write_text(text)
                totals[group] = counts
            index = docs / "COVERAGE_ANALYSIS.md"
            preface = index.read_text().partition("<!-- table -->")[0] if index.exists() else ""
            lines = ["| crate | regions | " + " | ".join(CLASSES) + " |", "|---|---|" + "---|" * len(CLASSES)]
            for group, counts in totals.items():
                lines.append(f"| [{group}](coverage/{group}.md) | {sum(counts.values())} | " + " | ".join(str(counts.get(c, 0)) for c in CLASSES) + " |")
            total = collections.Counter()
            for counts in totals.values():
                total.update(counts)
            lines.append(f"| all | {sum(total.values())} | " + " | ".join(str(total.get(c, 0)) for c in CLASSES) + " |")
            index.write_text(preface + "<!-- table -->\n\nGenerated by `coverage_analysis.py generate`.\n\n" + "\n".join(lines) + "\n")
            return 0
        have = {(p, k, key) for p, _, _, k, key, _ in found}
        missing = [r for r in found if (r[0], r[3], r[4]) not in old]
        for row in bad:
            print(f"bad row: {row}")
        problems = weak(old, root)
        still = unreviewed(old)
        for problem in still:
            print(f"::error::{problem}")
        for problem in problems:
            print(f"::error::{problem}")
        for path, start, end, kind, key, _ in missing:
            print(f"::error::no entry for {kind} region {path}:{start}-{end} key {key} in {directory}")
        stale = [k for k in old if k not in have]
        if stale:
            print(f"{len(stale)} entries of {directory} match no region of the listing (remove them with `generate`)")
        print(f"{len(found)} regions, {len(missing)} without an entry, {len(bad)} bad rows, {len(problems)} rows with a reason that cannot be checked, {len(still)} unreviewed")
        rest = collections.Counter(
            row[0] if group_of(row[0]) in REVIEWED else group_of(row[0]) for row in every if not reviewed(row[0])
        )
        for group, count in sorted(rest.items()):
            print(f"not covered by this check yet: {group}, {count} regions")
        return 1 if (missing or bad or problems or still) else 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
