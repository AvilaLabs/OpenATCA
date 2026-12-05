#!/usr/bin/env python3
"""Row timing noise of an ADS-B clip (OAF1 frames of ADS3 records, docs/ADSB_PAYLOAD.md), per source type.

For each report of an aircraft with a report before and after it from the same source (gaps of 0.05 s to
3 s, ground speed from the neighbours of at least 40 m/s), the along-track distance of the report from the
straight line between its neighbours, at the report's time, divided by that speed, is a time. Its variance
is sigma^2 times (1 + w^2 + (1 - w)^2) where w is the report's place between the neighbours, so the
single-report timing sigma of a source is sqrt(sum of squared times / sum of those factors). Sources with
fewer than MIN_ROWS reports measured are left out. Pure standard library; no sampling.
Usage: measure_row_timing.py CLIP.oaf
"""
from __future__ import annotations

import collections
import math
import struct
import sys

SOURCES = (
    "adsb_icao adsb_icao_nt adsr_icao tisb_icao adsc mlat other mode_s adsb_other adsr_other "
    "tisb_trackfile tisb_other mode_ac unknown"
).split()
MIN_SPEED_MPS = 40.0
MIN_GAP_S, MAX_GAP_S = 0.05, 3.0
MIN_ROWS = 500
M_PER_DEG_LAT, M_PER_DEG_LON_EQ = 110574.0, 111320.0


def read_clip(path: str):
    """Yields (address, time_ns, lat_e7, lon_e7, source) of every record, in file order."""
    with open(path, "rb") as f:
        while True:
            head = f.read(36)
            if len(head) < 36:
                return
            length = struct.unpack_from("<I", head, 32)[0]
            payload = f.read(length)
            f.read(4)
            for i in range(struct.unpack_from("<I", payload, 8)[0]):
                rec = payload[16 + 80 * i: 96 + 80 * i]
                addr = struct.unpack_from("<I", rec, 0)[0]
                lat, lon = struct.unpack_from("<ii", rec, 4)
                t = struct.unpack_from("<q", rec, 24)[0]
                yield addr, t, lat, lon, rec[39]


def measure(rows):
    """rows: iterable as read_clip. Returns {source name: (rows measured, sigma seconds)}."""
    by_addr = collections.defaultdict(list)
    for addr, t, lat, lon, src in rows:
        by_addr[addr].append((t, lat, lon, src))
    sq, fac, cnt = collections.Counter(), collections.Counter(), collections.Counter()
    for reports in by_addr.values():
        reports.sort()
        for i in range(1, len(reports) - 1):
            (t0, la0, lo0, s0), (t1, la1, lo1, s1), (t2, la2, lo2, s2) = reports[i - 1: i + 2]
            if s0 != s1 or s1 != s2:
                continue
            d1, d2 = (t1 - t0) / 1e9, (t2 - t1) / 1e9
            if not (MIN_GAP_S < d1 <= MAX_GAP_S and MIN_GAP_S < d2 <= MAX_GAP_S):
                continue
            k = math.cos(math.radians(la1 * 1e-7))
            east = lambda lon: lon * 1e-7 * M_PER_DEG_LON_EQ * k
            north = lambda lat: lat * 1e-7 * M_PER_DEG_LAT
            p0, p1, p2 = (east(lo0), north(la0)), (east(lo1), north(la1)), (east(lo2), north(la2))
            w = d1 / (d1 + d2)
            vx, vy = (p2[0] - p0[0]) / (d1 + d2), (p2[1] - p0[1]) / (d1 + d2)
            speed = math.hypot(vx, vy)
            if speed < MIN_SPEED_MPS:
                continue
            ex, ey = p0[0] + (p2[0] - p0[0]) * w, p0[1] + (p2[1] - p0[1]) * w
            along = ((p1[0] - ex) * vx + (p1[1] - ey) * vy) / speed
            sq[s1] += (along / speed) ** 2
            fac[s1] += 1.0 + w * w + (1.0 - w) ** 2
            cnt[s1] += 1
    return {
        SOURCES[s]: (cnt[s], math.sqrt(sq[s] / fac[s]))
        for s in sorted(cnt)
        if cnt[s] >= MIN_ROWS and s < len(SOURCES)
    }


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    print("source rows_measured timing_sigma_s")
    for name, (n, sigma) in measure(read_clip(argv[1])).items():
        print(f"{name} {n} {sigma:.3f}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
