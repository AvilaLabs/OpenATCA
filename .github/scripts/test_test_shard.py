#!/usr/bin/env python3
"""The legs of the ci test runs together run every workspace package, once, in each job that uses them."""
from __future__ import annotations

import importlib.util
import re
import sys
import tomllib
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("test_shard.py")
spec = importlib.util.spec_from_file_location("ci_test_shard", SCRIPT)
shard = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = shard
spec.loader.exec_module(shard)

ROOT = SCRIPT.resolve().parents[2]
JOBS = {
    "test": "--no-fail-fast --release --locked",
    "debug-assertions": "--no-fail-fast --locked",
    "arm": "--no-fail-fast --release --locked",
}


def workspace_packages() -> set[str]:
    members = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["members"]
    return {
        tomllib.loads((ROOT / member / "Cargo.toml").read_text(encoding="utf-8"))["package"]["name"]
        for member in members
    }


def selected(leg: str, everything: set[str]) -> set[str]:
    args = shard.args(leg)
    if "--workspace" in args:
        return everything - {args[i + 1] for i, a in enumerate(args) if a == "--exclude"}
    return {args[i + 1] for i, a in enumerate(args) if a == "-p"}


def job_block(name: str) -> str:
    # test and debug-assertions are in the landing gate (ci.yml); arm runs after landing (after-land.yml).
    for file in ("ci.yml", "after-land.yml"):
        workflow = (ROOT / ".github" / "workflows" / file).read_text(encoding="utf-8")
        if f"\n  {name}:\n" in workflow:
            break
    else:
        raise AssertionError(f"no job {name} in ci.yml or after-land.yml")
    start = workflow.index(f"\n  {name}:\n")
    boundary = re.search(r"\n  [a-z][a-z0-9-]*:\n", workflow[start + 1 :])
    end = len(workflow) if boundary is None else start + 1 + boundary.start()
    return workflow[start:end]


class TestShardTests(unittest.TestCase):
    def test_legs_cover_every_workspace_package_exactly_once(self):
        everything = workspace_packages()
        seen: set[str] = set()
        for leg in shard.ALL_LEGS:
            packages = selected(leg, everything)
            self.assertTrue(packages, f"leg {leg} must run something")
            self.assertEqual(seen & packages, set(), f"leg {leg} repeats a package")
            seen |= packages
        self.assertEqual(seen, everything)

    def test_named_packages_are_workspace_members_listed_once(self):
        named = [package for packages in shard.LEGS.values() for package in packages]
        self.assertLessEqual(set(named), workspace_packages())
        self.assertEqual(len(set(named)), len(named))

    def test_unknown_leg_is_refused(self):
        with self.assertRaises(SystemExit):
            shard.args("other")

    def test_each_job_runs_every_leg_through_the_script_and_lists_no_package(self):
        legs = f"leg: [{', '.join(shard.ALL_LEGS)}]"
        for job, flags in JOBS.items():
            with self.subTest(job=job):
                block = job_block(job)
                self.assertIn(legs, block)
                self.assertIn(f'test_shard.py "${{{{ matrix.leg }}}}") {flags}', block)
                self.assertIn("fail-fast: false", block)
                self.assertNotIn("needs:", block)
                # The workspace test commands (not the separate vector checker, which has its own manifest)
                # take their packages only from the script.
                commands = [
                    line for line in block.splitlines()
                    if "cargo +1.89.0 test" in line and "--manifest-path" not in line
                ]
                self.assertEqual(len(commands), 1, commands)
                for flag in ("--exclude", " -p ", "--workspace"):
                    self.assertNotIn(flag, commands[0])

    def test_test_job_runs_on_every_event(self):
        self.assertNotRegex(job_block("test"), r"(?m)^    if:", "test must run on every event check runs on")


if __name__ == "__main__":
    unittest.main()
