#!/usr/bin/env python3
"""Summarise interleaved A/B runs of regional-scale-load --stages.

usage: ab_stages.py DIR ROUNDS

DIR holds base-N.out, head-N.out (stdout of each run, N from 1 to ROUNDS) and base-N/, head-N/ (the
--out directory of each run). Prints, for each stage, the p50 and p99 of each side per round and
the head/base ratio of the p50 per round with its median, minimum and maximum, then checks that
the two sides drew the same frames (frames.csv without its wall-time column, and the pictures).
Exit code 1 when the frames differ.
"""
import filecmp
import statistics
import sys
from pathlib import Path


def stages(path):
    rows, on = {}, False
    for line in path.read_text().splitlines():
        if line.startswith("stage\tp50_us"):
            on = True
            continue
        if on:
            f = line.split("\t")
            if len(f) < 3 or not f[1].isdigit():
                break
            rows[f[0]] = (int(f[1]), int(f[2]))
    return rows


def frames_without_time(path):
    out = []
    for line in path.read_text().splitlines():
        f = line.split(",")
        out.append(",".join(f[:4] + f[5:]))
    return out


def main(argv):
    d, n = Path(argv[1]), int(argv[2])
    side = {s: [stages(d / f"{s}-{k}.out") for k in range(1, n + 1)] for s in ("base", "head")}
    names = list(side["base"][0])
    print(f"A/B, {n} interleaved rounds (base, head, base, head, ...); microseconds")
    print("stage\tbase p50\tbase p99\thead p50\thead p99\tratio p50 per round\tmedian\tmin\tmax")
    for name in names:
        b = [r[name] for r in side["base"] if name in r]
        h = [r[name] for r in side["head"] if name in r]
        if len(b) != n or len(h) != n:
            continue
        ratios = [hh[0] / bb[0] for bb, hh in zip(b, h) if bb[0] > 0]
        if not ratios:
            continue
        print(
            f"{name}\t{statistics.median(x[0] for x in b):.0f}\t{statistics.median(x[1] for x in b):.0f}"
            f"\t{statistics.median(x[0] for x in h):.0f}\t{statistics.median(x[1] for x in h):.0f}"
            f"\t{' '.join(f'{r:.3f}' for r in ratios)}\t{statistics.median(ratios):.3f}"
            f"\t{min(ratios):.3f}\t{max(ratios):.3f}"
        )
    # A stage that the head splits into parts of its own (rows named "<stage>, <part>" that the base
    # does not have) is compared as a whole: the head's stage plus its new parts, summed from their
    # p50 and p99, against the base's stage.
    extra = [n for n in side["head"][0] if n not in side["base"][0]]
    for name in names:
        parts = [n for n in extra if n.startswith(name + ", ")]
        if not parts:
            continue
        b = [r[name] for r in side["base"]]
        h = [
            (
                sum(r[x][0] for x in [name, *parts] if x in r),
                sum(r[x][1] for x in [name, *parts] if x in r),
            )
            for r in side["head"]
        ]
        ratios = [hh[0] / bb[0] for bb, hh in zip(b, h) if bb[0] > 0]
        print(
            f"{name} (head: with its new parts)\t{statistics.median(x[0] for x in b):.0f}\t{statistics.median(x[1] for x in b):.0f}"
            f"\t{statistics.median(x[0] for x in h):.0f}\t{statistics.median(x[1] for x in h):.0f}"
            f"\t{' '.join(f'{r:.3f}' for r in ratios)}\t{statistics.median(ratios):.3f}"
            f"\t{min(ratios):.3f}\t{max(ratios):.3f}"
        )
        for part in parts:
            print(f"  {part}\t\t\t{statistics.median(r[part][0] for r in side['head'] if part in r):.0f}\t{statistics.median(r[part][1] for r in side['head'] if part in r):.0f}")
    same = True
    for k in range(1, n + 1):
        b, h = d / f"base-{k}", d / f"head-{k}"
        if frames_without_time(b / "frames.csv") != frames_without_time(h / "frames.csv"):
            print(f"round {k}: frames.csv differs (wall time left out)")
            same = False
        for p in sorted(b.glob("*.ppm")):
            if not filecmp.cmp(p, h / p.name, shallow=False):
                print(f"round {k}: {p.name} differs")
                same = False
    print("frames identical" if same else "FRAMES DIFFER")
    return 0 if same else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
