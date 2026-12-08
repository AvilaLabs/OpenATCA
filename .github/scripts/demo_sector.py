#!/usr/bin/env python3
"""The web demo's sector and flight plans (OA-DEMO-012): our own sector inside Denver Center, from NASR.

Reads the FAA NASR CSV edition (a US government work, public) and the pinned adsb.lol hour, and writes the OADS1
asset the browser demo loads beside the traffic cut (validation/demo-cut/). Standard library only. The same inputs
give the same bytes; `build` prints the SHA-256 of every input and of the asset, and `check` refuses an asset that
does not match what the inputs give.

    demo_sector.py build NASR_ZIP OAF CUT VRS TYPES OUT    writes OUT (the asset) and OUT.json (the rule, counts and hashes)
    demo_sector.py check NASR_ZIP OAF CUT VRS TYPES ASSET  rebuilds in memory and compares with ASSET

VRS is a checkout of github.com/vradarserver/standing-data at the pinned commit (CC0): aircraft type by ICAO address, and the
airports of a callsign. TYPES is the table of `demo_types.py`, the type designators the adsb.lol archive itself carries; a type
from it wins over the standing data's.

What is real: the fixes, navaids, airways, airports, the Denver Center (ZDV) boundary and the published preferred
routes (PFR) and coded departure routes (CDR) of the NASR cycle of 29 Oct 2026. What is ours: the sector polygon
(its corners are real NASR fixes chosen by the rule in `pick_polygon`), its altitude limits, its neighbour names,
and every flight plan, which is synthetic: a PFR or CDR route that the recorded track fits where one end of the
flight was seen, otherwise a direct route made from the recorded track. The aircraft type is blank: the Virtual
Radar Server standing data is not on disk.

OADS1, little endian. `str` is u16 length then ASCII.
    8   magic "OADS1\\0\\0\\0"
    32  sha256 of the OADC1 cut the plans are for        32  sha256 of the NASR zip
    str effective date, str sector name, str label, str artcc, u32 floor_ft, u32 ceiling_ft
    u8 n, n x (lat_e7 i32, lon_e7 i32, name 8)               sector polygon corners (real fixes), closed by the reader
    u16 n, n x (lat_e7, lon_e7, name 8, kind u8)             fixes drawn (kind 0 waypoint, 1 navaid, 2 airport)
    u16 n, n x (id 8, u16 m, m x (lat_e7, lon_e7))           airway segments drawn
    u8 n, n x (name 8, lat_e7, lon_e7, str note)             neighbour positions for handoffs
    u16 n, n x plan: address u32, mark u8 (0 direct, 1 PFR, 2 CDR), ends u8, fits u8, reserved u8, dep 4, arr 4,
                     type 4, filed_fl u16, str code, str route
    ends bits: 1 departure seen, 2 arrival seen, 4 departure from the route, 8 arrival from the route, 16 departure
    and 32 arrival from the VRS standing data (a callsign's leg that the recorded track fits).
    fits: for a published route, how many routes fitted equally well and agree on the end that was not seen; for a direct
    plan, how many fitted and disagreed on it (so the end is unknown); 0 when none fitted.
"""
from __future__ import annotations

import csv
import hashlib
import importlib.util
import io
import json
import math
import struct
import sys
import zipfile
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("demo_cut", HERE / "demo_cut.py")
demo_cut = importlib.util.module_from_spec(_spec)
sys.modules["demo_cut"] = demo_cut
_spec.loader.exec_module(demo_cut)

NASR_SHA256 = "60b072454319f166797c5f4667520e4cf9c54d2e4e5faffbcdbae846aea276da"
EFFECTIVE = "2026-10-29"
MAGIC = b"OADS1\0\0\0"
NAME = "OWN SECTOR 1"
LABEL = "OUR OWN SECTOR, NOT AN FAA SECTOR"
ARTCC = "ZDV"
FLOOR_FT = 9_000
CEILING_FT = 45_000
CLAT, CLON = demo_cut.CENTRE[0] / 1e7, demo_cut.CENTRE[1] / 1e7
RADIUS_NM = demo_cut.RADIUS_NM_X10 / 10.0
CORNERS = 12  # polygon corners, one per 30 degrees of bearing
CORNER_NM = (40.0, 74.0)  # a corner is a real fix this far from the centre, inside the circle with 6 NM to spare
CORNER_TOL_DEG = 15.0
FIT_NM = 7.0  # a recorded report this near the route is on it
FIT_SHARE = 0.9
FIT_TRACK_DEG = 45.0
TERMINAL_NM = 30.0  # reports this near a seen end are radar-vectored and are left out of the fit
LEVEL_FT = 1000  # a flight that stays within this many feet of one altitude in the circle is level there
LEG_NM, LEG_SHARE, LEG_DEG = 25.0, 0.7, 60.0  # a callsign's leg fits the track this loosely: a great circle is not the route flown
SEEN_NM = 5.0  # an end of the flight is seen when a report this near an airport is within SEEN_FT of its elevation
SEEN_FT = 2_000
NO_ALT = demo_cut.NO_ALT
MARK_DIRECT, MARK_PFR, MARK_CDR = 0, 1, 2
SEEN_DEP, SEEN_ARR, ROUTE_DEP, ROUTE_ARR, VRS_DEP, VRS_ARR = 1, 2, 4, 8, 16, 32
MAX_FIXES = 12  # of the fixes the plans use, the most used inside the polygon (those on drawn airways come as well)
AIRWAY_KINDS = ("J", "Q")  # jet and RNAV high routes: the airways of 9,000 ft to FL450 traffic
NEIGHBOURS = (
    ("WEST", 270.0, "HANDOFF BOUNDARY POINT, OUR OWN NEIGHBOUR TO THE WEST"),
    ("EAST", 90.0, "HANDOFF BOUNDARY POINT, OUR OWN NEIGHBOUR TO THE EAST"),
)


def nm_xy(lat, lon):
    """Flat-earth offset in NM from the circle centre (the cut's own rule)."""
    return (lon - CLON) * 60.0 * math.cos(math.radians(CLAT)), (lat - CLAT) * 60.0


def dist_nm(a, b):
    mid = math.radians((a[0] + b[0]) / 2)
    return math.hypot((a[0] - b[0]) * 60.0, (a[1] - b[1]) * 60.0 * math.cos(mid))


def bearing(a, b):
    mid = math.radians((a[0] + b[0]) / 2)
    return math.degrees(math.atan2((b[1] - a[1]) * math.cos(mid), b[0] - a[0])) % 360.0


def gc_points(a, b, step_nm):
    """Points along the great circle a to b, at most step_nm apart, both ends included."""
    la1, lo1, la2, lo2 = map(math.radians, (a[0], a[1], b[0], b[1]))
    d = 2 * math.asin(min(1.0, math.sqrt(math.sin((la2 - la1) / 2) ** 2 + math.cos(la1) * math.cos(la2) * math.sin((lo2 - lo1) / 2) ** 2)))
    n = max(1, int(math.ceil(math.degrees(d) * 60.0 / step_nm)))
    if d < 1e-9:
        return [a]
    out = []
    for i in range(n + 1):
        f = i / n
        s1, s2 = math.sin((1 - f) * d) / math.sin(d), math.sin(f * d) / math.sin(d)
        x = s1 * math.cos(la1) * math.cos(lo1) + s2 * math.cos(la2) * math.cos(lo2)
        y = s1 * math.cos(la1) * math.sin(lo1) + s2 * math.cos(la2) * math.sin(lo2)
        z = s1 * math.sin(la1) + s2 * math.sin(la2)
        out.append((math.degrees(math.atan2(z, math.hypot(x, y))), math.degrees(math.atan2(y, x))))
    return out


def point_in_polygon(p, poly):
    inside = False
    for i in range(len(poly)):
        a, b = poly[i], poly[(i + 1) % len(poly)]
        if (a[1] > p[1]) != (b[1] > p[1]):
            lat_at = a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1])
            if lat_at > p[0]:
                inside = not inside
    return inside


class Nasr:
    """The NASR tables this script reads, straight from the zip."""

    def __init__(self, path: Path):
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        if digest != NASR_SHA256:
            raise SystemExit(f"demo sector: {path} is not the pinned NASR cycle ({digest})")
        self.sha256 = digest
        z = zipfile.ZipFile(path)

        def rd(name):
            return list(csv.DictReader(io.TextIOWrapper(z.open(name), encoding="utf-8")))

        self.fix = defaultdict(list)  # id -> [(lat, lon, state, use)]
        for r in rd("FIX_BASE.csv"):
            self.fix[r["FIX_ID"]].append((float(r["LAT_DECIMAL"]), float(r["LONG_DECIMAL"]), r["STATE_CODE"], r["FIX_USE_CODE"].strip()))
        self.nav = defaultdict(list)  # id -> [(lat, lon, state, type)]
        for r in rd("NAV_BASE.csv"):
            if r["LAT_DECIMAL"]:
                self.nav[r["NAV_ID"]].append((float(r["LAT_DECIMAL"]), float(r["LONG_DECIMAL"]), r["STATE_CODE"], r["NAV_TYPE"]))
        self.apt = {}  # FAA id and ICAO id -> record
        for r in rd("APT_BASE.csv"):
            if r["SITE_TYPE_CODE"] == "A" and r["COUNTRY_CODE"] == "US" and r["LAT_DECIMAL"]:
                rec = {
                    "faa": r["ARPT_ID"],
                    "icao": r["ICAO_ID"],
                    "lat": float(r["LAT_DECIMAL"]),
                    "lon": float(r["LONG_DECIMAL"]),
                    "elev": float(r["ELEV"] or 0),
                    "tower": r["TWR_TYPE_CODE"],
                    "use": r["FACILITY_USE_CODE"],
                }
                self.apt[rec["faa"]] = rec
                if rec["icao"]:
                    self.apt[rec["icao"]] = rec
        self.airports = sorted({id(a): a for a in self.apt.values()}.values(), key=lambda a: a["faa"])
        seq = defaultdict(list)
        for r in rd("AWY_SEG_ALT.csv"):
            seq[(r["AWY_LOCATION"], r["AWY_ID"])].append(r)
        self.airway = {}  # id -> [(name, lat, lon)] in order, per location the one with most points
        for (loc, awy), rows in seq.items():
            rows.sort(key=lambda r: int(r["POINT_SEQ"]))
            pts = []
            for r in rows:
                pts.append(self.airway_point(r["FROM_POINT"], r["FROM_PT_TYPE"].strip(), r["STATE_CODE"]))
            pts.append(self.airway_point(rows[-1]["TO_POINT"], "", rows[-1]["STATE_CODE"], near=pts[-1]))
            pts = [p for p in pts if p]
            if len(pts) > len(self.airway.get(awy, [])):
                self.airway[awy] = pts
        self.zdv = []  # the high boundary of Denver Center
        rows = [r for r in rd("ARB_SEG.csv") if r["LOCATION_ID"] == ARTCC and r["ALTITUDE"] == "HIGH"]
        rows.sort(key=lambda r: int(r["POINT_SEQ"]))
        self.zdv = [(float(r["LAT_DECIMAL"]), float(r["LONG_DECIMAL"])) for r in rows]
        self.pfr = rd("PFR_BASE.csv")
        self.cdr = rd("CDR.csv")

    def airway_point(self, name, kind, state, near=None):
        if not name:
            return None
        if kind in ("RP", "WP", "CN", ""):
            for lat, lon, st, _use in self.fix.get(name, []):
                if st == state:
                    return (name, lat, lon)
            cands = [(lat, lon) for lat, lon, _st, _use in self.fix.get(name, [])]
            cands += [(lat, lon) for lat, lon, _st, _t in self.nav.get(name, [])]
        else:
            cands = [(lat, lon) for lat, lon, st, _t in self.nav.get(name, []) if st == state]
            cands = cands or [(lat, lon) for lat, lon, _st, _t in self.nav.get(name, [])]
        if not cands:
            return None
        if near:
            cands.sort(key=lambda c: dist_nm(c, near[1:]))
        return (name, cands[0][0], cands[0][1])

    def candidates(self, token):
        """Every place a route token can name: fixes, navaids and airports, as (lat, lon)."""
        out = [(lat, lon) for lat, lon, _s, _u in self.fix.get(token, [])]
        out += [(lat, lon) for lat, lon, _s, _t in self.nav.get(token, [])]
        if token in self.apt and (len(token) == 4 or token not in self.fix):
            a = self.apt[token]
            out.append((a["lat"], a["lon"]))
        return out


def strip_procedure(token, nasr):
    """A SID or STAR name such as AALLE4 stands for its fix AALLE when that is a fix."""
    if len(token) >= 4 and token[-1].isdigit() and token[:-1].isalpha() and token not in nasr.fix and token[:-1] in nasr.fix:
        return token[:-1]
    return token


def is_airway(token):
    return len(token) >= 2 and token[0] in "JQVTAGBRYLMN" and token[1:].isdigit() and 1 <= len(token) <= 4 or (
        len(token) >= 3 and token[:2] in ("UL", "UA", "UB", "UG", "UM", "UN", "UR", "UT", "UY") and token[2:].isdigit()
    )


def expand_route(nasr, origin, dest, text):
    """The route as [(lat, lon)]: origin airport, the named points with airways expanded, destination airport.

    Returns None when fewer than two points resolve. A token that names nothing known (a procedure with no fix of
    its name, a speed or level group) is skipped; an unresolved airway leaves a straight line between its ends."""
    tokens = [t for t in text.split() if t]
    steps = []  # ("pt", name) or ("awy", id)
    for t in tokens:
        t = strip_procedure(t, nasr)
        if t in nasr.airway and is_airway(t):
            steps.append(("awy", t))
        elif nasr.candidates(t):
            steps.append(("pt", t))
    start = (nasr.apt[origin]["lat"], nasr.apt[origin]["lon"]) if origin in nasr.apt else None
    end = (nasr.apt[dest]["lat"], nasr.apt[dest]["lon"]) if dest in nasr.apt else None
    pts = [start] if start else []
    names = [origin] if start else []
    prev = start
    resolved = []
    for i, (kind, name) in enumerate(steps):
        if kind != "pt":
            resolved.append((kind, name, None))
            continue
        c = nasr.candidates(name)
        if prev is not None:
            c.sort(key=lambda p: dist_nm(p, prev))
        else:
            nxt = next((n for k, n, _ in [(k2, n2, None) for k2, n2 in steps[i + 1:]] if k == "pt"), None)
            ref = nasr.candidates(nxt)[0] if nxt else c[0]
            c.sort(key=lambda p: dist_nm(p, ref))
        prev = c[0]
        resolved.append((kind, name, c[0]))
    for i, (kind, name, at) in enumerate(resolved):
        if kind == "pt":
            pts.append(at)
            names.append(name)
            continue
        before = next((r for r in reversed(resolved[:i]) if r[0] == "pt"), None)
        after = next((r for r in resolved[i + 1:] if r[0] == "pt"), None)
        if not before or not after:
            continue
        line = nasr.airway[name]
        def index_of(r):
            hits = [(dist_nm((p[1], p[2]), r[2]), j) for j, p in enumerate(line) if p[0] == r[1]]
            return min(hits)[1] if hits and min(hits)[0] < 5.0 else None
        a, b = index_of(before), index_of(after)
        if a is None or b is None or a == b:
            continue
        inner = line[a + 1:b] if a < b else line[b + 1:a][::-1]
        pts.extend((p[1], p[2]) for p in inner)
        names.extend(p[0] for p in inner)
    if end:
        pts.append(end)
        names.append(dest)
    return (pts, names) if len(pts) >= 2 else None


def route_points(pts):
    """The great circle of a route cut into points 4 NM apart."""
    out = []
    for a, b in zip(pts, pts[1:]):
        out.extend(gc_points(a, b, 4.0)[:-1])
    out.append(pts[-1])
    return out


def pick_polygon(nasr):
    """Twelve real waypoints around the centre, one per 30 degrees, inside the circle and inside Denver Center."""
    corners = []
    for k in range(CORNERS):
        want = k * 360.0 / CORNERS
        best = None
        for name, rows in nasr.fix.items():
            if len(name) != 5 or not name.isalpha():
                continue
            for lat, lon, _st, use in rows:
                if use != "WP":
                    continue
                dx, dy = nm_xy(lat, lon)
                r = math.hypot(dx, dy)
                if not CORNER_NM[0] <= r <= CORNER_NM[1]:
                    continue
                dev = abs((math.degrees(math.atan2(dx, dy)) % 360.0 - want + 180.0) % 360.0 - 180.0)
                if dev > CORNER_TOL_DEG:
                    continue
                key = (abs(r - 67.0) + dev * 0.5, name)
                if best is None or key < best[0]:
                    best = (key, name, lat, lon)
        if best is None:
            raise SystemExit(f"demo sector: no fix near bearing {want}")
        corners.append((best[1], best[2], best[3]))
    poly = [(c[1], c[2]) for c in corners]
    for p in poly:
        if not point_in_polygon(p, nasr.zdv):
            raise SystemExit("demo sector: a corner is outside Denver Center")
    for a, b in zip(poly, poly[1:] + poly[:1]):
        for q in gc_points(a, b, 2.0):
            if not point_in_polygon(q, nasr.zdv):
                raise SystemExit("demo sector: an edge leaves Denver Center")
    return corners


def read_cut(cut: bytes):
    """The identities and rows of the OADC1 cut: {address: [(t_ms, lat, lon, alt_ft, trk_deg)]}, the cut's SHA-256."""
    off = 8 + 8 + 4 + 4 + 4 + 2 + 2
    visits, _res, rows = struct.unpack_from("<HHI", cut, off)
    off += 4 + 4 + 4 + 32
    (n,) = struct.unpack_from("<H", cut, off)
    off += 2 + n
    slot_addr = []
    for i in range(visits):
        slot, frm, addr, _cs = struct.unpack_from("<HII8s", cut, off + i * 18)
        slot_addr.append((frm, slot, addr))
    off += visits * 18
    per = defaultdict(list)
    names = {}
    ids = off - visits * 18
    for i in range(visits):
        _slot, _frm, addr, cs = struct.unpack_from("<HII8s", cut, ids + i * 18)
        names[addr] = cs.rstrip(b"\0").decode("ascii")
    # rows name a slot; the visit that holds the slot at that time names the aircraft
    by_slot = defaultdict(list)
    for frm, slot, addr in slot_addr:
        by_slot[slot].append((frm, addr))
    for i in range(rows):
        t, slot, _fl, lat, lon, alt25, _gs, trk, _vr = struct.unpack_from("<IHHiihHHh", cut, off + i * 24)
        addr = [a for f, a in by_slot[slot] if f <= t][-1]
        per[addr].append((t, lat / 1e7, lon / 1e7, alt25 * 25, trk / 10.0))
    return per, names


def seen_end(nasr, row, want_low):
    """The airport a report puts an end of the flight at, or None. A report is at an end when it is within
    SEEN_NM of an airport and on the ground or within SEEN_FT of its elevation."""
    t, lat, lon, alt, gs, trk, flags = row
    best = None
    for a in nasr.airports:
        if abs(a["lat"] - lat) > 0.1 or abs(a["lon"] - lon) > 0.13:
            continue
        d = dist_nm((lat, lon), (a["lat"], a["lon"]))
        low = bool(flags & demo_cut.ON_GROUND) or (alt != NO_ALT and alt <= a["elev"] + SEEN_FT)
        if d <= SEEN_NM and low and (best is None or d < best[0]):
            best = (d, a)
    return best[1] if best else None


def code_of(a):
    return a["icao"] or a["faa"]


def format_latlon(lat, lon):
    return "%02d%02d%s%03d%02d%s" % (abs(int(lat)), int(abs(lat) % 1 * 60), "N" if lat >= 0 else "S", abs(int(lon)), int(abs(lon) % 1 * 60), "W" if lon < 0 else "E")


def track_fit(near, sample, max_nm, share, max_deg):
    """The mean distance of the sample from the route points `near` when at least `share` of its reports are within
    `max_nm` of them and within `max_deg` of the route's direction there, else None."""
    ok = 0
    dsum = 0.0
    for _t, lat, lon, _alt, trk in sample:
        j = min(range(len(near)), key=lambda q: dist_nm(near[q], (lat, lon)))
        d = dist_nm(near[j], (lat, lon))
        if d > max_nm:
            continue
        nb = near[min(j + 1, len(near) - 1)] if j + 1 < len(near) else near[j]
        pb = near[j - 1] if j + 1 >= len(near) else near[j]
        if abs((bearing(pb, nb) - trk + 180.0) % 360.0 - 180.0) <= max_deg:
            ok += 1
            dsum += d
    if not sample or ok / len(sample) < share:
        return None
    return dsum / ok


def route_fixes(named, cutrows):
    """The NASR fixes along a recorded track, in order, one in each 25 NM of track at most, the nearest in its stretch:
    the way a controller would read a direct route. Fixes within 6 NM of the track; 12 NM when none is that near."""
    pts = [(r[1], r[2]) for r in cutrows]
    for limit in (6.0, 12.0):
        found = []
        for lat, lon, name in named:
            if abs(lat - pts[0][0]) > 3.0 and abs(lat - pts[-1][0]) > 3.0 and not any(abs(lat - p[0]) < 0.25 for p in pts[::8]):
                continue
            best = min(((dist_nm(p, (lat, lon)), i) for i, p in enumerate(pts)), default=None)
            if best and best[0] <= limit:
                found.append((best[1], best[0], name, (lat, lon)))
        if not found:
            continue
        found.sort()
        chosen = []
        group = [found[0]]
        for f in found[1:]:
            if dist_nm(f[3], group[0][3]) > 25.0:
                chosen.append(min(group, key=lambda g: (g[1], g[2])))
                group = []
            group.append(f)
        chosen.append(min(group, key=lambda g: (g[1], g[2])))
        out, seen = [], set()
        for c in chosen[:6]:
            if c[2] not in seen:
                out.append((c[2], c[3][0], c[3][1]))
                seen.add(c[2])
        return out
    return []


def read_types(path: Path):
    """The address to type designator table of demo_types.py."""
    table = {}
    for line in path.read_text(encoding="ascii").splitlines()[1:]:
        address, _, kind = line.partition(",")
        table[int(address, 16)] = kind
    return table


VRS_COMMIT = "dac8943ecfd7ebe57b188f222339841e260ede1f"


def vrs_commit(root: Path) -> str:
    """The commit of a git checkout, read from its files."""
    head = (root / ".git" / "HEAD").read_text().strip()
    if not head.startswith("ref:"):
        return head
    ref = head.split(None, 1)[1]
    loose = root / ".git" / ref
    if loose.exists():
        return loose.read_text().strip()
    for line in (root / ".git" / "packed-refs").read_text().splitlines():
        if line.endswith(" " + ref):
            return line.split()[0]
    raise SystemExit("demo sector: the VRS checkout has no commit")


class Vrs:
    """The Virtual Radar Server standing data (CC0): aircraft type by ICAO address, airports by callsign."""

    def __init__(self, root: Path):
        commit = vrs_commit(root)
        if commit != VRS_COMMIT:
            raise SystemExit(f"demo sector: {root} is commit {commit}, not the pinned {VRS_COMMIT}")
        self.root = root
        self.commit = commit
        self.files = {}

    def rows(self, path: Path, key: str):
        if path not in self.files:
            table = {}
            if path.exists():
                with path.open(encoding="utf-8-sig", newline="") as handle:
                    for row in csv.DictReader(handle):
                        table[row[key]] = row
            self.files[path] = table
        return self.files[path]

    def type_of(self, address: int) -> str:
        """The ICAO type designator of the aircraft, or an empty string."""
        h = "%06X" % address
        row = self.rows(self.root / "aircraft" / "schema-01" / h[0] / h[:2] / (h[:3] + ".csv"), "ICAO").get(h)
        t = row["ModelICAO"].strip() if row else ""
        return t if t.isascii() and len(t) <= 4 else ""

    def leg(self, nasr, callsign: str, sample):
        """The (departure, arrival) airport records of the callsign's leg that the recorded sample fits, or None."""
        if len(callsign) < 4:
            return None
        row = self.rows(self.root / "routes" / "schema-01" / callsign[0] / (callsign[:3] + "-all.csv"), "Callsign").get(callsign)
        if not row:
            return None
        codes = row["AirportCodes"].split("-")
        best = None
        for a, b in zip(codes, codes[1:]):
            if a in nasr.apt and b in nasr.apt and a != b:
                pts = route_points([(nasr.apt[a]["lat"], nasr.apt[a]["lon"]), (nasr.apt[b]["lat"], nasr.apt[b]["lon"])])
                near = [p for p in pts if dist_nm(p, (CLAT, CLON)) < RADIUS_NM + 12.0]
                got = track_fit(near, sample, LEG_NM, LEG_SHARE, LEG_DEG) if len(near) >= 2 else None
                if got is not None and (best is None or got < best[0]):
                    best = (got, nasr.apt[a], nasr.apt[b])
        return (best[1], best[2]) if best else None


def build(nasr_zip: Path, oaf: Path, cut_path: Path, vrs_dir: Path, types_csv: Path):
    cut = cut_path.read_bytes()
    cut_sha = hashlib.sha256(cut).hexdigest()
    nasr = Nasr(nasr_zip)
    per, names = read_cut(cut)
    corners = pick_polygon(nasr)

    # the whole hour of every aircraft in the cut, to see where its flight began and ended
    full = defaultdict(list)
    for icao, lat, lon, alt, _vr, t_ns, gs, trk, flags, _cs in demo_cut.oaf_rows(oaf):
        if icao in per:
            full[icao].append((t_ns // 1_000_000 - demo_cut.EPOCH_UNIX_MS, lat / 1e7, lon / 1e7, alt, gs, trk, flags))

    # route candidates: every PFR and CDR with its points
    routes = []
    for r in nasr.pfr:
        o, d = r["ORIGIN_ID"], r["DSTN_ID"]
        if o in nasr.apt and d in nasr.apt:
            routes.append((MARK_PFR, "%s-%s-%s%s" % (o, d, r["PFR_TYPE_CODE"], r["ROUTE_NO"]), nasr.apt[o], nasr.apt[d], r["ROUTE_STRING"]))
    for r in nasr.cdr:
        o, d = r["Orig"], r["Dest"]
        if o in nasr.apt and d in nasr.apt:
            body = r["Route String"].split()
            routes.append((MARK_CDR, r["RCode"], nasr.apt[o], nasr.apt[d], " ".join(body[1:-1] if len(body) > 2 else body)))
    routes.sort(key=lambda x: (x[0], x[1]))
    by_end = defaultdict(list)  # airport faa id -> routes with it at an end
    for route in routes:
        by_end[route[2]["faa"]].append(route)
        by_end[route[3]["faa"]].append(route)
    cache = {}

    def expanded(route):
        key = (route[0], route[1])
        if key not in cache:
            ex = expand_route(nasr, route[2]["faa"], route[3]["faa"], route[4])
            cache[key] = (ex, route_points(ex[0])) if ex else None
        return cache[key]

    # every NASR waypoint and VOR near the circle, for the names of a direct route
    named = []
    for name, rows in nasr.fix.items():
        if len(name) == 5 and name.isalpha():
            named.extend((lat, lon, name) for lat, lon, _st, use in rows if use == "WP" and dist_nm((lat, lon), (CLAT, CLON)) < RADIUS_NM + 15.0)
    for name, rows in nasr.nav.items():
        named.extend((lat, lon, name) for lat, lon, _st, typ in rows if typ in ("VORTAC", "VOR/DME", "VOR") and dist_nm((lat, lon), (CLAT, CLON)) < RADIUS_NM + 15.0)
    named.sort(key=lambda f: (f[2], f[0], f[1]))
    vrs = Vrs(vrs_dir)
    archive = read_types(types_csv)

    def type_of(addr):
        # the archive's own type designator first, the standing data where the archive has none
        return archive.get(addr) or vrs.type_of(addr)


    plans = {}
    plan_fixes = {}
    for addr in sorted(per):
        rows = sorted(full[addr])
        cutrows = per[addr]
        seen_dep = seen_end(nasr, rows[0], True)
        seen_arr = seen_end(nasr, rows[-1], False)
        if seen_dep and seen_arr and seen_dep["faa"] == seen_arr["faa"]:
            seen_dep = seen_arr = None
        # The hour records altitudes, not the altitude asked for. A flight level in the circle is its recorded level;
        # one that climbs or descends in it has no requested altitude to show, and the plan says so (0).
        alts = [r[3] for r in cutrows if r[3] != NO_ALT]
        filed = max(int(round(max(alts) / 1000.0)) * 10, 90) if alts and max(alts) - min(alts) <= LEVEL_FT else 0
        step = max(1, len(cutrows) // 60)
        # the Virtual Radar Server standing data names the airports of the callsign; the leg the flight is on is the one
        # the recorded track fits, and a seen end that disagrees with it throws the leg away
        dep, arr = seen_dep, seen_arr
        from_vrs = 0
        leg = vrs.leg(nasr, names.get(addr, ""), [r for r in cutrows[::step]])
        if leg and not ((seen_dep and seen_dep["faa"] != leg[0]["faa"]) or (seen_arr and seen_arr["faa"] != leg[1]["faa"])):
            if not dep:
                dep, from_vrs = leg[0], from_vrs | VRS_DEP
            if not arr:
                arr, from_vrs = leg[1], from_vrs | VRS_ARR
        ends_at = [(a["lat"], a["lon"]) for a in (dep, arr) if a]
        sample = [r for r in cutrows[::step] if all(dist_nm((r[1], r[2]), e) > TERMINAL_NM for e in ends_at)]
        best = None
        ambiguous = 0
        if (dep or arr) and len(sample) >= 5:
            pool = {}
            for end in (dep, arr):
                if end:
                    for route in by_end[end["faa"]]:
                        pool[(route[0], route[1])] = route
            fits = []
            for route in pool.values():
                if dep and route[2]["faa"] != dep["faa"] or arr and route[3]["faa"] != arr["faa"]:
                    continue
                ex = expanded(route)
                if not ex:
                    continue
                pts = ex[1]
                near = [p for p in pts if dist_nm(p, (CLAT, CLON)) < RADIUS_NM + 12.0]
                if len(near) < 2:
                    continue
                got = track_fit(near, sample, FIT_NM, FIT_SHARE, FIT_TRACK_DEG)
                if not got:
                    continue
                # the rest of the hour: en-route reports outside the circle that the route also passes
                far = [r for r in rows[::10] if r[3] != NO_ALT and r[3] >= 18_000 and dist_nm((r[1], r[2]), (CLAT, CLON)) > RADIUS_NM]
                tail = sum(1 for r in far if min(dist_nm(p, (r[1], r[2])) for p in pts[::2]) <= FIT_NM + 3.0) / len(far) if far else 1.0
                fits.append((-round(tail, 3), round(got, 3), route[0], route[1], route))
            fits.sort(key=lambda f: f[:4])
            if fits:
                top = [f for f in fits if f[0] == fits[0][0]]
                # An end that is neither seen nor from the standing data is the route's. When the routes that fit
                # equally well disagree on it, it is not known, and the flight keeps a direct plan.
                unseen = {(f[4][3] if dep else f[4][2])["faa"] for f in top} if not (dep and arr) else {None}
                if len(unseen) == 1:
                    best = (fits[0][4], len(top))
                else:
                    ambiguous = len(top)

        def end_bits(known, seen_bit, vrs_bit, route_bit):
            if known is None:
                return route_bit
            return vrs_bit if from_vrs & vrs_bit else seen_bit

        if best:
            route, n = best
            ends = end_bits(seen_dep or (dep if from_vrs & VRS_DEP else None), SEEN_DEP, VRS_DEP, ROUTE_DEP) | end_bits(seen_arr or (arr if from_vrs & VRS_ARR else None), SEEN_ARR, VRS_ARR, ROUTE_ARR)
            d_ap, a_ap = route[2], route[3]
            plans[addr] = (route[0], ends, min(n, 255), code_of(d_ap), code_of(a_ap), filed, route[1], "%s %s %s" % (code_of(d_ap), route[4], code_of(a_ap)), type_of(addr))
        else:
            ends = (SEEN_DEP if seen_dep else 0) | (SEEN_ARR if seen_arr else 0) | from_vrs
            parts = [code_of(dep)] if dep else []
            along = route_fixes(named, cutrows)
            plan_fixes[addr] = along
            for fix in along:
                parts += ["DCT", fix[0]]
            if arr:
                parts += ["DCT", code_of(arr)]
            plans[addr] = (MARK_DIRECT, ends, min(ambiguous, 255), code_of(dep) if dep else "", code_of(arr) if arr else "", filed, "DIRECT", " ".join(parts) if parts else "DCT", type_of(addr))

    # what the scope draws: the high airways across our polygon, and only the fixes a controller of this sector names:
    # the points of those airways and the fixes most plans use, inside our polygon, the VORs, and the towered airports
    poly = [(c[1], c[2]) for c in corners]
    centre = (CLAT, CLON)
    airways = []
    on_airway = {}
    for awy in sorted(nasr.airway):
        if awy[0] not in AIRWAY_KINDS or not awy[1:].isdigit():
            continue
        line = nasr.airway[awy]
        for (n1, la1, lo1), (n2, la2, lo2) in zip(line, line[1:]):
            inside_pts = [q for q in gc_points((la1, lo1), (la2, lo2), 2.0) if point_in_polygon(q, poly)]
            if dist_nm(inside_pts[0], inside_pts[-1]) >= 10.0 if inside_pts else False:
                airways.append((awy, [inside_pts[0], inside_pts[-1]]))
                for nm, (la, lo) in ((n1, (la1, lo1)), (n2, (la2, lo2))):
                    if point_in_polygon((la, lo), poly) and nm in nasr.fix:
                        on_airway[(nm, la, lo)] = True
    use = Counter()
    for addr, p in plans.items():
        if p[0] != MARK_DIRECT:
            route = next(r for r in routes if r[1] == p[6] and r[0] == p[0])
            ex = expanded(route)
            if ex:
                for (lat, lon), nm in zip(ex[0][0], ex[0][1]):
                    if point_in_polygon((lat, lon), poly) and nm in nasr.fix and nm not in nasr.apt:
                        use[(nm, lat, lon)] += 1
        else:
            for nm, lat, lon in plan_fixes.get(addr, []):
                if point_in_polygon((lat, lon), poly) and nm in nasr.fix:
                    use[(nm, lat, lon)] += 1
    drawn = [k for k, _n in sorted(use.items(), key=lambda kv: (-kv[1], kv[0]))[:MAX_FIXES]]
    fixes = {(lat, lon, nm, 0) for (nm, lat, lon) in set(drawn) | set(on_airway)}
    ports = []
    for a in nasr.airports:
        if a["icao"] and a["tower"].startswith("ATCT") and dist_nm((a["lat"], a["lon"]), centre) < RADIUS_NM - 4.0:
            ports.append((a["lat"], a["lon"], a["icao"][1:] if len(a["icao"]) == 4 else a["icao"], 2))
    for name, rows in sorted(nasr.nav.items()):
        for lat, lon, _st, typ in rows:
            if typ in ("VORTAC", "VOR/DME", "VOR") and point_in_polygon((lat, lon), poly) and all(dist_nm((lat, lon), (p[0], p[1])) > 5.0 for p in ports):
                fixes.add((lat, lon, name, 1))
    fixes = sorted(fixes | set(ports), key=lambda f: (f[3], f[2]))
    neigh = []
    for name, brg, note in NEIGHBOURS:
        # the handoff boundary point: where the ring crosses the parallel of the centre, west or east of it
        cross = None
        for (la1, lo1), (la2, lo2) in zip(poly, poly[1:] + poly[:1]):
            if (la1 - CLAT) * (la2 - CLAT) <= 0 and la1 != la2:
                lon = lo1 + (CLAT - la1) * (lo2 - lo1) / (la2 - la1)
                if (lon - CLON) * math.sin(math.radians(brg)) > 0 and (cross is None or abs(lon - CLON) < abs(cross - CLON)):
                    cross = lon
        neigh.append((name, CLAT, cross, note))

    def s(text):
        raw = text.encode("ascii")
        return struct.pack("<H", len(raw)) + raw

    def e7(v):
        return int(round(v * 1e7))

    def n8(name):
        return name.encode("ascii")[:8].ljust(8, b"\0")

    out = bytearray(MAGIC + bytes.fromhex(cut_sha) + bytes.fromhex(nasr.sha256))
    out += s(EFFECTIVE) + s(NAME) + s(LABEL) + s(ARTCC) + struct.pack("<II", FLOOR_FT, CEILING_FT)
    out += struct.pack("<B", len(corners))
    for name, lat, lon in corners:
        out += struct.pack("<ii", e7(lat), e7(lon)) + n8(name)
    out += struct.pack("<H", len(fixes))
    for lat, lon, name, kind in fixes:
        out += struct.pack("<ii", e7(lat), e7(lon)) + n8(name) + struct.pack("<B", kind)
    out += struct.pack("<H", len(airways))
    for awy, run in airways:
        out += n8(awy) + struct.pack("<H", len(run))
        for lat, lon in run:
            out += struct.pack("<ii", e7(lat), e7(lon))
    out += struct.pack("<B", len(neigh))
    for name, lat, lon, note in neigh:
        out += n8(name) + struct.pack("<ii", e7(lat), e7(lon)) + s(note)
    out += struct.pack("<H", len(plans))
    for addr in sorted(plans):
        mark, ends, fits, dep, arr, filed, code, text, kind = plans[addr]
        out += struct.pack("<IBBBB", addr, mark, ends, fits, 0) + dep.encode().ljust(4, b"\0") + arr.encode().ljust(4, b"\0") + kind.encode().ljust(4, b"\0")
        out += struct.pack("<H", filed) + s(code) + s(text)
    data = bytes(out)
    counts = Counter(p[0] for p in plans.values())
    meta = {
        "asset": "oads1",
        "asset_bytes": len(data),
        "asset_sha256": hashlib.sha256(data).hexdigest(),
        "airway_segments": len(airways),
        "cdr_plans": counts[MARK_CDR],
        "cut_sha256": cut_sha,
        "direct_plans": counts[MARK_DIRECT],
        "fixes_drawn": len(fixes),
        "nasr_sha256": nasr.sha256,
        "pfr_plans": counts[MARK_PFR],
        "plans": len(plans),
        "polygon_corners": [c[0] for c in corners],
        "source_sha256_oaf": demo_cut.sha256_file(oaf),
        "type_known": sum(1 for p in plans.values() if p[8]),
        "type_from_archive": sum(1 for a in plans if a in archive),
        "types_sha256": hashlib.sha256(types_csv.read_bytes()).hexdigest(),
        "level_known": sum(1 for p in plans.values() if p[5]),
        "vrs_commit": vrs.commit,
        "vrs_ends": sum(1 for p in plans.values() if p[1] & (VRS_DEP | VRS_ARR)),
    }
    return data, meta


def main(argv):
    if len(argv) == 8 and argv[1] == "build":
        data, meta = build(Path(argv[2]), Path(argv[3]), Path(argv[4]), Path(argv[5]), Path(argv[6]))
        out = Path(argv[7])
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(data)
        out.with_name(out.name + ".json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(json.dumps(meta, sort_keys=True))
        return 0
    if len(argv) == 8 and argv[1] == "check":
        data, meta = build(Path(argv[2]), Path(argv[3]), Path(argv[4]), Path(argv[5]), Path(argv[6]))
        if Path(argv[7]).read_bytes() != data:
            print(f"demo sector: REFUSED, {argv[7]} is not the sector of these inputs (rebuild is {meta['asset_sha256']})", file=sys.stderr)
            return 1
        print(f"demo sector: {argv[7]} matches, {meta['asset_sha256']}")
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
