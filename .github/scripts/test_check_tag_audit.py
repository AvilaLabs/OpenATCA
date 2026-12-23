#!/usr/bin/env python3
"""check_tag_audit.py fails on any of the five classes above zero, a half of the flash over the rate, blocks of
aircraft in an alert missing in one half or in both, a row missing or there twice, and on nothing else."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_tag_audit as c  # noqa: E402


def half_rows(half, drawn=100_000, through=0, alerted=(19_000, 0, 3_000, 681_000, 0), alerted_lines=22_000):
    """The rows of one half of the flash as `flash_split.rs` writes them."""
    a, w, n, p, r = alerted
    return (
        f"flash {half} half: 1800 frames, 5 pairs of leader lines crossing\n"
        f"  {half} half, in an alert, blocks: {a} with the altitude, {w} without it, {n} of aircraft with no altitude, "
        f"{p} not placed, {r} with no row, 7 beyond the leader cap\n"
        f"  {half} half, others, blocks: 50 with the altitude, 0 without it, 0 of aircraft with no altitude, "
        f"900 not placed, 0 with no row, 0 beyond the leader cap\n"
        f"  {half} half, in an alert, leader lines: {alerted_lines} drawn, 40 through another block's box (10 of one in an "
        f"alert, 30 of another), rate 1.212121\n"
        f"  {half} half, every line, leader lines: {drawn} drawn, {through} through another block's box (0 of one in an "
        f"alert, {through} of another), rate 0.000000\n"
    )


def report(through=0, pairs=0, leader_row=True, drawn=200000, on=None, off=None, **counts):
    rows = {label: 0 for label in c.MUST_BE_ZERO + c.FIGURES}
    for key, value in counts.items():
        rows[next(label for label in rows if label.endswith(key))] = value
    text = "".join(f"  {label}: {n} block-frames, {1 if n else 0} addresses\n" for label, n in rows.items())
    if leader_row:
        text += f"leader crossings: {drawn} leader lines drawn, {through} through another block's box, {pairs} pairs of leader lines crossing\n"
    return text + half_rows("on", **(on or {})) + half_rows("off", **(off or {}))


# The blocks of aircraft in an alert, their leader lines, every line drawn and the crossings, on and off half, over
# the recorded hour: with main's drawing at 22947e1, which left the alert tags out of the off half, and with the
# drawing of 23 Dec 2026 that keeps their room.
BLANKS_LEFT_OUT = {
    "on": {"alerted": (19_231, 0, 3_114, 681_569, 0), "alerted_lines": 22_345, "drawn": 123_492, "through": 128_097},
    "off": {"alerted": (2_665, 0, 2_707, 698_120, 204), "alerted_lines": 5_372, "drawn": 107_026, "through": 83_121},
}
TAGS_KEPT = {
    "on": {"alerted": (19_222, 0, 3_120, 681_572, 0), "alerted_lines": 22_342, "drawn": 123_501, "through": 128_132},
    "off": {"alerted": (19_052, 0, 3_126, 681_518, 0), "alerted_lines": 22_178, "drawn": 123_433, "through": 127_856},
}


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

    def test_each_half_of_the_flash_fails_above_the_rate_by_itself(self):
        # Derivation: 1.038 of 100,000 drawn lines is 103,800 exactly; that many pass and one more fails, in
        # either half with the other far under it.
        at, over = {"through": 103_800}, {"through": 103_801}
        self.assertEqual(run(report(on=at, off=at)), 0)
        self.assertEqual(run(report(on=over)), 1)
        self.assertEqual(run(report(off=over)), 1)
        self.assertEqual(c.half_errors(report(on=over), "off"), [])
        self.assertIn("in the on half of the flash, a rate of 1.038010 above 1.038", c.half_errors(report(on=over), "on")[0])
        # 123,501 drawn lines hold 128,194.04 at the rate, so 128,194 pass and 128,195 are over.
        self.assertEqual(run(report(on={"drawn": 123_501, "through": 128_194})), 0)
        self.assertEqual(run(report(on={"drawn": 123_501, "through": 128_195})), 1)

    def test_an_average_under_the_rate_does_not_carry_a_half_over_it(self):
        # Derivation: 120,000 of 100,000 and 50,000 of 100,000 are 0.85 over both halves.
        text = report(through=170_000, drawn=200_000, on={"through": 120_000}, off={"through": 50_000})
        self.assertEqual(run(text), 1)

    def test_the_whole_hour_is_a_figure(self):
        self.assertEqual(run(report(through=10**9)), 0)
        self.assertEqual(run(report(pairs=10**9)), 0)

    def test_a_half_with_nothing_to_measure_fails(self):
        for half in c.HALVES:
            for empty in (
                {"drawn": 0},
                {"alerted": (0, 0, 0, 0, 0), "alerted_lines": 0},
                {"alerted": (0, 0, 0, 0, 0)},
                {"alerted_lines": 0},
                # Aircraft in an alert, none of them with a block: no line of theirs is measured.
                {"alerted": (0, 0, 0, 433, 0), "alerted_lines": 0},
            ):
                self.assertEqual(run(report(**{half: empty})), 1, (half, empty))

    def test_the_recorded_hour_passes_with_the_tags_kept_and_fails_with_them_left_out(self):
        # Both have each half's rate under the limit; 5,372 of 22,345 is 24 in 100.
        self.assertEqual(run(report(**TAGS_KEPT)), 0)
        text = report(**BLANKS_LEFT_OUT)
        self.assertEqual(run(text), 1)
        for half in c.HALVES:
            self.assertFalse(c.over_the_rate(BLANKS_LEFT_OUT[half]["through"], BLANKS_LEFT_OUT[half]["drawn"]))
        self.assertIn("missing in the off half", c.halves_apart(text)[0])
        self.assertIn("5372 blocks", c.half_errors(text, "off")[0])
        self.assertEqual(c.half_errors(text, "on"), [])

    def test_blocks_missing_in_one_half_fail_against_the_other(self):
        # Derivation: 95 in 100 of 30,000 is 28,500 exactly. The three counts add up, whichever they are in, and
        # the blocks not placed are none of them.
        def with_fewer(half, *counts):
            other = {"on": "off", "off": "on"}[half]
            return report(**{half: {"alerted": (*counts, 900_000, 0)}, other: {"alerted": (30_000, 0, 0, 5, 0)}})

        for half in c.HALVES:
            self.assertEqual(run(with_fewer(half, 28_500, 0, 0)), 0, half)
            self.assertEqual(run(with_fewer(half, 9_500, 9_500, 9_500)), 0, half)
            text = with_fewer(half, 28_499, 0, 0)
            self.assertEqual(run(text), 1, half)
            self.assertEqual([c.half_errors(text, h) for h in c.HALVES], [[], []])
            self.assertIn(f"missing in the {half} half", c.halves_apart(text)[0])

    def test_blocks_missing_in_both_halves_alike_fail(self):
        # Derivation: the floor is 21,000 for each half, and at it both halves have as many.
        def both(blocks):
            return report(on={"alerted": (blocks, 0, 0, 9, 0)}, off={"alerted": (blocks, 0, 0, 9, 0)})

        self.assertEqual(run(both(21_000)), 0)
        self.assertEqual(run(both(20_999)), 1)
        self.assertEqual(c.halves_apart(both(20_999)), [])
        self.assertIn("20999 blocks", c.half_errors(both(20_999), "on")[0])

    def test_a_row_there_twice_fails(self):
        # Each row the script reads, once more at the end with the same figures: the 11 classes, the whole hour's
        # crossings and 3 rows of each half. A row it does not read may repeat.
        rows = report().splitlines(keepends=True)
        self.assertEqual(run("".join(rows)), 0)
        read = [row for row in rows if any(pattern.search(row) for _, pattern in c.rows_read())]
        self.assertEqual((len(read), len(c.rows_read())), (18, 18))
        for row in read:
            self.assertEqual(run("".join(rows) + row), 1, row)
        self.assertEqual(run("".join(rows) + next(row for row in rows if "others, blocks" in row)), 0)

    def test_a_missing_half_fails(self):
        for half in c.HALVES:
            self.assertEqual(run(report().replace(f"{half} half, every line", f"{half} half, all")), 1)
            self.assertEqual(run(report().replace(f"{half} half, in an alert, blocks", f"{half} half, blocks")), 1)
            self.assertEqual(run(report().replace(f"{half} half, in an alert, leader", f"{half} half, leader")), 1)

    def test_the_rate_is_decided_by_integers_and_printed_cut_not_rounded(self):
        self.assertTrue(c.over_the_rate(1_039, 1_000))
        self.assertFalse(c.over_the_rate(1_038, 1_000))
        self.assertEqual(c.limit_text(), "1.038")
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
