#!/usr/bin/env python3
"""The run of every center's session and comparison (tools/oa-fresh-day/all_centres.py)."""
import contextlib
import gzip
import io
import os
import struct
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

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
                (folder / "report.txt").write_text("")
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


# A made-up session: it says which center ran, writes a record and the counts of its log, and
# falls while a file `<center>.fails` stands beside it.
LOAD = """
center = args["--center"]
with open(here / "ran", "a") as ran:
    print("session", center, args.get("--then", "-"), file=ran)
(Path(args["--record"]) / "tracks-0000.bin.gz").write_bytes(b"made up")
print("wrong aircraft, code and position check (plans): right 10, wrong 2, no address 0")
if (here / f"{center}.fails").is_file():
    sys.exit(1)
if (here / f"{center}.killed").is_file():
    os.kill(os.getpid(), 9)
if (here / f"{center}.hogs").is_file():
    # Both sessions are up, memory is short, and the one left says it is free again once the
    # other is gone.
    (here / f"{center}.hogs").unlink()
    (here / f"{center}.up").write_text(str(os.getpid()))
    other = here / ("ZTL.up" if center == "ZJX" else "ZJX.up")
    while not other.is_file() or not other.read_text():
        time.sleep(0.02)
    pid = other.read_text()
    meminfo(1)
    def gone():
        try:
            return Path(f"/proc/{pid}/stat").read_text().rsplit(") ", 1)[1][0] == "Z"
        except OSError:
            return True
    while not gone():
        time.sleep(0.02)
    meminfo(20)
if (here / f"{center}.short").is_file():
    meminfo(1)
    time.sleep(1)
    meminfo(20)
if (here / f"{center}.sleeps").is_file():
    (here / "disk-is-full").write_text("")
    time.sleep(60)
"""
# A made-up comparison: 3 handoffs lost, one unexplained difference in each figure, of them one that
# neither side can be judged, and two differences whose cause is ours.
COMPARE = """
center = args["--center"]
with open(here / "ran", "a") as ran:
    print("comparison", center, Path(args["--sfdps"]).name, file=ran)
out = Path(args["--out"])
out.mkdir()
report = ""
for name, start in all_centres.FIGURES.items():
    agree = 7 if name == "completed" else 10
    report += f"== {start} x [y]\\ncompared 10\\tagree {agree}\\tunexplained 1\\n"
report += "count\\tunexplained, neither side can be judged, in all\\t1\\n"
report += "class\\tours: a made-up cause\\t2\\n"
(out / "report.txt").write_text(report)
(out / "differences.tsv").write_text("head\\n")
print("piece 1 of 1: peak 12 MB so far", file=sys.stderr)
"""


def meminfo(folder, gb):
    """A made-up /proc/meminfo with `gb` GB available, about."""
    (folder / "meminfo.new").write_text(f"MemTotal: 30000000 kB\nMemAvailable: {gb * 10**6} kB\n")
    (folder / "meminfo.new").replace(folder / "meminfo")


def made_up(folder):
    """The two made-up programs and a feed under `folder`, and the arguments of a run on them."""
    meminfo(folder, 20)
    head = f"#!{sys.executable}\nimport os, sys, time\nfrom pathlib import Path\n"
    head += f"sys.path.insert(0, {str(Path(all_centres.__file__).parent)!r})\nimport all_centres\n"
    head += "here = Path(__file__).parent\nargs = dict(zip(sys.argv, sys.argv[1:]))\n"
    head += "def meminfo(gb):\n    (here / f'meminfo.{os.getpid()}').write_text(f'MemAvailable: {gb * 10**6} kB\\n')\n"
    head += "    (here / f'meminfo.{os.getpid()}').replace(here / 'meminfo')\n"
    for name, body in (("load", LOAD), ("compare", COMPARE)):
        (folder / name).write_text(head + body)
        (folder / name).chmod(0o755)
    with gzip.open(folder / "scds-sfdps.oaf.gz", "wb") as sink:
        sink.write(frame(15, b'<flight centre="ZJX"/>'))
    said = ["--load", folder / "load", "--compare", folder / "compare", "--clip", "a.oaf", "--clip", "b.oaf"]
    said += ["--sfdps-file", folder / "scds-sfdps.oaf.gz", "--airspace", folder, "--window", "10,20"]
    said += ["--out", folder / "out", "--records", folder / "records", "--centers", "ZJX,ZTL"]
    return [str(word) for word in [*said, "--min-free-gb", "0"]]


def run(argv):
    with contextlib.redirect_stdout(io.StringIO()):
        code = all_centres.main(argv)
    return code, (Path(argv[argv.index("--out") + 1]) / "country.txt").read_text()


class RunTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.folder = Path(scratch.name)
        self.argv = made_up(self.folder)
        for name, value in (("MEMINFO", self.folder / "meminfo"), ("WATCH_S", 0.02), ("EVICT_AFTER_S", 0.2)):
            patched = mock.patch.object(all_centres, name, value)
            patched.start()
            self.addCleanup(patched.stop)

    def ran(self):
        said = self.folder / "ran"
        lines = said.read_text().splitlines() if said.is_file() else []
        said.unlink(missing_ok=True)
        return sorted(lines)

    # REQ: OA-MEAS-007
    def test_a_center_that_failed_is_named_and_not_counted_and_a_second_start_runs_only_it(self):
        (self.folder / "ZTL.fails").write_text("")
        code, text = run(self.argv)
        self.assertEqual(code, 1)
        self.assertIn("\nZJX\t2\t3\t6\t1\t2\n", text)
        self.assertIn("\nZTL\tsession did not end (CalledProcessError, see its log)\n", text)
        self.assertIn("\ncountry\t2 in 1 of 2\t3 in 1 of 2\t6 in 1 of 2\t1 in 1 of 2\t2 in 1 of 2\n", text)
        self.assertEqual(self.ran(), ["comparison ZJX ZJX", "session ZJX b.oaf", "session ZTL b.oaf"])
        records = self.folder / "records"
        self.assertEqual([(records / c).exists() for c in ("ZJX", "feed/ZJX", "feed/ZTL")], [False, False, True])
        (self.folder / "ZTL.fails").unlink()
        code, text = run(self.argv)
        self.assertEqual(code, 0)
        self.assertIn("\ncountry\t4\t6\t12\t2\t4\n", text)
        self.assertEqual(self.ran(), ["comparison ZTL ZTL", "session ZTL b.oaf"])

    # REQ: OA-MEAS-007
    def test_a_session_that_ended_whole_is_not_run_again_when_its_comparison_fell(self):
        compare = self.folder / "compare"
        kept = compare.read_text()
        compare.write_text(f"#!{sys.executable}\nraise SystemExit(1)\n")
        code, text = run(self.argv)
        self.assertEqual(code, 1)
        self.assertIn("\nZJX\tcomparison did not end (CalledProcessError, see its log)\n", text)
        self.assertIn("\ncountry\tnot known\tnot known\tnot known\tnot known\tnot known\n", text)
        self.assertEqual(self.ran(), ["session ZJX b.oaf", "session ZTL b.oaf"])
        compare.write_text(kept)
        code, text = run(self.argv)
        self.assertEqual(code, 0)
        self.assertEqual(self.ran(), ["comparison ZJX ZJX", "comparison ZTL ZTL"])
        self.assertRegex(text, r"\nZJX\t.*\t12\n")

    # REQ: OA-MEAS-007
    def test_the_run_stops_at_its_disk_limits_and_ends_what_it_started(self):
        records = self.folder / "records"
        records.mkdir()
        (records / "written").write_text(str(61 * 10**9))
        code, text = run(self.argv)
        self.assertEqual((code, self.ran()), (1, []))
        self.assertIn("\nZJX\tnot run (stopped: 61.0 GB written)\n", text)
        (records / "written").unlink()
        (self.folder / "ZJX.sleeps").write_text("")
        free = lambda _: 0 if (self.folder / "disk-is-full").is_file() else 10**12
        with mock.patch.object(all_centres, "free_bytes", free):
            began = time.monotonic()
            code, text = run([*self.argv, "--min-free-gb", "1"])
        self.assertLess(time.monotonic() - began, 30)
        self.assertEqual(code, 1)
        self.assertIn("\nZJX\tsession did not end (stopped: 0.0 GB free)\n", text)
        self.assertIn("\nZTL\tsession did not end (stopped: 0.0 GB free)\n", text)
        self.assertEqual(self.ran(), ["session ZJX b.oaf"])

    # REQ: OA-MEAS-007
    def test_nothing_is_started_while_memory_is_short_and_it_is_said_once(self):
        meminfo(self.folder, 1)
        freed = threading.Timer(0.3, meminfo, (self.folder, 20))
        freed.start()
        said = io.StringIO()
        began = time.monotonic()
        with contextlib.redirect_stdout(said):
            self.assertEqual(all_centres.main(self.argv), 0)
        freed.join()
        self.assertGreaterEqual(time.monotonic() - began, 0.3)
        self.assertEqual(said.getvalue().count("waiting for memory"), 1)

    # REQ: OA-MEAS-007
    def test_the_session_started_last_is_stopped_for_memory_and_run_again(self):
        for center in ("ZJX", "ZTL"):
            (self.folder / f"{center}.hogs").write_text("")
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            self.assertEqual(all_centres.main([*self.argv, "--at-once", "2"]), 0)
        self.assertEqual(said.getvalue().count("session stopped:"), 1)
        sessions = [line for line in self.ran() if line.startswith("session")]
        self.assertEqual(len(sessions), 3, sessions)
        text = (self.folder / "out" / "country.txt").read_text()
        self.assertIn("\ncountry\t4\t6\t12\t2\t4\n", text)
        self.assertRegex(text, r"\npeak memory, MB\ncenter\tsession\tcomparison\nZJX\t\d+\t\d+\nZTL\t\d+\t\d+\n$")

    # REQ: OA-MEAS-007
    def test_the_only_session_is_not_stopped_however_short_memory_is(self):
        (self.folder / "ZJX.short").write_text("")
        code, _ = run(self.argv)
        self.assertEqual(code, 0)
        self.assertEqual(len(self.ran()), 4)

    # REQ: OA-MEAS-007
    def test_a_session_killed_by_another_is_said_to_be_stopped_and_is_not_counted(self):
        (self.folder / "ZTL.killed").write_text("")
        code, text = run(self.argv)
        self.assertEqual(code, 1)
        self.assertIn("\nZTL\tsession was stopped (killed, as for memory; see its log)\n", text)
        self.assertRegex(text, r"\nZTL\t\d+\tnot run\n$")
        self.assertFalse((self.folder / "records" / "ZTL" / "whole").exists())


if __name__ == "__main__":
    unittest.main()
