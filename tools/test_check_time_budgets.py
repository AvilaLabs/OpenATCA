#!/usr/bin/env python3
import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

import check_time_budgets as t

BASE = "abcdef1234567890"


def report(wall, cpu=None, ca=None, wait=10):
    cpu = wall if cpu is None else cpu
    rows = [("step, wall", wall), ("step, on a CPU", cpu), ("step, waiting in the run queue", wait)]
    if ca is not None:
        rows.append(("CA cycle alone, on a CPU (outside the step)", ca))
    text = "machine: x\n\n# stage times over the measured window, microseconds\n"
    text += "stage\tp50_us\tp99_us\tmax_us\ttotal_us\tshare_of_step_wall_permille\n"
    for name, total in rows:
        text += f"{name}\t1\t2\t3\t{total}\t0\n"
    return text + "# not bracketed (inside runtime.rs): raster\n"


def parsed(*texts):
    return [t.parse_report(x) for x in texts]


class Parse(unittest.TestCase):
    def test_reads_totals_and_stops_at_the_trailer(self):
        rows = t.parse_report(report(1000, ca=90))
        self.assertEqual(rows["step, wall"], 1000)
        self.assertEqual(rows["CA cycle alone, on a CPU (outside the step)"], 90)
        self.assertEqual(len(rows), 4)

    def test_rejects_garbage(self):
        for bad in ["", "no table here\n", "stage\ttotal_us\nstep, wall\tmany\n", "stage\tp50_us\nstep, wall\t1\n"]:
            with self.assertRaises(t.ReportError):
                t.parse_report(bad)
        with self.assertRaises(t.ReportError):
            t.parse_report("stage\ttotal_us\nraster\t5\n")  # no whole-step row


class Judge(unittest.TestCase):
    def run_rounds(self, head_walls, base_walls, head_ca=None, base_ca=None, accepted=(), ceiling=None):
        heads = parsed(*[report(h, ca=c) for h, c in zip(head_walls, head_ca or [None] * len(head_walls))])
        bases = parsed(*[report(b, ca=c) for b, c in zip(base_walls, base_ca or [None] * len(base_walls))])
        return t.evaluate(heads, bases, ceiling, list(accepted), BASE)

    def test_identical_code_passes(self):
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5)
        self.assertEqual(failures, [])

    def test_clear_slowdown_fails_naming_the_stage(self):
        _, failures, _ = self.run_rounds([1300] * 5, [1000] * 5)
        self.assertTrue(any("'step, wall'" in f for f in failures))

    def test_boundary_median_is_inclusive(self):
        _, failures, _ = self.run_rounds([1250] * 5, [1000] * 5)
        self.assertTrue(failures)
        _, failures, _ = self.run_rounds([1249] * 5, [1000] * 5)
        self.assertEqual(failures, [])

    def test_one_quiet_round_saves_a_noisy_median(self):
        # median 1.30 but one round only 1.05: noise, not a regression
        _, failures, _ = self.run_rounds([1300, 1300, 1300, 1050, 1300], [1000] * 5)
        self.assertEqual(failures, [])
        # every round at the 1.10 floor fails; just under does not
        _, failures, _ = self.run_rounds([1300, 1300, 1300, 1100, 1300], [1000] * 5)
        self.assertTrue(failures)

    def test_a_small_stage_is_reported_and_not_judged(self):
        rows, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[200] * 5, base_ca=[9] * 5)
        self.assertEqual(failures, [])
        small = [r for r in rows if r[0].startswith("CA cycle")][0]
        self.assertIn("reported only", small[6])
        # at exactly 1% of the step it is judged, with the wide rule
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[200] * 5, base_ca=[10] * 5)
        self.assertTrue(any("CA cycle" in f and "wide rule" in f for f in failures))
        # at exactly 5% of the step it is judged
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[200] * 5, base_ca=[50] * 5)
        self.assertTrue(any("CA cycle" in f for f in failures))

    def test_a_middle_stage_is_judged_with_the_wide_rule(self):
        # 4% of the step: the plain 1.25 does not apply, the wide median does, inclusive
        wide = t.WIDE_MEDIAN_RATIO
        base = 1000
        head_at = int(40 * wide)
        rows, failures, _ = self.run_rounds([base] * 5, [base] * 5, head_ca=[head_at] * 5, base_ca=[40] * 5)
        self.assertTrue(any("CA cycle" in f for f in failures))
        row = [r for r in rows if r[0].startswith("CA cycle")][0]
        self.assertEqual(row[6], "FAIL (wide rule)")
        _, failures, _ = self.run_rounds([base] * 5, [base] * 5, head_ca=[head_at - 1] * 5, base_ca=[40] * 5)
        self.assertEqual(failures, [])
        # a ratio over the plain limit and under the wide one passes
        rows, failures, _ = self.run_rounds([base] * 5, [base] * 5, head_ca=[52] * 5, base_ca=[40] * 5)
        self.assertEqual(failures, [])
        self.assertEqual([r for r in rows if r[0].startswith("CA cycle")][0][6], "ok (wide rule)")

    def test_a_middle_stage_needs_every_round_at_the_wide_round_floor(self):
        # 40 -> 64 is 1.6 (over the median limit) with one round at 1.2 exactly: still fails
        floor = int(40 * t.WIDE_ROUND_RATIO)
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[64, 64, 64, floor, 64], base_ca=[40] * 5)
        self.assertTrue(any("CA cycle" in f for f in failures))
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[64, 64, 64, floor - 1, 64], base_ca=[40] * 5)
        self.assertEqual(failures, [])

    def test_a_middle_stage_can_be_accepted_up_to_a_ratio(self):
        entry = [{"stage": "CA cycle alone, on a CPU (outside the step)", "max_ratio": 2.5, "base_commit": BASE[:10], "reason": "x"}]
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[99] * 5, base_ca=[40] * 5, accepted=entry)
        self.assertEqual(failures, [])
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, head_ca=[100] * 5, base_ca=[40] * 5, accepted=entry)
        self.assertTrue(failures)

    def test_a_stage_the_base_lacks_is_reported_with_its_share_and_not_judged(self):
        heads = parsed(*[report(1000, ca=300)] * 5)
        bases = parsed(*[report(1000)] * 5)
        rows, failures, notes = t.evaluate(heads, bases, None, [], BASE)
        self.assertEqual(failures, [])
        new = [r for r in rows if r[0].startswith("CA cycle")]
        self.assertEqual(len(new), 1)
        stage, base, head, share, median, low, verdict, ratios = new[0]
        self.assertIsNone(base)
        self.assertEqual(head, 300)
        self.assertAlmostEqual(share, 0.3)
        self.assertEqual(verdict, "new, not judged")
        self.assertEqual(ratios, [])
        self.assertTrue(any("new" in n for n in notes))
        lines = "\n".join(t.table(rows, None, 1000, 5, BASE))
        self.assertIn("| CA cycle alone, on a CPU (outside the step) | - | 0.3 | 30.0% | - | - | - | new, not judged |", lines)

    def test_ceiling_is_a_backstop(self):
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, ceiling=1000)
        self.assertEqual(failures, [])
        _, failures, _ = self.run_rounds([1000] * 5, [1000] * 5, ceiling=999)
        self.assertTrue(any("ceiling" in f for f in failures))

    def test_new_and_gone_stages_are_named_not_silent(self):
        heads = parsed(*[report(1000, ca=90)] * 5)
        bases = parsed(*[report(1000)] * 5)
        _, failures, notes = t.evaluate(heads, bases, None, [], BASE)
        self.assertEqual(failures, [])
        self.assertTrue(any("new" in n and "CA cycle" in n for n in notes))
        _, _, notes = t.evaluate(bases, heads, None, [], BASE)
        self.assertTrue(any("gone" in n and "CA cycle" in n for n in notes))

    def test_stage_missing_in_one_round_fails(self):
        heads = parsed(report(1000, ca=90), report(1000), *[report(1000, ca=90)] * 3)
        bases = parsed(*[report(1000, ca=90)] * 5)
        _, failures, _ = t.evaluate(heads, bases, None, [], BASE)
        self.assertTrue(any("head round 2" in f and "CA cycle" in f for f in failures))

    def test_accepted_entry_raises_the_limit_only_at_its_base_commit(self):
        # the CPU row follows the wall row in these reports, so both stages are accepted
        def entries(commit):
            return [
                {"stage": s, "max_ratio": 1.6, "base_commit": commit, "reason": "x"}
                for s in ("step, wall", "step, on a CPU")
            ]

        _, failures, _ = self.run_rounds([1400] * 5, [1000] * 5, accepted=entries(BASE[:10]))
        self.assertEqual(failures, [])
        _, failures, _ = self.run_rounds([1700] * 5, [1000] * 5, accepted=entries(BASE[:10]))
        self.assertTrue(failures)
        _, failures, _ = self.run_rounds([1400] * 5, [1000] * 5, accepted=entries("0000000"))
        self.assertTrue(failures)


class Files(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self.tmp.name)
        self.budgets = self.dir / "b.json"
        self.budgets.write_text(json.dumps({"ceiling_us": 10**9, "accepted": []}))

    def tearDown(self):
        self.tmp.cleanup()

    def write(self, side, n, text):
        (self.dir / f"{side}-{n}.txt").write_text(text)

    def run_main(self, rounds=2):
        with contextlib.redirect_stdout(io.StringIO()):
            return self.call(rounds)

    def call(self, rounds):
        return t.main(["--reports", str(self.dir), "--budgets", str(self.budgets), "--rounds", str(rounds), "--base-commit", BASE, "--summary", str(self.dir / "s.md")])

    def test_green_writes_the_summary_table(self):
        for n in (1, 2):
            self.write("head", n, report(1000))
            self.write("base", n, report(1000))
        self.assertEqual(self.run_main(), 0)
        summary = (self.dir / "s.md").read_text()
        self.assertIn("| step, wall |", summary)
        self.assertIn("1.00 1.00", summary)

    def test_failed_run_missing_report_is_named(self):
        self.write("head", 1, report(1000))
        self.write("base", 1, report(1000))
        self.write("base", 2, report(1000))
        self.assertEqual(self.run_main(), 1)
        self.assertIn("head round 2: no report", (self.dir / "s.md").read_text())

    def test_unparsable_report_is_named(self):
        for n in (1, 2):
            self.write("head", n, report(1000))
            self.write("base", n, "junk" if n == 2 else report(1000))
        self.assertEqual(self.run_main(), 1)
        self.assertIn("base round 2: no stage table", (self.dir / "s.md").read_text())

    def test_base_build_failure_is_named(self):
        for n in (1, 2):
            self.write("head", n, report(1000))
        (self.dir / t.BASE_BUILD_FAILED).write_text("")
        self.assertEqual(self.run_main(), 1)
        self.assertIn("base build failed", (self.dir / "s.md").read_text())

    def test_bad_budget_file_fails(self):
        for n in (1, 2):
            self.write("head", n, report(1000))
            self.write("base", n, report(1000))
        self.budgets.write_text("{")
        self.assertEqual(self.run_main(), 1)
        self.budgets.write_text(json.dumps({"ceiling_us": 5, "accepted": [{"stage": "x"}]}))
        self.assertEqual(self.run_main(), 1)

    def test_the_checked_in_budget_file_is_valid(self):
        path = Path(__file__).resolve().parent.parent / ".github" / "quality" / "time-budgets.json"
        ceiling, accepted, errors = t.load_budgets(path)
        self.assertEqual(errors, [])
        self.assertGreater(ceiling, 0)


if __name__ == "__main__":
    unittest.main()
