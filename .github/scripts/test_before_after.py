#!/usr/bin/env python3
"""before_after.py reads the figures of /usr/bin/time and the report, and refuses unequal counts."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import before_after as ba  # noqa: E402

ERR = """\tElapsed (wall clock) time (h:mm:ss or m:ss): {wall}
\tMaximum resident set size (kbytes): {kib}
"""


def report(tracks, p99):
    return (
        "== conus variant: 10 aircraft ==\n"
        f"  frame compute ms                  p50 1.5  p99 {p99}  max 9.0\n"
        "  peak RSS MiB                      99\n"
        f"  tracks                            {tracks}\n"
    )


class BeforeAfter(unittest.TestCase):
    def test_wall_clock_forms(self):
        self.assertEqual(ba.seconds("3:45.50"), 225.5)
        self.assertEqual(ba.seconds("1:02:03"), 3723.0)

    def test_time_figures_and_frame_row(self):
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / "x.err"
            p.write_text(ERR.format(wall="0:47.10", kib=100352))
            self.assertEqual(ba.time_err(p), (100352, 47.1))
            q = Path(t) / "x.out"
            q.write_text(report("7", "2.5"))
            rows, heading = ba.report_lines(q)
            self.assertEqual(ba.frame_ms(rows), (1.5, 2.5, 9.0))
            self.assertTrue(heading.startswith("== conus"))

    def test_a_timed_out_run_and_its_frames(self):
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / "x.err"
            p.write_text("second 1 tracks 9 step 90000 ms rss 700 MiB\nsecond 2 tracks 9 step 91000 ms rss 700 MiB\n\tExit status: 124\n")
            self.assertEqual(ba.exit_status(p), 124)
            self.assertEqual(ba.frames_done(p), 2)
            p.write_text(ERR.format(wall="0:01.00", kib=1))
            self.assertEqual(ba.exit_status(p), 0)

    def test_counts_are_compared_and_timing_is_not(self):
        with tempfile.TemporaryDirectory() as t:
            a, b, c = (Path(t) / n for n in ("a", "b", "c"))
            a.write_text(report("7", "2.5"))
            b.write_text(report("7", "3.5"))
            c.write_text(report("8", "2.5"))
            self.assertEqual(ba.same_counts(a, b), [])
            self.assertEqual(ba.same_counts(a, c), [("tracks", "7", "8")])
            self.assertEqual(ba.WORK, ("CA grid_work / frame",))

    def test_stage_totals_stop_at_the_first_other_row(self):
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / "s.out"
            p.write_text("stage\tp50_us\tp99_us\tmax_us\ttotal_us\nstep, wall\t1\t2\t3\t40\nMSAW\t1\t2\t3\t5\n# next\nx\t1\t1\t1\t9\n")
            self.assertEqual(ba.stage_totals(p), {"step, wall": 40, "MSAW": 5})


if __name__ == "__main__":
    unittest.main()
