#!/usr/bin/env python3
"""Tests that the disaster floor step of after-land.yml holds the OA-MEAS-005 limits. Standard library only."""
import re
import unittest
from pathlib import Path

CI = Path(__file__).resolve().parent.parent / ".github" / "workflows" / "after-land.yml"


def step():
    text = CI.read_text()
    start = text.index('      - name: "Disaster floor: ')
    end = text.index("\n      #", start) if "\n      #" in text[start:] else len(text)
    nxt = re.search(r"\n      - name: ", text[start + 10:])
    return text[start:start + 10 + nxt.start()] if nxt else text[start:end]


class DisasterFloorStep(unittest.TestCase):
    # REQ: OA-MEAS-005
    def test_the_step_runs_the_load_on_one_core_in_a_64_mb_cgroup_with_no_swap(self):
        s = step()
        self.assertIn("--variant conus --aircraft 10000 --seconds 90 --msaw", s)
        self.assertIn("taskset -c 0", s)
        self.assertIn("-p MemoryMax=64M -p MemorySwapMax=0", s)
        self.assertNotIn("prlimit", s)

    # REQ: OA-MEAS-005
    def test_the_step_fails_on_a_kill_a_missing_or_slow_p99_and_a_loss_counter(self):
        s = step()
        self.assertIn("ended with exit status", s)
        self.assertIn("p99 is missing", s)
        self.assertIn("p < 1000", s)
        self.assertIn("grep 'LOSS'", s)
        self.assertIn("loss counters are set", s)


if __name__ == "__main__":
    unittest.main()
