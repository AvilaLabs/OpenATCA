#!/usr/bin/env python3
"""check_frame_p99.py reads the p99 of the frame row and fails over the limit, on a missing row, and nowhere else."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_frame_p99 as c  # noqa: E402

ROW = "  frame compute ms                  p50 91.0  p99 {p99}  max 140.2\n"


def run(p99, limit):
    with tempfile.TemporaryDirectory() as t:
        p = Path(t) / "r.out"
        p.write_text("== conus variant ==\n" + (ROW.format(p99=p99) if p99 else "  tracks  1\n"))
        return c.main(["x", str(p), str(limit)])


class FrameP99(unittest.TestCase):
    def test_the_row_is_read(self):
        self.assertEqual(c.frame_p99_ms(ROW.format(p99="128.9")), 128.9)
        self.assertIsNone(c.frame_p99_ms("  CA cycle alone (reference) ms  p50 1  p99 2  max 3\n"))

    def test_both_sides_of_the_limit(self):
        self.assertEqual(run("199.9", 200), 0)
        self.assertEqual(run("200.0", 200), 0)
        self.assertEqual(run("200.1", 200), 1)

    def test_a_missing_row_fails(self):
        self.assertEqual(run("", 200), 1)


if __name__ == "__main__":
    unittest.main()
