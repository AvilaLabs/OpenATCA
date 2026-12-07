#!/usr/bin/env python3
"""The web demo's traffic cut (OA-DEMO-005): the Denver evaluation sector out of the pinned adsb.lol hour.

Reads the unpacked real hour (validation/real-hour/PIN, `real_hour.py fetch`), keeps the airline traffic inside one
circle above one floor, and writes the OADC1 asset the browser demo loads (validation/demo-cut/). Standard library
only. The same input gives the same bytes; `build` prints the SHA-256 of both ends and `check` refuses an asset that
does not match what the hour gives.

    demo_cut.py build OAF OUT     writes OUT (the asset) and OUT.json (the rule, the counts and both hashes)
    demo_cut.py check OAF ASSET   rebuilds in memory and compares with ASSET

OADC1, little endian:
    8   magic "OADC1\\0\\0\\0"
    8   epoch_unix_ms i64            time zero of the rows (21:00:00Z of the hour)
    4   duration_ms u32
    4   centre_lat_e7 i32, 4 centre_lon_e7 i32
    2   radius_nm_x10 u16, 2 floor_ft u16
    2   identity_count u16, 2 reserved
    4   row_count u32, 4 hidden_aircraft u32
    32  sha256 of the unpacked hour the cut was made from
    2   licence_len u16, then the licence text
    identity_count x 18:  slot u16, from_ms u32, address u32, callsign 8 bytes (NUL padded)
    row_count x 24:       time_ms u32, slot u16, flags u16 (1 first row of a visit, 2 last), lat_e7 i32, lon_e7 i32,
                          alt_25ft i16, gs_dkt u16, track_ddeg u16, vrate_16fpm i16
"""
from __future__ import annotations

import hashlib
import json
import math
import re
import struct
import sys
from collections import Counter
from pathlib import Path

LICENCE = "Contains airplane data from adsb.lol, licensed under ODbL 1.0."
EPOCH_UNIX_MS = 1_794_949_200_000  # 2026-11-17T21:00:00Z
DURATION_MS = 3_600_000
CENTRE = (394_000_000, -1_049_000_000)  # 39.40 N, 104.90 W, in 1e-7 degree
RADIUS_NM_X10 = 800
FLOOR_FT = 9_000
CALLSIGN = re.compile(r"^[A-Z]{3,6}[0-9]{1,4}[A-Z]{0,2}$")
VISIT_GAP_MS = 60_000  # a longer silence inside the circle starts a new visit
SLOT_REST_MS = 120_000  # a slot is not reused sooner than this after its last report (tracker drop is 90 s)
CAPACITY = 128
MAGIC = b"OADC1\0\0\0"
OAF_ROW = struct.Struct("<IiiiiiqHHHBB8s32x")
NO_ALT = -2_147_483_648
NO_RATE = -2_147_483_648
NO_SPEED = 65_535  # the hour's value for an unknown ground speed or track
ON_GROUND = 16


def oaf_rows(path: Path):
    """Yields the rows of the unpacked hour: (icao, lat, lon, alt, vr, t_ns, gs, trk, flags, callsign)."""
    with path.open("rb") as handle:
        while True:
            head = handle.read(36)
            if not head:
                return
            if head[:4] != b"OAF1":
                raise SystemExit("demo cut: not an OAF1 block")
            (size,) = struct.unpack_from("<I", head, 32)
            payload = handle.read(size)
            handle.read(4)
            if payload[:4] != b"ADS3":
                raise SystemExit("demo cut: not an ADS3 payload")
            (count,) = struct.unpack_from("<I", payload, 8)
            for fields in OAF_ROW.iter_unpack(payload[16 : 16 + count * 80]):
                icao, lat, lon, alt, _galt, vr, t_ns, gs, trk, _sq, flags, _src, cs = fields
                yield icao, lat, lon, alt, vr, t_ns, gs, trk, flags, cs.rstrip(b"\0").decode("ascii", "replace")


def in_circle(lat: int, lon: int) -> bool:
    """Inside the circle by the flat-earth distance the design used (60 NM a degree, longitude by cos)."""
    clat = CENTRE[0] / 1e7
    dy = (lat - CENTRE[0]) / 1e7 * 60.0
    dx = (lon - CENTRE[1]) / 1e7 * 60.0 * math.cos(math.radians(clat))
    return dx * dx + dy * dy < (RADIUS_NM_X10 / 10.0) ** 2


def select(rows):
    """The cut rule: airborne, an altitude at or above the floor, inside the circle, a ground speed and track, an
    airline-style callsign.

    Returns (kept rows per aircraft, the number of aircraft the callsign rule hides)."""
    names: dict[int, Counter] = {}
    inside: dict[int, list] = {}
    for icao, lat, lon, alt, vr, t_ns, gs, trk, flags, cs in rows:
        if cs:
            names.setdefault(icao, Counter())[cs] += 1
        if flags & ON_GROUND or alt == NO_ALT or alt < FLOOR_FT or not in_circle(lat, lon):
            continue
        if gs == NO_SPEED or trk >= 3_600:
            continue  # the tracker needs a velocity; a row without one is not in the cut
        t_ms = t_ns // 1_000_000 - EPOCH_UNIX_MS
        if not 0 <= t_ms <= DURATION_MS:
            continue
        inside.setdefault(icao, []).append((t_ms, lat, lon, alt, gs, trk, 0 if vr == NO_RATE else vr))
    kept: dict[int, tuple[str, list]] = {}
    hidden = 0
    for icao, found in inside.items():
        # The most common callsign, ties to the lower string, so the choice does not depend on row order.
        name = ""
        if icao in names:
            best = max(names[icao].values())
            name = min(n for n, c in names[icao].items() if c == best)
        if CALLSIGN.match(name):
            kept[icao] = (name, sorted(found))
        else:
            hidden += 1
    return kept, hidden


def visits(kept):
    """Splits each aircraft into visits (a silence over VISIT_GAP_MS ends one): [(start_ms, end_ms, icao, name, rows)]."""
    out = []
    for icao in sorted(kept):
        name, found = kept[icao]
        current = [found[0]]
        for row in found[1:]:
            if row[0] - current[-1][0] > VISIT_GAP_MS:
                out.append((current[0][0], current[-1][0], icao, name, current))
                current = []
            current.append(row)
        out.append((current[0][0], current[-1][0], icao, name, current))
    out.sort(key=lambda v: (v[0], v[2]))
    return out


def allocate(all_visits):
    """Gives each visit the lowest slot that has rested; returns the slot of each visit and the slots used."""
    free_at = [-SLOT_REST_MS] * CAPACITY  # the time from which a slot can take a new visit
    slots = []
    for start, end, *_ in all_visits:
        slot = next((n for n in range(CAPACITY) if free_at[n] <= start), None)
        if slot is None:
            raise SystemExit("demo cut: more than 128 aircraft at once")
        free_at[slot] = end + SLOT_REST_MS
        slots.append(slot)
    return slots


def encode(kept, hidden, source_sha256: str) -> bytes:
    all_visits = visits(kept)
    slots = allocate(all_visits)
    identities = bytearray()
    rows = []
    for (start, _end, icao, name, found), slot in zip(all_visits, slots):
        identities += struct.pack("<HII8s", slot, start, icao, name.encode("ascii"))
        for n, (t_ms, lat, lon, alt, gs, trk, vr) in enumerate(found):
            flags = (1 if n == 0 else 0) | (2 if n == len(found) - 1 else 0)
            rows.append((t_ms, slot, flags, lat, lon, alt // 25, gs, trk, max(-32768, min(32767, vr // 16))))
    rows.sort(key=lambda r: (r[0], r[1]))
    licence = LICENCE.encode("ascii")
    head = (
        MAGIC
        + struct.pack("<qIii", EPOCH_UNIX_MS, DURATION_MS, CENTRE[0], CENTRE[1])
        + struct.pack("<HHHHII", RADIUS_NM_X10, FLOOR_FT, len(all_visits), 0, len(rows), hidden)
        + bytes.fromhex(source_sha256)
        + struct.pack("<H", len(licence))
        + licence
    )
    body = bytearray()
    for r in rows:
        body += struct.pack("<IHHiihHHh", *r)
    return head + bytes(identities) + bytes(body)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def build(oaf: Path) -> tuple[bytes, dict]:
    kept, hidden = select(oaf_rows(oaf))
    source = sha256_file(oaf)
    data = encode(kept, hidden, source)
    all_visits = visits(kept)
    meta = {
        "asset": "oadc1",
        "rule": "airborne, altitude at or above %d ft, inside %.1f NM of %.2f N %.2f W, callsign %s"
        % (FLOOR_FT, RADIUS_NM_X10 / 10, CENTRE[0] / 1e7, -CENTRE[1] / 1e7, CALLSIGN.pattern),
        "licence": LICENCE,
        "source_sha256_oaf": source,
        "asset_sha256": hashlib.sha256(data).hexdigest(),
        "asset_bytes": len(data),
        "aircraft": len(kept),
        "visits": len(all_visits),
        "rows": struct.unpack_from("<I", data, 36)[0],
        "hidden_aircraft": hidden,
    }
    return data, meta


def main(argv: list[str]) -> int:
    if len(argv) == 4 and argv[1] == "build":
        data, meta = build(Path(argv[2]))
        out = Path(argv[3])
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_bytes(data)
        out.with_name(out.name + ".json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        print(json.dumps(meta, sort_keys=True))
        return 0
    if len(argv) == 4 and argv[1] == "check":
        data, meta = build(Path(argv[2]))
        found = Path(argv[3]).read_bytes()
        if found != data:
            print(f"demo cut: REFUSED, {argv[3]} is not the cut of this hour (rebuild is {meta['asset_sha256']})", file=sys.stderr)
            return 1
        print(f"demo cut: {argv[3]} matches, {meta['asset_sha256']}")
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv))
