#!/usr/bin/env python3
"""Tests of tools/gen_messages.py (OA-REG-102). Standard library only."""
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gen_messages as g  # noqa: E402

SOURCE = 'fn a() { refuse("the leg is zero; give a leg above zero"); refuse("the table is full; REPORT TO TECHNICIAN"); }\n'
FIELDS = dict(condition="c", source="a.rs", failure=True, in_text=False, changed=False, no_action=False, held=False,
              technician=False)


def row(ident, text, next_action, **extra):
    out = dict(FIELDS, id=ident, text=text, next_action=next_action)
    out.update(extra)
    return out


GOOD = [
    row("M1", "the leg is zero; give a leg above zero", "give a leg above zero", changed=True),
    row("M2", "the table is full; REPORT TO TECHNICIAN", "REPORT TO TECHNICIAN", changed=True, technician=True, why="no procedure of ours"),
]


class Table(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        (self.root / "a.rs").write_text(SOURCE)
        self.saved = g.SOURCES
        g.SOURCES = {"a.rs": ("refusal",)}

    def tearDown(self):
        g.SOURCES = self.saved
        self.tmp.cleanup()

    def problems(self, rows, labels=()):
        return g.check(self.root, rows, list(labels))

    # REQ: OA-REG-102
    def test_a_complete_table_has_no_problem(self):
        self.assertEqual(self.problems(GOOD), [])

    # REQ: OA-REG-102
    def test_a_message_literal_with_no_row_fails_and_names_it(self):
        (self.root / "a.rs").write_text(SOURCE + 'fn b() { refuse("a new refusal"); }\n')
        found = self.problems(GOOD)
        self.assertEqual(len(found), 1)
        self.assertIn("a.rs: message text without a row", found[0])
        self.assertIn("a new refusal", found[0])

    # REQ: OA-REG-102
    def test_a_literal_in_a_test_module_needs_no_row(self):
        (self.root / "a.rs").write_text(SOURCE + '#[cfg(test)]\nmod tests { fn t() { refuse("only a test"); } }\n')
        self.assertEqual(self.problems(GOOD), [])

    # REQ: OA-REG-102
    def test_a_row_whose_text_is_no_longer_in_its_source_fails(self):
        stale = GOOD + [row("M3", "gone from the source", "none", no_action=True)]
        self.assertTrue(any("M3" in p and "not a message literal" in p for p in self.problems(stale)))

    # REQ: OA-REG-102
    def test_a_failure_without_a_next_action_way_fails(self):
        bare = [row("M1", "the leg is zero; give a leg above zero", "x"), GOOD[1]]
        self.assertTrue(any("M1" in p and "next action" in p for p in self.problems(bare)))
        two = [row("M1", "the leg is zero; give a leg above zero", "x", changed=True, in_text=True), GOOD[1]]
        self.assertTrue(any("M1" in p for p in self.problems(two)))

    # REQ: OA-REG-102
    def test_a_technician_row_says_report_to_technician_in_text_and_next_action_and_why(self):
        no_text = [GOOD[0], dict(GOOD[1], text="the table is full")]
        self.assertTrue(self.problems(no_text))
        no_why = [GOOD[0], dict(GOOD[1], why="")]
        self.assertTrue(any("why" in p for p in self.problems(no_why)))
        wrong = [GOOD[0], dict(GOOD[1], next_action="wait")]
        self.assertTrue(any("REPORT TO TECHNICIAN" in p for p in self.problems(wrong)))
        sends = [dict(GOOD[0], next_action="REPORT TO TECHNICIAN"), GOOD[1]]
        self.assertTrue(any("only a technician row" in p for p in self.problems(sends)))

    # REQ: OA-REG-102
    def test_a_held_row_says_why_and_is_not_a_technician_row(self):
        held = [GOOD[0], row("M2", "the table is full; REPORT TO TECHNICIAN", "REPORT TO TECHNICIAN", held=True, why="pin")]
        self.assertEqual(self.problems(held), [])
        self.assertTrue(any("why" in p for p in self.problems([GOOD[0], dict(held[1], why="")])))

    # REQ: OA-REG-102
    def test_only_a_failure_has_a_next_action_to_name(self):
        ok = [GOOD[0], dict(GOOD[1], failure=False, changed=True, technician=True)]
        self.assertTrue(any("only a failure" in p for p in self.problems(ok)))

    # REQ: OA-REG-102
    def test_ids_and_texts_are_not_repeated_and_the_length_is_bounded(self):
        same_id = [GOOD[0], dict(GOOD[1], id="M1")]
        self.assertTrue(any("id is repeated" in p for p in self.problems(same_id)))
        same_text = GOOD + [dict(GOOD[0], id="M9")]
        self.assertTrue(any("text is repeated" in p for p in self.problems(same_text)))
        long_text = "x" * (g.MAX_TEXT + 1)
        (self.root / "a.rs").write_text(f'fn a() {{ refuse("{long_text}"); }}\n')
        long_row = [row("M1", long_text, "give less", changed=True)]
        self.assertTrue(any("over 110" in p for p in self.problems(long_row)))
        self.assertEqual(self.problems([dict(long_row[0], terminal=True)]), [])

    # REQ: OA-REG-102
    def test_a_label_needs_why_and_a_literal_and_is_not_also_a_row(self):
        (self.root / "a.rs").write_text(SOURCE + 'fn b() { refuse("pair"); }\n')
        label = dict(source="a.rs", text="pair", why="a name")
        self.assertEqual(self.problems(GOOD, [label]), [])
        self.assertTrue(any("no why" in p for p in self.problems(GOOD, [dict(label, why="")])))
        self.assertTrue(any("not a literal" in p for p in self.problems(GOOD, [dict(label, text="nope")])))

    # REQ: OA-REG-102
    def test_the_page_counts_each_way_and_marks_a_held_row(self):
        held = row("M3", "the table is full", "REPORT TO TECHNICIAN", held=True, why="a pin")
        said = row("M4", "say it", "it", in_text=True)
        none = row("M5", "n", "none", no_action=True)
        note = row("M6", "ACCEPTED", "none", failure=False)
        page = g.render(GOOD + [held, said, none, note])
        self.assertIn(
            "6 texts, 5 of them failures or refusals: 1 already named a next action, 2 changed to name one "
            "(1 of them say REPORT TO TECHNICIAN), 1 need none, 1 are held", page)
        self.assertIn("(held: a pin)", page)
        self.assertIn("| M1 | `the leg is zero; give a leg above zero` | c | give a leg above zero | `a.rs` |", page)


class RealTable(unittest.TestCase):
    # REQ: OA-REG-102
    def test_every_message_literal_of_the_product_has_a_row_and_the_page_is_current(self):
        self.assertIn("messages", g.run(g.ROOT, True))

    # REQ: OA-REG-102
    def test_the_sources_are_all_read(self):
        for source in g.SOURCES:
            self.assertTrue((g.ROOT / source).is_file(), source)


if __name__ == "__main__":
    unittest.main()
