#!/usr/bin/env python3
"""The cargo package arguments for each leg of the ci `test` job.

`slow` runs the packages whose tests take longest; `rest` runs the whole workspace except them.
SLOW_PACKAGES is the only list. Both legs run doctests (plain `cargo test`).
"""
from __future__ import annotations

import sys

# oa-geo and oa-regional-session were about half of the test run time (main run 47114965638).
SLOW_PACKAGES = ("oa-geo", "oa-regional-session")


def args(leg: str) -> list[str]:
    if leg == "slow":
        return [a for package in SLOW_PACKAGES for a in ("-p", package)]
    if leg == "rest":
        return ["--workspace", *(a for package in SLOW_PACKAGES for a in ("--exclude", package))]
    raise SystemExit(f"unknown test leg {leg!r}; expected slow or rest")


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print("usage: test_shard.py slow|rest", file=sys.stderr)
        return 2
    print(" ".join(args(argv[1])))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
