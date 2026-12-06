#!/usr/bin/env python3
"""Tests of tools/alloc_sites.py: the resolver is replaced by a table, so no executable is read."""
import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(__file__))
import alloc_sites as a  # noqa: E402

OUT = (
    '{"status":"COUNTED","seconds":10,"lost_sites":0}\n'
    "site calls=10 bytes=100 frames=10,20,30\n"
    "site calls=5 bytes=50 frames=11,20,30\n"
    "site calls=2 bytes=8 frames=40\n"
)
TABLE = {
    0x10: [("alloc::vec::Vec::push", "v.rs:1"), ("oa_x::frame::build", "f.rs:7")],
    0x11: [("oa_x::frame::build", "f.rs:9")],
    0x20: [("oa_x::runtime::step", "r.rs:3")],
    0x30: [("main", "m.rs:1")],
    0x40: [("std::thread::spawn", "t.rs:1")],
}


def resolver(exe, offsets):
    return {o: TABLE[o] for o in offsets}


class AllocSites(unittest.TestCase):
    # REQ: OA-REG-081
    def test_a_site_is_named_by_its_innermost_workspace_frame_and_merged_across_stacks(self):
        summary, by_name = a.resolve("x", OUT, resolver)
        self.assertEqual(by_name["oa_x::frame::build"]["calls"], 15)
        self.assertEqual(by_name["oa_x::frame::build"]["bytes"], 150)
        self.assertEqual(by_name["oa_x::frame::build"]["caller"], "oa_x::runtime::step")
        self.assertEqual(by_name["(unattributed)"]["calls"], 2)
        self.assertEqual(by_name["(unattributed)"]["where"], "std::thread::spawn")
        self.assertEqual(summary["seconds"], 10)

    # REQ: OA-REG-081
    def test_the_check_fails_on_a_new_site_a_rise_and_a_bad_run_and_passes_at_the_limit(self):
        _, by_name = a.resolve("x", OUT, resolver)
        limits = {"oa_x::frame::build": 15, "(unattributed)": 2}
        ok = {"status": "COUNTED", "lost_sites": 0}
        self.assertEqual(a.check(ok, by_name, limits), [])
        self.assertEqual(len(a.check(ok, by_name, {"oa_x::frame::build": 15})), 1)
        self.assertEqual(len(a.check(ok, by_name, {**limits, "oa_x::frame::build": 14})), 1)
        self.assertEqual(len(a.check({"status": "FAIL_CONTROL"}, by_name, limits)), 1)
        self.assertEqual(len(a.check({**ok, "lost_sites": 3}, by_name, limits)), 1)

    # REQ: OA-REG-081
    def test_a_list_file_is_read_and_comments_are_skipped(self):
        with tempfile.NamedTemporaryFile("w", suffix=".tsv", delete=False) as f:
            f.write("# comment\n\noa_x::frame::build\t15\n")
        try:
            self.assertEqual(a.read_list(f.name), {"oa_x::frame::build": 15})
        finally:
            os.unlink(f.name)


if __name__ == "__main__":
    unittest.main()
