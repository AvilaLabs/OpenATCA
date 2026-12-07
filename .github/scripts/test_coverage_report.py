import json
import unittest

import coverage_report as c

ROOT = "/w"


def entry(path, lines, covered, branches=(0, 0), functions=(2, 1), regions=(4, 3)):
    return {
        "filename": f"{ROOT}/{path}",
        "summary": {
            "lines": {"count": lines, "covered": covered},
            "functions": {"count": functions[0], "covered": functions[1]},
            "regions": {"count": regions[0], "covered": regions[1]},
            "branches": {"count": branches[0], "covered": branches[1]},
        },
    }


EXPORT = {
    "data": [
        {
            "files": [
                entry("crates/oa-track/src/a.rs", 100, 90, branches=(10, 7)),
                entry("crates/oa-track/src/b.rs", 10, 0),
                entry("crates/oa-track/src/tests.rs", 50, 0),
                entry("crates/oa-track/tests/t.rs", 50, 0),
                entry("crates/oa-track/src/x_tests.rs", 50, 0),
                entry("crates/oa-track/build.rs", 50, 0),
                entry("crates/oa-display/src/core/c.rs", 40, 39),
                entry("crates/oa-display/src/shell/d.rs", 20, 5),
                entry("tools/oa-msaw/src/e.rs", 30, 30),
                entry("crates/oa-msaw/src/f.rs", 9, 0),
                entry("crates/oa-zip/src/z.rs", 10, 10),
                entry("/opt/x/.cargo/registry/src/y/lib.rs", 99, 0),
            ]
        }
    ]
}


class CoverageReport(unittest.TestCase):
    # REQ: OA-MEAS-003
    def test_only_production_source_under_the_root_is_counted(self):
        names = [row[0] for row in c.load(EXPORT, ROOT)]
        self.assertEqual(
            names,
            [
                "crates/oa-track/src/a.rs",
                "crates/oa-track/src/b.rs",
                "crates/oa-display/src/core/c.rs",
                "crates/oa-display/src/shell/d.rs",
                "tools/oa-msaw/src/e.rs",
                "crates/oa-msaw/src/f.rs",
                "crates/oa-zip/src/z.rs",
            ],
        )

    # REQ: OA-MEAS-003
    def test_the_crate_of_a_file_and_the_display_core_split(self):
        self.assertEqual(c.crate_key("crates/oa-display/src/core/c.rs"), "oa-display/core")
        self.assertEqual(c.crate_key("crates/oa-display/src/shell/d.rs"), "oa-display")
        self.assertEqual(c.crate_key("crates/oa-display/src/lib.rs"), "oa-display")
        self.assertEqual(c.crate_key("tools/oa-msaw/src/e.rs"), "tools/oa-msaw")
        self.assertEqual(c.crate_key("crates/oa-msaw/src/f.rs"), "oa-msaw")

    # REQ: OA-MEAS-003
    def test_percent_is_exact_and_rounds_half_up(self):
        self.assertEqual(c.percent(0, 0), "-")
        self.assertEqual(c.percent(0, 7), "0.0")
        self.assertEqual(c.percent(7, 7), "100.0")
        self.assertEqual(c.percent(1, 3), "33.3")
        self.assertEqual(c.percent(2, 3), "66.7")
        self.assertEqual(c.percent(1, 8), "12.5")
        self.assertEqual(c.percent(1, 16), "6.3")
        self.assertEqual(c.percent(999, 1000), "99.9")

    # REQ: OA-MEAS-003
    def test_crates_are_summed_and_safety_crates_come_first_in_their_order(self):
        text, crates, files = c.report(EXPORT, ROOT, 20)
        self.assertEqual([r[0] for r in crates], ["oa-track", "oa-msaw", "oa-display/core", "oa-display", "oa-zip", "tools/oa-msaw"])
        self.assertEqual(crates[0], ["oa-track", "safety", "2", "110", "20", "81.8", "50.0", "75.0", "70.0"])
        self.assertEqual(crates[1], ["oa-msaw", "safety", "1", "9", "9", "0.0", "50.0", "75.0", "-"])
        self.assertEqual(crates[3][1], "")
        self.assertEqual(len(files), 7)
        self.assertIn("| oa-track | safety | 2 | 110 | 20 | 81.8 | 50.0 | 75.0 | 70.0 |", text)
        self.assertTrue(text.startswith("7 files in 6 crate groups; lines 174 of 219 run"))

    # REQ: OA-MEAS-003
    def test_worst_files_are_safety_only_and_small_files_are_not_ranked_by_percent(self):
        rows = c.load(EXPORT, ROOT)
        low, most = c.worst(rows, 20)
        # oa-msaw's f.rs has 9 lines, under the 10 that rank by percent; b.rs has exactly 10.
        self.assertEqual([r[0] for r in low], ["crates/oa-track/src/b.rs", "crates/oa-track/src/a.rs", "crates/oa-display/src/core/c.rs"])
        self.assertEqual(
            [r[0] for r in most],
            ["crates/oa-track/src/a.rs", "crates/oa-track/src/b.rs", "crates/oa-msaw/src/f.rs", "crates/oa-display/src/core/c.rs"],
        )
        self.assertEqual([r[0] for r in c.worst(rows, 1)[0]], ["crates/oa-track/src/b.rs"])

    # REQ: OA-MEAS-003
    def test_executables_are_taken_once_from_compiler_artifacts_only(self):
        lines = [
            json.dumps({"reason": "compiler-artifact", "executable": "/t/a"}),
            json.dumps({"reason": "compiler-artifact", "executable": None}),
            json.dumps({"reason": "build-script-executed"}),
            json.dumps({"reason": "compiler-artifact", "executable": "/t/b"}),
            json.dumps({"reason": "compiler-artifact", "executable": "/t/a"}),
            "warning: not json",
            "",
        ]
        self.assertEqual(c.executables(lines), ["/t/a", "/t/b"])


if __name__ == "__main__":
    unittest.main()
