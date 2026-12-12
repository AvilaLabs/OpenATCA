#!/usr/bin/env python3
"""check_tag_audit.py fails on any of the five classes above zero or a missing row, and on nothing else."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_tag_audit as c  # noqa: E402


def report(through=0, pairs=0, leader_row=True, drawn=200000, **counts):
    rows = {label: 0 for label in c.MUST_BE_ZERO + c.FIGURES}
    for key, value in counts.items():
        rows[next(label for label in rows if label.endswith(key))] = value
    text = "".join(f"  {label}: {n} block-frames, {1 if n else 0} addresses\n" for label, n in rows.items())
    if leader_row:
        text += f"leader crossings: {drawn} leader lines drawn, {through} through another block's box, {pairs} pairs of leader lines crossing\n"
    return text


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

    def test_leader_lines_through_a_block_fail_above_the_rate_only(self):
        # Derivation: 0.8719 of 200,000 drawn lines is 174,380 exactly; that many pass and one more fails.
        self.assertEqual(run(report(through=174_380)), 0)
        self.assertEqual(run(report(through=174_381)), 1)
        # At 10,000 drawn lines the rate is 8,719 lines, and 8,720 is over.
        self.assertEqual(run(report(through=8_719, drawn=10_000)), 0)
        self.assertEqual(run(report(through=8_720, drawn=10_000)), 1)
        # 214,296 drawn lines hold 186,844.68 at the rate, so 186,844 (the total the rate came from) passes and
        # 186,845 is over; with one line fewer drawn, 186,843.81 is the most, so 186,844 is over.
        self.assertEqual(run(report(through=186_844, drawn=214_296)), 0)
        self.assertEqual(run(report(through=186_845, drawn=214_296)), 1)
        self.assertEqual(run(report(through=186_843, drawn=214_295)), 0)
        self.assertEqual(run(report(through=186_844, drawn=214_295)), 1)
        # More lines drawn at the same crossings do not fail, as alerted aircraft drawing full blocks do not.
        self.assertEqual(run(report(through=186_844, drawn=250_000)), 0)
        self.assertEqual(run(report(through=1, drawn=0)), 1)
        self.assertEqual(run(report(through=0, drawn=0)), 0)
        self.assertEqual(run(report(pairs=10**9)), 0)

    def test_the_rate_is_decided_by_integers_and_printed_cut_not_rounded(self):
        self.assertTrue(c.over_the_rate(8_720, 10_000))
        self.assertFalse(c.over_the_rate(8_719, 10_000))
        self.assertEqual(c.rate_text(8_719, 10_000), "0.871900")
        self.assertEqual(c.rate_text(174_381, 200_000), "0.871905")
        self.assertEqual(c.rate_text(0, 0), "none drawn")

    def test_a_missing_leader_row_fails(self):
        self.assertEqual(run(report(leader_row=False)), 1)
        self.assertEqual(c.leader_crossings(report(through=3, pairs=4)), (200000, 3, 4))

    def test_the_counts_are_read(self):
        self.assertEqual(c.block_frames(report(**{"stale callsign": 7}), "drift / stale callsign"), (7, 1))
        self.assertIsNone(c.block_frames("", "drift / stale callsign"))


if __name__ == "__main__":
    unittest.main()
