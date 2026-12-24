#!/usr/bin/env python3
"""The legs of the ci test runs together run every workspace package, once, in each job that uses them."""
from __future__ import annotations

import importlib.util
import re
import sys
import tomllib
import unittest
from pathlib import Path
from unittest import mock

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
    (args,) = shard.commands(leg)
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
        seen: set[str] = {shard.SESSION}
        for leg in (leg for leg in shard.ALL_LEGS if leg not in shard.SESSION_LEGS):
            packages = selected(leg, everything)
            self.assertTrue(packages, f"leg {leg} must run something")
            self.assertEqual(seen & packages, set(), f"leg {leg} repeats a package")
            seen |= packages
        self.assertEqual(seen, everything)

    def test_the_session_legs_run_every_target_of_the_session_package_once(self):
        folder = ROOT / "tools" / shard.SESSION
        manifest = tomllib.loads((folder / "Cargo.toml").read_text(encoding="utf-8"))
        # Test targets cargo finds by itself: none is switched off, named by hand, or a folder of tests/.
        # The programs are named by hand, and --bins runs each.
        for table in ("test", "bench", "example"):
            self.assertNotIn(table, manifest)
        for switch in ("autotests", "autoexamples", "autobenches"):
            self.assertNotIn(switch, manifest["package"])
        self.assertEqual(sorted((folder / "tests").glob("*/main.rs")), [])
        self.assertEqual(sorted((folder / "examples").glob("*.rs")) + sorted((folder / "benches").glob("*.rs")), [])
        package = ["-p", shard.SESSION]
        self.assertEqual(shard.commands("session-lib"), [[*package, "--lib"], [*package, "--doc"]])
        (rest,) = shard.commands("session-tests")
        self.assertEqual(rest[:3], [*package, "--bins"])
        self.assertEqual(set(rest[3::2]), {"--test"})
        files = sorted(p.stem for p in (folder / "tests").iterdir() if p.suffix == ".rs")
        self.assertGreater(len(files), 50)
        self.assertEqual(rest[4::2], files)

    def test_a_leg_fails_when_one_of_its_commands_does(self):
        for codes, expected in (((0, 0), 0), ((1, 0), 1), ((0, 101), 1)):
            done = [mock.Mock(returncode=code) for code in codes]
            with mock.patch.object(shard.subprocess, "run", side_effect=done) as run, mock.patch("builtins.print"):
                self.assertEqual(shard.main(["test_shard.py", "run", "session-lib", "--release"]), expected)
            self.assertEqual(run.call_count, 2)
            self.assertEqual(run.call_args.args[0][-1], "--release")

    def test_named_packages_are_workspace_members_listed_once(self):
        named = [package for packages in shard.LEGS.values() for package in packages]
        self.assertLessEqual(set(named), workspace_packages())
        self.assertEqual(len(set(named)), len(named))

    def test_unknown_leg_is_refused(self):
        with self.assertRaises(SystemExit):
            shard.commands("other")

    def test_each_job_runs_every_leg_through_the_script_and_lists_no_package(self):
        legs = f"leg: [{', '.join(shard.ALL_LEGS)}]"
        for job, flags in JOBS.items():
            with self.subTest(job=job):
                block = job_block(job)
                self.assertIn(legs, block)
                self.assertIn(f'run: python3 .github/scripts/test_shard.py run "${{{{ matrix.leg }}}}" {flags}\n', block)
                self.assertIn("fail-fast: false", block)
                self.assertNotIn("needs:", block)
                # The workspace test commands (not the separate vector checker, which has its own manifest)
                # take their packages only from the script.
                commands = [
                    line for line in block.splitlines()
                    if "cargo +1.89.0 test" in line and "--manifest-path" not in line
                ]
                self.assertEqual(commands, [])

    def test_test_job_runs_on_every_event(self):
        self.assertNotRegex(job_block("test"), r"(?m)^    if:", "test must run on every event check runs on")


if __name__ == "__main__":
    unittest.main()
