import json
import tempfile
import unittest
from pathlib import Path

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
                entry("tools/oa-ppb/src/e.rs", 30, 30),
                entry("crates/oa-msaw/src/f.rs", 9, 0),
                entry("crates/oa-zip/src/z.rs", 10, 10),
                entry("/opt/x/.cargo/registry/src/y/lib.rs", 99, 0),
            ]
        }
    ]
}


class CfgTestModules(unittest.TestCase):
    def tree(self, files):
        root = Path(tempfile.mkdtemp())
        for rel, text in files.items():
            path = root / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        return root

    # REQ: OA-MEAS-003
    def test_a_file_mounted_by_cfg_test_is_test_code_and_one_mounted_plainly_is_not(self):
        root = self.tree(
            {
                "crates/oa-ca/src/lib.rs": "#[cfg(test)]\nmod cycle_equiv;\n#[cfg(test)]\n#[allow(dead_code)]\npub(crate) mod oracle;\nmod real;\n",
                "crates/oa-ca/src/cycle_equiv.rs": "",
                "crates/oa-ca/src/oracle.rs": "",
                "crates/oa-ca/src/real.rs": "",
                "crates/oa-ca/src/other.rs": "#[cfg(not(test))]\nmod notest;\n",
                "crates/oa-ca/src/notest.rs": "",
            }
        )
        self.assertEqual(
            c.cfg_test_files(root),
            {"crates/oa-ca/src/cycle_equiv.rs", "crates/oa-ca/src/oracle.rs"},
        )

    # REQ: OA-MEAS-003
    def test_a_file_named_by_a_path_under_cfg_test_is_test_code_and_one_named_plainly_is_not(self):
        root = self.tree(
            {
                "crates/oa-ca/src/bytes.rs": '#[cfg(test)]\n#[path = "bytes_tests.rs"]\nmod tests;\n#[path = "real.rs"]\nmod other;\n',
                "crates/oa-ca/src/bytes_tests.rs": "",
                "crates/oa-ca/src/real.rs": "",
            }
        )
        self.assertEqual(c.cfg_test_files(root), {"crates/oa-ca/src/bytes_tests.rs"})

    # REQ: OA-MEAS-003
    def test_a_directory_module_mounted_by_cfg_test_takes_its_children_and_a_sibling_file_declares_beside_its_stem(self):
        root = self.tree(
            {
                "crates/oa-track/src/lib.rs": "#[cfg(test)]\nmod suite;\n",
                "crates/oa-track/src/suite/mod.rs": "mod inner;\n",
                "crates/oa-track/src/suite/inner.rs": "",
                "crates/oa-track/src/fusion.rs": "#[cfg(test)]\nmod checks;\n",
                "crates/oa-track/src/fusion/checks.rs": "",
                "crates/oa-track/src/fusion/live.rs": "",
            }
        )
        self.assertEqual(
            c.cfg_test_files(root),
            {
                "crates/oa-track/src/suite/mod.rs",
                "crates/oa-track/src/suite/inner.rs",
                "crates/oa-track/src/fusion/checks.rs",
            },
        )

    # REQ: OA-MEAS-003
    def test_the_report_leaves_mounted_test_modules_out_of_every_figure(self):
        root = self.tree(
            {
                "crates/oa-ca/src/lib.rs": "#[cfg(test)]\nmod cycle_equiv;\n",
                "crates/oa-ca/src/cycle_equiv.rs": "",
            }
        )
        export = {
            "data": [
                {
                    "files": [
                        {
                            "filename": f"{root}/crates/oa-ca/src/{name}.rs",
                            "summary": {"lines": {"count": 10, "covered": 5}},
                        }
                        for name in ("cycle_equiv", "lib")
                    ]
                }
            ]
        }
        self.assertEqual([row[0] for row in c.load(export, str(root))], ["crates/oa-ca/src/lib.rs"])
        text, crates, _ = c.report(export, str(root), 20)
        self.assertEqual(crates[0][3], "10")
        self.assertNotIn("cycle_equiv", text)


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
                "tools/oa-ppb/src/e.rs",
                "crates/oa-msaw/src/f.rs",
                "crates/oa-zip/src/z.rs",
            ],
        )

    # REQ: OA-MEAS-003
    def test_the_crate_of_a_file_and_the_display_core_split(self):
        self.assertEqual(c.crate_key("crates/oa-display/src/core/c.rs"), "oa-display/core")
        self.assertEqual(c.crate_key("crates/oa-display/src/shell/d.rs"), "oa-display")
        self.assertEqual(c.crate_key("crates/oa-display/src/lib.rs"), "oa-display")
        self.assertEqual(c.crate_key("tools/oa-ppb/src/e.rs"), "tools/oa-ppb")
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
        self.assertEqual([r[0] for r in crates], ["oa-track", "oa-msaw", "oa-display/core", "oa-display", "oa-zip", "tools/oa-ppb"])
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
