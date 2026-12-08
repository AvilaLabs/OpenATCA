#!/usr/bin/env python3
"""The web demo's sector and plans: the geometry, the route reader, and the committed asset against its pin."""
from __future__ import annotations

import hashlib
import json
import struct
import sys
import unittest
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import demo_sector  # noqa: E402

DIR = Path(__file__).resolve().parents[2] / "validation" / "demo-cut"


class FakeNasr:
    """A few fixes on one parallel and one airway through them, enough to read a route."""

    def __init__(self):
        self.fix = defaultdict(list)
        self.nav = defaultdict(list)
        self.apt = {
            "AAA": {"faa": "AAA", "icao": "KAAA", "lat": 40.0, "lon": -106.0, "elev": 0.0, "tower": "", "use": "PU"},
            "BBB": {"faa": "BBB", "icao": "KBBB", "lat": 40.0, "lon": -102.0, "elev": 0.0, "tower": "", "use": "PU"},
        }
        self.apt["KAAA"], self.apt["KBBB"] = self.apt["AAA"], self.apt["BBB"]
        for name, lon in (("ALPHA", -105.0), ("BRAVO", -104.0), ("CHARL", -103.0)):
            self.fix[name].append((40.0, lon, "CO", "WP"))
        self.airway = {"J1": [("ALPHA", 40.0, -105.0), ("BRAVO", 40.0, -104.0), ("CHARL", 40.0, -103.0)]}

    candidates = demo_sector.Nasr.candidates


class Geometry(unittest.TestCase):
    def test_a_point_is_inside_a_square_and_not_outside_it(self):
        square = [(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0)]
        self.assertTrue(demo_sector.point_in_polygon((0.5, 0.5), square))
        self.assertFalse(demo_sector.point_in_polygon((1.5, 0.5), square))

    def test_great_circle_points_keep_both_ends_and_the_step(self):
        pts = demo_sector.gc_points((40.0, -106.0), (40.0, -102.0), 4.0)
        self.assertEqual(pts[0], (40.0, -106.0))
        self.assertAlmostEqual(pts[-1][1], -102.0, places=6)
        steps = [demo_sector.dist_nm(a, b) for a, b in zip(pts, pts[1:])]
        self.assertLessEqual(max(steps), 4.0 + 1e-6)

    def test_the_circle_centre_is_on_the_cut_centre(self):
        self.assertEqual((demo_sector.CLAT, demo_sector.CLON), (39.40, -104.90))


class Routes(unittest.TestCase):
    def test_a_procedure_name_stands_for_its_fix_only_when_that_is_a_fix(self):
        nasr = FakeNasr()
        self.assertEqual(demo_sector.strip_procedure("ALPHA4", nasr), "ALPHA")
        self.assertEqual(demo_sector.strip_procedure("ZZZZZ4", nasr), "ZZZZZ4")
        self.assertEqual(demo_sector.strip_procedure("ALPHA", nasr), "ALPHA")

    def test_a_route_runs_from_the_origin_through_its_fixes_to_the_destination(self):
        pts, names = demo_sector.expand_route(FakeNasr(), "AAA", "BBB", "ALPHA CHARL")
        self.assertEqual(names, ["AAA", "ALPHA", "CHARL", "BBB"])
        self.assertEqual(len(pts), 4)

    def test_an_airway_between_two_fixes_brings_the_fixes_between_them(self):
        pts, names = demo_sector.expand_route(FakeNasr(), "AAA", "BBB", "ALPHA J1 CHARL")
        self.assertEqual(names, ["AAA", "ALPHA", "BRAVO", "CHARL", "BBB"])

    def test_a_token_that_names_nothing_is_skipped(self):
        pts, names = demo_sector.expand_route(FakeNasr(), "AAA", "BBB", "N0450F350 ALPHA")
        self.assertEqual(names, ["AAA", "ALPHA", "BBB"])

    def test_a_route_with_nothing_resolved_is_none(self):
        self.assertIsNone(demo_sector.expand_route(FakeNasr(), "XXX", "YYY", "QQQQQ"))

    def test_latitude_and_longitude_print_as_degrees_and_minutes(self):
        self.assertEqual(demo_sector.format_latlon(39.5, -104.25), "3930N10415W")
    def test_a_direct_route_is_named_by_fixes_along_the_track(self):
        track = [(0, 39.0 + 0.1 * i, -105.0, 0, 0) for i in range(20)]
        named = [(39.5, -105.0, "ALPHA"), (39.51, -105.4, "FARRR"), (42.0, -105.0, "OFFFF"), (44.0, -105.0, "BEYND")]
        found = demo_sector.route_fixes(named, track)
        self.assertEqual([f[0] for f in found], ["ALPHA"])

    def test_a_track_fits_a_leg_only_in_its_direction(self):
        sample = [(0, 39.0 + 0.05 * i, -105.0, 0, 0.0) for i in range(10)]
        leg = [(38.5 + 0.05 * i, -105.0) for i in range(40)]
        self.assertIsNotNone(demo_sector.track_fit(leg, sample, 2.0, 0.7, 60.0))
        back = [(0, lat, lon, alt, 180.0) for _t, lat, lon, alt, _trk in sample]
        self.assertIsNone(demo_sector.track_fit(leg, back, 2.0, 0.7, 60.0))


def read_pin(path: Path) -> dict[str, str]:
    pin = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            key, _, value = line.partition("=")
            pin[key.strip()] = value.strip()
    return pin


class Committed(unittest.TestCase):
    def test_the_asset_matches_its_pin_and_its_record(self):
        asset = (DIR / "denver-sector-1.oads").read_bytes()
        pin = read_pin(DIR / "PIN")
        record = json.loads((DIR / "denver-sector-1.oads.json").read_text(encoding="utf-8"))
        digest = hashlib.sha256(asset).hexdigest()
        self.assertEqual(digest, pin["sector_sha256_asset"])
        self.assertEqual(digest, record["asset_sha256"])
        self.assertEqual(len(asset), int(pin["sector_bytes_asset"]))
        self.assertEqual(record["nasr_sha256"], demo_sector.NASR_SHA256)
        self.assertEqual(record["cut_sha256"], pin["sha256_asset"])
        self.assertEqual(asset[8:40].hex(), record["cut_sha256"])
        self.assertEqual(asset[40:72].hex(), record["nasr_sha256"])
        self.assertEqual(record["plans"], 257)
        self.assertEqual(record["plans"], record["pfr_plans"] + record["cdr_plans"] + record["direct_plans"])
        self.assertEqual(record["type_known"], int(pin["plans_type_known"]))
        self.assertEqual(record["vrs_ends"], int(pin["plans_vrs_ends"]))
        self.assertEqual(record["level_known"], int(pin["plans_level_known"]))
        self.assertEqual(record["type_from_archive"], int(pin["plans_type_from_archive"]))
        self.assertEqual(record["types_sha256"], pin["sha256_types"])
        types = DIR / "denver-types-1.csv"
        self.assertEqual(hashlib.sha256(types.read_bytes()).hexdigest(), pin["sha256_types"])
        self.assertEqual(record["vrs_commit"], pin["vrs_commit"])
        self.assertEqual(pin["vrs_commit"], demo_sector.VRS_COMMIT)
        self.assertEqual(pin["vrs_licence"], "CC0-1.0")

    def test_the_asset_carries_the_label_and_stays_inside_the_download_budget(self):
        asset = (DIR / "denver-sector-1.oads").read_bytes()
        self.assertTrue(asset.startswith(demo_sector.MAGIC))
        self.assertIn(demo_sector.LABEL.encode("ascii"), asset)
        cut = (DIR / "denver-evaluation-sector-1.oadc").stat().st_size
        self.assertLess(cut + len(asset), 4 * 1024 * 1024)

    def test_the_label_says_the_sector_is_not_the_faas(self):
        self.assertEqual(demo_sector.LABEL, "OUR OWN SECTOR, NOT AN FAA SECTOR")


if __name__ == "__main__":
    unittest.main()
