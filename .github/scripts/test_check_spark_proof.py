import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_spark_proof as c  # noqa: E402

GOOD = """
SPARK Analysis results        Total         Flow                                           Provers   Justified   Unproved
-------------------------------------------------------------------------------------------------------------------------
Data Dependencies                 .            .                                                 .           .          .
Flow Dependencies                 1            1                                                 .           .          .
Run-time Checks                 493            .                493 (CVC5 80%, Z3 19%, altergo 1%)           .          .
Functional Contracts            260            .    260 (CVC5 68%, Trivial 2%, Z3 29%, altergo 1%)           .          .
-------------------------------------------------------------------------------------------------------------------------
Total                           971    160 (16%)                                         811 (83%)           .          .
"""


class SparkProof(unittest.TestCase):
    # Derivation: a table with nothing in the Justified and Unproved columns passes.
    # REQ: OA-DIS-025
    def test_clean_table_passes(self):
        self.assertEqual(c.problems(GOOD), [])

    # Derivation: an unproved check in a row or the total, and a justified one, each fail.
    # REQ: OA-DIS-025
    def test_unproved_and_justified_fail(self):
        bad = GOOD.replace("1% )", "1%)").replace(
            "Total                           971    160 (16%)                                         811 (83%)           .          .",
            "Total                           971    160 (16%)                                         807 (83%)           .     4 (0%)",
        ).replace("altergo 1%)           .          .\nFunctional", "altergo 1%)           .          4\nFunctional")
        found = c.problems(bad)
        self.assertTrue(any("Total: 4 unproved" in p for p in found), found)
        self.assertTrue(any("Run-time Checks: 4 unproved" in p for p in found), found)
        just = GOOD.replace("Flow Dependencies                 1            1                                                 .           .          .",
                            "Flow Dependencies                 1            .                                                 .           1          .")
        self.assertTrue(any("justified" in p for p in c.problems(just)))

    # Derivation: an empty or total-less summary, and one with too few checks, fail.
    # REQ: OA-DIS-025
    def test_missing_total_and_small_runs_fail(self):
        self.assertTrue(c.problems("nothing here"))
        self.assertTrue(any("only 971" in p for p in c.problems(GOOD, 5000)))
        self.assertEqual(c.problems(GOOD, 900), [])


if __name__ == "__main__":
    unittest.main()
