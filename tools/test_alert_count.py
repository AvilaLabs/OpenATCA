"""The grouping and the views of tools/measure/alert_count.py, on tables made here (no recorded data)."""
from __future__ import annotations

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "measure"))
import alert_count as ac  # noqa: E402

MS = 514.444  # 1,000 kt in mm/s per knot


def plane(lat, lon, alt, rate, kt_east, kt_north, t=0.0, address="a00001"):
    now = {"lat": lat, "lon": lon, "alt": alt, "vrate": rate, "east": kt_east * MS / 1000, "north": kt_north * MS / 1000}
    fields = ac.Airports([(41.0, -87.0, 600.0, x) for x in ("1", "2", "3")])
    return ac.Plane(address, now, None, fields, t)


def real(**over):
    return {"seconds": 100, "close_level": 0, "together": 0, **over}


class Groups(unittest.TestCase):
    def test_two_descending_in_trail_are_one_final_and_side_by_side_are_parallel(self):
        lead = plane(41.02, -87.0, 1800, -700, 0, -140)
        behind = plane(41.05, -87.0, 2400, -700, 0, -140, address="a00002")
        beside = plane(41.02, -86.985, 1800, -700, 0, -140, address="a00002")
        self.assertEqual(ac.group_of(lead, behind, real(), (0, 0)), "both on one final")
        self.assertEqual(ac.group_of(lead, beside, real(), (0, 0)), "parallel finals")

    def test_a_climb_and_a_descent_at_a_field_are_departure_and_arrival(self):
        up = plane(41.01, -87.0, 2000, 1500, 0, 160)
        down = plane(41.02, -87.0, 2200, -700, 0, -140, address="a00002")
        self.assertEqual(ac.group_of(up, down, real(), (0, 0)), "departure and arrival at one airport")
        down.field = (41.2, -87.0)  # the same heights, by a field 12 NM off
        self.assertNotEqual(ac.group_of(up, down, real(), (0, 0)), "departure and arrival at one airport")

    def test_the_order_of_the_groups(self):
        slow = plane(41.01, -87.0, 620, 0, 10, 0)
        other = plane(41.011, -87.0, 900, 0, 90, 0, address="a00002")
        self.assertEqual(ac.group_of(slow, other, real(), (0, 0)), "one on the ground")
        self.assertEqual(ac.group_of(slow, other, real(close_level=90), (0, 0)), "one aircraft on two tracks")
        low = plane(41.01, -87.0, 1400, 0, 90, 0)
        self.assertEqual(ac.group_of(low, other, real(), (0, 0)), "both under 1,000 ft above a field")
        self.assertEqual(ac.group_of(low, other, real(together=90), (0, 0)), "formation")

    def test_holding_crossing_and_other(self):
        a = plane(35.0, -100.0, 20000, 0, 250, 0)
        b = plane(35.0, -100.01, 20500, 0, 0, 250, address="a00002")
        self.assertEqual(ac.group_of(a, b, real(), (400, 0)), "holding")
        self.assertEqual(ac.group_of(a, b, real(), (0, 0)), "en route crossing")
        same = plane(35.0, -100.01, 20500, 0, 250, 0, address="a00002")
        self.assertEqual(ac.group_of(a, same, real(), (0, 0)), "other")
        self.assertEqual(ac.describe_other(a, same), "both above 10,000 ft, courses within 15 degrees")


class Views(unittest.TestCase):
    def test_the_range_reaches_the_nearer_edge_of_the_map(self):
        run = {"view_width_px": 1920.0, "view_height_px": 1080.0, "view_top_inset_px": 120.0}
        self.assertEqual(ac.view_half_extent(run, 60), (120.0, 60.0))
        view = ("x", 40.0, -74.0, 60)
        self.assertTrue(ac.in_view(run, view, 40.99, -74.0))
        self.assertFalse(ac.in_view(run, view, 41.01, -74.0))
        self.assertTrue(ac.in_view(run, view, 40.0, -76.5))

    def test_a_course_that_turns_a_full_circle(self):
        track = ac.Track()
        for i in range(40):
            angle = i * 10.0
            track.t.append(float(i))
            track.row.append((0.0, 0.0, 9000.0, 0.0, 100 * ac.math.sin(ac.math.radians(angle)),
                              100 * ac.math.cos(ac.math.radians(angle)), ""))
        self.assertAlmostEqual(ac.turned(track, 39.0), 390.0, places=3)


class WholeRun(unittest.TestCase):
    def test_counts_from_tables_and_names_no_aircraft(self):
        with tempfile.TemporaryDirectory() as name:
            out = Path(name)
            (out / "run.tsv").write_text(
                "frames\t4\nca_alerts\t1\nmsaw_alerts\t1\nview_width_px\t1920\nview_height_px\t1080\n"
                "view_top_inset_px\t120\n")
            head = "kind,address,source_ms,lat_e7,lon_e7,alt_ft,vrate_fpm,east_mmps,north_mmps,squawk\n"
            rows = [f"P,{a},{t * 1000},{lat},-739000000,5000,0,100000,0,1200\n"
                    for t in range(100, 104) for a, lat in (("abc001", 407000000), ("abc002", 407050000))]
            (out / "reports.csv").write_text(head + "".join(rows))
            (out / "ca.csv").write_text(
                "a,b,start_s,end_s,shown,grade_first,caution_s,warning_s,ttl_first_s,ttl_peak_s,min_h_miss_m,"
                "min_v_miss_ft,h_eff_first_m,v_eff_first_ft,h_eff_peak_m,v_eff_peak_ft,flags_first,flags,"
                "a_lat_e7,a_lon_e7,a_alt_ft,a_vrate_fpm,a_east_mmps,a_north_mmps,a_r95_mm,"
                "b_lat_e7,b_lon_e7,b_alt_ft,b_vrate_fpm,b_east_mmps,b_north_mmps,b_r95_mm\n"
                "abc001,abc002,100,103,100-103,3,100,100,0,0,556,0,1400,300,1400,300,0,0,"
                "407000000,-739000000,5000,0,100000,0,50000,407050000,-739000000,5000,0,100000,0,50000\n")
            (out / "msaw.csv").write_text(
                "a,start_s,end_s,shown,peak,lat_e7,lon_e7,alt_ft,vrate_fpm,speed_mps,worst_margin_ft,worst_floor_ft\n"
                "abc001,100,101,100-101,Warning,407000000,-739000000,400,NaN,50,-100,500\n")
            printed = io.StringIO()
            with contextlib.redirect_stdout(printed):
                self.assertEqual(ac.main([str(out)]), 0)
        text = printed.getvalue()
        self.assertNotIn("abc00", text)
        # One pair, two aircraft in alert in each of the four frames, in New York and the country.
        self.assertIn("| New York 60 NM | 1 / 1 | 2 / 2 | 8 | 1 | 1 |", text)
        self.assertIn("| Chicago 60 NM | 0 / 0 | 0 / 0 | 0 | 0 | 0 |", text)
        self.assertIn("conflict alerts: 1; judged on reports 1; ever under 1,300 m and 300 ft 100.0 %", text)


if __name__ == "__main__":
    unittest.main()
