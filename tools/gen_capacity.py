#!/usr/bin/env python3
"""The capacity table: docs/capacity/CAPACITY.md from the published ERAM and STARS capacity figures and ours.

Reads docs/capacity/figures.toml. Each figure is a published capacity of ERAM or STARS with its source
(document, where in it, date, a short quote), or `not_found` with why and the next step. Our measured
value is never typed in: each `ours` entry names a CI run, the evidence file that holds the run's
output, one line of it, and a regular expression whose single group is the number. A figure that is not
met, or has no measurement yet, carries a `hole` with why, the next step and `revisit = true`.
Standard library only; nothing is measured here.

Verdicts by what the evidence holds: "capacity tested" (a load run at or above the figure, with the ratio;
below when under it), "real peak held" (a recorded peak that was carried, not a capacity test; no ratio),
"sites only, not at load" (a site count without the track load), or unmeasured (a hole says why). Every
cited commit must be HEAD or an ancestor of it.

Usage:
  gen_capacity.py            write docs/capacity/CAPACITY.md
  gen_capacity.py --check    validate figures.toml and its evidence, and fail if CAPACITY.md is stale
"""
import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
FIGURES = Path("docs/capacity/figures.toml")
OUT = Path("docs/capacity/CAPACITY.md")
SYSTEMS = ("ERAM", "STARS")


CLAIMS = ("capacity", "held", "sites")


class CapacityError(Exception):
    pass


def is_ancestor(root, commit):
    """Whether `commit` is HEAD or in its history (git merge-base --is-ancestor)."""
    try:
        done = subprocess.run(["git", "-C", str(root), "merge-base", "--is-ancestor", commit, "HEAD"],
                              capture_output=True, text=True, check=False)
    except OSError as error:
        raise CapacityError(f"cannot run git to check commit {commit[:12]}: {error}") from error
    if done.returncode == 0:
        return True
    if done.returncode == 1:
        return False
    raise CapacityError(f"git cannot place commit {commit[:12]}: {done.stderr.strip()}")


# Tests replace this; the check in CI runs git.
ANCESTOR = is_ancestor


def text(entry, key, where):
    value = entry.get(key)
    if not isinstance(value, str) or not value.strip():
        raise CapacityError(f"{where}: no {key}")
    return value


def words(quote):
    return len(quote.split())


def check_source(fig, where):
    src = fig.get("source")
    if not isinstance(src, dict):
        raise CapacityError(f"{where}: no source")
    for key in ("doc", "where", "date", "quote", "grade"):
        text(src, key, f"{where} source")
    if src["grade"] not in ("primary", "secondary"):
        raise CapacityError(f"{where}: source grade is primary or secondary")
    if words(src["quote"]) > 15:
        raise CapacityError(f"{where}: the quote is over 15 words")
    return src


def check_reason(entry, key, where):
    block = entry.get(key)
    if not isinstance(block, dict):
        raise CapacityError(f"{where}: no {key}")
    text(block, "why", f"{where} {key}")
    text(block, "next_step", f"{where} {key}")
    return block


def read_evidence(root, ours, where):
    """The number the evidence gives, or an error: the file, the line and the group must all be there."""
    for key in ("run", "commit", "window", "kind", "claim", "path", "line", "extract", "unit"):
        text(ours, key, f"{where} ours")
    if ours["claim"] not in CLAIMS:
        raise CapacityError(f"{where}: claim is capacity, held or sites")
    if ours["claim"] == "held":
        text(ours, "label", f"{where} ours")
    if ours["claim"] == "capacity" and ours["kind"] == "recorded":
        raise CapacityError(f"{where}: a recorded hour holds a peak, it does not test capacity; claim held")
    if not re.fullmatch(r"\d{8,}", ours["run"]):
        raise CapacityError(f"{where}: the run is not a numeric run id")
    if not re.fullmatch(r"[0-9a-f]{40}", ours["commit"]):
        raise CapacityError(f"{where}: the commit is not 40 hex digits")
    if ours["kind"] not in ("synthetic", "recorded", "test"):
        raise CapacityError(f"{where}: kind is synthetic, recorded or test")
    path = root / ours["path"]
    try:
        body = path.read_text(encoding="utf-8")
    except OSError as error:
        raise CapacityError(f"{where}: cannot read evidence {ours['path']}: {error}") from error
    if not ANCESTOR(root, ours["commit"]):
        raise CapacityError(f"{where}: commit {ours['commit'][:12]} is not HEAD or an ancestor of it")
    if ours["run"] not in body:
        raise CapacityError(f"{where}: evidence {ours['path']} does not name run {ours['run']}")
    if ours["line"] not in body:
        raise CapacityError(f"{where}: the cited line is not in {ours['path']}")
    match = re.search(ours["extract"], ours["line"])
    if not match or match.lastindex != 1:
        raise CapacityError(f"{where}: the extract expression finds no single number in the cited line")
    return float(match.group(1).replace(",", ""))


def load(root, manifest):
    """[(figure, [(ours, value)])] in the file's order, validated."""
    figs = manifest.get("figure", [])
    if not figs:
        raise CapacityError("figures.toml has no figure")
    seen = set()
    out = []
    for fig in figs:
        fid = text(fig, "id", "a figure")
        if fid in seen:
            raise CapacityError(f"{fid}: twice")
        seen.add(fid)
        if fig.get("system") not in SYSTEMS:
            raise CapacityError(f"{fid}: system is ERAM or STARS")
        text(fig, "name", fid)
        text(fig, "unit", fid)
        if "not_found" in fig:
            if "value" in fig or "source" in fig:
                raise CapacityError(f"{fid}: not_found cannot also have a value or source")
            check_reason(fig, "not_found", fid)
            if "ours" in fig:
                raise CapacityError(f"{fid}: no published figure to measure against")
            out.append((fig, []))
            continue
        value = fig.get("value")
        if not isinstance(value, (int, float)) or isinstance(value, bool) or value <= 0:
            raise CapacityError(f"{fid}: no positive published value")
        check_source(fig, fid)
        measured = []
        for ours in fig.get("ours", []):
            got = read_evidence(root, ours, fid)
            if ours["unit"] != fig["unit"]:
                raise CapacityError(f"{fid}: ours is in {ours['unit']}, the figure in {fig['unit']}")
            measured.append((ours, got))
        tested = [got for o, got in measured if o["claim"] == "capacity"]
        if not tested or min(tested) < value:
            hole = check_reason(fig, "hole", fid)
            if hole.get("revisit") is not True:
                raise CapacityError(f"{fid}: a hole carries revisit = true")
        elif "hole" in fig:
            # Met, but only partly measured (a lower load, one site): the hole says what is left.
            hole = check_reason(fig, "hole", fid)
            if hole.get("revisit") is not True:
                raise CapacityError(f"{fid}: a hole carries revisit = true")
        out.append((fig, measured))
    return out


def number(value):
    if value == int(value):
        return f"{int(value):,}"
    return f"{value:,.2f}".rstrip("0").rstrip(".")


def cell(value):
    return str(value).replace("|", "/").replace("\n", " ")


def render(rows):
    lines = [
        "# Capacity against the published ERAM and STARS figures",
        "",
        "Generated by `tools/gen_capacity.py` from `docs/capacity/figures.toml`; do not edit. Our value is read from",
        "the output of a named CI run (`ours` run and evidence file), never typed in. A hole is a figure we do not",
        "meet or cannot measure yet, with the reason and the next step; every hole is revisited after 0.1.0.",
        "",
        "## Published figure and ours",
        "",
        "| Figure | System | Published | Source | Ours | Run, data | Times the figure | Verdict |",
        "|---|---|---|---|---|---|---|---|",
    ]
    holes, missing = [], []
    for fig, measured in rows:
        if "not_found" in fig:
            missing.append(fig)
            continue
        src = fig["source"]
        published = f"{number(fig['value'])} {fig['unit']}"
        source = (("[secondary source] " if src["grade"] == "secondary" else "")
                  + f"{src['doc']}, {src['where']}, {src['date']}: \"{src['quote']}\"")
        if src.get("also"):
            source += f"; also {src['also']}"
        if not measured:
            lines.append(f"| {cell(fig['name'])} | {fig['system']} | {published} | {cell(source)} | not measured | "
                         f"none | n/a | unmeasured, see hole |")
        for ours, got in measured:
            if ours["claim"] == "capacity":
                tested = "capacity tested" + (f" ({ours['kind']})" if ours["kind"] != "recorded" else "")
                verdict = tested if got >= fig["value"] else f"below, {tested}"
                times = f"{got / fig['value']:.2f}"
            elif ours["claim"] == "held":
                verdict, times = f"real peak held ({ours['label']})", "n/a"
            else:
                verdict, times = "sites only, not at load", "n/a"
            data = (f"run {ours['run']}, commit {ours['commit'][:12]}, {ours['kind']}: {ours['window']}")
            lines.append(f"| {cell(fig['name'])} | {fig['system']} | {published} | {cell(source)} | "
                         f"{number(got)} {ours['unit']} | {cell(data)} | {times} | {verdict} |")
        if "hole" in fig:
            holes.append(fig)
    lines += ["", "## Holes (revisit after 0.1.0)", ""]
    if holes:
        lines += ["| Figure | System | Why | Next step |", "|---|---|---|---|"]
        for fig in holes:
            lines.append(f"| {cell(fig['name'])} | {fig['system']} | {cell(fig['hole']['why'])} | "
                         f"{cell(fig['hole']['next_step'])} |")
    else:
        lines.append("None.")
    lines += ["", "## Not found", ""]
    if missing:
        lines += ["| Figure | System | Why | Next step |", "|---|---|---|---|"]
        for fig in missing:
            nf = fig["not_found"]
            lines.append(f"| {cell(fig['name'])} | {fig['system']} | {cell(nf['why'])} | {cell(nf['next_step'])} |")
    else:
        lines.append("None.")
    lines.append("")
    return "\n".join(lines)


def run(root, check):
    try:
        manifest = tomllib.loads((root / FIGURES).read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as error:
        raise CapacityError(f"cannot read {FIGURES}: {error}") from error
    table = render(load(root, manifest))
    if check:
        try:
            current = (root / OUT).read_text(encoding="utf-8")
        except OSError as error:
            raise CapacityError(f"cannot read {OUT}: {error}") from error
        if current != table:
            raise CapacityError(f"{OUT} is stale: run tools/gen_capacity.py")
        return f"capacity ok: {table.count(chr(10))} lines"
    (root / OUT).write_text(table, encoding="utf-8")
    return f"wrote {OUT}"


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args(argv)
    try:
        print(run(ROOT, args.check))
    except CapacityError as error:
        print(f"gen_capacity: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
