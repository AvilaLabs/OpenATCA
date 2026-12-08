#!/usr/bin/env python3
"""The web demo's terrain (OA-DEMO-018): the highest ground and the tall obstacles of the Denver circle, baked small.

Reads twelve USGS 3DEP 1 arc-second GeoTIFF tiles (public domain, credit USGS) and the FAA Digital Obstacle File of
Colorado (a US government work), and writes the OADT1 asset the browser demo loads beside the traffic cut
(validation/demo-cut/). Standard library only. The same inputs give the same bytes; `build` prints the SHA-256 of every
input and of the asset, and `check` refuses an asset that does not match what the inputs give.

    demo_terrain.py build TILE_DIR DOF_ZIP OUT    writes OUT (the asset) and OUT.json (the rule, counts and hashes)
    demo_terrain.py check TILE_DIR DOF_ZIP ASSET  rebuilds in memory and compares with ASSET

TILE_DIR holds the tile directories `3dep-n39w104` ... `3dep-n41w107`, each with its `USGS_1_<tile>.tif`.

The grid is the highest sample of the tiles in each cell of 1/240 degree (15 arc-seconds, about 460 m by 350 m), in
steps of 64 ft rounded up (the highest ground, 14,423 ft, is 226 steps, so a cell is one byte): a cell is never lower than any ground it holds, so a floor made from it is never too low. A
sample whose area touches a cell counts for it, so the ground at a cell's edge is not lost. A cell with no data (none
in these tiles) is 0 and is counted in the header.

OADT1, little endian.
    8   magic "OADT1\\0\\0\\0"
    u16 cells per degree (240), u16 rows, u16 cols, u16 step in feet (64)
    i32 north edge, south edge, west edge, east edge (1e-7 degree; the edges are whole cells)
    u32 cells with no data, u32 obstacle count
    n x (lat_e7 i32, lon_e7 i32, top_ft u16, reserved u16)       obstacles of the DOF at or above OBSTACLE_MIN_FT AMSL
    rows x cols x u8                                             highest ground in steps of 64 ft MSL (rounded up), north row first, west first
"""
from __future__ import annotations

import hashlib
import json
import math
import re
import struct
import sys
import zipfile
from array import array
from pathlib import Path

MAGIC = b"OADT1\0\0\0"
CELLS_PER_DEG = 240
# The grid: whole cells, holding the circle of 80 NM about 39.40 N 104.90 W with a margin for the look-ahead and the
# radius of a point, and inside the tiles (38 to 41 N, 107 to 103 W).
NORTH_E7 = 409_000_000
SOUTH_E7 = 380_000_000
WEST_E7 = -1_069_000_000
EAST_E7 = -1_031_000_000
FEET_PER_METRE = 3.280839895013123
# A cell holds the highest ground in this many feet, rounded up.
STEP_FT = 64
# An obstacle under this cannot matter to traffic at 9,000 ft and above that is held 500 ft clear of it.
OBSTACLE_MIN_FT = 8_000
NO_DATA_M = -500.0
TILES = [f"n{n}w{w}" for n in (39, 40, 41) for w in (104, 105, 106, 107)]


class TerrainError(Exception):
    pass


def sha256_of(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


# --- TIFF -----------------------------------------------------------------------------------------------------


def lzw_decode(data: bytes) -> bytes:
    """TIFF LZW (compression 5): MSB first codes of 9 to 12 bits, clear 256, end 257, the early change."""
    out = bytearray()
    table: list[bytes] = []

    def reset() -> None:
        nonlocal table
        table = [bytes([i]) for i in range(256)] + [b"", b""]

    reset()
    bits = 9
    acc = 0
    nbits = 0
    prev: bytes | None = None
    for byte in data:
        acc = (acc << 8) | byte
        nbits += 8
        while nbits >= bits:
            code = (acc >> (nbits - bits)) & ((1 << bits) - 1)
            nbits -= bits
            acc &= (1 << nbits) - 1
            if code == 257:
                return bytes(out)
            if code == 256:
                reset()
                bits = 9
                prev = None
                continue
            if prev is None:
                if code >= 256:
                    raise TerrainError("LZW stream starts with a table code")
                entry = table[code]
            elif code < len(table):
                entry = table[code]
                table.append(prev + entry[:1])
            elif code == len(table):
                entry = prev + prev[:1]
                table.append(entry)
            else:
                raise TerrainError("LZW code beyond the table")
            out += entry
            prev = entry
            size = len(table)
            if size >= 2047:
                bits = 12
            elif size >= 1023:
                bits = 11
            elif size >= 511:
                bits = 10
            else:
                bits = 9
    return bytes(out)


def undo_float_predictor(tile: bytes, width: int, rows: int) -> bytes:
    """TIFF predictor 3: per row, bytes differenced across the row, then four planes (high byte first)."""
    out = bytearray(len(tile))
    row_bytes = width * 4
    for r in range(rows):
        row = bytearray(tile[r * row_bytes : (r + 1) * row_bytes])
        for i in range(1, row_bytes):
            row[i] = (row[i] + row[i - 1]) & 0xFF
        # planes: row[0:w] high bytes ... row[3w:4w] low bytes; a little-endian float is low byte first
        base = r * row_bytes
        out[base : base + row_bytes : 4] = row[3 * width : 4 * width]
        out[base + 1 : base + row_bytes : 4] = row[2 * width : 3 * width]
        out[base + 2 : base + row_bytes : 4] = row[width : 2 * width]
        out[base + 3 : base + row_bytes : 4] = row[0:width]
    return bytes(out)


class Tile:
    """One GeoTIFF: size, geotransform, and the rows of float32 samples, a tile at a time."""

    def __init__(self, path: Path):
        self.data = path.read_bytes()
        d = self.data
        if d[:4] != b"II*\x00":
            raise TerrainError(f"{path.name}: not a little-endian TIFF")
        off = struct.unpack_from("<I", d, 4)[0]
        n = struct.unpack_from("<H", d, off)[0]
        tags: dict[int, tuple[int, int, int]] = {}
        for i in range(n):
            tag, typ, cnt, val = struct.unpack_from("<HHII", d, off + 2 + 12 * i)
            tags[tag] = (typ, cnt, val)
        self.tags = tags

        def scalar(tag: int) -> int:
            return tags[tag][2]

        def longs(tag: int) -> list[int]:
            typ, cnt, val = tags[tag]
            if typ != 4:
                raise TerrainError(f"{path.name}: tag {tag} is not LONG")
            return list(struct.unpack_from(f"<{cnt}I", d, val))

        def doubles(tag: int) -> list[float]:
            typ, cnt, val = tags[tag]
            return list(struct.unpack_from(f"<{cnt}d", d, val))

        self.width = scalar(256)
        self.height = scalar(257)
        if (scalar(258), scalar(259), scalar(277), scalar(284), scalar(339)) != (32, 5, 1, 1, 3):
            raise TerrainError(f"{path.name}: not one float32 band with LZW")
        self.predictor = scalar(317)
        if self.predictor != 3:
            raise TerrainError(f"{path.name}: predictor {self.predictor} is not the floating-point one")
        self.tw = scalar(322)
        self.th = scalar(323)
        self.offsets = longs(324)
        self.counts = longs(325)
        scale = doubles(33550)
        tie = doubles(33922)
        # a pixel's area: x from tie x, y down from tie y (PixelIsArea: the tie point is the corner of pixel 0, 0)
        self.sx, self.sy = scale[0], scale[1]
        self.x0, self.y0 = tie[3], tie[4]
        self.across = (self.width + self.tw - 1) // self.tw

    def tile_rows(self, index: int) -> bytes:
        raw = self.data[self.offsets[index] : self.offsets[index] + self.counts[index]]
        flat = lzw_decode(raw)
        if len(flat) != self.tw * self.th * 4:
            raise TerrainError("a tile did not decode to its size")
        return undo_float_predictor(flat, self.tw, self.th)

    def rows(self):
        """Yield (pixel row, array('f') of its `width` samples) top to bottom."""
        tiles_down = (self.height + self.th - 1) // self.th
        for ty in range(tiles_down):
            decoded = [array("f") for _ in range(self.across)]
            for tx in range(self.across):
                a = array("f")
                a.frombytes(self.tile_rows(ty * self.across + tx))
                decoded[tx] = a
            for r in range(self.th):
                row = ty * self.th + r
                if row >= self.height:
                    break
                line = array("f")
                for tx in range(self.across):
                    start = r * self.tw
                    take = min(self.tw, self.width - tx * self.tw)
                    line.extend(decoded[tx][start : start + take])
                yield row, line


# --- the grid -------------------------------------------------------------------------------------------------


def grid_shape() -> tuple[int, int]:
    rows = (NORTH_E7 - SOUTH_E7) * CELLS_PER_DEG // 10_000_000
    cols = (EAST_E7 - WEST_E7) * CELLS_PER_DEG // 10_000_000
    return rows, cols


def cell_span(lo: float, hi: float, origin: float, step_sign: int, count: int) -> range:
    """The cells (counted from `origin`, in `step_sign` direction, 1/240 degree each) that the area lo..hi touches."""
    a = (lo - origin) * CELLS_PER_DEG
    b = (hi - origin) * CELLS_PER_DEG
    if step_sign < 0:
        a, b = -b, -a
    first = max(0, math.floor(a + 1e-9))
    last = min(count - 1, math.ceil(b - 1e-9) - 1)
    return range(first, last + 1)


def bake_grid(tile_dir: Path):
    rows, cols = grid_shape()
    north = NORTH_E7 / 1e7
    west = WEST_E7 / 1e7
    best = [array("f", [NO_DATA_M]) * cols for _ in range(rows)]
    inputs = {}
    for name in TILES:
        path = tile_dir / f"3dep-{name}" / f"USGS_1_{name}.tif"
        inputs[name] = sha256_of(path)
        tile = Tile(path)
        # columns: for each cell column, the pixel columns whose area touches it
        col_spans: list[tuple[int, int, int]] = []
        for c in range(cols):
            lo = west + c / CELLS_PER_DEG
            hi = lo + 1 / CELLS_PER_DEG
            a = (lo - tile.x0) / tile.sx
            b = (hi - tile.x0) / tile.sx
            first = max(0, math.floor(a + 1e-9))
            last = min(tile.width - 1, math.ceil(b - 1e-9) - 1)
            if first <= last:
                col_spans.append((c, first, last + 1))
        for prow, line in tile.rows():
            top = tile.y0 - prow * tile.sy
            bottom = top - tile.sy
            # cell rows (counted down from the north edge) whose area this pixel row touches
            a = (north - top) * CELLS_PER_DEG
            b = (north - bottom) * CELLS_PER_DEG
            r0 = max(0, math.floor(a + 1e-9))
            r1 = min(rows - 1, math.ceil(b - 1e-9) - 1)
            if r0 > r1:
                continue
            maxima = [(c, max(line[f:t])) for c, f, t in col_spans]
            for r in range(r0, r1 + 1):
                cell_row = best[r]
                for c, m in maxima:
                    if m > cell_row[c]:
                        cell_row[c] = m
    grid = array("B")
    no_data = 0
    for r in range(rows):
        for c in range(cols):
            m = best[r][c]
            if m <= NO_DATA_M:
                no_data += 1
                grid.append(0)
            else:
                steps = math.ceil(max(m, 0.0) * FEET_PER_METRE / STEP_FT - 1e-9)
                if steps > 255:
                    raise TerrainError("ground above 16,320 ft")
                grid.append(steps)
    return grid, no_data, inputs


# --- obstacles ------------------------------------------------------------------------------------------------

LINE = re.compile(
    r"^(?P<oas>\d\d-\d{6}) (?P<v>[OU]) (?P<co>..) (?P<st>..) .{16} "
    r"(?P<la>\d\d) (?P<lm>\d\d) (?P<ls>\d\d\.\d\d)(?P<lh>[NS]) "
    r"(?P<oa>\d{3}) (?P<om>\d\d) (?P<os>\d\d\.\d\d)(?P<oh>[EW]) "
    r"(?P<type>.{18}) (?P<q>\d) (?P<agl>[\d ]{5}) (?P<amsl>[-\d ]{5})"
)


def dof_obstacles(dof_zip: Path):
    """Obstacles of 08-CO.Dat inside the grid and at or above OBSTACLE_MIN_FT AMSL: (lat_e7, lon_e7, top_ft)."""
    with zipfile.ZipFile(dof_zip) as z:
        text = z.read("08-CO.Dat").decode("latin-1")
    found = []
    refused = 0
    for line in text.split("\n")[4:]:
        line = line.rstrip("\r")
        if not line.strip():
            continue
        m = LINE.match(line)
        if m is None:
            refused += 1
            continue
        lat = int(m["la"]) + int(m["lm"]) / 60 + float(m["ls"]) / 3600
        lon = int(m["oa"]) + int(m["om"]) / 60 + float(m["os"]) / 3600
        lat = lat if m["lh"] == "N" else -lat
        lon = lon if m["oh"] == "E" else -lon
        lat_e7, lon_e7 = round(lat * 1e7), round(lon * 1e7)
        top = int(m["amsl"])
        if top >= OBSTACLE_MIN_FT and SOUTH_E7 <= lat_e7 <= NORTH_E7 and WEST_E7 <= lon_e7 <= EAST_E7:
            found.append((lat_e7, lon_e7, top))
    found.sort()
    return found, refused


# --- the asset ------------------------------------------------------------------------------------------------


def encode(grid: array, no_data: int, obstacles) -> bytes:
    rows, cols = grid_shape()
    if len(grid) != rows * cols:
        raise TerrainError("grid size")
    out = bytearray(MAGIC)
    out += struct.pack("<HHHH", CELLS_PER_DEG, rows, cols, STEP_FT)
    out += struct.pack("<iiii", NORTH_E7, SOUTH_E7, WEST_E7, EAST_E7)
    out += struct.pack("<II", no_data, len(obstacles))
    for lat, lon, top in obstacles:
        if not 0 <= top <= 65_535:
            raise TerrainError("obstacle top")
        out += struct.pack("<iiHH", lat, lon, top, 0)
    out += array("B", grid).tobytes()
    return bytes(out)


def build(tile_dir: Path, dof_zip: Path):
    grid, no_data, inputs = bake_grid(tile_dir)
    obstacles, refused = dof_obstacles(dof_zip)
    data = encode(grid, no_data, obstacles)
    rows, cols = grid_shape()
    meta = {
        "asset": "OADT1",
        "bytes": len(data),
        "sha256": hashlib.sha256(data).hexdigest(),
        "cells_per_degree": CELLS_PER_DEG,
        "rows": rows,
        "cols": cols,
        "north_e7": NORTH_E7,
        "south_e7": SOUTH_E7,
        "west_e7": WEST_E7,
        "east_e7": EAST_E7,
        "no_data_cells": no_data,
        "step_ft": STEP_FT,
        "highest_ft": max(grid) * STEP_FT,
        "lowest_ft": min(grid) * STEP_FT,
        "obstacles": len(obstacles),
        "obstacle_min_ft": OBSTACLE_MIN_FT,
        "dof_lines_refused": refused,
        "sha256_dof_zip": sha256_of(dof_zip),
        "sha256_tiles": inputs,
        "rule": "highest sample whose area touches the cell, feet rounded up",
    }
    return data, meta


def main(argv: list[str]) -> int:
    if len(argv) == 5 and argv[1] == "build":
        data, meta = build(Path(argv[2]), Path(argv[3]))
        out = Path(argv[4])
        out.write_bytes(data)
        Path(str(out) + ".json").write_text(json.dumps(meta, indent=2, sort_keys=True) + "\n")
        print(json.dumps(meta, indent=2, sort_keys=True))
        return 0
    if len(argv) == 5 and argv[1] == "check":
        data, _ = build(Path(argv[2]), Path(argv[3]))
        if data != Path(argv[4]).read_bytes():
            print("the asset is not what the inputs give", file=sys.stderr)
            return 1
        print("terrain asset matches its inputs")
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
