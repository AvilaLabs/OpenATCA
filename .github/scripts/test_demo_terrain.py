#!/usr/bin/env python3
"""The web demo's terrain: the TIFF reader's steps, the grid's shape, and the committed asset against its pin."""
from __future__ import annotations

import hashlib
import struct
import sys
import unittest
from array import array
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import demo_terrain  # noqa: E402

DIR = Path(__file__).resolve().parents[2] / "validation" / "demo-cut"


def lzw_encode(data: bytes) -> bytes:
    """TIFF LZW as a writer makes it: a clear code first, MSB-first codes of 9 to 12 bits, the early change."""
    out = bytearray()
    acc = nbits = 0

    def put(code: int, bits: int) -> None:
        nonlocal acc, nbits
        acc = (acc << bits) | code
        nbits += bits
        while nbits >= 8:
            out.append((acc >> (nbits - 8)) & 0xFF)
            nbits -= 8
        acc &= (1 << nbits) - 1

    def width(entries: int) -> int:
        return 12 if entries >= 2047 else 11 if entries >= 1023 else 10 if entries >= 511 else 9

    table = {bytes([i]): i for i in range(256)}
    put(256, 9)
    word = b""
    for byte in data:
        trial = word + bytes([byte])
        if trial in table:
            word = trial
            continue
        put(table[word], width(len(table) + 1))
        table[trial] = len(table) + 2
        if len(table) + 2 >= 4094:
            put(256, 12)
            table = {bytes([i]): i for i in range(256)}
        word = bytes([byte])
    if word:
        put(table[word], width(len(table) + 1))
    put(257, width(len(table) + 2))
    if nbits:
        out.append((acc << (8 - nbits)) & 0xFF)
    return bytes(out)


class Reader(unittest.TestCase):
    def test_lzw_reads_what_a_writer_wrote_across_the_widths(self):
        data = bytes((i * 7 + (i >> 5)) & 0xFF for i in range(20000))
        self.assertEqual(demo_terrain.lzw_decode(lzw_encode(data)), data)
        self.assertEqual(demo_terrain.lzw_decode(lzw_encode(b"")), b"")
        self.assertEqual(demo_terrain.lzw_decode(lzw_encode(b"A" * 5000)), b"A" * 5000)

    def test_a_stream_that_starts_with_a_table_code_is_refused(self):
        with self.assertRaises(demo_terrain.TerrainError):
            demo_terrain.lzw_decode(bytes([0x81, 0x00]))

    def test_the_floating_point_predictor_undoes_what_it_did(self):
        width, rows = 5, 3
        values = array("f", [1200.5 + 0.25 * i * (r + 1) for r in range(rows) for i in range(width)])
        raw = values.tobytes()
        forward = bytearray()
        for r in range(rows):
            row = raw[r * width * 4 : (r + 1) * width * 4]
            # planes, high byte first, then the bytes differenced along the row
            planes = bytearray(row[3 - p + 4 * i] for p in range(4) for i in range(width))
            for i in range(len(planes) - 1, 0, -1):
                planes[i] = (planes[i] - planes[i - 1]) & 0xFF
            forward += planes
        self.assertEqual(demo_terrain.undo_float_predictor(bytes(forward), width, rows), raw)


class Grid(unittest.TestCase):
    def test_the_edges_are_whole_cells_and_the_shape_follows(self):
        self.assertEqual(demo_terrain.grid_shape(), (696, 912))
        for edge in (demo_terrain.NORTH_E7, demo_terrain.SOUTH_E7, demo_terrain.WEST_E7, demo_terrain.EAST_E7):
            self.assertEqual(edge * demo_terrain.CELLS_PER_DEG % 10_000_000, 0)


class Committed(unittest.TestCase):
    def test_the_asset_is_the_one_the_pin_names_and_reads_as_built(self):
        pin = dict(
            line.split("=", 1)
            for line in (DIR / "PIN").read_text().splitlines()
            if "=" in line and not line.startswith("#")
        )
        data = (DIR / "denver-terrain-1.oadt").read_bytes()
        self.assertEqual(hashlib.sha256(data).hexdigest(), pin["terrain_sha256_asset"])
        self.assertEqual(len(data), int(pin["terrain_bytes_asset"]))
        self.assertEqual(data[:8], demo_terrain.MAGIC)
        per_degree, rows, cols, step = struct.unpack_from("<HHHH", data, 8)
        self.assertEqual((per_degree, step), (240, 64))
        self.assertEqual((rows, cols), demo_terrain.grid_shape())
        north, south, west, east = struct.unpack_from("<iiii", data, 16)
        self.assertEqual((north, south, west, east), (409_000_000, 380_000_000, -1_069_000_000, -1_031_000_000))
        no_data, obstacles = struct.unpack_from("<II", data, 32)
        self.assertEqual(no_data, 0)
        self.assertEqual(obstacles, int(pin["terrain_obstacles"]))
        self.assertEqual(len(data), 40 + 12 * obstacles + rows * cols)
        grid = data[40 + 12 * obstacles :]
        self.assertEqual(max(grid) * step, int(pin["terrain_highest_ft"]))
        # Mount Elbert, 14,433 ft, is inside the circle's tiles: no cell may be below the ground it holds.
        self.assertGreaterEqual(max(grid) * step, 14_433)
        # Denver, 5,280 ft, and the plains east of it: the ground under the demo's airport is not left at zero.
        row = (north - 397_000_000) * 240 // 10_000_000
        col = (-1_048_500_000 - west) * 240 // 10_000_000
        self.assertGreaterEqual(grid[row * cols + col] * step, 5_300)


if __name__ == "__main__":
    unittest.main()
