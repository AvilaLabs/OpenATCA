import contextlib
import io
import tempfile
import unittest
import unittest.mock
from pathlib import Path

import coverage_analysis as a

HEAD = "/opt/runner/work/OpenATCA/OpenATCA/"


def listing(path, rows, branches=None):
    """A listing of one file: rows of (count, source); branches {line: (true, false)}."""
    out = [f"{HEAD}{path}:"]
    for number, (count, source) in enumerate(rows, 1):
        out.append(f"{number:>5}|{count:>7}|{source}")
        if branches and number in branches:
            out.append("  ------------------")
            out.append(f"  |  Branch ({number}:5): [True: {branches[number][0]}, False: {branches[number][1]}]")
            out.append("  ------------------")
    return "\n".join(out) + "\n"


FILE = "crates/oa-ca/src/x.rs"
ROWS = [
    ("1", "fn one(a: u8) -> u8 {"),
    ("1", "    if a > 1 {"),
    ("0", "        return 9;"),
    ("", "    }"),
    ("1", "    a"),
    ("", "}"),
    ("0", "fn two() {"),
    ("0", "    let b = 2;"),
    ("", "}"),
]


class CoverageAnalysis(unittest.TestCase):
    # REQ: OA-MEAS-003
    def test_an_unrun_line_and_a_branch_never_taken_are_regions_in_their_own_function(self):
        text = listing(FILE, ROWS, {2: ("0", "7")})
        found = a.regions(a.parse(text), set())
        self.assertEqual(
            [(r[1], r[2], r[3]) for r in found],
            [(2, 2, "branch"), (3, 3, "line"), (7, 8, "line")],
        )

    # REQ: OA-MEAS-003
    def test_a_branch_is_untaken_only_when_no_copy_of_the_function_took_that_side(self):
        out = [f"{HEAD}{FILE}:", "    1|      5|fn f(a: u8) {", "    2|      5|    if a > 1 {"]
        for counts in ("0, False: 0", "3, False: 0", "0, False: 2"):
            out += ["  ------------------", f"  |  Branch (2:8): [True: {counts}]"]
        out += ["  ------------------", "    3|      0|        g();", "    4|       |    }"]
        files = a.parse("\n".join(out) + "\n")
        self.assertEqual(dict(files[FILE]["branches"]), {})
        out[3:3] = []
        only_true = "\n".join(out[:3] + ["  |  Branch (2:8): [True: 0, False: 0]", "  |  Branch (2:8): [True: 3, False: 0]"]) + "\n"
        self.assertEqual(dict(a.parse(only_true)[FILE]["branches"]), {2: {(8, "false")}})

    # REQ: OA-MEAS-003
    def test_files_outside_the_safety_crates_and_mounted_test_files_are_left_out(self):
        text = listing("crates/oa-zip/src/x.rs", ROWS) + listing("crates/oa-ca/src/cycle_equiv.rs", ROWS)
        files = a.parse(text)
        self.assertEqual(list(files), ["crates/oa-ca/src/cycle_equiv.rs"])
        self.assertEqual(a.regions(files, {"crates/oa-ca/src/cycle_equiv.rs"}), [])

    # REQ: OA-MEAS-003
    def test_items_under_cfg_test_are_left_out_and_cfg_any_test_ones_are_marked(self):
        rows = [
            ("1", "fn live() {"),
            ("", "}"),
            ("", "#[cfg(test)]"),
            ("0", "fn helper() {"),
            ("0", "    1;"),
            ("", "}"),
            ("", "#[cfg(any(test, feature = \"x\"))]"),
            ("0", "fn oracle() {"),
            ("0", "    2;"),
            ("", "}"),
        ]
        found = a.regions(a.parse(listing(FILE, rows)), set())
        self.assertEqual([(r[1], r[2]) for r in found], [(8, 9)])
        self.assertIn("cfg(any(test", found[0][5])

    # REQ: OA-MEAS-003
    def test_the_key_stays_with_the_code_when_the_lines_above_it_move(self):
        moved = [("1", "// a new comment")] + ROWS
        before = a.regions(a.parse(listing(FILE, ROWS)), set())
        after = a.regions(a.parse(listing(FILE, moved)), set())
        self.assertEqual([r[4] for r in before], [r[4] for r in after])
        self.assertEqual([r[1] + 1 for r in before], [r[1] for r in after])

    # REQ: OA-MEAS-003
    def test_two_regions_with_the_same_text_get_distinct_keys(self):
        rows = [("1", "fn a() {"), ("0", "    x();"), ("", "}"), ("1", "fn a() {"), ("0", "    x();"), ("", "}")]
        found = a.regions(a.parse(listing(FILE, rows)), set())
        self.assertEqual(len({r[4] for r in found}), 2)

    # REQ: OA-MEAS-003
    def test_a_field_or_a_statement_under_cfg_test_ends_at_its_comma_and_hides_nothing_after_it(self):
        rows = [
            ("", "struct S {"),
            ("", "    #[cfg(test)]"),
            ("", "    probe: [u8; 4],"),
            ("", "}"),
            ("0", "fn live(a: u8) {"),
            ("0", "    a();"),
            ("", "}"),
            ("", "#[cfg(test)]"),
            ("", "#[allow("),
            ("", "    clippy::unwrap_used,"),
            ("", "    clippy::panic"),
            ("", ")]"),
            ("0", "fn helper("),
            ("0", "    a: u8,"),
            ("0", ") {"),
            ("0", "    1;"),
            ("", "}"),
            ("0", "fn after() {}"),
        ]
        found = a.regions(a.parse(listing(FILE, rows)), set())
        self.assertEqual([(r[1], r[2]) for r in found], [(5, 6), (18, 18)])

    # REQ: OA-MEAS-003
    def test_a_region_whose_condition_function_or_untaken_side_changes_gets_another_key(self):
        def keys(rows, branches=None):
            return {(r[1], r[3]): r[4] for r in a.regions(a.parse(listing(FILE, rows, branches)), set())}

        before = keys(ROWS, {2: ("0", "7")})
        # the line stays `return 9;`, and the condition that leads to it does not
        other = keys([ROWS[0], ("1", "    if a > 2 {")] + ROWS[2:], {2: ("0", "7")})
        self.assertNotEqual(before[(3, "line")], other[(3, "line")])
        self.assertEqual(before[(7, "line")], other[(7, "line")])
        # the same line in a function of another name
        other = keys([("1", "fn uno(a: u8) -> u8 {")] + ROWS[1:], {2: ("0", "7")})
        self.assertNotEqual(before[(3, "line")], other[(3, "line")])
        # the same branch with its other side untaken
        other = keys(ROWS, {2: ("7", "0")})
        self.assertNotEqual(before[(2, "branch")], other[(2, "branch")])
        self.assertEqual(before[(3, "line")], other[(3, "line")])

    # REQ: OA-MEAS-003
    def test_the_sources_are_those_of_the_one_list_of_safety_crates(self):
        self.assertEqual(a.source_dir("oa-ca"), "crates/oa-ca/src/")
        self.assertEqual(a.source_dir("oa-display/core"), "crates/oa-display/src/core/")
        root = Path(__file__).resolve().parents[2]
        files = a.source_files(root)
        for crate in a.coverage_report.SAFETY:
            self.assertTrue([f for f in files if a.coverage_report.crate_key(f) == crate], crate)
        self.assertEqual({a.coverage_report.crate_key(f) for f in files}, set(a.coverage_report.SAFETY))
        self.assertLessEqual(set(a.REVIEWED), {a.group_of(f) for f in files})

    # REQ: OA-MEAS-003
    def test_the_packages_of_every_reviewed_crate_exist_and_are_printed_once(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(a.main(["x", "packages"]), 0)
        printed = out.getvalue().split()
        names = printed[1::2]
        self.assertEqual(printed[0::2], ["-p"] * len(names))
        self.assertEqual(names, sorted({p for packages in a.REVIEWED.values() for p in packages}))
        for name in names:
            self.assertTrue((Path(__file__).resolve().parents[2] / "crates" / name / "Cargo.toml").is_file(), name)

    def docs(self, d, rows=ROWS):
        listing_path = Path(d) / "show.txt"
        listing_path.write_text(listing(FILE, rows))
        return str(listing_path), str(Path(d) / "docs")

    def classify(self, table, cls="needs-test", reason="a test is to be written"):
        """Every row of a table is given a class and a reason."""
        table.write_text(table.read_text().replace("| unreviewed | not yet analysed |", f"| {cls} | {reason} |"))

    # REQ: OA-MEAS-003
    def test_check_fails_on_a_region_without_a_row_and_on_one_that_nobody_reviewed(self):
        with tempfile.TemporaryDirectory() as d:
            shown, docs = self.docs(d)
            table = Path(docs) / "coverage" / "oa-ca.md"
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 1)
            self.assertEqual(a.main(["x", "generate", shown, docs, "--root", d]), 0)
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 1)
            self.classify(table)
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 0)
            # a row whose key is not the region's is no row for it
            text = table.read_text()
            key = a.table_rows(text)[0].popitem()[0][2]
            table.write_text(text.replace(key, "0123456789"))
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 1)
            table.write_text(text)
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 0)
            table.unlink()
            a.main(["x", "generate", shown, docs, "--root", d])
            self.assertIn("unreviewed", (Path(docs) / "coverage" / "oa-ca.md").read_text())
            index = (Path(docs) / "COVERAGE_ANALYSIS.md").read_text()
            self.assertIn("| [oa-ca](coverage/oa-ca.md) | 2 |", index)
            self.assertIn("| all | 2 |", index)
            # a changed region needs a new row
            Path(shown).write_text(listing(FILE, ROWS[:2] + [("0", "        return 8;")] + ROWS[3:]))
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 1)

    # REQ: OA-MEAS-003
    def test_a_crate_that_is_not_listed_as_reviewed_is_not_checked_and_gets_no_table(self):
        path = "crates/oa-track/src/shell/x.rs"
        with tempfile.TemporaryDirectory() as d:
            shown = Path(d) / "show.txt"
            shown.write_text(listing(path, ROWS))
            docs = str(Path(d) / "docs")
            self.assertEqual(a.main(["x", "generate", str(shown), docs, "--root", d]), 0)
            self.assertEqual(list((Path(docs) / "coverage").glob("*.md")), [])
            self.assertEqual(a.main(["x", "check", str(shown), docs, "--root", d]), 0)
            # its line in the list is all it takes to cover it
            with unittest.mock.patch.object(a, "REVIEWED", {**a.REVIEWED, "oa-track": ("oa-track",)}):
                self.assertEqual(a.main(["x", "check", str(shown), docs, "--root", d]), 1)
                self.assertEqual(a.main(["x", "generate", str(shown), docs, "--root", d]), 0)
                self.assertEqual(a.main(["x", "check", str(shown), docs, "--root", d]), 1)
                self.classify(Path(docs) / "coverage" / "oa-track.md")
                self.assertEqual(a.main(["x", "check", str(shown), docs, "--root", d]), 0)

    # REQ: OA-MEAS-003
    def test_a_file_still_open_is_counted_and_not_checked_and_a_new_file_of_the_crate_is_checked(self):
        still = "crates/oa-ca/src/open.rs"
        with tempfile.TemporaryDirectory() as d, unittest.mock.patch.object(a, "OPEN_FILES", frozenset({still})):
            shown = Path(d) / "show.txt"
            docs = str(Path(d) / "docs")
            shown.write_text(listing(still, ROWS))
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(a.main(["x", "check", str(shown), docs, "--root", d]), 0)
            self.assertIn(f"not covered by this check yet: {still}, 2 regions", out.getvalue())
            shown.write_text(listing(still, ROWS) + listing(FILE, ROWS))
            self.assertEqual(a.main(["x", "check", str(shown), docs, "--root", d]), 1)
            a.main(["x", "generate", str(shown), docs, "--root", d])
            self.assertNotIn(still, (Path(docs) / "coverage" / "oa-ca.md").read_text())

    # REQ: OA-MEAS-003
    def test_every_file_still_open_exists_and_belongs_to_a_reviewed_crate(self):
        files = a.source_files(Path(__file__).resolve().parents[2])
        self.assertLessEqual(a.OPEN_FILES, set(files))
        self.assertLessEqual({a.group_of(f) for f in a.OPEN_FILES}, set(a.REVIEWED))

    @unittest.mock.patch.object(a, "REVIEWED", {"oa-ca": ("oa-ca",), "oa-display-core": ("oa-display",)})
    # REQ: OA-MEAS-003
    def test_a_file_of_each_crate_and_the_display_core_get_their_own_table(self):
        with tempfile.TemporaryDirectory() as d:
            shown = Path(d) / "show.txt"
            shown.write_text(listing(FILE, ROWS) + listing("crates/oa-display/src/core/y.rs", ROWS))
            docs = str(Path(d) / "docs")
            a.main(["x", "generate", str(shown), docs, "--root", d])
            self.assertEqual(sorted(p.name for p in (Path(docs) / "coverage").glob("*.md")), ["oa-ca.md", "oa-display-core.md"])
            self.assertEqual(a.group_of("crates/oa-display/src/core/y.rs"), "oa-display-core")

    # REQ: OA-MEAS-003
    def test_generate_keeps_the_class_and_reason_of_a_row_it_finds_again_and_a_bad_row_fails_check(self):
        with tempfile.TemporaryDirectory() as d:
            shown, docs = self.docs(d)
            table = Path(docs) / "coverage" / "oa-ca.md"
            a.main(["x", "generate", shown, docs, "--root", d])
            text = table.read_text().replace(
                "unreviewed | not yet analysed", "dead | nothing calls it", 1
            )
            table.write_text(text)
            a.main(["x", "generate", shown, docs, "--root", d])
            text = table.read_text()
            self.assertIn("1 dead", text)
            self.assertIn("dead | nothing calls it", text)
            a.main(["x", "generate", shown, docs, "--root", d])
            self.assertEqual(table.read_text(), text)
            self.classify(table)
            text = table.read_text()
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 0)
            table.write_text(text.replace("| dead |", "| maybe |", 1))
            self.assertEqual(a.main(["x", "check", shown, docs, "--root", d]), 1)

    # REQ: OA-MEAS-003
    def test_a_defensive_or_unreachable_row_must_name_a_file_and_line_and_an_instrumentation_row_a_test_that_exists(self):
        with tempfile.TemporaryDirectory() as d:
            shown, docs = self.docs(d)
            Path(d, "crates/oa-ca/src").mkdir(parents=True)
            Path(d, "crates/oa-ca/src/t.rs").write_text("fn real_test() {}\n")
            Path(d, "crates/oa-ca/src/x.rs").write_text("\n" * 9)
            table = Path(docs) / "coverage" / "oa-ca.md"
            a.main(["x", "generate", shown, docs, "--root", d])
            base = table.read_text()

            def with_rows(first, second):
                lines = base.split("\n")
                rows = [i for i, l in enumerate(lines) if l.startswith("| `")]
                for index, (cls, reason) in zip(rows, (first, second)):
                    parts = lines[index].split(" | ")
                    parts[2], parts[3] = cls, reason
                    lines[index] = " | ".join(parts)
                table.write_text("\n".join(lines))
                return a.main(["x", "check", shown, docs, "--root", d])

            good = ("defensive", "the caller bounds it at crates/oa-ca/src/x.rs:9")
            self.assertEqual(with_rows(good, ("instrumentation", "taken both ways by test `real_test`")), 0)
            self.assertEqual(with_rows(("unreachable", good[1]), good), 0)
            self.assertEqual(with_rows(("defensive", "the caller bounds it"), good), 1)
            self.assertEqual(with_rows(("unreachable", "the type rules it out"), good), 1)
            self.assertEqual(with_rows(good, ("instrumentation", "taken both ways by test `missing_test`")), 1)
            self.assertEqual(with_rows(good, ("instrumentation", "taken both ways by a test")), 1)

    # REQ: OA-MEAS-003
    def test_a_cited_file_and_line_must_exist_and_lie_within_the_file(self):
        with tempfile.TemporaryDirectory() as d:
            shown, docs = self.docs(d)
            Path(d, "crates/oa-ca/src").mkdir(parents=True)
            Path(d, "crates/oa-geo/src").mkdir(parents=True)
            Path(d, "crates/oa-ca/src/x.rs").write_text("\n" * 9)
            Path(d, "crates/oa-ca/src/y.rs").write_text("\n" * 3)
            Path(d, "crates/oa-geo/src/g.rs").write_text("\n" * 5)
            table = Path(docs) / "coverage" / "oa-ca.md"
            a.main(["x", "generate", shown, docs, "--root", d])
            base = table.read_text()

            def with_reason(reason):
                lines = base.split("\n")
                for index, line in enumerate(lines):
                    if line.startswith("| `"):
                        parts = line.split(" | ")
                        parts[2], parts[3] = "defensive", reason
                        lines[index] = " | ".join(parts)
                table.write_text("\n".join(lines))
                return a.main(["x", "check", shown, docs, "--root", d])

            # the last line of a file, a range, a list, a bare name of the crate and a path of another
            self.assertEqual(with_reason("held at crates/oa-ca/src/x.rs:9, 1 and y.rs:2-3 and crates/oa-geo/src/g.rs:5"), 0)
            # one past the end, line zero, a file that does not exist, a bare name not in the crate
            self.assertEqual(with_reason("held at crates/oa-ca/src/x.rs:10"), 1)
            self.assertEqual(with_reason("held at crates/oa-ca/src/x.rs:0"), 1)
            self.assertEqual(with_reason("held at crates/oa-ca/src/x.rs:9, 10"), 1)
            self.assertEqual(with_reason("held at y.rs:2-4"), 1)
            self.assertEqual(with_reason("held at crates/oa-ca/src/none.rs:1"), 1)
            self.assertEqual(with_reason("held at g.rs:1 and x.rs:1"), 1)
            # a bare name is the file of the row's own directory before any other of the crate
            Path(d, "crates/oa-ca/tests").mkdir()
            Path(d, "crates/oa-ca/tests/y.rs").write_text("\n" * 50)
            self.assertEqual(with_reason("held at y.rs:2"), 0)
            self.assertEqual(with_reason("held at y.rs:4"), 1)
            self.assertEqual(with_reason("held at crates/oa-geo/src/g.rs:6"), 1)
            found = a.cites("a.rs:3-5, 9 and b/c.rs:2")
            self.assertEqual(found, [("a.rs", 3), ("a.rs", 5), ("a.rs", 9), ("b/c.rs", 2)])


if __name__ == "__main__":
    unittest.main()
