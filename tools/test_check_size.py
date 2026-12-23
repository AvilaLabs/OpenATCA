#!/usr/bin/env python3
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import check_size as s

TOOL = Path(s.__file__).resolve()


class Size(unittest.TestCase):
    """Each test starts from a repository whose baseline lists big.rs (2500) and huge.rs (3000)."""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name) / "repo"
        self.base = Path(scratch.name) / "base.json"
        self.baseline = self.root / s.BASELINE
        self.baseline.parent.mkdir(parents=True)
        subprocess.run(["git", "init", "-q", self.root], check=True)
        self.write({"big.rs": 2500, "huge.rs": 3000, "small.rs": 2000})
        self.run_tool("generate")
        self.base.write_bytes(self.baseline.read_bytes())

    def write(self, files):
        """Track each file with that many lines; None removes it."""
        for name, lines in files.items():
            if lines is None:
                (self.root / name).unlink()
            else:
                (self.root / name).write_text("x\n" * lines)
        subprocess.run(["git", "add", "-A"], cwd=self.root, check=True)

    def run_tool(self, *args):
        return subprocess.run([sys.executable, TOOL, *args], cwd=self.root, capture_output=True, text=True)

    def edit(self, path, **fields):
        path.write_text(json.dumps(json.loads(path.read_text()) | fields))

    def assert_fails(self, wanted, *args):
        ran = self.run_tool("check", *args)
        self.assertEqual(ran.returncode, 1, ran.stdout)
        for text in wanted:
            self.assertIn(text, ran.stderr)
        return ran.stderr.splitlines()

    def assert_passes(self, *args):
        ran = self.run_tool("check", *args)
        self.assertEqual((ran.returncode, ran.stderr), (0, ""))
        return ran.stdout

    def test_generated_baseline_lists_only_files_over_the_limit_and_passes(self):
        files = {"big.rs": 2500, "huge.rs": 3000}
        wanted = {"schema": s.SCHEMA, "limit_lines": 2000, "files": files, "rust_lines": 7500}
        text = self.baseline.read_text()
        self.assertEqual(json.loads(text), wanted)
        self.assertLess(text.index("big.rs"), text.index("huge.rs"))
        summary = "Rust size: 2 files over 2000 lines, largest huge.rs (3000); 7500 lines in all"
        self.assertEqual(self.assert_passes(), summary + "\n")
        self.assertEqual(self.assert_passes("--base", self.base), summary + " (+0 against the base)\n")

    def test_a_tree_that_differs_from_the_baseline_fails_naming_the_file_and_both_numbers(self):
        for change, wanted in (
            ({"new.rs": 2001}, ["new.rs: 2001 lines, over the limit of 2000", s.SPLIT]),
            ({"small.rs": 2001}, ["small.rs: 2001 lines, over the limit of 2000", s.SPLIT]),
            ({"big.rs": 2501}, ["big.rs: grew from 2500 to 2501 lines", s.SPLIT]),
            ({"big.rs": 2499}, ["big.rs: fell from 2500 to 2499 lines", s.GENERATE]),
            ({"big.rs": 2000}, ["big.rs: 2000 lines, listed at 2500, now within 2000", s.GENERATE]),
            ({"big.rs": None}, ["big.rs: listed at 2500 lines but not in the tree", s.GENERATE]),
        ):
            with self.subTest(change=change):
                files = {"big.rs": 2500, "huge.rs": 3000, "small.rs": 2000, "new.rs": 1} | change
                self.write(files)
                self.edit(self.baseline, rust_lines=sum(filter(None, files.values())))
                self.assertEqual(len(self.assert_fails(wanted)), 1)

    def test_the_total_must_equal_the_tree(self):
        self.write({"small.rs": 1999})
        self.assertEqual(len(self.assert_fails(["rust_lines is 7500, the tree has 7499"])), 1)

    def test_an_unterminated_last_line_counts(self):
        (self.root / "small.rs").write_text("x\n" * 2000 + "x")
        self.assert_fails(["small.rs: 2001 lines"])

    def test_a_malformed_baseline_fails(self):
        for fields, wanted in (
            ({"schema": "other"}, "the schema is not"),
            ({"limit_lines": 2500}, "limit_lines is 2500, the check's limit is 2000"),
            ({"limit_lines": 1500}, "limit_lines is 1500, the check's limit is 2000"),
            ({"files": []}, "the fields are not"),
            ({"note": 1}, "the fields are not"),
            ({"rust_lines": "7500"}, "a count is not a whole number"),
        ):
            with self.subTest(fields=fields):
                self.baseline.write_bytes(self.base.read_bytes())
                self.edit(self.baseline, **fields)
                self.assert_fails([wanted])
        self.baseline.unlink()
        self.assert_fails(["cannot read the baseline"])

    def test_a_generated_change_is_held_to_the_base(self):
        start = {"big.rs": 2500, "huge.rs": 3000, "small.rs": 2000}
        for name, change, wanted in (
            ("shrinks", {"big.rs": 2400}, None),
            ("drops to the limit", {"big.rs": 2000}, None),
            ("grows", {"big.rs": 2501}, "big.rs: baseline raised from 2500 to 2501"),
            ("passes the limit", {"small.rs": 2001}, "small.rs: new in the baseline at 2001"),
            ("renamed", {"big.rs": None, "moved.rs": 2500}, None),
            ("renamed and shrunk", {"big.rs": None, "moved.rs": 2400}, None),
            ("both renamed", {"big.rs": None, "huge.rs": None, "a.rs": 2500, "b.rs": 3000}, None),
            ("renamed and grown", {"big.rs": None, "moved.rs": 2501}, "moved.rs: new in the baseline at 2501"),
            ("copied", {"moved.rs": 2500}, "moved.rs: new in the baseline at 2500"),
            ("old path kept", {"big.rs": 5, "moved.rs": 2400}, "moved.rs: new in the baseline at 2400"),
            ("one into two", {"huge.rs": None, "a.rs": 2100, "b.rs": 2200}, "a.rs: new in the baseline at 2100"),
        ):
            with self.subTest(name):
                stale = {p.name: None for p in self.root.glob("*.rs") if p.name not in start}
                self.write(stale | start)
                self.write(change)
                self.run_tool("generate")
                self.assert_passes()
                if wanted is None:
                    self.assert_passes("--base", self.base)
                else:
                    self.assertEqual(len(self.assert_fails([wanted], "--base", self.base)), 1)

    def test_the_limit_may_only_fall_against_the_base(self):
        self.edit(self.base, limit_lines=1999)
        self.assert_fails(["limit_lines rose from 1999 to 2000"], "--base", self.base)
        # After a lower limit, files between the two limits are listed for the first time.
        self.edit(self.base, limit_lines=2600, files={"huge.rs": 3000})
        self.assert_passes("--base", self.base)

    def test_a_base_without_a_baseline_passes_and_an_unreadable_one_fails(self):
        self.base.write_text("")
        self.assertNotIn("against the base", self.assert_passes("--base", self.base))
        self.base.write_text("{}")
        self.assert_fails(["the schema is not"], "--base", self.base)
        self.base.unlink()
        self.assert_fails(["base.json"], "--base", self.base)


if __name__ == "__main__":
    unittest.main()
