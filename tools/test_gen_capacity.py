#!/usr/bin/env python3
"""Tests of tools/gen_capacity.py (OA-MEAS-004). Standard library only."""
import copy
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_capacity as g  # noqa: E402

RUN = "47000000001"
COMMIT = "a" * 40
LINE = "  tracks                            min 5701  p50 7264  p99 7349  max 7378"
SOURCE = dict(doc="FAA ERAM page", where="capacity paragraph", date="2025-09-15", quote="simultaneously track 1,900 aircraft", grade="primary")
OURS = dict(run=RUN, commit=COMMIT, window="one hour", kind="synthetic", claim="capacity", path="ev.txt", line=LINE,
            extract=r"max ([\d,]+)$", unit="aircraft")


def figure(**extra):
    out = dict(id="f1", system="ERAM", name="Tracks", unit="aircraft", value=1900, source=dict(SOURCE), ours=[dict(OURS)])
    out.update(extra)
    return out


class Load(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "ev.txt").write_text(f"# run {RUN}\n{LINE}\n")
        self.saved = g.ANCESTOR
        g.ANCESTOR = lambda root, commit: True

    def tearDown(self):
        g.ANCESTOR = self.saved
        self.tmp.cleanup()

    def load(self, *figs):
        return g.load(self.root, {"figure": list(figs)})

    # REQ: OA-MEAS-004
    def test_our_value_is_read_from_the_cited_line_of_the_evidence_file(self):
        (fig, measured), = self.load(figure())
        self.assertEqual(measured[0][1], 7378.0)
        text = g.render([(fig, measured)])
        self.assertIn("| Tracks | ERAM | 1,900 aircraft |", text)
        self.assertIn("7,378 aircraft | run 47000000001, commit aaaaaaaaaaaa, synthetic: one hour | 3.88 | capacity tested (synthetic) |", text)

    # REQ: OA-MEAS-004
    def test_a_held_peak_is_not_called_capacity_and_shows_no_ratio(self):
        held = dict(OURS, kind="recorded", claim="held", label="whole CONUS, one process, ADS-B only")
        text = g.render(self.load(figure(ours=[held], hole=dict(why="peak only", next_step="load run", revisit=True))))
        self.assertIn("| 7,378 aircraft | run 47000000001, commit aaaaaaaaaaaa, recorded: one hour | n/a | "
                      "real peak held (whole CONUS, one process, ADS-B only) |", text)
        self.assertNotIn("3.88", text)
        with self.assertRaises(g.CapacityError):
            self.load(figure(ours=[held]))
        with self.assertRaises(g.CapacityError):
            self.load(figure(ours=[{k: v for k, v in held.items() if k != "label"}], hole=dict(why="x", next_step="y", revisit=True)))

    # REQ: OA-MEAS-004
    def test_a_site_count_is_sites_only_with_its_hole_and_a_recorded_hour_cannot_claim_capacity(self):
        sites = dict(OURS, claim="sites", line=LINE)
        hole = dict(why="no load", next_step="run at load", revisit=True)
        text = g.render(self.load(figure(ours=[sites], hole=hole)))
        self.assertIn("| n/a | sites only, not at load |", text)
        with self.assertRaises(g.CapacityError):
            self.load(figure(ours=[sites]))
        with self.assertRaises(g.CapacityError):
            self.load(figure(ours=[dict(OURS, kind="recorded")]))
        with self.assertRaises(g.CapacityError):
            self.load(figure(ours=[dict(OURS, claim="peak")]))

    # REQ: OA-MEAS-004
    def test_a_cited_commit_must_be_head_or_an_ancestor_of_it(self):
        g.ANCESTOR = lambda root, commit: False
        with self.assertRaises(g.CapacityError):
            self.load(figure())

    # REQ: OA-MEAS-004
    def test_git_decides_ancestry_in_a_real_repository(self):
        import subprocess
        env = dict(GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@t", GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@t")
        import os
        env = {**os.environ, **env}
        run = lambda *a: subprocess.run(["git", "-C", str(self.root), *a], check=True, capture_output=True, text=True, env=env).stdout.strip()
        run("init", "-q")
        run("commit", "-q", "--allow-empty", "-m", "one")
        first = run("rev-parse", "HEAD")
        run("commit", "-q", "--allow-empty", "-m", "two")
        run("checkout", "-q", "-b", "side", first)
        run("commit", "-q", "--allow-empty", "-m", "side")
        side = run("rev-parse", "HEAD")
        run("checkout", "-q", "-")
        head = run("rev-parse", "HEAD")
        self.assertTrue(g.is_ancestor(self.root, first))
        self.assertTrue(g.is_ancestor(self.root, head))
        self.assertFalse(g.is_ancestor(self.root, side))
        with self.assertRaises(g.CapacityError):
            g.is_ancestor(self.root, "f" * 40)

    # REQ: OA-MEAS-004
    def test_a_secondary_source_is_marked_and_a_grade_is_required(self):
        sec = figure(source=dict(SOURCE, grade="secondary"))
        self.assertIn("[secondary source] FAA ERAM page", g.render(self.load(sec)))
        self.assertNotIn("[secondary source]", g.render(self.load(figure())))
        for grade in ("tertiary", None):
            bad = figure(source={k: v for k, v in dict(SOURCE, grade=grade).items() if v is not None})
            with self.assertRaises(g.CapacityError):
                self.load(bad)

    # REQ: OA-MEAS-004
    def test_a_missing_run_in_the_evidence_or_a_missing_line_or_group_is_an_error(self):
        for ours in (dict(OURS, run="47000000002"), dict(OURS, line="  tracks   max 1"), dict(OURS, extract=r"max \d+"),
                     dict(OURS, extract=r"zzz ([\d]+)"), dict(OURS, path="missing.txt")):
            with self.assertRaises(g.CapacityError, msg=str(ours)):
                self.load(figure(ours=[ours]))

    # REQ: OA-MEAS-004
    def test_the_run_the_commit_the_kind_and_the_unit_are_checked(self):
        for ours in (dict(OURS, run="abc"), dict(OURS, commit="abc123"), dict(OURS, kind="guess"), dict(OURS, unit="tracks")):
            with self.assertRaises(g.CapacityError, msg=str(ours)):
                self.load(figure(ours=[ours]))
        for key in ("window", "kind", "claim", "path", "line", "extract", "unit", "run", "commit"):
            with self.assertRaises(g.CapacityError, msg=key):
                self.load(figure(ours=[{k: v for k, v in OURS.items() if k != key}]))

    # REQ: OA-MEAS-004
    def test_a_figure_needs_a_source_with_a_short_quote_and_a_positive_value(self):
        for bad in (dict(source=None), dict(source=dict(SOURCE, quote="one " * 16)), dict(source={k: v for k, v in SOURCE.items() if k != "date"}),
                    dict(value=0), dict(value="1900"), dict(system="ARTS"), dict(unit="")):
            fig = figure(**bad)
            if fig.get("source") is None:
                del fig["source"]
            with self.assertRaises(g.CapacityError, msg=str(bad)):
                self.load(fig)

    # REQ: OA-MEAS-004
    def test_a_figure_we_do_not_meet_or_have_not_measured_carries_a_hole_with_revisit(self):
        hole = dict(why="not measured yet", next_step="run it", revisit=True)
        with self.assertRaises(g.CapacityError):
            self.load(figure(ours=[]))
        with self.assertRaises(g.CapacityError):
            self.load(figure(value=9999))
        with self.assertRaises(g.CapacityError):
            self.load(figure(value=9999, hole=dict(hole, revisit=False)))
        with self.assertRaises(g.CapacityError):
            self.load(figure(value=9999, hole={"why": "x"}))
        text = g.render(self.load(figure(value=9999, hole=hole), figure(id="f2", ours=[], hole=hole)))
        self.assertIn("| below, capacity tested (synthetic) |", text)
        self.assertIn("| not measured | none | n/a | unmeasured, see hole |", text)
        self.assertEqual(text.count("not measured yet"), 2)

    # REQ: OA-MEAS-004
    def test_a_met_figure_may_carry_a_hole_for_what_is_left_and_it_needs_revisit(self):
        hole = dict(why="measured at a lower load", next_step="run the full load", revisit=True)
        self.assertIn("measured at a lower load", g.render(self.load(figure(hole=hole))))  # met and tested, hole kept
        with self.assertRaises(g.CapacityError):
            self.load(figure(hole=dict(hole, revisit=False)))

    # REQ: OA-MEAS-004
    def test_not_found_gives_why_and_next_step_and_no_value(self):
        nf = dict(id="n1", system="STARS", name="Flight plans", unit="plans", not_found=dict(why="not published", next_step="ask"))
        text = g.render(self.load(nf))
        self.assertIn("## Not found\n\n| Figure | System | Why | Next step |", text)
        self.assertIn("| Flight plans | STARS | not published | ask |", text)
        for bad in (dict(nf, value=5), dict(nf, ours=[dict(OURS)]), dict(nf, not_found=dict(why="x"))):
            with self.assertRaises(g.CapacityError):
                self.load(bad)

    # REQ: OA-MEAS-004
    def test_a_duplicate_id_or_no_figure_is_an_error(self):
        with self.assertRaises(g.CapacityError):
            self.load(figure(), copy.deepcopy(figure()))
        with self.assertRaises(g.CapacityError):
            self.load()


class Command(unittest.TestCase):
    # REQ: OA-MEAS-004
    def test_the_checked_in_table_is_the_one_the_generator_writes(self):
        self.assertTrue(g.run(g.ROOT, True).startswith("capacity ok"))

    # REQ: OA-MEAS-004
    def test_a_stale_table_fails_the_check(self):
        saved, g.ANCESTOR = g.ANCESTOR, lambda root, commit: True
        self.addCleanup(setattr, g, "ANCESTOR", saved)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs/capacity").mkdir(parents=True)
            (root / "ev.txt").write_text(f"{RUN}\n{LINE}\n")
            toml = (
                '[[figure]]\nid = "f1"\nsystem = "ERAM"\nname = "Tracks"\nunit = "aircraft"\nvalue = 1900\n'
                '[figure.source]\ndoc = "d"\nwhere = "w"\ndate = "2025"\nquote = "q"\ngrade = "primary"\n'
                f'[[figure.ours]]\nrun = "{RUN}"\ncommit = "{COMMIT}"\nwindow = "w"\nkind = "synthetic"\nclaim = "capacity"\npath = "ev.txt"\n'
                f'line = "{LINE}"\nextract = "max ([\\\\d,]+)$"\nunit = "aircraft"\n'
            )
            (root / g.FIGURES).write_text(toml)
            with self.assertRaises(g.CapacityError):
                g.run(root, True)
            self.assertTrue(g.run(root, False).startswith("wrote"))
            self.assertTrue(g.run(root, True).startswith("capacity ok"))
            (root / g.OUT).write_text("stale")
            with self.assertRaises(g.CapacityError):
                g.run(root, True)


if __name__ == "__main__":
    unittest.main()
