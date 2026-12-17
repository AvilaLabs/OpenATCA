import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "dissimilar_spark_records.sh"

# A stand-in for dis-vectors: `write VECTORS DIR` writes two input files.
FAKE_VECTORS = """#!/bin/sh
printf 'one' > "$3/P01.oaf"
printf 'two' > "$3/C01.oaf"
"""

# A stand-in for the thread: a stream whose heartbeat and wall-clock fields differ on every run.
FAKE_THREAD = """#!/bin/sh
while [ "$1" != "--out" ]; do shift; done
out=$2
w=$(date +%s%N)
{
  echo "DIS2 dis-thread 0.1.0-spark"
  echo "C 926000 200000 120000"
  echo "B 1000"
  echo "H wall_ms=$w input_age_ms=$((w % 97)) cycle_us=$((w % 89)) status=ok confirmed=1"
  echo "K wall_ms=$w"
  echo "E 1000 1 0"
  echo "Z 1000 end_of_input"
} > "$out"
"""


def script(path: Path, text: str) -> str:
    path.write_text(text)
    path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return str(path)


class SparkRecords(unittest.TestCase):
    def run_once(self, tmp: Path, name: str):
        out = tmp / name
        digest = subprocess.run(
            [str(SCRIPT), str(tmp / "thread"), str(tmp / "vectors"), str(out)],
            check=True, capture_output=True, text=True,
        ).stdout.strip()
        return digest, out.read_text()

    # Derivation: the records have the heartbeat lines and the three wall-clock fields of each H line
    # removed, so two runs whose clocks differ give the same records and the same digest, which is what
    # the x86-64 and arm64 runners are compared on.
    # REQ: OA-DIS-031
    def test_the_records_hold_no_wall_clock_value(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            script(tmp / "vectors", FAKE_VECTORS)
            script(tmp / "thread", FAKE_THREAD)
            first, text = self.run_once(tmp, "a.records")
            second, text2 = self.run_once(tmp, "b.records")
            self.assertEqual(first, second)
            self.assertEqual(text, text2)
            self.assertNotIn("wall_ms", text)
            self.assertNotIn("\nK ", text)
            self.assertIn("H status=ok confirmed=1", text)
            self.assertIn("## C01 input ", text)
            self.assertEqual(len(first), 64)

    # Derivation: a record that changes (here the thread's count) changes the digest.
    # REQ: OA-DIS-031
    def test_a_changed_record_changes_the_digest(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            script(tmp / "vectors", FAKE_VECTORS)
            script(tmp / "thread", FAKE_THREAD)
            first, _ = self.run_once(tmp, "a.records")
            script(tmp / "thread", FAKE_THREAD.replace("confirmed=1", "confirmed=2"))
            second, _ = self.run_once(tmp, "b.records")
            self.assertNotEqual(first, second)


if __name__ == "__main__":
    unittest.main()
