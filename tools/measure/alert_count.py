#!/usr/bin/env python3
"""Counts of the alerts of a recorded hour (rows w4-21, w2-54), from the tables that
`regional-scale-load --clip FILE --alert-dump DIR` writes. Only counts are printed: no address and no
time of an event.

    python3 -I alert_count.py DIR --reports DIR_WITH_REPORTS_CSV [--under N]

Every geometric figure is taken from the recorded reports (interpolated, over gaps of at most 30 s),
not from the tracker; the tracker's state at an alert's first frame says why the engine raised it.
An airport is a place where aircraft of the hour leave or reach the ground, found from the reports
themselves; its elevation is the median barometric altitude there, so height above it is on the same
pressure datum as the altitudes compared with it.
"""
from __future__ import annotations

import argparse
import bisect
import csv
import math
from collections import Counter, defaultdict
from pathlib import Path

NM_M = 1852.0
MIN_H_M, MIN_V_FT = 1300.0, 300.0
GAP_S = 30.0
NETS = ("conflict", "terrain")
VIEWS = [(name, lat, lon, rng)
         for name, lat, lon in (("New York", 40.70, -73.90), ("Chicago", 41.98, -87.90), ("Atlanta", 33.64, -84.43))
         for rng in (60, 150)] + [("country", None, None, None)]
AF_ALT_UNKNOWN, AF_COAST, AF_UNCERTAIN, AF_RATE_UNKNOWN = 1, 2, 4, 64


def offset_m(lat0: float, lon0: float, lat: float, lon: float) -> tuple[float, float]:
    """East and north of (lat, lon) from (lat0, lon0), metres, on a local flat chart."""
    return ((lon - lon0) * 60.0 * NM_M * math.cos(math.radians((lat + lat0) / 2.0)), (lat - lat0) * 60.0 * NM_M)


def heading(east: float, north: float) -> float:
    return math.degrees(math.atan2(east, north)) % 360.0


def turn(a: float, b: float) -> float:
    """The signed change of course from a to b, degrees, in (-180, 180]."""
    d = (b - a) % 360.0
    return d - 360.0 if d > 180.0 else d


class Track:
    """One aircraft's recorded reports, in time order."""

    def __init__(self) -> None:
        self.t: list[float] = []
        self.row: list[tuple] = []  # lat, lon, alt|None, vrate|None, east m/s, north m/s, squawk
        self.ground: list[float] = []

    def sort(self) -> None:
        order = sorted(range(len(self.t)), key=self.t.__getitem__)
        self.t = [self.t[i] for i in order]
        self.row = [self.row[i] for i in order]
        self.ground.sort()

    def at(self, t: float):
        """lat, lon, alt, vrate, east, north at t, or None when no report is near enough."""
        i = bisect.bisect_right(self.t, t)
        if i == 0 or i == len(self.t):
            j = 0 if i == 0 else len(self.t) - 1
            if not self.t or abs(self.t[j] - t) > 5.0:
                return None
            return self.row[j][:6]
        a, b = self.row[i - 1], self.row[i]
        t0, t1 = self.t[i - 1], self.t[i]
        if t1 - t0 > GAP_S:
            near = i - 1 if t - t0 <= t1 - t else i
            return self.row[near][:6] if abs(self.t[near] - t) <= 5.0 else None
        f = (t - t0) / (t1 - t0) if t1 > t0 else 0.0

        def mix(x, y):
            if x is None or y is None:
                return x if f < 0.5 else y
            return x + (y - x) * f

        return tuple(mix(a[k], b[k]) for k in range(6))

    def on_ground(self, t: float, within: float = 15.0) -> bool:
        i = bisect.bisect_left(self.ground, t - within)
        return i < len(self.ground) and self.ground[i] <= t + within


def read_reports(path: Path, wanted: set[str] | None) -> tuple[dict[str, Track], list]:
    """The reports of the wanted aircraft, and every lift-off and touch-down point of the hour."""
    tracks: dict[str, Track] = defaultdict(Track)
    last: dict[str, tuple] = {}
    down: set[str] = set()
    touches: list[tuple] = []  # lat, lon, alt, address
    with path.open(newline="") as handle:
        rows = csv.reader(handle)
        next(rows)
        for kind, address, ms, lat, lon, alt, vrate, east, north, squawk in rows:
            t = int(ms) / 1000.0
            if kind == "G":
                if wanted is None or address in wanted:
                    tracks[address].ground.append(t)
                seen = last.get(address)
                if seen and address not in down and t - seen[0] <= 60.0:
                    touches.append((seen[1], seen[2], seen[3], address))
                down.add(address)
                continue
            lat_f, lon_f = int(lat) / 1e7, int(lon) / 1e7
            alt_f = float(alt) if alt else None
            if alt_f is not None:
                if address in down:
                    seen = last.get(address)
                    if seen is None or t - seen[0] <= 600.0:
                        touches.append((lat_f, lon_f, alt_f, address))
                    down.discard(address)
                last[address] = (t, lat_f, lon_f, alt_f)
            if wanted is None or address in wanted:
                track = tracks[address]
                track.t.append(t)
                track.row.append((lat_f, lon_f, alt_f, float(vrate) if vrate else None,
                                  int(east) / 1000.0, int(north) / 1000.0, squawk))
    for track in tracks.values():
        track.sort()
    return tracks, touches


class Airports:
    """Clusters of lift-off and touch-down points: at least three aircraft within 2 NM."""

    CELL = 0.5

    def __init__(self, touches: list) -> None:
        seeds: list[list] = []
        index: dict[tuple, list] = defaultdict(list)
        for lat, lon, alt, address in touches:
            if alt > 9000.0:
                continue
            found = None
            for seed in self._near(index, lat, lon):
                if math.hypot(*offset_m(seed[0], seed[1], lat, lon)) <= 2.0 * NM_M:
                    found = seed
                    break
            if found is None:
                found = [lat, lon, [], set()]
                seeds.append(found)
                index[self._cell(lat, lon)].append(found)
            found[2].append(alt)
            found[3].add(address)
        self.index: dict[tuple, list] = defaultdict(list)
        self.count = 0
        for lat, lon, alts, addresses in seeds:
            if len(addresses) >= 3:
                alts.sort()
                self.index[self._cell(lat, lon)].append((lat, lon, alts[len(alts) // 2], len(addresses)))
                self.count += 1

    def _cell(self, lat: float, lon: float) -> tuple:
        return (int(math.floor(lat / self.CELL)), int(math.floor(lon / self.CELL)))

    def _near(self, index: dict, lat: float, lon: float):
        a, b = self._cell(lat, lon)
        for i in (a - 1, a, a + 1):
            for j in (b - 1, b, b + 1):
                yield from index.get((i, j), ())

    def nearest(self, lat: float, lon: float):
        """(distance in NM, elevation, position) of the nearest airport within about 25 NM, else None."""
        best = None
        for alat, alon, elev, _ in self._near(self.index, lat, lon):
            d = math.hypot(*offset_m(alat, alon, lat, lon)) / NM_M
            if best is None or d < best[0]:
                best = (d, elev, (alat, alon))
        return best


def parse_runs(text: str) -> list[tuple[int, int]]:
    return [tuple(int(x) for x in run.split("-")) for run in text.split()]


def seconds_of(runs: list[tuple[int, int]]):
    for a, b in runs:
        yield from range(a, b + 1)


def read_table(path: Path) -> list[dict]:
    with path.open(newline="") as handle:
        return list(csv.DictReader(handle))


def side(row: dict, prefix: str):
    """The tracker's state of one aircraft at the alert's first frame."""
    if not row[prefix + "_lat_e7"]:
        return None
    return {
        "lat": int(row[prefix + "_lat_e7"]) / 1e7,
        "lon": int(row[prefix + "_lon_e7"]) / 1e7,
        "alt": float(row[prefix + "_alt_ft"]) if row[prefix + "_alt_ft"] else None,
        "vrate": float(row[prefix + "_vrate_fpm"]) if row[prefix + "_vrate_fpm"] else None,
        "east": int(row[prefix + "_east_mmps"]) / 1000.0,
        "north": int(row[prefix + "_north_mmps"]) / 1000.0,
        "r95": int(row[prefix + "_r95_mm"]) / 1000.0,
    }


def state(track: Track | None, fallback: dict | None, t: float):
    got = track.at(t) if track else None
    if got is not None:
        return dict(zip(("lat", "lon", "alt", "vrate", "east", "north"), got))
    return fallback


def separation(a: dict, b: dict) -> tuple[float, float | None]:
    h = math.hypot(*offset_m(a["lat"], a["lon"], b["lat"], b["lon"]))
    v = abs(a["alt"] - b["alt"]) if a["alt"] is not None and b["alt"] is not None else None
    return h, v


def closest(ta: Track | None, tb: Track | None, t_from: int, t_to: int, own: tuple = (MIN_H_M, MIN_V_FT)) -> dict:
    """What the recorded reports of the pair did from t_from to t_to, a second at a time."""
    out = {"seconds": 0, "min_h": None, "v_at_min_h": None, "under": False, "under_near": False,
           "under_own": False, "close_level": 0, "together": 0}
    if ta is None or tb is None:
        return out
    for t in range(t_from, t_to + 1):
        a, b = state(ta, None, t), state(tb, None, t)
        if a is None or b is None or a["alt"] is None or b["alt"] is None:
            continue
        h, v = separation(a, b)
        out["seconds"] += 1
        if out["min_h"] is None or h < out["min_h"]:
            out["min_h"], out["v_at_min_h"] = h, v
        out["under"] = out["under"] or (h < MIN_H_M and v < MIN_V_FT)
        out["under_near"] = out["under_near"] or (h < 1.5 * MIN_H_M and v < 1.5 * MIN_V_FT)
        out["under_own"] = out["under_own"] or (h < own[0] and v < own[1])
        dv = math.hypot(a["east"] - b["east"], a["north"] - b["north"])
        if h < 300.0 and v <= 150.0 and dv < 15.0:
            out["close_level"] += 1
        if h < NM_M and v < 500.0 and dv < 15.0:
            out["together"] += 1
    return out


def turned(track: Track | None, t: float, back: float = 300.0) -> float:
    """The most the course turned one way over the reports of the `back` seconds before t, degrees."""
    if track is None:
        return 0.0
    lo, hi = bisect.bisect_left(track.t, t - back), bisect.bisect_right(track.t, t + 30.0)
    total, most, least, last = 0.0, 0.0, 0.0, None
    for row in track.row[lo:hi]:
        if math.hypot(row[4], row[5]) < 20.0:
            continue
        course = heading(row[4], row[5])
        if last is not None:
            total += turn(last, course)
            most, least = max(most, total), min(least, total)
        last = course
    return most - least


class Plane:
    """What the grouping reads of one aircraft at the alert's first second."""

    def __init__(self, address: str, now: dict, track: Track | None, airports: Airports, t: float) -> None:
        self.address = address
        self.lat, self.lon, self.alt = now["lat"], now["lon"], now["alt"]
        rate = now["vrate"]
        if rate is None and track is not None:
            then = state(track, None, t - 20.0)
            if then and then["alt"] is not None and self.alt is not None:
                rate = (self.alt - then["alt"]) * 3.0
        self.rate = rate
        self.east, self.north = now["east"], now["north"]
        self.speed_kt = math.hypot(self.east, self.north) * 3600.0 / NM_M
        self.course = heading(self.east, self.north)
        near = airports.nearest(self.lat, self.lon)
        self.field_nm, self.agl = (None, self.alt) if near is None else (near[0], None if self.alt is None else self.alt - near[1])
        self.field = None if near is None else near[2]
        self.military = 0xADF7C8 <= int(address, 16) <= 0xAFFFFF
        squawk = ""
        if track is not None and track.t:
            squawk = track.row[min(bisect.bisect_left(track.t, t), len(track.t) - 1)][6]
        self.vfr = squawk == "1200"
        self.grounded = (track is not None and track.on_ground(t)) or (
            self.speed_kt < 40.0 and self.agl is not None and self.agl < 100.0 and self.field_nm is not None
            and self.field_nm <= 2.0)

    def low_at_field(self, nm: float, agl: float) -> bool:
        return self.field_nm is not None and self.field_nm <= nm and self.agl is not None and self.agl < agl


GROUPS = ("one aircraft on two tracks", "one on the ground", "formation", "both on one final", "parallel finals",
          "departure and arrival at one airport", "both under 1,000 ft above a field", "holding",
          "en route crossing", "other", "no position to judge")


def one_airport(a: Plane, b: Plane) -> bool:
    """Whether both are by the same airport: a large one may be two clusters, so up to 3 NM apart."""
    return a.field is not None and b.field is not None and math.hypot(*offset_m(*a.field, *b.field)) <= 3.0 * NM_M


def group_of(a: Plane, b: Plane, real: dict, turns: tuple[float, float]) -> str:
    """One group for an alert, from the geometry alone; the first that holds, in the order of GROUPS."""
    seen = real["seconds"]
    if seen >= 20 and real["close_level"] >= 0.8 * seen:
        return GROUPS[0]
    if a.grounded or b.grounded:
        return GROUPS[1]
    if real["together"] >= 60 and real["together"] >= 0.8 * seen:
        return GROUPS[2]
    finals = (a.low_at_field(15.0, 5000.0) and b.low_at_field(15.0, 5000.0) and a.rate is not None and b.rate is not None
              and a.rate < 300.0 and b.rate < 300.0 and min(a.rate, b.rate) < -300.0
              and min(a.speed_kt, b.speed_kt) > 60.0 and abs(turn(a.course, b.course)) <= 15.0)
    if finals:
        east, north = offset_m(a.lat, a.lon, b.lat, b.lon)
        c = math.radians(a.course)
        across = abs(east * math.cos(c) - north * math.sin(c))
        if across < 600.0:
            return GROUPS[3]
        if across < 3.0 * NM_M:
            return GROUPS[4]
    if (one_airport(a, b) and a.low_at_field(12.0, 6000.0) and b.low_at_field(12.0, 6000.0) and a.rate is not None and b.rate is not None
            and max(a.rate, b.rate) > 400.0 and min(a.rate, b.rate) < -200.0):
        return GROUPS[5]
    if a.agl is not None and b.agl is not None and a.agl < 1000.0 and b.agl < 1000.0:
        return GROUPS[6]
    if any(t >= 360.0 and p.speed_kt > 150.0 and p.alt is not None and p.alt > 5000.0 for t, p in zip(turns, (a, b))):
        return GROUPS[7]
    if a.alt is not None and b.alt is not None and a.alt > 10000.0 and b.alt > 10000.0 and abs(turn(a.course, b.course)) > 15.0:
        return GROUPS[8]
    return GROUPS[9]


def describe_other(a: Plane, b: Plane) -> str:
    """What the alerts left in `other` look like, to say what the group holds; not groups."""
    if a.alt is None or b.alt is None:
        return "an altitude unknown"
    if a.vfr or b.vfr:
        low = "both" if a.vfr and b.vfr else "one"
        return f"{low} on code 1200"
    if a.alt > 10000.0 and b.alt > 10000.0:
        return "both above 10,000 ft, courses within 15 degrees"
    if a.alt > 10000.0 or b.alt > 10000.0:
        return "one above 10,000 ft, one below"
    if a.field_nm is not None and b.field_nm is not None and max(a.field_nm, b.field_nm) <= 15.0:
        return "both below 10,000 ft within 15 NM of a field"
    return "both below 10,000 ft away from a field"


def no_fresh_rate(track: Track | None, t: float) -> bool:
    """No report of the 10 s before t carries a vertical rate: the engine then has only its own estimate."""
    if track is None:
        return True
    lo, hi = bisect.bisect_left(track.t, t - 10.0), bisect.bisect_right(track.t, t)
    return all(row[3] is None for row in track.row[lo:hi])


def level(track: Track | None, t: float) -> bool | None:
    """Whether the reports show the altitude changing by under 500 ft/min from 30 s before t to 30 s after."""
    a, b = state(track, None, t - 30.0), state(track, None, t + 30.0)
    if not a or not b or a["alt"] is None or b["alt"] is None:
        return None
    return abs(b["alt"] - a["alt"]) < 500.0


CAUSES = ("inside the run's own minima on the reports at the first frame",
          "altitudes apart, a vertical rate unknown to the engine",
          "altitudes apart, both rates known (predicted to close)",
          "altitudes within the limit, miss inside the minimum only by the 95 % radii",
          "altitudes within the limit, straight line predicted inside the minimum",
          "not told (no tracker state or altitude)")


def cause_of(alert: dict) -> str:
    """One first cause for an alert, the first that holds in the order of CAUSES."""
    if alert["inside_first"]:
        return CAUSES[0]
    if alert["trk_v"] is None:
        return CAUSES[5]
    limit = alert["v_eff"] if alert["v_eff"] == alert["v_eff"] else alert["vmin"]
    if alert["trk_v"] >= limit:
        return CAUSES[1] if alert["flags"] & AF_RATE_UNKNOWN else CAUSES[2]
    return CAUSES[3] if alert["min_miss"] >= alert["h_nom"] else CAUSES[4]


def judge(row: dict, tracks: dict, airports: Airports, vmin: float = MIN_V_FT) -> dict:
    """One conflict alert: its group, what the reports did, and what the engine had to go on."""
    runs = parse_runs(row["shown"])
    t0 = runs[0][0]
    a_addr, b_addr = row["a"], row["b"]
    ta, tb = tracks.get(a_addr), tracks.get(b_addr)
    sa, sb = side(row, "a"), side(row, "b")
    out = {"runs": runs, "a": a_addr, "b": b_addr, "row": row, "t0": t0,
           "shown_s": sum(b - a + 1 for a, b in runs), "life_s": int(row["end_s"]) - int(row["start_s"]),
           "flags": int(row["flags_first"]), "ttl": float(row["ttl_first_s"]), "min_miss": float(row["min_h_miss_m"]),
           "h_eff": float(row["h_eff_first_m"]), "grade": 3 if row["warning_s"] else 2 if row["caution_s"] else 1,
           "v_eff": float(row["v_eff_first_ft"] or "nan"), "vmin": vmin}
    # The volume's horizontal minimum: the limit the engine used less both radii.
    out["h_nom"] = out["h_eff"] - sa["r95"] - sb["r95"] if sa and sb else MIN_H_M
    own = (out["h_nom"], vmin)
    now_a, now_b = state(ta, sa, t0), state(tb, sb, t0)
    around = closest(ta, tb, t0 - 60, runs[-1][1] + 120, own)
    out["under_own"] = around["under_own"]
    out["under"], out["under_near"], out["verifiable"] = around["under"], around["under_near"], around["seconds"] > 0
    out["min_h"], out["v_at_min_h"] = around["min_h"], around["v_at_min_h"]
    at_first = closest(ta, tb, t0, t0, own)
    out["inside_first"] = at_first["under_own"]
    out["h_first"], out["v_first"] = at_first["min_h"], at_first["v_at_min_h"]
    if sa and sb:
        out["trk_h"], out["trk_v"] = separation(sa, sb)
        out["r95"] = sa["r95"] + sb["r95"]
    else:
        out["trk_h"] = out["trk_v"] = out["r95"] = None
    out["cause"] = cause_of(out)
    out["stale"] = no_fresh_rate(ta, t0) or no_fresh_rate(tb, t0)
    la, lb = level(ta, t0), level(tb, t0)
    out["both_level"] = None if la is None or lb is None else la and lb
    if now_a is None or now_b is None:
        out["group"], out["other"] = GROUPS[10], None
        return out
    pa = Plane(a_addr, now_a, ta, airports, t0)
    pb = Plane(b_addr, now_b, tb, airports, t0)
    out["group"] = group_of(pa, pb, around, (turned(ta, t0), turned(tb, t0)))
    out["other"] = describe_other(pa, pb) if out["group"] == GROUPS[9] else None
    out["vfr"] = int(pa.vfr) + int(pb.vfr)
    out["military"] = pa.military or pb.military
    out["low"] = pa.agl is not None and pb.agl is not None and pa.agl < 1000.0 and pb.agl < 1000.0
    out["agl"] = [p for p in (pa.agl, pb.agl) if p is not None]
    return out


MECHANISMS = ("inside the engine's limits at the first frame", "predicted only (not inside at the first frame)",
              "needed the 95 % radii: predicted miss never under the volume's minimum",
              "the volume's vertical minimum or more apart at the first frame",
              "1,000 ft or more apart in altitude at the first frame",
              "a vertical rate unknown (tested on the rate bound)", "an altitude unknown (tested on the horizontal alone)",
              "a track coasting or uncertain")


def mechanisms(alert: dict) -> list[str]:
    """What let the engine raise it, from its own state at the first frame; more than one may hold."""
    out = []
    flags = alert["flags"]
    if alert["ttl"] <= 0.0:
        out.append("inside the engine's limits at the first frame")
    else:
        out.append("predicted only (not inside at the first frame)")
    if alert["min_miss"] >= alert["h_nom"]:
        out.append(MECHANISMS[2])
    if alert["trk_v"] is not None and alert["trk_v"] >= alert["vmin"]:
        out.append(MECHANISMS[3])
    if alert["trk_v"] is not None and alert["trk_v"] >= 1000.0:
        out.append("1,000 ft or more apart in altitude at the first frame")
    if flags & AF_RATE_UNKNOWN:
        out.append("a vertical rate unknown (tested on the rate bound)")
    if flags & AF_ALT_UNKNOWN:
        out.append("an altitude unknown (tested on the horizontal alone)")
    if flags & (AF_COAST | AF_UNCERTAIN):
        out.append("a track coasting or uncertain")
    return out


def quantile(values: list, q: float):
    if not values:
        return None
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, max(0, math.ceil(q * len(ordered)) - 1))]


def fmt(value, digits: int = 0) -> str:
    return "-" if value is None else f"{value:,.{digits}f}"


def med(values: list, digits: int = 0) -> str:
    return fmt(quantile([v for v in values if v is not None], 0.5), digits)


def share(n: int, of: int) -> str:
    return f"{100.0 * n / of:.1f} %" if of else "-"


def table(head: list[str], rows: list[list]) -> str:
    lines = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    lines += ["| " + " | ".join(str(c) for c in row) + " |" for row in rows]
    return "\n".join(lines)


def view_half_extent(run: dict, range_nm: float) -> tuple[float, float]:
    """East and north reach of a view, NM: the range reaches from the map's middle to its nearer edge."""
    width, map_h = run["view_width_px"], run["view_height_px"] - run["view_top_inset_px"]
    short = min(width, map_h)
    return range_nm * width / short, range_nm * map_h / short


def in_view(run: dict, view: tuple, lat: float, lon: float) -> bool:
    _, vlat, vlon, rng = view
    if vlat is None:
        return True
    east_reach, north_reach = view_half_extent(run, rng)
    east, north = offset_m(vlat, vlon, lat, lon)
    return abs(east) <= east_reach * NM_M and abs(north) <= north_reach * NM_M


def view_name(view: tuple) -> str:
    return view[0] if view[3] is None else f"{view[0]} {view[3]} NM"


def per_frame(run: dict, items: list, position) -> list[list]:
    """Table 1 for one net. `items` are alerts with runs and addresses; `position(item, address, second)`
    places an aircraft."""
    frames = int(run["frames"])
    rows = []
    for view in VIEWS:
        pairs: Counter = Counter()
        aircraft: dict[int, set] = defaultdict(set)
        graded = [Counter(), Counter(), Counter()]
        shown, life, episodes, runs_n, peak = [], [], 0, 0, Counter()
        for item in items:
            hit_s = 0
            last_run = None
            for run_ix, (first, last) in enumerate(item["runs"]):
                for t in range(first, last + 1):
                    inside = []
                    if view[1] is None:
                        inside = item["addresses"]
                    else:
                        where = [(address, position(item, address, t)) for address in item["addresses"]]
                        if any(p and in_view(run, view, *p) for _, p in where):
                            inside = [a for a, p in where if p and in_view(run, view, *p)]
                        else:
                            continue
                    pairs[t] += 1
                    graded[item["grade_at"](t) - 1][t] += 1
                    aircraft[t].update(inside)
                    hit_s += 1
                    if last_run != run_ix:
                        runs_n, last_run = runs_n + 1, run_ix
            if hit_s:
                episodes += 1
                shown.append(hit_s)
                life.append(item["life_s"])
                peak[item["peak"]] += 1

        def over(counter) -> str:
            values = [counter.get(t, 0) for t in counter] + [0] * max(0, frames - len(counter))
            return f"{fmt(quantile(values, 0.5))} / {fmt(quantile(values, 0.95))}"

        craft = {t: len(v) for t, v in aircraft.items()}
        rows.append([view_name(view), over(pairs), over(craft), f"{sum(craft.values()):,}", f"{episodes:,}",
                     f"{runs_n:,}", f"{med(shown)} / {fmt(quantile(shown, 0.95))} / {fmt(max(shown, default=None))}",
                     f"{med(life)} / {fmt(quantile(life, 0.95))}",
                     " / ".join(over(g).split(" / ")[0] for g in graded),
                     " / ".join(f"{peak[g]:,}" for g in (1, 2, 3))])
    return rows


HEAD_1 = ["view", "open per frame (median / p95)", "aircraft in alert per frame (median / p95)",
          "aircraft-frames", "alerts", "times shown", "shown s (median / p95 / max)", "open s (median / p95)",
          "median open per frame by grade 1 / 2 / 3", "alerts by highest grade 1 / 2 / 3"]


def conflict_items(alerts: list[dict]) -> list[dict]:
    items = []
    for al in alerts:
        row = al["row"]
        caution = int(row["caution_s"]) if row["caution_s"] else None
        warning = int(row["warning_s"]) if row["warning_s"] else None

        def grade_at(t, caution=caution, warning=warning):
            return 3 if warning is not None and t >= warning else 2 if caution is not None and t >= caution else 1

        items.append({"runs": al["runs"], "addresses": [al["a"], al["b"]], "life_s": al["life_s"],
                      "peak": al["grade"], "grade_at": grade_at, "alert": al})
    return items


def group_rows(alerts: list[dict]) -> list[list]:
    total_s = sum(a["shown_s"] for a in alerts)
    rows = []
    for group in GROUPS:
        got = [a for a in alerts if a["group"] == group]
        verifiable = [a for a in got if a["verifiable"]]
        rows.append([
            group, f"{len(got):,}", share(len(got), len(alerts)), share(sum(a["shown_s"] for a in got), total_s),
            med([a["shown_s"] for a in got]),
            f"{med([a['h_first'] for a in got])} / {med([a['v_first'] for a in got])}",
            f"{med([a['min_h'] for a in got])} / {med([a['v_at_min_h'] for a in got])}",
            med([a["min_miss"] for a in got]),
            share(sum(a["under"] for a in verifiable), len(verifiable)),
            share(sum(a["under_near"] for a in verifiable), len(verifiable)),
            f"{len(got) - len(verifiable):,}",
            share(sum(a["under_own"] for a in verifiable), len(verifiable)),
        ])
    return rows


HEAD_2 = ["group", "alerts", "share", "share of shown seconds", "shown s (median)", "at first: m / ft (median)",
          "closest: m / ft at it (median)", "least predicted miss m (median)", "ever under 1,300 m and 300 ft",
          "ever under 1.5 times both", "no reports to judge",
          "ever under the run's own minima"]


def mechanism_rows(alerts: list[dict]) -> list[list]:
    groups = [("all", alerts)] + [(g, [a for a in alerts if a["group"] == g]) for g in GROUPS]
    names = MECHANISMS
    out = []
    for name, got in groups:
        if not got:
            continue
        counts = Counter(m for a in got for m in mechanisms(a))
        out.append([name, f"{len(got):,}", med([a["r95"] for a in got]), med([a["h_eff"] for a in got])]
                   + [share(counts[m], len(got)) for m in names])
    return out


HEAD_M = ["group", "alerts", "95 % radii together m (median)", "horizontal limit m (median)", "inside at first",
          "predicted only", "needs the radii", ">= vertical minimum apart", ">=1,000 ft apart", "rate unknown", "altitude unknown",
          "coasting or uncertain"]


def cause_rows(alerts: list[dict]) -> list[list]:
    rows = []
    for cause in CAUSES:
        got = [a for a in alerts if a["cause"] == cause]
        verifiable = [a for a in got if a["verifiable"]]
        judged = [a for a in got if a["both_level"] is not None]
        rows.append([cause, f"{len(got):,}", share(len(got), len(alerts)),
                     share(sum(a["shown_s"] for a in got), sum(a["shown_s"] for a in alerts)),
                     med([a["trk_v"] for a in got]), share(sum(a["stale"] for a in got), len(got)),
                     share(sum(a["both_level"] for a in judged), len(judged)),
                     share(sum(a["under_own"] for a in verifiable), len(verifiable))])
    return rows


HEAD_C = ["first cause", "alerts", "share", "share of shown seconds", "altitude apart ft (median)",
          "a report rate missing for 10 s", "both level on the reports", "ever under the run's own minima"]


def terrain(rows: list[dict], tracks: dict, airports: Airports) -> list[dict]:
    out = []
    for row in rows:
        runs = parse_runs(row["shown"])
        lat, lon = int(row["lat_e7"]) / 1e7, int(row["lon_e7"]) / 1e7
        alt = float(row["alt_ft"])
        rate = float(row["vrate_fpm"])
        near = airports.nearest(lat, lon)
        agl = alt - near[1] if near else alt
        speed_kt = float(row["speed_mps"]) * 3600.0 / NM_M
        track = tracks.get(row["a"])
        if (track is not None and track.on_ground(runs[0][0])) or (near and speed_kt < 40.0 and agl < 100.0):
            phase = "on the ground"
        elif near and near[0] <= 10.0 and agl < 3000.0:
            phase = "arriving" if rate < -300.0 else "departing" if rate > 300.0 else "level near a field"
        else:
            phase = "away from a field" if rate != rate or abs(rate) <= 300.0 else "climbing or descending away"
        out.append({"runs": runs, "a": row["a"], "addresses": [row["a"]], "life_s": int(row["end_s"]) - int(row["start_s"]),
                    "peak": {"Advisory": 1, "Caution": 2, "Warning": 3}.get(row["peak"], 3), "phase": phase, "agl": agl,
                    "alt": alt, "floor": float(row["worst_floor_ft"]), "field_nm": near[0] if near else None,
                    "lat": lat, "lon": lon, "grade_at": lambda t: 1})
    return out


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dir", type=Path)
    parser.add_argument("--reports", type=Path, help="the directory with reports.csv, when it is not DIR")
    parser.add_argument("--size", help="count the views on a WxH scope in place of the run's own (the strip's height is the run's)")
    parser.add_argument("--vmin", type=float, default=MIN_V_FT, help="the run's vertical minimum, ft")
    args = parser.parse_args(argv)
    run = {k: float(v) for k, v in (line.split("\t") for line in (args.dir / "run.tsv").read_text().splitlines())}
    if args.size:
        run["view_width_px"], run["view_height_px"] = (float(x) for x in args.size.split("x"))
    ca = read_table(args.dir / "ca.csv")
    msaw = read_table(args.dir / "msaw.csv")
    wanted = {r["a"] for r in ca} | {r["b"] for r in ca} | {r["a"] for r in msaw}
    tracks, touches = read_reports((args.reports or args.dir) / "reports.csv", wanted)
    airports = Airports(touches)
    alerts = [judge(row, tracks, airports, args.vmin) for row in ca]
    warnings = terrain(msaw, tracks, airports)

    print(f"run: {({k: int(v) for k, v in run.items()})}")
    print(f"airports found from the reports: {airports.count}")

    def pair_position(item, address, t):
        al = item["alert"]
        got = state(tracks.get(address), side(al["row"], "a" if address == al["a"] else "b"), t)
        return (got["lat"], got["lon"]) if got else None

    def terrain_position(item, address, t):
        got = state(tracks.get(address), {"lat": item["lat"], "lon": item["lon"]}, t)
        return (got["lat"], got["lon"])

    print("\n## 1. Conflict alert\n")
    print(table(HEAD_1, per_frame(run, conflict_items(alerts), pair_position)))
    print("\n## 1. Terrain warning\n")
    print(table(HEAD_1, per_frame(run, warnings, terrain_position)))

    under = [a for a in alerts if a["verifiable"]]
    print(f"\nconflict alerts: {len(alerts):,}; judged on reports {len(under):,}; ever under 1,300 m and 300 ft "
          f"{share(sum(a['under'] for a in under), len(under))}; under 1.5 times both "
          f"{share(sum(a['under_near'] for a in under), len(under))}")
    for view in [("country", None, None, None), VIEWS[1]]:
        got = alerts if view[1] is None else [
            a for a in alerts if a["row"]["a_lat_e7"]
            and in_view(run, view, int(a["row"]["a_lat_e7"]) / 1e7, int(a["row"]["a_lon_e7"]) / 1e7)]
        print(f"\n## 2. Conflict alerts by group, {view_name(view)} (metres / feet)\n")
        print(table(HEAD_2, group_rows(got)))
        print(f"\n## 2. First cause, {view_name(view)}\n")
        print(table(HEAD_C, cause_rows(got)))
        for group in GROUPS:
            members = [a for a in got if a["group"] == group]
            if len(members) >= 0.05 * len(got):
                print(f"\n### first cause, {group}\n")
                print(table(HEAD_C, cause_rows(members)))
        print(f"\n## 2. What let them through, {view_name(view)}\n")
        print(table(HEAD_M, mechanism_rows(got)))
        other = Counter(a["other"] for a in got if a["group"] == "other")
        print(f"\n`other` holds, of {len(got):,} alerts:")
        for name, n in other.most_common():
            print(f"- {name}: {n:,} ({share(n, len(got))})")
        print(f"both under 1,000 ft above a field, whatever the group: {share(sum(a.get('low', False) for a in got), len(got))}; "
              f"a military address in the pair: {share(sum(a.get('military', False) for a in got), len(got))}; "
              f"one or both on code 1200: {share(sum(a.get('vfr', 0) > 0 for a in got), len(got))}; "
              f"both on code 1200: {share(sum(a.get('vfr', 0) == 2 for a in got), len(got))}")

    print("\n## 3. Terrain warnings by phase\n")
    rows = []
    for phase, n in Counter(w["phase"] for w in warnings).most_common():
        got = [w for w in warnings if w["phase"] == phase]
        rows.append([phase, f"{n:,}", share(n, len(warnings)), med([w["alt"] for w in got]), med([w["agl"] for w in got]),
                     med([w["floor"] for w in got]), med([w["field_nm"] for w in got], 1),
                     med([sum(b - a + 1 for a, b in w["runs"]) for w in got])])
    print(table(["phase", "warnings", "share", "altitude ft", "above the field ft", "floor ft", "field NM", "shown s"], rows))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
