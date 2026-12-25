#!/usr/bin/env python3
"""Runs one leg of the ci test runs (`test`, `debug-assertions`, `arm`): `test_shard.py run LEG CARGO_FLAG...`.

Each named leg runs its packages; `rest` runs the whole workspace except every package a named leg has.
LEGS and SESSION are the only list. The session package is in two legs: its library with the doctests, and
its programs and integration tests, every file of its tests/. Every other leg runs its packages' doctests
with the rest of them (plain `cargo test`).

`cargo test` runs one test binary after another, so a job that runs the whole workspace takes the sum of
every binary's time. The legs run as parallel jobs, so a run takes about its longest leg instead. Times from
ci run 51605876507 (24 Dec 2026, release, seconds of tests; the compile is 300 to 550 more): the session's
library 651, its integration tests about 640 (interfacility_exhaustive 369, switch_drill 154),
oa-regional-measure about 420, oa-node-check about 330, oa-geo 95, everything else about 470.
"""
from __future__ import annotations

import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TOOLCHAIN = "+1.89.0"
SESSION = "oa-regional-session"
SESSION_LEGS = ("session-lib", "session-tests")
LEGS = {
    "cov": ("oa-cov-check", "oa-geo"),
    "track": ("oa-track", "oa-track-core", "oa-track-score"),
    "measure": ("oa-regional-measure",),
    "node": ("oa-node-check", "oa-node", "oa-serve-witness", "oa-log-link"),
}
REST = "rest"
ALL_LEGS = (*SESSION_LEGS, *LEGS, REST)


def session_tests() -> list[str]:
    """The integration tests of the session package: every file of its tests/."""
    return sorted(p.stem for p in (ROOT / "tools" / SESSION / "tests").glob("*.rs"))


def commands(leg: str) -> list[list[str]]:
    """The arguments of each `cargo test` the leg runs."""
    if leg == "session-lib":
        return [["-p", SESSION, "--lib"], ["-p", SESSION, "--doc"]]
    if leg == "session-tests":
        return [["-p", SESSION, "--bins", *(a for test in session_tests() for a in ("--test", test))]]
    if leg in LEGS:
        return [[a for package in LEGS[leg] for a in ("-p", package)]]
    if leg == REST:
        named = (SESSION, *(package for packages in LEGS.values() for package in packages))
        return [["--workspace", *(a for package in named for a in ("--exclude", package))]]
    raise SystemExit(f"unknown test leg {leg!r}; expected one of {', '.join(ALL_LEGS)}")


def main(argv: list[str]) -> int:
    if len(argv) < 3 or argv[1] != "run":
        print(f"usage: test_shard.py run {'|'.join(ALL_LEGS)} [CARGO_FLAG...]", file=sys.stderr)
        return 2
    failed = False
    for arguments in commands(argv[2]):
        command = ["cargo", TOOLCHAIN, "test", *arguments, *argv[3:]]
        print("+", " ".join(command), flush=True)
        failed |= subprocess.run(command, check=False).returncode != 0
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
