#!/usr/bin/env python3
"""check_tag_audit.py fails on any of the five classes above zero or a missing row, and on nothing else."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_tag_audit as c  # noqa: E402


def report(**counts):
    rows = {label: 0 for label in c.MUST_BE_ZERO + c.FIGURES}
    for key, value in counts.items():
        rows[next(label for label in rows if label.endswith(key))] = value
    return "".join(f"  {label}: {n} block-frames, {1 if n else 0} addresses\n" for label, n in rows.items())


def run(text):
    with tempfile.TemporaryDirectory() as t:
        p = Path(t) / "r.out"
        p.write_text(text)
        return c.main(["x", str(p)])


class TagAudit(unittest.TestCase):
    def test_all_zero_passes(self):
        self.assertEqual(run(report()), 0)

    def test_each_of_the_five_classes_fails_alone(self):
        for suffix in ("two blocks exchanged", "detached from its symbol", "stale callsign", "than the leader cap", "of a hidden block"):
            self.assertEqual(run(report(**{suffix: 1})), 1, suffix)

    def test_figures_never_fail(self):
        text = report(**{"marked in doubt": 2528, "reports jump": 373, "carry a callsign": 6022, "not marked in doubt": 1})
        self.assertEqual(run(text), 0)

    def test_a_missing_row_fails(self):
        self.assertEqual(run(report().replace("drift / stale callsign", "drift / renamed")), 1)
        self.assertEqual(run("tag association: 0 frames\n"), 1)

    def test_the_counts_are_read(self):
        self.assertEqual(c.block_frames(report(**{"stale callsign": 7}), "drift / stale callsign"), (7, 1))
        self.assertIsNone(c.block_frames("", "drift / stale callsign"))


if __name__ == "__main__":
    unittest.main()
