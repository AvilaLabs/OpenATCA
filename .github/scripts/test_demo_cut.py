#!/usr/bin/env python3
"""The web demo's traffic cut: its rule, its visits and slots, its layout, and the committed asset against its pin."""
from __future__ import annotations

import hashlib
import json
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import demo_cut  # noqa: E402

DIR = Path(__file__).resolve().parents[2] / "validation" / "demo-cut"
CLAT, CLON = demo_cut.CENTRE


def row(icao, t_s, lat=CLAT, lon=CLON, alt=30_000, vr=0, gs=4500, trk=900, flags=0, cs="ABC123"):
    t_ns = (demo_cut.EPOCH_UNIX_MS + int(t_s * 1000)) * 1_000_000
    return icao, lat, lon, alt, vr, t_ns, gs, trk, flags, cs


def read_pin(path: Path) -> dict[str, str]:
    pin = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            key, _, value = line.partition("=")
            pin[key.strip()] = value.strip()
    return pin


class CutRule(unittest.TestCase):
    def kept(self, rows):
        kept, hidden = demo_cut.select(rows)
        return kept, hidden

    def test_a_row_at_the_floor_inside_the_circle_with_an_airline_callsign_is_kept(self):
        kept, hidden = self.kept([row(1, 10, alt=9_000), row(1, 15, alt=9_000)])
        self.assertEqual((sorted(kept), hidden), ([1], 0))
        self.assertEqual(len(kept[1][1]), 2)

    def test_each_part_of_the_rule_drops_a_row(self):
        for label, bad in [
            ("below the floor", row(1, 10, alt=8_999)),
            ("on the ground", row(1, 10, flags=16)),
            ("no altitude", row(1, 10, alt=demo_cut.NO_ALT)),
            ("outside the circle", row(1, 10, lat=CLAT + 14_000_000)),
            ("no ground speed", row(1, 10, gs=65_535)),
            ("no track", row(1, 10, trk=3_600)),
            ("before the hour", row(1, -1)),
            ("after the hour", row(1, 3_600.001)),
        ]:
            kept, hidden = self.kept([bad])
            self.assertEqual((kept, hidden), ({}, 0), label)

    def test_the_hour_and_the_circle_include_their_edges_that_the_rule_states(self):
        self.assertEqual(sorted(self.kept([row(1, 0)])[0]), [1])
        self.assertEqual(sorted(self.kept([row(1, 3_600)])[0]), [1])
        # 79 NM north is inside the 80 NM circle, 81 NM is outside.
        self.assertEqual(sorted(self.kept([row(1, 5, lat=CLAT + 790_000_000 // 60)])[0]), [1])
        self.assertEqual(self.kept([row(1, 5, lat=CLAT + 810_000_000 // 60)]), ({}, 0))

    def test_the_callsign_rule_hides_general_aviation_and_counts_it(self):
        rows = [row(1, 5, cs="N123AB"), row(2, 5, cs="UAL1305"), row(3, 5, cs=""), row(4, 5, cs="AB1")]
        kept, hidden = self.kept(rows)
        self.assertEqual((sorted(kept), hidden), ([2], 3))
        for good in ["ABC1", "ABCDEF1234", "DAL530", "AAL1AB", "SWA45XY"]:
            self.assertTrue(demo_cut.CALLSIGN.match(good), good)
        for bad in ["AB1", "ABCDEFG1", "ABC", "ABC12345", "ABC1DEF", "N123AB", "abc1", "ABC1-2"]:
            self.assertFalse(demo_cut.CALLSIGN.match(bad), bad)

    def test_the_most_common_callsign_wins_and_a_tie_goes_to_the_lower_string(self):
        rows = [row(1, 5, cs="ZZZ9"), row(1, 6, cs="AAA1"), row(1, 7, cs="AAA1"), row(2, 5, cs="BBB2"), row(2, 6, cs="AAA2")]
        kept, _ = self.kept(rows)
        self.assertEqual((kept[1][0], kept[2][0]), ("AAA1", "AAA2"))

    def test_a_missing_vertical_rate_is_zero(self):
        kept, _ = self.kept([row(1, 5, vr=demo_cut.NO_RATE)])
        self.assertEqual(kept[1][1][0][6], 0)


class VisitsAndSlots(unittest.TestCase):
    def kept_of(self, times, icao=1):
        return {icao: ("ABC1", [(t * 1000, CLAT, CLON, 30_000, 4500, 900, 0) for t in times])}

    def test_a_silence_over_sixty_seconds_starts_a_new_visit(self):
        self.assertEqual(len(demo_cut.visits(self.kept_of([0, 5, 65]))), 1)
        self.assertEqual(len(demo_cut.visits(self.kept_of([0, 5, 66]))), 2)

    def test_a_slot_rests_for_120_seconds_after_its_last_report(self):
        v = demo_cut.visits({**self.kept_of([0, 10], 1), **self.kept_of([130, 140], 2)})
        self.assertEqual(demo_cut.allocate(v), [0, 0])
        v = demo_cut.visits({**self.kept_of([0, 10], 1), **self.kept_of([129, 140], 2)})
        self.assertEqual(demo_cut.allocate(v), [0, 1])

    def test_more_than_128_at_once_is_refused(self):
        kept = {n: ("ABC1", [(0, CLAT, CLON, 30_000, 4500, 900, 0), (5000, CLAT, CLON, 30_000, 4500, 900, 0)]) for n in range(129)}
        with self.assertRaises(SystemExit):
            demo_cut.allocate(demo_cut.visits(kept))
        self.assertEqual(len(demo_cut.allocate(demo_cut.visits({n: kept[n] for n in range(128)}))), 128)


class Layout(unittest.TestCase):
    def setUp(self):
        self.kept = {7: ("UAL1305", [(0, CLAT, CLON, 30_025, 4500, 900, 160), (5_000, CLAT + 5, CLON + 7, 30_000, 4510, 905, -32)])}
        self.data = demo_cut.encode(self.kept, 3, "ab" * 32)

    def test_the_header_the_identity_and_the_rows_are_where_the_layout_says(self):
        d = self.data
        self.assertEqual(d[:8], b"OADC1\0\0\0")
        self.assertEqual(struct.unpack_from("<qIii", d, 8), (demo_cut.EPOCH_UNIX_MS, 3_600_000, CLAT, CLON))
        radius, floor, visits, _res, rows, hidden = struct.unpack_from("<HHHHII", d, 28)
        self.assertEqual((radius, floor, visits, rows, hidden), (800, 9000, 1, 2, 3))
        self.assertEqual(d[44:76], bytes.fromhex("ab" * 32))
        (n,) = struct.unpack_from("<H", d, 76)
        self.assertEqual(d[78 : 78 + n].decode(), demo_cut.LICENCE)
        ident = 78 + n
        self.assertEqual(struct.unpack_from("<HII8s", d, ident), (0, 0, 7, b"UAL1305\0"))
        first = ident + 18
        self.assertEqual(struct.unpack_from("<IHHiihHHh", d, first), (0, 0, 1, CLAT, CLON, 1201, 4500, 900, 10))
        self.assertEqual(struct.unpack_from("<IHHiihHHh", d, first + 24), (5000, 0, 2, CLAT + 5, CLON + 7, 1200, 4510, 905, -2))
        self.assertEqual(len(d), first + 48)

    def test_the_same_input_gives_the_same_bytes(self):
        self.assertEqual(self.data, demo_cut.encode(self.kept, 3, "ab" * 32))

    def test_a_single_row_visit_is_both_first_and_last(self):
        kept = {1: ("ABC1", [(0, CLAT, CLON, 30_000, 4500, 900, 0)])}
        d = demo_cut.encode(kept, 0, "00" * 32)
        first = 78 + len(demo_cut.LICENCE) + 18
        self.assertEqual(struct.unpack_from("<IHH", d, first)[2], 3)


class Committed(unittest.TestCase):
    def test_the_committed_asset_is_the_pinned_one(self):
        pin = read_pin(DIR / "PIN")
        real = read_pin(DIR.parent / "real-hour" / "PIN")
        data = (DIR / pin["asset"]).read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), pin["sha256_asset"])
        self.assertEqual(len(data), int(pin["bytes_asset"]))
        self.assertEqual(pin["sha256_source_oaf"], real["sha256_oaf"])
        self.assertEqual(data[44:76].hex(), pin["sha256_source_oaf"])
        visits, = struct.unpack_from("<H", data, 32)
        rows, hidden = struct.unpack_from("<II", data, 36)
        self.assertEqual((rows, visits, hidden), (int(pin["rows"]), int(pin["visits"]), int(pin["hidden_aircraft"])))

    def test_the_record_beside_the_asset_agrees_with_the_pin_and_the_readme_says_both_hashes(self):
        pin = read_pin(DIR / "PIN")
        meta = json.loads((DIR / (pin["asset"] + ".json")).read_text(encoding="utf-8"))
        self.assertEqual(meta["asset_sha256"], pin["sha256_asset"])
        self.assertEqual(meta["source_sha256_oaf"], pin["sha256_source_oaf"])
        self.assertEqual((meta["rows"], meta["visits"], meta["aircraft"], meta["hidden_aircraft"]), (int(pin["rows"]), int(pin["visits"]), int(pin["aircraft"]), int(pin["hidden_aircraft"])))
        readme = (DIR / "README.md").read_text(encoding="utf-8")
        self.assertIn(pin["sha256_asset"], readme)
        self.assertIn(pin["sha256_source_oaf"], readme)
        self.assertIn("contains airplane data from adsb.lol licensed under odbl 1.0", readme)
        self.assertIn("ODC Open Database License", (DIR / "LICENSE").read_text(encoding="utf-8"))

    def test_every_row_of_the_asset_is_held_to_the_rule(self):
        pin = read_pin(DIR / "PIN")
        data = (DIR / pin["asset"]).read_bytes()
        (n,) = struct.unpack_from("<H", data, 76)
        visits, = struct.unpack_from("<H", data, 32)
        rows, = struct.unpack_from("<I", data, 36)
        start = 78 + n + visits * 18
        last = 0
        for i in range(rows):
            t, slot, flags, lat, lon, alt25, gs, trk, _vr = struct.unpack_from("<IHHiihHHh", data, start + i * 24)
            self.assertGreaterEqual(t, last)
            last = t
            self.assertLessEqual(t, 3_600_000)
            self.assertLess(slot, 128)
            self.assertGreaterEqual(alt25 * 25, 9_000)
            self.assertLess(gs, 65_535)
            self.assertLess(trk, 3_600)
            self.assertTrue(demo_cut.in_circle(lat, lon))
            self.assertEqual(flags & ~3, 0)


if __name__ == "__main__":
    unittest.main()
