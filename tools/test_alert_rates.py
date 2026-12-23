"""The rules of tools/measure/alert_rates.py, on rows made here (no recorded data)."""
from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "measure"))
import alert_rates as ar  # noqa: E402

SIDE = "alt_ft,rate_fpm,bound_fpm,report_q4,tracker_q4,tracker_half_q4,alt_age_ds,tracker_fpm,reported_fpm".split(",")
OWN = "std_fps,outcome,report_age_s,altitude_age_s,gap_s,first_minute,code,code_age_s,untracked".split(",")


def cells(alt, rate="", bound=0, report=ar.NO_REPORT, centre=0, half=0, age_ds=0, said=""):
    return [alt, rate, bound, report, centre, half, age_ds, 0, said]


def side(*args, **kwargs):
    return ar.Side({"a_" + k: str(v) for k, v in zip(SIDE, cells(*args, **kwargs))}, "a")


class Ranges(unittest.TestCase):
    def test_which_range_an_unknown_rate_has(self):
        # Level, 10 s old: 1,000 and 3,860 for the age. Climbing at 8,000: a quarter is the wider floor.
        self.assertEqual(ar.rate_range(side(5000, report=0, bound=3860), ar.PRESENT), ("own report", -4860, 4860, 0, 4860))
        self.assertEqual(ar.rate_range(side(5000, report=2000), ar.PRESENT)[1:3], (0, 10000))
        self.assertEqual(ar.rate_range(side(5000, bound=12000), ar.PRESENT)[:3], ("raised bound", -12000, 12000))
        self.assertEqual(ar.rate_range(side(5000), ar.PRESENT)[:3], ("default", -10000, 10000))
        self.assertEqual(ar.rate_range(side(5000, centre=100, half=600), ar.PRESENT)[:3], ("tracker's", -2000, 2800))

    def test_each_alternative_narrows_only_its_own_range(self):
        old = side(5000, report=0, bound=7720, age_ds=200)
        five = next(r for r in ar.ALTERNATIVES if r.growth_cap == 1930)
        three = next(r for r in ar.ALTERNATIVES if r.sigmas == 3)
        self.assertEqual(ar.rate_range(old, five)[4], 2930)
        self.assertEqual(ar.rate_range(old, three)[4], 8720)
        self.assertEqual(ar.rate_range(side(5000, centre=100, half=600), three)[1:3], (-800, 1600))

    def test_a_ramp_reaches_the_end_at_a_fifth_of_a_g(self):
        self.assertAlmostEqual(ar.travelled(0, 3860, 10), 3860 * 10 / 2 / 60)
        self.assertAlmostEqual(ar.travelled(0, 3860, 70), (3860 * 5 + 3860 * 60) / 60)
        self.assertAlmostEqual(ar.travelled(0, -3860, 5), -386 * 25 / 2 / 60)
        self.assertEqual(ar.travelled(600, 600, 60), 600)


class Conflicts(unittest.TestCase):
    def test_the_vertical_span_is_the_engines(self):
        self.assertEqual(ar.vertical_span(1000, -10, 300), (70, 120, False))
        self.assertEqual(ar.vertical_span(200, -10, 300), (0, 50, True))
        self.assertIsNone(ar.vertical_span(1000, 0, 300))
        self.assertIsNone(ar.vertical_span(5000, -10, 300))
        self.assertEqual(ar.ranged_span(1000, -10, 10, 0, 300), (70, 120, False))
        self.assertEqual(ar.ranged_span(1000, -10, 10, 200, 300), (50, 120, False))

    def test_a_pair_is_in_conflict_when_both_intervals_meet(self):
        low, high = side(5000, rate=0), side(9000)
        # 4,000 ft at up to 10,000 ft/min: inside 300 ft after 22.2 s.
        self.assertFalse(ar.in_conflict((0, 22, True), 300, low, high, ar.PRESENT))
        self.assertTrue(ar.in_conflict((0, 23, True), 300, low, high, ar.PRESENT))
        self.assertTrue(ar.in_conflict((0, 23, True), 300, low, high, ar.CONTROL))
        self.assertTrue(ar.in_conflict((5, 6, False), 300, low, side(""), ar.PRESENT), "no altitude")
        self.assertFalse(ar.in_conflict(None, 300, low, high, ar.PRESENT))

    def test_the_alternatives_drop_what_they_say(self):
        low, level = side(5000, rate=0), side(9000, report=0, bound=5000, age_ds=130)
        reached = (0, 30, True)
        rules = {r.name[:2]: r for r in ar.ALTERNATIVES}
        self.assertTrue(ar.in_conflict(reached, 300, low, level, ar.PRESENT))
        for name in ("a.", "b2", "d."):
            self.assertFalse(ar.in_conflict(reached, 300, low, level, rules[name]), name)
        self.assertTrue(ar.in_conflict(reached, 300, low, level, rules["c."]))


class Losses(unittest.TestCase):
    def alert(self, at, inside_first=False):
        return {"key": ("a", "b", 100), "first": 100, "group": "other",
                "entries": [ar.Entry(inside_first, at), ar.Entry(False, None), ar.Entry(False, None)]}

    def lost(self, kept, at, others=None, inside_first=False):
        got = ar.losses([self.alert(at, inside_first)], {("a", "b", 100): kept} if kept else {}, others or {})
        return [(g["removed"], g["lost"][0], g["unwarned"][0]) for g in got]

    def test_warning_lost_is_counted_to_the_entry(self):
        self.assertEqual(self.lost([100, 110], 150), [])
        self.assertEqual(self.lost([112], 150), [(False, 12, False)])
        self.assertEqual(self.lost([160], 150), [(False, 50, True)])
        self.assertEqual(self.lost([], 150), [(True, 50, True)])
        self.assertEqual(self.lost([], 150, {("a", "b"): [130]}), [(True, 30, False)])
        self.assertEqual(self.lost([], None), [(True, None, False)])

    def test_a_pair_already_inside_is_lost_only_with_no_alert_left(self):
        self.assertEqual(self.lost([110], 100, inside_first=True), [(False, None, False)])
        self.assertEqual(self.lost([], 100, inside_first=True), [(True, None, True)])

    def test_ninety_nine_per_cent_is_asked_of_each_answer(self):
        self.assertTrue(ar.enough({True: [99, 100], False: [0, 0], "declined": [99, 100]}))
        self.assertFalse(ar.enough({True: [10000, 10000], False: [0, 0], "declined": [98, 100]}))
        self.assertFalse(ar.enough({True: [100, 100], False: [0, 0], "declined": [0, 0]}))


class WholeRun(unittest.TestCase):
    def run_on(self, declined_conflict_rows):
        with tempfile.TemporaryDirectory() as name:
            out = Path(name)
            reports = ["kind,address,source_ms,lat_e7,lon_e7,alt_ft,vrate_fpm,east_mmps,north_mmps,squawk\n"]
            for t in range(100, 140):
                reports.append(f"P,abc001,{t * 1000},407000000,-739000000,5000,0,100000,0,1200\n")
                reports.append(f"P,abc002,{t * 1000},407050000,-739000000,{9000 - max(0, t - 110) * 300},0,100000,0,1200\n")
            (out / "reports.csv").write_text("".join(reports))
            state = "407000000,-739000000,5000,0,100000,0,50000"
            (out / "ca.csv").write_text(
                "a,b,start_s,end_s,shown,grade_first,caution_s,warning_s,ttl_first_s,ttl_peak_s,min_h_miss_m,"
                "min_v_miss_ft,h_eff_first_m,v_eff_first_ft,h_eff_peak_m,v_eff_peak_ft,flags_first,flags,"
                + ",".join(f"{p}_{k}" for p in "ab" for k in ("lat_e7,lon_e7,alt_ft,vrate_fpm,east_mmps,north_mmps,r95_mm").split(","))
                + f"\nabc001,abc002,100,101,100-101,1,,,9,9,556,0,1400,300,1400,300,64,64,{state},{state.replace('5000,', '9000,', 1)}\n")
            pair = cells(5000, rate=0), cells(9000, report=0, bound=5000, age_ds=130, said=0)
            own = [6, 0, 13, 13, 13, 0, "1200", 5, 1]
            head = [f"{p}_{k}" for p in "ab" for k in SIDE + OWN]
            line = [*pair[0], *own, *pair[1], *own]
            (out / "rate_first.csv").write_text(
                ",".join(["a", "b", "start_s", "rate_unknown", *head, "a_steps", "b_steps"]) + "\n"
                + ",".join(str(x) for x in ["abc001", "abc002", 100, 1, *line, "25", "100"]) + "\n")
            rows = [["second", "a", "b", "start_s", "conflict", "untracked", "h_lo", "h_hi", "h_now", "v_eff_ft",
                     *(f"{p}_{k}" for p in "ab" for k in SIDE)]]
            for t in (100, 101):
                rows.append([t, "abc001", "abc002", 100, 1, 0, 0, 30, 1, 300, *pair[0], *pair[1]])
            for i in range(4):
                until = 30 if i < declined_conflict_rows else 1
                rows.append([100, "abc001", "abc003", "", 0, 0, 0, until, 0, 300, *pair[0], *pair[1]])
            (out / "rate_pairs.csv").write_text("".join(",".join(str(x) for x in r) + "\n" for r in rows))
            (out / "rate_candidates.csv").write_text(
                "by,class,pair_seconds_sampled,rate_unknown\nage,both within 2 s,10,5\nage,one over 10 s,20,20\ngap,not told,3,\n")
            (out / "rate_deviation.csv").write_text(
                "steps,age,rate,first_minute,deviation,aircraft_seconds\n25,up to 1 s,1,0,up to 5 ft/s,3\n"
                "25,up to 1 s,1,0,over 20 ft/s,1\nnot told,over 20,0,1,5 to 20 ft/s,2\n")
            printed = io.StringIO()
            with contextlib.redirect_stdout(printed):
                code = ar.main([str(out)])
            return code, printed.getvalue()

    def test_counts_from_tables_and_names_no_aircraft(self):
        code, text = self.run_on(0)
        self.assertEqual(code, 0)
        self.assertNotIn("abc00", text)
        self.assertIn("| own report | 10 to 20 | 1 | 100.0 % | 6,000 | 6,000 |", text)
        self.assertIn("| age of the newest report | one over 10 s | 200 | 100.0 % | 1 | 5.00 | 5.00 |", text)
        self.assertIn("| 25 | 4 | 0.0 % | 25.0 % | 25.0 % |", text)
        self.assertIn("| 1200, in time and 1200, in time | 1 |", text)
        # The pair comes inside 1,300 m and 300 ft at second 123; with the reported rates it had no alert.
        self.assertIn("- d. rates known at the reported value: LOSES", text)
        self.assertIn("| d. rates known at the reported value | 1,300 m / 300 ft | 1 | 1 | 0 | 1 | 23 | 23 |", text)
        self.assertIn("- c. three deviations in place of six: loses none", text)

    def test_nothing_is_said_of_the_alternatives_when_the_engine_is_not_reproduced(self):
        code, text = self.run_on(1)
        self.assertEqual(code, 1)
        self.assertIn("Under 99 %", text)
        self.assertNotIn("LOSES", text)


if __name__ == "__main__":
    unittest.main()
