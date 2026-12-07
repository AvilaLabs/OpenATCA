#!/usr/bin/env python3
"""Summarise the before/after runs of regional-scale-load (row w2-38).

usage: before_after.py DIR [LABEL]

DIR holds LOAD-SIDE-ROUND.out and LOAD-SIDE-ROUND.err (stdout, and stderr of /usr/bin/time -v) for
loads A (no render, 600 s), B (scope drawn, terrain warning on, a few frames), C (60 s of the
drawn load with --stages, head only), D (B with --ca-reference) and E (the drawn load for 600 s, head
only), sides old, oldp (old plus the allowance patch) and head. A run stopped by `timeout` has exit
status 124 and shows as TIMEOUT with the frames its --progress lines show.
Prints, for each load and side, peak resident memory, frame compute p50/p99/max and wall time per
round with the median, then each stage's total over the window (load C), then whether the two sides
of a load printed the same counts. Timing, memory and machine lines are left out of that
comparison, and a difference in a work counter (WORK) is printed without failing. Exit code 1 when
a load's other counts differ or a run failed.
"""
import re
import statistics
import sys
from pathlib import Path

PAIRS = {"A": ("old", "head"), "B": ("oldp", "head"), "D": ("oldp", "head")}
HEAD_ONLY = ("C", "E")
# Counts of the work an algorithm did, not of what it output: the faster conflict alert scans fewer
# grid cells for the same alerts. A difference here is printed and does not fail the run.
WORK = ("CA grid_work / frame",)
TIMING = (
    "frame compute ms",
    "CA cycle alone (reference) ms",
    "frame on-CPU ms",
    "frame run-queue wait ms",
    "peak RSS MiB",
    "wall s (setup / total)",
)


def seconds(text):
    """Seconds of /usr/bin/time's [h:]m:ss(.cc) wall clock."""
    total = 0.0
    for part in text.strip().split(":"):
        total = total * 60 + float(part)
    return total


def time_err(path):
    """(peak KiB, wall seconds) from the stderr of /usr/bin/time -v."""
    text = path.read_text()
    kib = re.search(r"Maximum resident set size \(kbytes\): (\d+)", text)
    wall = re.search(r"Elapsed \(wall clock\) time \(h:mm:ss or m:ss\): (\S+)", text)
    if not kib or not wall:
        raise ValueError(f"{path}: no /usr/bin/time -v figures")
    return int(kib.group(1)), seconds(wall.group(1))


def exit_status(path):
    """The exit status /usr/bin/time -v records, 0 when it records none."""
    m = re.search(r"Exit status: (\d+)", path.read_text())
    return int(m.group(1)) if m else 0


def frames_done(path):
    """How many --progress lines (one per frame) a run's stderr holds."""
    return sum(1 for line in path.read_text().splitlines() if line.startswith("second "))


def report_lines(path):
    """The label to value map of a report's two-space-indented rows, and its first '==' heading."""
    rows, heading = {}, ""
    for line in path.read_text().splitlines():
        if line.startswith("== ") and not heading:
            heading = line
        elif line.startswith("  ") and line.strip():
            parts = re.split(r"\s{2,}", line.strip(), maxsplit=1)
            if len(parts) == 2:
                rows[parts[0]] = parts[1]
    return rows, heading


def frame_ms(rows, label="frame compute ms"):
    """(p50, p99, max) in ms of a 'p50 X  p99 Y  max Z' row."""
    m = re.match(r"p50 ([\d.]+)\s+p99 ([\d.]+)\s+max ([\d.]+)", rows[label])
    if not m:
        raise ValueError(f"{label}: {rows[label]!r}")
    return tuple(float(x) for x in m.groups())


def stage_totals(path):
    """Stage name to total microseconds over the window, from the stage table."""
    out, on = {}, False
    for line in path.read_text().splitlines():
        f = line.split("\t")
        if f[0] == "stage" and "total_us" in f:
            on, col = True, f.index("total_us")
        elif on:
            if len(f) <= col or not f[col].isdigit():
                break
            out[f[0]] = int(f[col])
    return out


def rounds(d, load, side):
    n = 1
    while (d / f"{load}-{side}-{n}.out").exists():
        yield d / f"{load}-{side}-{n}"
        n += 1


def same_counts(a, b):
    """Differences between two reports' count rows: (label, a value, b value) for each."""
    (ra, ha), (rb, hb) = (report_lines(a), report_lines(b))
    diffs = [("heading", ha, hb)] if ha != hb else []
    for label in sorted(set(ra) | set(rb)):
        if label in TIMING:
            continue
        if ra.get(label) != rb.get(label):
            diffs.append((label, ra.get(label, "(absent)"), rb.get(label, "(absent)")))
    return diffs


def main(argv):
    d = Path(argv[1])
    label = argv[2] if len(argv) > 2 else ""
    bad = False
    print(f"### Before/after {label}".rstrip())
    for load in "ABCDE":
        sides = ("head",) if load in HEAD_ONLY else PAIRS[load]
        print(f"\n#### Load {load}")
        print("side\tround\tpeak MiB\tframe p50 ms\tframe p99 ms\tframe max ms\twall s")
        for side in sides:
            peaks, p99s, walls = [], [], []
            for stem in rounds(d, load, side):
                kib, wall = time_err(stem.with_suffix(".err"))
                rows, _ = report_lines(stem.with_suffix(".out"))
                code = exit_status(stem.with_suffix(".err"))
                if code not in (0, 124):
                    print(f"{side}\t{stem.name.rsplit('-', 1)[1]}\tFAILED, exit status {code}")
                    bad = True
                    continue
                if code == 124:
                    done = frames_done(stem.with_suffix(".err"))
                    print(f"{side}\t{stem.name.rsplit('-', 1)[1]}\tTIMEOUT after {wall:.0f} s, {done} frames done, peak {kib / 1024:.0f} MiB")
                    continue
                p50, p99, mx = frame_ms(rows) if "frame compute ms" in rows else (0, 0, 0)
                peaks.append(kib / 1024)
                p99s.append(p99)
                walls.append(wall)
                print(f"{side}\t{stem.name.rsplit('-', 1)[1]}\t{kib / 1024:.0f}\t{p50:.1f}\t{p99:.1f}\t{mx:.1f}\t{wall:.1f}")
            if peaks:
                print(f"{side}\tmedian\t{statistics.median(peaks):.0f}\t\t{statistics.median(p99s):.1f}\t\t{statistics.median(walls):.1f}")
        if load == "D":
            for side in sides:
                ref = [frame_ms(r, "CA cycle alone (reference) ms")[1] for r in (report_lines(s.with_suffix('.out'))[0] for s in rounds(d, "D", side)) if "CA cycle alone (reference) ms" in r]
                if ref:
                    print(f"{side}\tCA cycle alone p99 ms, median\t{statistics.median(ref):.1f}")
        if load == "C":
            per = [stage_totals(s.with_suffix(".out")) for s in rounds(d, "C", "head")]
            if per:
                print("\nstage\tmedian window total us\trounds")
                for name in per[0]:
                    vals = [r[name] for r in per if name in r]
                    print(f"{name}\t{statistics.median(vals):.0f}\t{len(vals)}")
        if load in PAIRS:
            a, b = (list(rounds(d, load, s)) for s in PAIRS[load])
            if a and b and report_lines(a[0].with_suffix(".out"))[0] and report_lines(b[0].with_suffix(".out"))[0]:
                diffs = same_counts(a[0].with_suffix(".out"), b[0].with_suffix(".out"))
                hard = [r for r in diffs if r[0] not in WORK]
                print(f"\nOutput counts, {PAIRS[load][0]} against {PAIRS[load][1]}: " + ("identical" if not diffs else "DIFFER" if hard else "identical apart from work counters"))
                for row in diffs:
                    print("  " + ("work counter\t" if row[0] in WORK else "") + "\t".join(row))
                bad |= bool(hard)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
