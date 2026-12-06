#!/usr/bin/env python3
import contextlib
import copy
import io
import tempfile
import unittest
from pathlib import Path

import gen_scorecard as g

ROOT = Path(__file__).resolve().parents[1]

SOURCE = dict(document="d", section="s", page="p", grade="P", read_in="r")
BASIS = dict(kind="standard-limit", window="w")


def bar(value=None, text=None):
    out = dict(source=dict(SOURCE), basis=dict(BASIS))
    if value is not None:
        out["value"] = value
    if text is not None:
        out["text"] = text
    return out


UNKNOWN = dict(unknown=dict(why="because", next_step="do this"))


def metric(better="lower", floor=None, legacy=None, best=None, **extra):
    out = dict(id="m1", name="Metric one", unit="ms", better=better, benchmarks_rows=["Metric one"],
               evidence_next_step="run it", floor=floor or bar(10), legacy=legacy or copy.deepcopy(UNKNOWN),
               best=best or copy.deepcopy(UNKNOWN))
    out.update(extra)
    return out


# The ESASSP block as esassp.rs renders it (format fixture, invented numbers).
CARD = (
    "  ESASSP (EUROCONTROL-SPEC-0147 ed 1.3, limits as in docs/BENCHMARKS.md 3.1), scoring step 6 s, span 0.5000 h\n"
    "    position RMS per flight (R4), 120 flights: p50 40.0 p95 150.5 max 201.2 m\n"
    "    long gaps (R3): 3 of 1000 positions follow a gap over 3 periods = 0.300% (limit 0.5%) PASS\n"
    "    falsely confirmed tracks (R20), at least 3 reports: near a true track 1 within 9 NM (2.00/h, limit 1/h at 3 NM) FAIL, "
    "2 within 7 NM (4.00/h, limit 2/h at 5 NM) FAIL; away from any 0; with fewer reports 0\n"
)
RESPONSE = (
    "# header\nresponse-10000-1.txt\n"
    "  query: screen p50 26.367 p95 76.425 max 140.103 ms, copy p50 0.477 ms, not seen 0\n"
    "  display-only: screen p50 35.270 p95 119.065 max 143.605 ms, copy p50 0.480 ms, not seen 0\n"
    "response-5000-1.txt\n"
    "  query: screen p50 23.733 p95 131.195 max 164.926 ms, copy p50 0.470 ms, not seen 0\n"
)
NUISANCE = (
    "class\talerts\tshare\tper_hour_per_100_aircraft\n"
    "loss\t45803\t10.26%\t302.4657\t5805\t26284\n"
    "nuisance\t308904\t69.19%\t2039.8852\t101666\t222219\n"
    "all\t446446\t100.00%\t2948.1605\t133190\t308246\n"
    "nuisance\t308904\t101666\t92974\n"
)


class Bars(unittest.TestCase):
    # REQ: OA-MEAS-001
    def test_the_checked_in_bars_are_well_formed(self):
        bars = g.load_toml(ROOT / g.BARS)
        self.assertEqual(g.check_bars(bars), [])

    # REQ: OA-MEAS-001
    def test_every_bar_has_value_or_text_with_source_and_basis_or_an_unknown_with_a_next_step(self):
        for m in g.load_toml(ROOT / g.BARS)["metric"]:
            for name, _ in g.BAR_NAMES:
                b = m[name]
                if "unknown" in b:
                    self.assertTrue(b["unknown"]["why"] and b["unknown"]["next_step"], (m["id"], name))
                else:
                    self.assertTrue("value" in b or "text" in b, (m["id"], name))
                    for key in g.SOURCE_KEYS:
                        self.assertTrue(b["source"][key], (m["id"], name, key))
                    self.assertIn(b["basis"]["kind"], g.BASIS_KINDS)

    # REQ: OA-MEAS-002
    def test_a_number_without_a_source_is_refused(self):
        m = metric()
        del m["floor"]["source"]
        self.assertIn("m1.floor: number without a source", g.check_bars({"metric": [m]}))

    # REQ: OA-MEAS-002
    def test_a_source_missing_a_part_a_bad_grade_and_a_bad_basis_are_refused(self):
        m = metric()
        m["floor"]["source"]["page"] = " "
        m["floor"]["source"]["grade"] = "X"
        m["floor"]["basis"] = dict(kind="guess", window="")
        errors = g.check_bars({"metric": [m]})
        self.assertIn("m1.floor: source has no page", errors)
        self.assertIn(f"m1.floor: source grade is not one of {g.GRADES}", errors)
        self.assertIn(f"m1.floor: basis kind is not one of {g.BASIS_KINDS}", errors)
        self.assertIn("m1.floor: basis has no data window", errors)

    # REQ: OA-MEAS-002
    def test_a_bar_with_neither_value_nor_text_and_a_non_number_are_refused(self):
        m = metric(floor=bar())
        self.assertIn("m1.floor: neither value nor text", g.check_bars({"metric": [m]}))
        m = metric(floor=bar("ten"))
        self.assertIn("m1.floor: value is not a number", g.check_bars({"metric": [m]}))

    # REQ: OA-MEAS-002
    def test_an_unknown_needs_why_and_next_step_and_nothing_beside_it(self):
        m = metric(legacy=dict(unknown=dict(why="x", next_step="")))
        self.assertIn("m1.legacy: unknown has no next_step", g.check_bars({"metric": [m]}))
        m = metric(legacy=dict(unknown=dict(why="", next_step="y")))
        self.assertIn("m1.legacy: unknown has no why", g.check_bars({"metric": [m]}))
        m = metric(legacy=dict(unknown=dict(why="x", next_step="y"), value=1))
        self.assertIn("m1.legacy: unknown cannot sit beside ['value']", g.check_bars({"metric": [m]}))

    # REQ: OA-MEAS-002
    def test_a_missing_bar_a_bad_direction_a_duplicate_and_an_own_limit_without_source_are_refused(self):
        m = metric(better="sideways", own_limit=dict(text="5 ms"))
        del m["best"]
        errors = g.check_bars({"metric": [m, copy.deepcopy(m)]})
        self.assertIn("m1.best: missing, it is a bar or unknown", errors)
        self.assertIn("m1: better is not lower or higher", errors)
        self.assertIn("m1: duplicate id", errors)
        self.assertIn("m1.own_limit: no source", errors)


class Coverage(unittest.TestCase):
    TEXT = (
        "## 3. Metrics\n### 3.1 First\n| Metric (id) | A |\n|---|---|\n| Alpha (R1) | 1 |\n| **Beta** row | 2 |\n"
        "#### Inputs\n| Parameter | Value |\n|---|---|\n| Gamma | 3 |\n"
        "### 3.2 Second\n| Indicator | A |\n|---|---|\n| `Delta` | 4 |\n"
        "## 4. Needs\n| Need | Where |\n|---|---|\n| Epsilon | x |\n"
    )

    # REQ: OA-MEAS-002
    def test_the_rows_read_are_those_of_the_3_x_tables_and_not_inputs_or_needs(self):
        self.assertEqual(g.benchmark_rows(self.TEXT), ["Alpha (R1)", "Beta row", "Delta"])

    # REQ: OA-MEAS-002
    def test_a_benchmarks_row_without_a_metric_and_a_stale_prefix_are_refused(self):
        bars = {"metric": [dict(id="a", benchmarks_rows=["Alpha"]), dict(id="b", benchmarks_rows=["Gone"])]}
        errors = g.check_coverage(bars, self.TEXT)
        self.assertIn("docs/BENCHMARKS.md row has no scorecard metric: Beta row", errors)
        self.assertIn("docs/BENCHMARKS.md row has no scorecard metric: Delta", errors)
        self.assertIn("b: benchmarks_rows entry matches no row of docs/BENCHMARKS.md: Gone", errors)
        self.assertEqual(len(errors), 3)

    # REQ: OA-MEAS-002
    def test_a_benchmarks_with_no_rows_is_refused(self):
        self.assertEqual(len(g.check_coverage({"metric": []}, "# nothing\n")), 1)

    # REQ: OA-MEAS-002
    def test_every_row_of_the_real_benchmarks_has_a_metric(self):
        bars = g.load_toml(ROOT / g.BARS)
        text = (ROOT / g.BENCHMARKS).read_text(encoding="utf-8")
        self.assertEqual(g.check_coverage(bars, text), [])
        self.assertGreaterEqual(len(g.benchmark_rows(text)), 35)


class Verdicts(unittest.TestCase):
    # REQ: OA-MEAS-001
    def test_no_evidence_and_no_numeric_floor_are_unknown_with_a_reason(self):
        self.assertEqual(g.verdict(metric(), None), ("unknown", "no evidence yet"))
        self.assertEqual(g.verdict(metric(floor=copy.deepcopy(UNKNOWN)), 1), ("unknown", "no numeric floor to compare with"))
        self.assertEqual(g.verdict(metric(floor=bar(text="words")), 1), ("unknown", "no numeric floor to compare with"))

    # REQ: OA-MEAS-001
    def test_lower_is_better_below_means_over_the_floor_and_the_floor_itself_meets(self):
        m = metric()
        self.assertEqual(g.verdict(m, 10.5)[0], "below")
        self.assertEqual(g.verdict(m, 10)[0], "meets")
        self.assertEqual(g.verdict(m, 3)[0], "meets")

    # REQ: OA-MEAS-001
    def test_higher_is_better_flips_the_comparison(self):
        m = metric(better="higher")
        self.assertEqual(g.verdict(m, 9.5)[0], "below")
        self.assertEqual(g.verdict(m, 10)[0], "meets")

    # REQ: OA-MEAS-001
    def test_beats_needs_all_three_bars_numeric_and_strictly_beaten(self):
        m = metric(legacy=bar(8), best=bar(5))
        self.assertEqual(g.verdict(m, 4), ("beats", None))
        self.assertEqual(g.verdict(m, 5)[0], "meets")
        self.assertEqual(g.verdict(m, 8)[0], "meets")
        only_floor = metric()
        self.assertEqual(g.verdict(only_floor, 4), ("meets", "no numeric legacy, best published"))
        textual = metric(legacy=bar(text="measured, not numeric"), best=bar(5))
        self.assertEqual(g.verdict(textual, 4), ("meets", "no numeric legacy"))


CARD_FILE = ROOT / "docs/scorecard/evidence/tracking-card-measure-47698936825.txt"
FUSED = "120 sites realistic, anonymous plots, fused"


def card(name, section=FUSED, occurrence=1):
    text = g.card_section(CARD_FILE.read_text(encoding="utf-8"), section)
    return g.EXTRACTORS[name](text, occurrence)


class Extractors(unittest.TestCase):
    # REQ: OA-MEAS-001
    def test_the_esassp_block_gives_rms_gaps_and_false_tracks(self):
        self.assertEqual(g.EXTRACTORS["esassp_rms_max"](CARD, 1), (201.2, "m"))
        self.assertEqual(g.EXTRACTORS["esassp_long_gaps"](CARD, 1), (0.3, "%"))
        self.assertEqual(g.EXTRACTORS["esassp_false_near_9nm"](CARD, 1), (2.0, "per hour"))

    # REQ: OA-MEAS-001
    def test_every_data_item_line_of_the_checked_in_card_reads_as_its_number(self):
        want = {
            "esassp_rms_max": (13.6, "m"),
            "esassp_long_gaps": (0.0, "%"),
            "esassp_false_near_9nm": (0.0, "per hour"),
            "esassp_pu_lowest_3nm": (100.0, "%"),
            "esassp_corr_3nm": (0.0, "% (over 555 m)"),
            "esassp_prox_rms_3nm": (0.097, "s RMS"),
            "esassp_alt_puc_3nm": (100.0, "%"),
            "esassp_alt_wrong": (0.0, "%"),
            "esassp_alt_stable": (100.0, "%"),
            "esassp_alt_climb": (100.0, "%"),
            "esassp_rate_stable": (0.18, "ft/min"),
            "esassp_rate_climb": (30.08, "ft/min"),
            "esassp_speed_straight": (0.33, "m/s"),
            "esassp_speed_turn": (1.86, "m/s"),
            "esassp_angle_straight": (0.39, "degrees"),
            "esassp_angle_turn": (5.18, "degrees"),
        }
        for name, (value, unit) in want.items():
            got = card(name)
            self.assertEqual(got[1], unit, name)
            self.assertAlmostEqual(got[0], value, places=6, msg=name)
        self.assertEqual(card("esassp_pu_global_3nm"), (100.0, "%"))

    # REQ: OA-MEAS-001
    def test_a_line_the_card_says_is_not_measured_is_not_a_number(self):
        for name in ("esassp_id_wrong", "esassp_id_delay_max", "esassp_id_puc_lowest_3nm"):
            with self.assertRaises(g.NotMeasured, msg=name):
                card(name)

    # REQ: OA-MEAS-001
    def test_a_card_is_picked_by_its_title_and_another_mode_has_other_numbers(self):
        self.assertNotEqual(card("esassp_rms_max", "120 sites clean Mode S, ADS-B only"), card("esassp_rms_max"))
        with self.assertRaises(g.ScorecardError):
            card("esassp_rms_max", "120 sites nowhere, fused")
        text = "scorecard a\n    position RMS per flight (R4), 1 flights: p50 1.0 p95 1.0 max 1.0 m\n120 sites (b): x\n"
        self.assertEqual(g.card_section(text, "a"), "scorecard a\n    position RMS per flight (R4), 1 flights: p50 1.0 p95 1.0 max 1.0 m\n")

    # REQ: OA-MEAS-001
    def test_a_missing_line_or_a_missing_occurrence_is_an_error_not_a_zero(self):
        with self.assertRaises(g.ScorecardError):
            g.EXTRACTORS["esassp_rms_max"]("nothing", 1)
        with self.assertRaises(g.ScorecardError):
            g.EXTRACTORS["esassp_rms_max"](CARD, 2)
        two = CARD + CARD.replace("max 201.2", "max 99.0")
        self.assertEqual(g.EXTRACTORS["esassp_rms_max"](two, 2), (99.0, "m"))
        with self.assertRaises(g.ScorecardError):
            g.EXTRACTORS["esassp_rms_max"]("    position RMS per flight (R4), 1 flights: odd\n", 1)

    # REQ: OA-MEAS-001
    def test_the_global_update_probability_is_portions_updated_over_portions(self):
        text = "    probability of update per flight (R2) at 3 NM (MI 5 s): lowest 99.00%\n      portions updated 97 of 100 in the MI cover\n"
        self.assertEqual(g.EXTRACTORS["esassp_pu_global_3nm"](text, 1), (97.0, "%"))
        with self.assertRaises(g.ScorecardError):
            g.EXTRACTORS["esassp_pu_global_3nm"]("    probability of update per flight (R2) at 3 NM: lowest 1.00%\n      portions updated 0 of 0\n", 1)

    # REQ: OA-MEAS-001
    def test_response_takes_the_worst_p95_at_the_largest_aircraft_count(self):
        self.assertEqual(g.response_p95_worst(RESPONSE, 1), (119.065, "ms"))

    # REQ: OA-MEAS-001
    def test_response_with_a_command_not_seen_or_no_report_is_an_error(self):
        with self.assertRaises(g.ScorecardError):
            g.response_p95_worst(RESPONSE.replace("not seen 0", "not seen 2", 1), 1)
        with self.assertRaises(g.ScorecardError):
            g.response_p95_worst("# no report\n", 1)

    # REQ: OA-MEAS-001
    def test_real_hour_peak_and_nuisance_share(self):
        text = "x\nreal hour: peak resident 52220 KiB, wall 3:00.20\nreal hour: peak resident 52220 KiB, limit 55000 KiB\n"
        self.assertEqual(g.real_hour_peak(text, 1), (52220.0, "KiB"))
        self.assertEqual(g.nuisance_share(NUISANCE, 1), (69.19, "%"))
        with self.assertRaises(g.ScorecardError):
            g.nuisance_share("loss\t1\t5%\n", 1)


class Evidence(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        (self.root / "ev.txt").write_text(NUISANCE)
        self.bars = {"metric": [metric(unit="%", id="m1")]}

    def tearDown(self):
        self.dir.cleanup()

    def entry(self, **over):
        e = dict(metric="m1", extractor="nuisance_share", path="ev.txt", window="a window", code_version="abc", origin="somewhere")
        e.update(over)
        return {"evidence": [e]}

    # REQ: OA-MEAS-001
    def test_evidence_carries_its_window_version_and_origin(self):
        got = g.load_evidence(self.root, self.entry(), self.bars, {})
        self.assertEqual(got["m1"], dict(value=69.19, unit="%", path="ev.txt", window="a window", code_version="abc", origin="somewhere", synthetic=False))

    # REQ: OA-MEAS-001
    def test_a_section_picks_one_card_and_a_not_measured_line_is_kept_as_evidence_without_a_value(self):
        (self.root / "card.txt").write_text(
            "scorecard one\n    incorrect identity: 1 of 2 updates = 50.0000% (limit 0.10%) FAIL\n"
            "scorecard two\n    incorrect identity: not measured (no comparable identity)\n"
        )
        bars = {"metric": [metric(unit="%", id="m1")]}
        one = self.entry(extractor="esassp_id_wrong", path="card.txt", section="one")
        self.assertEqual(g.load_evidence(self.root, one, bars, {})["m1"]["value"], 50.0)
        two = self.entry(extractor="esassp_id_wrong", path="card.txt", section="two")
        got = g.load_evidence(self.root, two, bars, {})["m1"]
        self.assertEqual((got["value"], got["not_measured"]), (None, "incorrect identity: not measured (no comparable identity)"))

    # REQ: OA-MEAS-001
    def test_a_named_path_replaces_the_manifest_path(self):
        other = self.root / "other.txt"
        other.write_text(NUISANCE.replace("69.19", "40.00"))
        got = g.load_evidence(self.root, self.entry(), self.bars, {"m1": str(other)})
        self.assertEqual(got["m1"]["value"], 40.0)

    # REQ: OA-MEAS-001
    def test_bad_evidence_entries_are_refused(self):
        for over, text in [
            (dict(metric="zzz"), "bars.toml does not have"),
            (dict(extractor="nope"), "unknown extractor"),
            (dict(path="missing.txt"), "cannot read evidence"),
            (dict(window=""), "no window"),
            (dict(code_version=""), "no code_version"),
            (dict(extractor="real_hour_peak"), "no peak resident line"),
        ]:
            with self.assertRaises(g.ScorecardError) as raised:
                g.load_evidence(self.root, self.entry(**over), self.bars, {})
            self.assertIn(text, str(raised.exception))

    # REQ: OA-MEAS-001
    def test_a_unit_mismatch_a_double_entry_and_an_override_without_an_entry_are_refused(self):
        bars = {"metric": [metric(unit="ms", id="m1")]}
        with self.assertRaises(g.ScorecardError):
            g.load_evidence(self.root, self.entry(), bars, {})
        twice = {"evidence": self.entry()["evidence"] * 2}
        with self.assertRaises(g.ScorecardError):
            g.load_evidence(self.root, twice, self.bars, {})
        with self.assertRaises(g.ScorecardError):
            g.load_evidence(self.root, {"evidence": []}, self.bars, {"m1": "ev.txt"})


class Rendering(unittest.TestCase):
    def render(self, m, evidence=None):
        return g.render({"metric": [m]}, evidence or {})

    # REQ: OA-MEAS-001
    def test_a_metric_without_evidence_says_so_with_the_next_step_and_is_never_blank(self):
        text = self.render(metric())
        self.assertIn("| Metric one | ms | no evidence yet | 10 ms | unknown, see U1 | unknown, see U2 | unknown (no evidence yet) |", text)
        self.assertIn("| Metric one | no evidence yet | none | none | Next step: run it |", text)
        self.assertIn("| U1 | Metric one | Legacy | because | do this |", text)
        for line in text.splitlines():
            if line.startswith("|"):
                self.assertNotIn("|  |", line)

    # REQ: OA-MEAS-001
    def test_a_metric_with_evidence_shows_value_window_version_path_and_verdict(self):
        ev = dict(m1=dict(value=12.0, unit="ms", path="p.txt", window="the hour", code_version="abc123", origin="run 1"))
        text = self.render(metric(own_limit=dict(text="20 ms", source="a rule")), ev)
        self.assertIn("| Metric one | ms | 12 ms; our own limit 20 ms | 10 ms |", text)
        self.assertIn("| below |", text)
        self.assertIn("| Metric one | 12 ms | the hour | abc123 | p.txt; run 1 |", text)

    # REQ: OA-MEAS-001
    def test_the_sources_table_lists_document_section_page_grade_and_basis_of_each_known_bar(self):
        text = self.render(metric())
        self.assertIn("| Metric one | Floor | d | s | p | P | standard-limit, w | r |", text)

    # REQ: OA-MEAS-001
    def test_a_metric_the_card_did_not_measure_says_so_with_its_line_and_the_next_step(self):
        ev = dict(m1=dict(value=None, not_measured="incorrect identity: not measured (no comparable identity)", unit="ms",
                          path="p.txt", window="the hour", code_version="abc123", origin="run 1"))
        text = self.render(metric(), ev)
        self.assertIn("| Metric one | ms | not measured by the card | 10 ms | unknown, see U1 | unknown, see U2 | unknown (the card did not measure it) |", text)
        self.assertIn("the card says: incorrect identity: not measured (no comparable identity). Next step: run it |", text)

    # REQ: OA-MEAS-001
    def test_evidence_from_simulated_scenes_says_synthetic_in_the_verdict(self):
        ev = dict(m1=dict(value=5.0, unit="ms", path="p.txt", window="the hour", code_version="abc123", origin="run 1", synthetic=True))
        self.assertIn("meets (synthetic; no numeric", self.render(metric(), ev))
        real = dict(m1=dict(ev["m1"], synthetic=False))
        self.assertNotIn("synthetic;", self.render(metric(), real))

    # REQ: OA-MEAS-001
    def test_a_pipe_in_a_cell_cannot_break_the_table(self):
        self.assertEqual(g.cell("a|b\nc"), "a/b c")

    # REQ: OA-MEAS-001
    def test_numbers_are_printed_plainly(self):
        self.assertEqual([g.number(v) for v in (52220.0, 0.5, 69.19, 2.5e-05, 119.065, 0.0)], ["52,220", "0.5", "69.19", "2.5e-05", "119.065", "0"])


class Command(unittest.TestCase):
    # REQ: OA-MEAS-002
    def test_the_checked_in_scorecard_is_the_one_the_generator_writes(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = g.main(["gen_scorecard.py", "--check"])
        self.assertEqual((status, err.getvalue()), (0, ""))

    # REQ: OA-MEAS-002
    def test_a_stale_scorecard_fails_the_check_and_writing_fixes_it(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for rel in (g.BARS, g.EVIDENCE, g.BENCHMARKS, g.OUT):
                (root / rel).parent.mkdir(parents=True, exist_ok=True)
                (root / rel).write_bytes((ROOT / rel).read_bytes())
            for ev in (ROOT / "docs/scorecard/evidence").iterdir():
                (root / "docs/scorecard/evidence").mkdir(exist_ok=True)
                (root / "docs/scorecard/evidence" / ev.name).write_bytes(ev.read_bytes())
            (root / g.OUT).write_text("stale\n")
            quiet = io.StringIO()
            with contextlib.redirect_stdout(quiet), contextlib.redirect_stderr(quiet):
                self.assertEqual(g.main(["x", "--root", str(root), "--check"]), 1)
                self.assertEqual(g.main(["x", "--root", str(root)]), 0)
                self.assertEqual(g.main(["x", "--root", str(root), "--check"]), 0)
                self.assertEqual(g.main(["x", "--root", str(root), "--check", "--evidence", "sn-nuisance=x"]), 2)
            self.assertEqual((root / g.OUT).read_bytes(), (ROOT / g.OUT).read_bytes())

    # REQ: OA-MEAS-002
    def test_a_bars_file_that_does_not_parse_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / g.BARS).parent.mkdir(parents=True)
            (root / g.BARS).write_text("[[metric]\n")
            with contextlib.redirect_stderr(io.StringIO()) as err:
                self.assertEqual(g.main(["x", "--root", str(root)]), 1)
            self.assertIn("bars.toml", err.getvalue())


if __name__ == "__main__":
    unittest.main()
