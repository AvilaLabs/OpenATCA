#!/usr/bin/env python3
"""The cargo package arguments for each leg of the ci test runs (`test`, `debug-assertions`, `arm`).

Each named leg runs its packages; `rest` runs the whole workspace except every named leg's packages.
LEGS is the only list. Every leg runs doctests (plain `cargo test`).

`cargo test` runs one test binary after another, so a job that runs the whole workspace takes the sum of
every binary's time. The legs run as parallel jobs, so a run takes about its longest leg instead. Times per
package from main run 47858149172 (dev profile with debug assertions, seconds): oa-cov-check 305 (its
calibration test), oa-geo 112, oa-regional-session 94 plus its cli and input-log tests, oa-track 135 with its
radar_split and large_move tests, oa-track-core 29, oa-track-score (the scorecard tests that moved out of oa-track); everything else about 290.
"""
from __future__ import annotations

import sys

LEGS = {
    "cov": ("oa-cov-check",),
    "slow": ("oa-geo", "oa-regional-session"),
    "track": ("oa-track", "oa-track-core", "oa-track-score"),
}
REST = "rest"
ALL_LEGS = (*LEGS, REST)


def args(leg: str) -> list[str]:
    if leg in LEGS:
        return [a for package in LEGS[leg] for a in ("-p", package)]
    if leg == REST:
        return ["--workspace", *(a for packages in LEGS.values() for package in packages for a in ("--exclude", package))]
    raise SystemExit(f"unknown test leg {leg!r}; expected one of {', '.join(ALL_LEGS)}")


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print(f"usage: test_shard.py {'|'.join(ALL_LEGS)}", file=sys.stderr)
        return 2
    print(" ".join(args(argv[1])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
