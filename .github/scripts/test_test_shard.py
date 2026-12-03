#!/usr/bin/env python3
"""The two legs of the ci `test` job together run every workspace package, once."""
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


class TestShardTests(unittest.TestCase):
    def test_legs_cover_every_workspace_package_exactly_once(self):
        everything = workspace_packages()
        slow, rest = selected("slow", everything), selected("rest", everything)
        self.assertEqual(slow | rest, everything)
        self.assertEqual(slow & rest, set())
        self.assertTrue(slow, "the slow leg must run something")

    def test_slow_packages_are_workspace_members(self):
        self.assertLessEqual(set(shard.SLOW_PACKAGES), workspace_packages())
        self.assertEqual(len(set(shard.SLOW_PACKAGES)), len(shard.SLOW_PACKAGES))

    def test_unknown_leg_is_refused(self):
        with self.assertRaises(SystemExit):
            shard.args("other")

    def test_workflow_runs_both_legs_through_the_script_and_lists_no_package(self):
        workflow = (ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8")
        start = workflow.index("\n  test:\n")
        boundary = re.search(r"\n  [a-z][a-z0-9-]*:\n", workflow[start + 1 :])
        block = workflow[start : start + 1 + boundary.start()]
        self.assertIn("leg: [slow, rest]", block)
        self.assertIn('test_shard.py "${{ matrix.leg }}"', block)
        self.assertIn("--no-fail-fast --release --locked", block)
        self.assertNotIn("needs:", block)
        self.assertNotRegex(block, r"(?m)^\s+if:", "test must run on every event check runs on")
        self.assertNotIn("--exclude", block)
        self.assertNotIn(" -p ", block)


if __name__ == "__main__":
    unittest.main()
