#!/usr/bin/env python3
"""The real-hour pin, its README, its licence and the limit arithmetic agree."""
from __future__ import annotations

import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import real_hour  # noqa: E402

DIR = Path(__file__).resolve().parents[2] / "validation" / "real-hour"
HEX = re.compile(r"^[0-9a-f]{64}$")


class RealHourPin(unittest.TestCase):
    def setUp(self) -> None:
        self.pin = real_hour.read_pin()
        self.readme = (DIR / "README.md").read_text(encoding="utf-8")

    def test_pinned_hashes_are_sha256_and_in_the_readme(self) -> None:
        for key in ("sha256_asset", "sha256_oaf"):
            self.assertRegex(self.pin[key], HEX, key)
            self.assertIn(self.pin[key], self.readme, key)

    def test_sizes_and_names_are_in_the_readme(self) -> None:
        for key in ("bytes_asset", "bytes_oaf"):
            self.assertIn(f"{int(self.pin[key]):,}", self.readme, key)
        self.assertIn(self.pin["asset"], self.readme)
        self.assertIn(self.pin["tag"], self.readme)
        self.assertEqual(self.pin["tag"], "data-adsblol-2026.11.17-2100Z")

    def test_attribution_and_licence(self) -> None:
        self.assertIn("contains airplane data from adsb.lol licensed under odbl 1.0", self.readme)
        self.assertIn("https://adsb.lol", self.readme)
        self.assertIn("Open Database License", (DIR / "LICENSE").read_text(encoding="utf-8"))

    def test_day_is_not_a_sealed_day(self) -> None:
        self.assertRegex(self.pin["tag"], r"2026\.11\.(17|24)-")

    def test_limit_is_empty_or_a_whole_thousand(self) -> None:
        limit = self.pin.get("memory_limit_kib", "")
        self.assertTrue(limit == "" or (limit.isdigit() and int(limit) % 1000 == 0))

    def test_limit_arithmetic(self) -> None:
        self.assertEqual(real_hour.limit_for(52544), 56000)
        self.assertEqual(real_hour.limit_for(52545), 57000)
        self.assertEqual(real_hour.limit_for(100000), 107000)

    def test_peak_check(self) -> None:
        pin = {"memory_limit_kib": "60000"}
        self.assertEqual(real_hour.check_peak(60000, pin, False), 0)
        self.assertEqual(real_hour.check_peak(60001, pin, False), 1)
        self.assertEqual(real_hour.check_peak(1, {"memory_limit_kib": ""}, False), 1)
        self.assertEqual(real_hour.check_peak(1, {"memory_limit_kib": ""}, True), 0)

    def test_whole_nas_limit_is_pinned_apart_from_the_one_region_limit(self) -> None:
        self.assertEqual(self.pin["whole_nas_memory_limit_kib"], "112000")
        self.assertEqual(self.pin["memory_limit_kib"], "55000")

    def test_whole_nas_peak_check(self) -> None:
        key = real_hour.WHOLE_NAS_KEY
        pin = {"memory_limit_kib": "55000", key: "112000"}
        self.assertEqual(real_hour.check_peak(112000, pin, False, key), 0)
        self.assertEqual(real_hour.check_peak(112001, pin, False, key), 1)
        # the one-region limit is not the whole-NAS limit
        self.assertEqual(real_hour.check_peak(112000, pin, False), 1)
        self.assertEqual(real_hour.check_peak(55000, pin, False), 0)
        # a missing key fails, and the one-region key is not a stand-in for it
        self.assertEqual(real_hour.check_peak(1, {"memory_limit_kib": "55000"}, False, key), 1)


if __name__ == "__main__":
    unittest.main()
