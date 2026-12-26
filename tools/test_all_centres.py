#!/usr/bin/env python3
"""The split of an SFDPS recording into one for each center (tools/oa-fresh-day/all_centres.py)."""
import argparse
import gzip
import struct
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "oa-fresh-day"))
import all_centres  # noqa: E402


def frame(second, body):
    head = all_centres.HEADER.pack(b"OAF1", 1, 0, 0, second, second * 1_000_000_000, 0, len(body))
    return head + body + struct.pack("<I", 0)


class SplitTest(unittest.TestCase):
    # REQ: OA-MEAS-007
    def test_a_center_gets_the_frames_of_the_window_that_name_it_or_no_center(self):
        zjx, ztl, both, none = (
            b'<flight centre="ZJX"/>',
            b'<flight centre="ZTL"/>',
            b'<a centre="ZTL"/><b centre="ZJX"/>',
            b"<status/>",
        )
        frames = [frame(9, zjx), frame(10, zjx), frame(11, ztl), frame(12, both), frame(13, none), frame(20, zjx)]
        with tempfile.TemporaryDirectory() as scratch:
            feed = Path(scratch) / "scds-sfdps.oaf.gz"
            with gzip.open(feed, "wb") as sink:
                sink.write(b"".join(frames))
            all_centres.split(feed, Path(scratch) / "out", ["ZJX", "ZTL"], "10,20")
            got = {c: gzip.decompress((Path(scratch) / "out" / c / feed.name).read_bytes()) for c in ("ZJX", "ZTL")}
        self.assertEqual(got["ZJX"], frames[1] + frames[3] + frames[4])
        self.assertEqual(got["ZTL"], frames[2] + frames[3] + frames[4])

    # REQ: OA-MEAS-007
    def test_a_center_whose_record_is_whole_is_not_run_again_and_a_failure_is_named(self):
        ran = []

        def session(a, center, clip, feed):
            ran.append(center)
            (a.records / center).mkdir(exist_ok=True)
            if center == "ZTL":
                raise OSError("fell")

        kept, all_centres.run_session = all_centres.run_session, session
        try:
            with tempfile.TemporaryDirectory() as scratch:
                a = argparse.Namespace(records=Path(scratch), sfdps_file=Path("feed"), at_once=2)
                (a.records / "ZAB").mkdir()
                (a.records / "ZAB" / "whole").write_text("")
                got = all_centres.run_sessions(a, ["ZAB", "ZJX", "ZTL"], "clip")
                self.assertEqual(got, (["ZAB", "ZJX"], ["ZTL"]))
                self.assertEqual(sorted(ran), ["ZJX", "ZTL"])
                self.assertEqual([all_centres.whole(a, c) for c in ("ZJX", "ZTL")], [True, False])
        finally:
            all_centres.run_session = kept

    # REQ: OA-MEAS-007
    def test_the_wrong_aircraft_counts_are_a_line_a_center_and_their_sum(self):
        with tempfile.TemporaryDirectory() as scratch:
            for center, wrong in (("ZJX", 2), ("ZTL", 3)):
                folder = Path(scratch) / center
                folder.mkdir()
                said = f"wrong aircraft, code alone (plans): right 10, wrong {wrong}, no address 1\n"
                (folder / "wrong.txt").write_text(said)
            got = all_centres.wrong_table(Path(scratch), ["ZJX", "ZTL", "ZAB"])
        self.assertEqual(
            got,
            "\nwrong aircraft, code alone\ncenter\tright\twrong\tno address\n"
            "ZJX\t10\t2\t1\nZTL\t10\t3\t1\nsum\t20\t5\t2\n",
        )

    # REQ: OA-MEAS-007
    def test_the_altitude_of_the_table_is_the_one_set_against_sfdps_not_the_one_against_stars(self):
        report = "".join(
            f"== {start} x [y]\ncompared 1\tagree 1\tunexplained 0\n"
            for name, start in all_centres.FIGURES.items()
            if name != "altitude"
        )
        for feed, compared in (("SFDPS", 7), ("STARS", 3)):
            report += f"== flight data: assigned altitude, {feed} against the session [y]\n"
            report += f"compared {compared}\tagree 1\tunexplained 0\n"
        self.assertEqual(all_centres.figures(report)["altitude"]["compared"], 7)

    # REQ: OA-MEAS-007
    def test_the_judged_lines_are_summed_and_each_center_with_a_wrong_one_is_named(self):
        with tempfile.TemporaryDirectory() as scratch:
            for center, wrong in (("ZJX", 2), ("ZTL", 0)):
                folder = Path(scratch) / center
                folder.mkdir()
                said = "judged\tcode alone\tboth right\t5\n"
                if wrong:
                    said += f"judged\tcode alone\tboth wrong\t{wrong}\n"
                (folder / "judged.txt").write_text(said)
            got = all_centres.judged_table(Path(scratch), ["ZJX", "ZTL"])
        self.assertEqual(
            got,
            "\njudged\tcode alone\tboth right\t10\njudged\tcode alone\tboth wrong\t2"
            "\na judge says wrong\tcode alone\tZJX 2\n",
        )


if __name__ == "__main__":
    unittest.main()
