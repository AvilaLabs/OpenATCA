#!/usr/bin/env python3
"""The row timing evidence, the tracker's TIME_SIGMA_S table and the measuring script agree."""
from __future__ import annotations

import random
import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import measure_row_timing as mrt  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
EVIDENCE = ROOT / "docs/assurance/evidence/row-timing-adsblol-2026.11.17-2100Z.txt"
PARAMS = ROOT / "crates/oa-track-core/src/params.rs"


def evidence() -> dict[str, tuple[int, float]]:
    rows = [l.split() for l in EVIDENCE.read_text().splitlines() if l and not l.startswith("#")][1:]
    return {name: (int(n), float(sigma)) for name, n, sigma in rows}


def table() -> float:
    text = PARAMS.read_text()
    body = re.search(r"pub const TIME_SIGMA_S: f64 = ([0-9.]+);", text)
    assert body, "TIME_SIGMA_S not found"
    return float(body.group(1))


class RowTiming(unittest.TestCase):
    def test_the_param_is_the_direct_adsb_value_of_the_evidence(self) -> None:
        self.assertEqual(table(), evidence()["adsb_icao"][1])

    def test_evidence_sources_have_enough_rows(self) -> None:
        for name, (rows, _) in evidence().items():
            self.assertIn(name, mrt.SOURCES)
            self.assertGreaterEqual(rows, mrt.MIN_ROWS, name)

    def _track(self, jitter_s: float, rows: int = 4000):
        rng = random.Random(7)
        out = []
        for i in range(rows):
            t = i * 1.0 + rng.uniform(-jitter_s, jitter_s) * 1.7320508  # uniform with sigma jitter_s
            lon = -880_000_000 + int(200.0 * t / (111320.0 * 0.766) * 1e7)
            out.append((0xABCDEF, int(i * 1e9), 400_000_000, lon, 0))
        return out

    def test_a_straight_steady_track_has_no_timing_error(self) -> None:
        got = mrt.measure(self._track(0.0))
        self.assertAlmostEqual(got["adsb_icao"][1], 0.0, places=2)

    def test_a_known_timing_error_is_recovered(self) -> None:
        # Reports whose clock reads up to 0.1 s (sigma) off, flying east at 200 m/s.
        rng = random.Random(11)
        rows = []
        for i in range(6000):
            err = rng.gauss(0.0, 0.1)
            x_m = 200.0 * (i + err)  # where the aircraft is when the report is stamped i
            lon_e7 = int(-880_000_000 + x_m / (111320.0 * 0.7431448) * 1e7)
            rows.append((0x111111, i * 10**9, 419_000_000, lon_e7, 2))
        got = mrt.measure(rows)
        self.assertEqual(list(got), ["adsr_icao"])
        self.assertAlmostEqual(got["adsr_icao"][1], 0.1, delta=0.012)

    def test_sources_with_few_rows_are_left_out(self) -> None:
        self.assertEqual(mrt.measure(self._track(0.05, rows=300)), {})


if __name__ == "__main__":
    unittest.main()
