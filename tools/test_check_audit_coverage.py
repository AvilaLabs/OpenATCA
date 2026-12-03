#!/usr/bin/env python3
import copy
import json
import os
import tempfile
import unittest

import check_audit_coverage as c

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

ACTION_SRC = "pub enum Action {\n    Verify = 1,\n    Flip = 2,\n}\n"
OPERATOR_SRC = (
    'pub fn parse_action(line: &str) -> Result<Action, String> {\n'
    '    match fields.as_slice() {\n'
    '        ["NEXT"] => Ok(Action::Next),\n'
    '        ["SET", x] => Ok(Action::Set),\n'
    '        ["CLEAR", kind] => Ok(match *kind { "RBL" => 1 }),\n'
    '        _ => Err(()),\n'
    '    }\n'
    '}\n'
)


def tree(files):
    root = tempfile.mkdtemp()
    for rel, text in files.items():
        path = os.path.join(root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as handle:
            handle.write(text)
    return root


def base_files(extra=None):
    files = {
        c.ACTION_FILE: ACTION_SRC,
        c.OPERATOR_FILE: OPERATOR_SRC,
        "crates/x/src/lib.rs": "fn handler() {}\n#[test]\nfn pins_it() {}\n",
    }
    files.update(extra or {})
    return files


def base_table():
    return {
        "rows": [
            {"name": "a", "file": "crates/x/src/lib.rs", "function": "handler", "class": "COVERED",
             "action": "Flip", "test": "pins_it", "verbs": ["NEXT", "SET", "CLEAR"]},
            {"name": "b", "file": "crates/x/src/lib.rs", "function": "handler", "class": "NOT PRIVILEGED",
             "action": "Verify", "reason": "read only"},
        ],
        "known_silent_audit_writes": [],
    }


def run(files, table):
    return c.check(tree(files), table)


class AuditCoverage(unittest.TestCase):
    # REQ: OA-AUDIT-001
    def test_a_consistent_table_passes(self):
        self.assertEqual(run(base_files(), base_table()), [])

    # REQ: OA-AUDIT-001
    def test_the_checked_in_table_passes_against_this_tree(self):
        with open(os.path.join(ROOT, c.TABLE), encoding="utf-8") as handle:
            table = json.load(handle)
        self.assertEqual(c.check(ROOT, table), [])

    # REQ: OA-AUDIT-001
    def test_a_missing_file_or_function_fails_naming_the_row(self):
        table = base_table()
        table["rows"][0]["file"] = "crates/x/src/gone.rs"
        errors = run(base_files(), table)
        self.assertTrue(any(e.startswith("a: file") for e in errors), errors)
        table = base_table()
        table["rows"][0]["function"] = "renamed"
        errors = run(base_files(), table)
        self.assertTrue(any(e.startswith("a: function 'renamed'") for e in errors), errors)

    # REQ: OA-AUDIT-001
    def test_a_covered_row_needs_a_test_that_exists(self):
        table = base_table()
        del table["rows"][0]["test"]
        self.assertTrue(any("must name the test" in e for e in run(base_files(), table)))
        table = base_table()
        table["rows"][0]["test"] = "no_such_test"
        self.assertTrue(any("'no_such_test' is not a fn" in e for e in run(base_files(), table)))

    # REQ: OA-AUDIT-001
    def test_an_unclassed_or_unexplained_row_fails(self):
        table = base_table()
        table["rows"][1]["reason"] = ""
        self.assertTrue(any("needs a `reason`" in e for e in run(base_files(), table)))
        table = base_table()
        table["rows"][1]["class"] = "FINE"
        self.assertTrue(any("class 'FINE'" in e for e in run(base_files(), table)))

    # REQ: OA-AUDIT-001
    def test_a_new_action_value_without_a_row_fails_and_says_what_to_add(self):
        files = base_files({c.ACTION_FILE: "pub enum Action {\n    Verify = 1,\n    Flip = 2,\n    Newer = 3,\n}\n"})
        errors = run(files, base_table())
        self.assertEqual(len(errors), 1)
        self.assertIn("Action::Newer is used by no row", errors[0])
        self.assertIn('"action": "Newer"', errors[0])

    # REQ: OA-AUDIT-001
    def test_a_row_naming_a_removed_action_fails(self):
        table = base_table()
        table["rows"][1]["action"] = "Gone"
        self.assertTrue(any("'Gone' is not an Action value" in e for e in run(base_files(), table)))

    # REQ: OA-AUDIT-001
    def test_verbs_come_from_the_grammar_and_a_new_one_fails(self):
        self.assertEqual(c.console_verbs(OPERATOR_SRC), ["CLEAR", "NEXT", "SET"])
        src = OPERATOR_SRC.replace('        _ =>', '        ["CA_INHIBIT", a] => Ok(Action::X),\n        _ =>')
        errors = run(base_files({c.OPERATOR_FILE: src}), base_table())
        self.assertEqual(len(errors), 1)
        self.assertIn("console verb CA_INHIBIT has no row", errors[0])
        self.assertIn('"verbs"', errors[0])

    # REQ: OA-AUDIT-001
    def test_verbs_tested_as_a_list_count_as_grammar_verbs(self):
        src = OPERATOR_SRC + '\nfn action_limit(v: &str) -> bool { ["CA_GROUP", "CA_REMOVE"].contains(&verb) }\n'
        self.assertEqual(
            c.console_verbs(src), ["CA_GROUP", "CA_REMOVE", "CLEAR", "NEXT", "SET"]
        )

    # REQ: OA-AUDIT-001
    def test_a_verb_left_in_the_table_after_the_grammar_drops_it_fails(self):
        table = base_table()
        table["rows"][1]["verbs"] = ["OLD"]
        self.assertTrue(any("verb OLD is in" in e for e in run(base_files(), table)))

    # REQ: OA-AUDIT-001
    def test_a_dropped_audit_write_fails_unless_it_is_named(self):
        code = "fn f() {\n    let _ = append_entry(a, b);\n    let r = append_receipt(p).ok();\n    append_entry(a, b)?;\n}\n"
        files = base_files({"crates/x/src/w.rs": code})
        errors = run(files, base_table())
        self.assertEqual(len(errors), 2, errors)
        self.assertIn("crates/x/src/w.rs:2:", errors[0])
        self.assertIn("crates/x/src/w.rs:3:", errors[1])
        self.assertIn("known_silent_audit_writes", errors[0])
        table = base_table()
        table["known_silent_audit_writes"] = [
            {"file": "crates/x/src/w.rs", "contains": "let _ = append_entry(a, b);", "row": "a"},
            {"file": "crates/x/src/w.rs", "contains": "append_receipt(p).ok()", "row": "a"},
        ]
        self.assertEqual(run(files, table), [])

    # REQ: OA-AUDIT-001
    def test_a_drop_across_lines_and_a_commented_drop_are_judged_right(self):
        code = "fn f() {\n    let _ =\n        append_entry(\n            a, b);\n    // let _ = append_entry(a, b);\n}\n"
        found = c.silent_audit_writes(code)
        self.assertEqual([n for n, _ in found], [3])

    # REQ: OA-AUDIT-001
    def test_a_named_drop_that_no_longer_exists_must_be_removed(self):
        table = base_table()
        table["known_silent_audit_writes"] = [{"file": "crates/x/src/lib.rs", "contains": "let _ = append_entry", "row": "a"}]
        errors = run(base_files(), table)
        self.assertEqual(len(errors), 1)
        self.assertIn("matches no line now", errors[0])

    # REQ: OA-AUDIT-001
    def test_handled_results_are_not_flagged(self):
        code = "fn f() {\n    let r = append_entry(a, b);\n    if let Err(e) = append_receipt(p) { log(e); }\n    let _ = writeln!(out);\n}\n"
        self.assertEqual(c.silent_audit_writes(code), [])


if __name__ == "__main__":
    unittest.main()
