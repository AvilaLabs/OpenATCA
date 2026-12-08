#!/usr/bin/env python3
"""Tests of demo_types.py: the type designator of an aircraft is read from its trace in the archive."""
import gzip
import io
import json
from pathlib import Path
import sys
import tarfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import demo_types  # noqa: E402


def archive(files):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w") as tar:
        for name, body in files.items():
            raw = gzip.compress(json.dumps(body).encode())
            info = tarfile.TarInfo(name)
            info.size = len(raw)
            tar.addfile(info, io.BytesIO(raw))
    return io.BytesIO(out.getvalue())


class Types(unittest.TestCase):
    def test_only_the_aircraft_asked_for_with_a_valid_type_are_kept(self):
        stream = archive(
            {
                "./traces/91/trace_full_a43b91.json": {"icao": "a43b91", "t": "a321"},
                "./traces/dc/trace_full_a5dcde.json": {"icao": "a5dcde", "t": "B 737"},
                "./traces/01/trace_full_a00001.json": {"icao": "a00001", "t": "B738"},
                "./traces/02/trace_full_a00002.json": {"icao": "a00002"},
                "./acas/acas.json.gz": {"t": "ZZZZ"},
            }
        )
        want = {"a43b91": 0xA43B91, "a5dcde": 0xA5DCDE, "a00002": 0xA00002}
        self.assertEqual(demo_types.types_in(stream, want), {0xA43B91: "A321"})

    def test_the_table_is_sorted_with_a_header(self):
        self.assertEqual(demo_types.table_of({0xA5DCDE: "B738", 0xA43B91: "A321"}), "address,type\na43b91,A321\na5dcde,B738\n")


if __name__ == "__main__":
    unittest.main()
