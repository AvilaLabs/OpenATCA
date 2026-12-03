#!/usr/bin/env python3
"""CI time budgets: per-stage slowdown of the synthetic scale load against its merge base.

The CI job runs `regional-scale-load --stages` for the head build and the base build alternately
(head-1, base-1, head-2, ...) on one runner and leaves the reports as `head-N.txt` and `base-N.txt`
in one directory. A stage fails only when its median head/base ratio of window totals is at least
MEDIAN_RATIO, every round's ratio is at least ROUND_RATIO, and the base time of the stage is at
least MIN_SHARE of the whole step. A stage of at least MID_SHARE and under MIN_SHARE is judged with
the wider rule WIDE_MEDIAN_RATIO and WIDE_ROUND_RATIO, which two runs of identical code on a
GitHub runner did not trip (see WIDE_SOURCE). A stage under MID_SHARE is reported and not judged.
A stage that the base report lacks (a base commit from before the stage was measured) is reported
and not judged. A wide absolute
ceiling on the whole step (`.github/quality/time-budgets.json`) is a backstop. Only the stage
rows of a report are read: they hold synthetic-load times and nothing else.
"""
import argparse
import json
import os
import statistics
import sys
from pathlib import Path

MEDIAN_RATIO = 1.25
ROUND_RATIO = 1.10
MIN_SHARE = 0.05
MID_SHARE = 0.01
WIDE_MEDIAN_RATIO = 1.40
WIDE_ROUND_RATIO = 1.20
# Two runs of identical code (runs 47124224137, jobs ident-1 and ident-2, 2026-12-03, 5 paired rounds
# each, head and base built from one commit): in the 1% to 5% stages (prepare rows 2.8%, raster
# 2.5%, digest 3.7%) the largest median ratio was 1.042 and the largest single round 1.056. The
# limits are 9.5 times the median excess and 3.6 times the round excess seen.
WIDE_SOURCE = "run 47124224137"
WHOLE_STEP = "step, wall"
COLUMN = "total_us"
BASE_BUILD_FAILED = "base-build-failed"


class ReportError(ValueError):
    pass


def parse_report(text):
    """The `stage -> total_us` rows of one `--stages` report."""
    lines = text.splitlines()
    for at, line in enumerate(lines):
        if line.split("\t")[0] == "stage":
            header = line.split("\t")
            break
    else:
        raise ReportError("no stage table (no `stage` header row)")
    if COLUMN not in header:
        raise ReportError(f"stage table has no {COLUMN} column")
    col = header.index(COLUMN)
    rows = {}
    for line in lines[at + 1 :]:
        if not line.strip() or line.startswith("#"):
            break
        cells = line.split("\t")
        if len(cells) != len(header) or not cells[col].isdigit():
            raise ReportError(f"unparsable stage row {line!r}")
        if cells[0] in rows:
            raise ReportError(f"stage {cells[0]!r} appears twice")
        rows[cells[0]] = int(cells[col])
    if WHOLE_STEP not in rows:
        raise ReportError(f"no {WHOLE_STEP!r} row")
    return rows


def load_budgets(path):
    """(ceiling_us, accepted, errors) from the checked-in budget file."""
    try:
        data = json.loads(Path(path).read_text())
    except (OSError, ValueError) as err:
        return None, [], [f"{path}: unreadable budget file: {err}"]
    errors = []
    ceiling = data.get("ceiling_us") if isinstance(data, dict) else None
    if not isinstance(ceiling, int) or isinstance(ceiling, bool) or ceiling <= 0:
        errors.append(f"{path}: ceiling_us must be a positive whole number of microseconds")
        ceiling = None
    accepted = data.get("accepted", []) if isinstance(data, dict) else []
    if not isinstance(accepted, list):
        errors.append(f"{path}: accepted must be a list")
        accepted = []
    good = []
    for entry in accepted:
        ok = (
            isinstance(entry, dict)
            and isinstance(entry.get("stage"), str)
            and isinstance(entry.get("max_ratio"), (int, float))
            and not isinstance(entry.get("max_ratio"), bool)
            and entry["max_ratio"] > 1
            and isinstance(entry.get("base_commit"), str)
            and len(entry["base_commit"]) >= 7
            and isinstance(entry.get("reason"), str)
            and entry["reason"].strip()
        )
        if ok:
            good.append(entry)
        else:
            errors.append(f"{path}: accepted entry {entry!r} needs stage, max_ratio > 1, base_commit, reason")
    return ceiling, good, errors


def accepted_ratio(accepted, stage, base_commit):
    """The accepted max ratio for `stage` at this base commit, or None."""
    for entry in accepted:
        if entry["stage"] == stage and base_commit and base_commit.startswith(entry["base_commit"]):
            return float(entry["max_ratio"])
    return None


def ratio(head, base):
    if base == 0:
        return 1.0 if head == 0 else float("inf")
    return head / base


def evaluate(heads, bases, ceiling_us, accepted, base_commit):
    """(rows, failures, notes). `heads` and `bases` are lists of per-round `stage -> total_us`."""
    failures, notes, rows = [], [], []
    for side, reports in (("head", heads), ("base", bases)):
        names = [set(r) for r in reports]
        for at, found in enumerate(names):
            for stage in sorted(set().union(*names) - found):
                failures.append(f"{side} round {at + 1}: stage {stage!r} missing from the report")
    if failures:
        return rows, failures, notes
    head_names, base_names = set(heads[0]), set(bases[0])
    head_whole = statistics.median(r[WHOLE_STEP] for r in heads)
    for stage in sorted(head_names - base_names):
        notes.append(f"stage {stage!r}: new (in head, not in base); not judged")
        head_med = statistics.median(r[stage] for r in heads)
        share = head_med / head_whole if head_whole else 0.0
        rows.append((stage, None, head_med, share, None, None, "new, not judged", []))
    for stage in sorted(base_names - head_names):
        notes.append(f"stage {stage!r}: gone (in base, not in head); not judged")
    whole_base = statistics.median(r[WHOLE_STEP] for r in bases)
    for stage in sorted(head_names & base_names):
        ratios = [ratio(h[stage], b[stage]) for h, b in zip(heads, bases)]
        median = statistics.median(ratios)
        base_med = statistics.median(r[stage] for r in bases)
        head_med = statistics.median(r[stage] for r in heads)
        share = base_med / whole_base if whole_base else 0.0
        limit = MEDIAN_RATIO
        accepted_max = accepted_ratio(accepted, stage, base_commit)
        if accepted_max is not None:
            limit = accepted_max
        judged = share >= MID_SHARE
        wide = judged and share < MIN_SHARE
        round_limit = ROUND_RATIO
        if wide:
            limit = WIDE_MEDIAN_RATIO if accepted_max is None else accepted_max
            round_limit = WIDE_ROUND_RATIO
        slow = median >= limit and min(ratios) >= round_limit
        if not judged:
            verdict = "reported only (small)"
        elif slow:
            verdict = "FAIL (wide rule)" if wide else "FAIL"
            failures.append(
                f"stage {stage!r}: median ratio {median:.3f} >= {limit:.2f} and every round >= "
                f"{round_limit:.2f} (lowest {min(ratios):.3f}); base {base_med} us, head {head_med} us"
                + (f"; share {share * 100:.1f}% is judged with the wide rule" if wide else "")
            )
        else:
            verdict = "ok (wide rule)" if wide else "ok"
        if accepted_max is not None and judged:
            verdict += f" (accepted up to {accepted_max:.2f})"
        rows.append((stage, base_med, head_med, share, median, min(ratios), verdict, ratios))
    if ceiling_us is not None and head_whole > ceiling_us:
        failures.append(
            f"whole step: head median {head_whole:.0f} us is over the ceiling {ceiling_us} us"
        )
    return rows, failures, notes


def collect(reports_dir, rounds):
    """Parse head-N.txt and base-N.txt for N in 1..rounds; (heads, bases, failures)."""
    failures = []
    d = Path(reports_dir)
    if (d / BASE_BUILD_FAILED).exists():
        failures.append("base build failed: no base reports to compare against")
    sides = {"head": [], "base": []}
    for side, found in sides.items():
        if side == "base" and failures:
            continue
        for n in range(1, rounds + 1):
            path = d / f"{side}-{n}.txt"
            try:
                found.append(parse_report(path.read_text()))
            except OSError:
                failures.append(f"{side} round {n}: no report ({path.name}); the run failed or did not happen")
            except ReportError as err:
                failures.append(f"{side} round {n}: {err}")
    return sides["head"], sides["base"], failures


def table(rows, ceiling_us, head_whole, rounds, base_commit):
    out = [
        "### CI time budgets",
        "",
        f"Base commit `{base_commit or 'unknown'}`, {rounds} paired rounds; times are window totals (median over rounds).",
        "",
        "| stage | base ms | head ms | share of step | median ratio | lowest round | rounds | verdict |",
        "|---|---:|---:|---:|---:|---:|---|---|",
    ]
    for stage, base, head, share, median, low, verdict, ratios in rows:
        if base is None:
            out.append(f"| {stage} | - | {head / 1000:.1f} | {share * 100:.1f}% | - | - | - | {verdict} |")
            continue
        each = " ".join(f"{r:.2f}" for r in ratios)
        out.append(
            f"| {stage} | {base / 1000:.1f} | {head / 1000:.1f} | {share * 100:.1f}% | {median:.3f} | {low:.3f} | {each} | {verdict} |"
        )
    if ceiling_us is not None and head_whole is not None:
        out += ["", f"Whole step, head median {head_whole / 1000:.1f} ms against the ceiling {ceiling_us / 1000:.1f} ms."]
    out += [
        "",
        f"A stage fails at a median ratio of {MEDIAN_RATIO} with every round at {ROUND_RATIO} or more and a base share of at least {MIN_SHARE * 100:.0f}%.",
        f"A stage with a base share of {MID_SHARE * 100:.0f}% to under {MIN_SHARE * 100:.0f}% fails at {WIDE_MEDIAN_RATIO} with every round at {WIDE_ROUND_RATIO} or more.",
    ]
    return out


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--reports", required=True, help="directory holding head-N.txt and base-N.txt")
    ap.add_argument("--budgets", default=".github/quality/time-budgets.json")
    ap.add_argument("--base-commit", default="")
    ap.add_argument("--rounds", type=int, default=5)
    ap.add_argument("--summary", default=os.environ.get("GITHUB_STEP_SUMMARY", ""))
    args = ap.parse_args(argv)

    ceiling, accepted, failures = load_budgets(args.budgets)
    heads, bases, collect_failures = collect(args.reports, args.rounds)
    failures += collect_failures
    rows, notes, head_whole = [], [], None
    if not collect_failures:
        rows, eval_failures, notes = evaluate(heads, bases, ceiling, accepted, args.base_commit)
        failures += eval_failures
        head_whole = statistics.median(r[WHOLE_STEP] for r in heads)
    lines = table(rows, ceiling, head_whole, args.rounds, args.base_commit)
    if notes:
        lines += [""] + [f"- {n}" for n in notes]
    if failures:
        lines += ["", "**Failed**", ""] + [f"- {f}" for f in failures]
    else:
        lines += ["", "No stage over its budget."]
    text = "\n".join(lines) + "\n"
    print(text)
    if args.summary:
        with open(args.summary, "a") as out:
            out.write(text)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
