#!/usr/bin/env python3
"""Prints where the time of the display-only commands of `regional-scale-load --input-response
--stages` reports went: the wait behind the step, the compute, the copy and the screen time, the
compute split by the inputs the command applied (the tool entry, then the console row), and what
is left of the compute outside the redraw stages. Times are milliseconds of the synthetic load.
"""
import sys
from pathlib import Path

KIND = "display-only"
INPUT_COLUMNS = ("total", "rows", "declutter", "raster", "brightness", "digest")


def percentile(values, pct):
    """Nearest rank, as the tool's own table."""
    ordered = sorted(values)
    rank = max(1, -(-len(ordered) * pct // 100))
    return ordered[int(rank) - 1]


def parse(text):
    samples = {}
    inputs = {}
    for line in text.splitlines():
        cells = line.split("\t")
        if cells[0] == "sample" and cells[1] == KIND and len(cells) == 8:
            samples[int(cells[2])] = [float(c) for c in cells[4:8]]
        elif cells[0] == "input" and cells[1] == KIND and len(cells) == 10:
            inputs.setdefault(int(cells[2]), {})[int(cells[3])] = [float(c) for c in cells[4:10]]
    return samples, inputs


def report(text):
    samples, inputs = parse(text)
    if not samples:
        return ["no display-only samples"]
    lines = [f"{len(samples)} display-only commands"]

    def row(name, values):
        lines.append(f"{name:<28} p50 {percentile(values, 50):8.3f}  p95 {percentile(values, 95):8.3f}  p99 {percentile(values, 99):8.3f}")

    for i, name in enumerate(("wait", "compute", "copy", "screen")):
        row(name, [s[i] for s in samples.values()])
    for n in sorted({n for per in inputs.values() for n in per}):
        for i, name in enumerate(INPUT_COLUMNS):
            row(f"input {n} {name}", [per[n][i] for per in inputs.values() if n in per])
    rest = []
    for interval, s in samples.items():
        spent = sum(c[0] for c in inputs.get(interval, {}).values())
        rest.append(s[1] - spent)
    row("compute outside the inputs", rest)
    # What the screen time would be with every digest taken after the frame is shown.
    later = []
    for interval, s in samples.items():
        digests = sum(c[5] for c in inputs.get(interval, {}).values())
        later.append(s[3] - digests)
    row("screen, digests after the flip", later)
    return lines


def steps(text):
    """The cutoff step lines of the report, as written."""
    return [line.replace("\t", " ") for line in text.splitlines() if line.startswith("step")]


def main(paths):
    for path in paths:
        print(f"== {path}")
        text = Path(path).read_text()
        print("\n".join(report(text)))
        print("\n".join(steps(text)))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
